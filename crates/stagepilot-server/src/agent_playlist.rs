//! `arrange_propresenter_playlist` and `restore_propresenter_playlist`: reorder and remove the ENTRIES of one ProPresenter playlist,
//! and nothing else.
//!
//! * Only the playlist's list of entries changes. No library file is created, edited, renamed or deleted; no song entry is created
//!   except by a restore (Add to, as a person does it); nothing is triggered, cleared or shown.
//! * ProPresenter 19.0.1's playlist write (`PUT /v1/playlist/{id}`) RESETS the arrangement a person chose for an entry and answers 404
//!   for most Playback copies (AG-24, measured on the rig). So the write is used only when it provably loses nothing (every entry's
//!   arrangement is the one its `.pro` file has selected), and otherwise the change is made on ProPresenter's own screen, one drag,
//!   remove or arrangement choice at a time with the mouse and no key, each step read back by the API
//!   ([`stagepilot_propresenter::link::playlist_steps`]). A 404 from the write falls back to the screen. When neither can be used the
//!   step is refused BEFORE anything changes, and says why.
//! * The step names what the playlist holds now (`expected`, the entry names in order, exactly what `get_propresenter_playlist_items`
//!   shows). A playlist that reads differently when the step is checked, or when it runs, is refused: nothing is guessed.
//! * Before the first change the previous list is kept (30 days, beside the playlist backups) with every entry's arrangement, and the
//!   outcome names it; the matching `restore_propresenter_playlist {proposal_id}` puts it back (removed songs with Add to, their
//!   place and their arrangement), only while the playlist still is what the arrange wrote or the arrange stopped half way.

use crate::{
    agent_tools::shown_text,
    propresenter_add_songs::{
        playlist_value, read_playlists, song_is_playing, AgentGate, PLAYING_WORDS,
    },
    Runtime,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use stagepilot_agent::{
    engine::{Planned, StepError, StepOutcome},
    proposals::{clean_text, sha, Preview},
};
use stagepilot_propresenter::link::api::{plain_id, ApiError, ProPresenterApi};
use stagepilot_propresenter::link::playlist_steps::{
    describe, entries as entries_of, file_ids, moved, place_of, plan_moves, put_loses_nothing,
    Entry as Row, Guard as ScreenGuard, Steps,
};
use stagepilot_propresenter::link::ProPresenterHost;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) const ARRANGE: &str = "arrange_propresenter_playlist";
pub(crate) const RESTORE: &str = "restore_propresenter_playlist";
pub(crate) const STEPS: [&str; 2] = [ARRANGE, RESTORE];

pub(crate) const CHANGED: &str = "The ProPresenter playlist changed since this was checked. Read it again with get_propresenter_playlist_items and ask the AI to propose again.";

/// The most entries one playlist may have for this step, names listed in one request, and files of earlier lists kept.
const MAX_ITEMS: usize = 300;
const KEEP_FILES: usize = 60;
const KEEP_SECONDS: u64 = 30 * 24 * 3600;
const NOTHING_ELSE: &str = "Only the playlist's entries are reordered or removed. No song file in any ProPresenter library is deleted or changed, and nothing is shown, triggered or cleared.";
const NO_PP: &str = "ProPresenter is not set up in StagePilot.";

fn err<T>(text: impl Into<String>) -> Result<T, StepError> {
    Err(StepError(text.into()))
}

// ---- the arguments -------------------------------------------------------------------------------------------------------

/// One entry of the playlist, named by its text (when the name is on one entry only) or by its position (1 is first).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum Entry {
    Position(u64),
    Name(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArrangeArgs {
    playlist_id: String,
    expected: Vec<String>,
    #[serde(default)]
    order: Option<Vec<Entry>>,
    #[serde(default)]
    remove: Option<Vec<Entry>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreArgs {
    proposal_id: String,
}

fn strict<T: serde::de::DeserializeOwned>(args: Map<String, Value>) -> Result<T, StepError> {
    serde_json::from_value(Value::Object(args)).map_err(|_| {
        StepError("Those arguments are not accepted by this step. arrange_propresenter_playlist takes playlist_id, expected (every entry name now, in order), order (optional) and remove (optional); restore_propresenter_playlist takes proposal_id.".into())
    })
}

fn is_proposal_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn plain_entry(text: &str) -> bool {
    !text.is_empty() && text.chars().count() <= 400 && !text.chars().any(char::is_control)
}

fn checked_entries(list: &Option<Vec<Entry>>, what: &str) -> Result<(), StepError> {
    let Some(list) = list else { return Ok(()) };
    if list.len() > MAX_ITEMS {
        return err(format!("{what} can list at most {MAX_ITEMS} entries."));
    }
    for entry in list {
        match entry {
            Entry::Position(0) => {
                return err(format!("{what}: positions start at 1 (the first entry)."))
            }
            Entry::Position(p) if *p as usize > MAX_ITEMS => {
                return err(format!("{what}: that position is not in the playlist."))
            }
            Entry::Name(n) if !plain_entry(n) => {
                return err(format!(
                    "{what}: an entry name is 1 to 400 characters without control characters."
                ))
            }
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn prepare(
    tool: &str,
    args: Map<String, Value>,
) -> Result<Map<String, Value>, StepError> {
    match tool {
        ARRANGE => {
            let a: ArrangeArgs = strict(args)?;
            if plain_id(&a.playlist_id).is_err() {
                return err("playlist_id is an id from list_propresenter_playlists.");
            }
            if a.expected.is_empty() || a.expected.len() > MAX_ITEMS {
                return err(format!(
                    "expected is the names of every entry the playlist has now, in order (1 to {MAX_ITEMS})."
                ));
            }
            if a.expected
                .iter()
                .any(|n| n.chars().count() > 400 || n.chars().any(char::is_control))
            {
                return err("expected names are plain text without control characters.");
            }
            checked_entries(&a.order, "order")?;
            checked_entries(&a.remove, "remove")?;
            let orders = a.order.as_ref().is_some_and(|o| !o.is_empty());
            let removes = a.remove.as_ref().is_some_and(|r| !r.is_empty());
            if !orders && !removes {
                return err("Give order (every entry that stays, in the new order), remove (entries to take out of the playlist), or both.");
            }
            let mut out = Map::new();
            out.insert("playlist_id".into(), json!(a.playlist_id));
            out.insert("expected".into(), json!(a.expected));
            if orders {
                out.insert("order".into(), json!(a.order));
            }
            if removes {
                out.insert("remove".into(), json!(a.remove));
            }
            Ok(out)
        }
        RESTORE => {
            let a: RestoreArgs = strict(args)?;
            if !is_proposal_id(&a.proposal_id) {
                return err("proposal_id is the id propose_setup gave for the arrange request to undo (32 characters).");
            }
            Ok(Map::from_iter([(
                "proposal_id".to_string(),
                json!(a.proposal_id),
            )]))
        }
        _ => err("That is not a playlist step."),
    }
}

// ---- what the playlist holds ------------------------------------------------------------------------------------------------

fn name_of(item: &Value) -> String {
    item["id"]["name"].as_str().unwrap_or_default().to_string()
}

fn kind_of(item: &Value) -> &str {
    item.get("type")
        .and_then(Value::as_str)
        .unwrap_or("presentation")
}

fn presentation_id(item: &Value) -> String {
    item["presentation_info"]
        .get("presentation_uuid")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())
        .or_else(|| item["id"]["uuid"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// The arrangement an entry reads with (blank: Master, or a header).
fn arrangement_of(item: &Value) -> &str {
    item["presentation_info"]["arrangement_name"]
        .as_str()
        .unwrap_or_default()
}

/// What makes an entry the same entry: its kind, its name, for a song the file's id, and the arrangement it reads with (a change of
/// arrangement is a change of the playlist). Durations and colours are not part of it.
fn identity(item: &Value) -> String {
    let id = if kind_of(item) == "presentation" {
        presentation_id(item).to_ascii_uppercase()
    } else {
        String::new()
    };
    format!(
        "{}\u{1f}{}\u{1f}{id}\u{1f}{}",
        kind_of(item),
        name_of(item),
        arrangement_of(item)
    )
}

fn fingerprint(items: &[Value]) -> String {
    let mut digest = Sha256::new();
    for item in items {
        digest.update(identity(item).as_bytes());
        digest.update([1]);
    }
    hex::encode(digest.finalize())[..24].to_string()
}

fn renumbered(mut items: Vec<Value>) -> Vec<Value> {
    for (index, item) in items.iter_mut().enumerate() {
        if item.is_object() {
            item["id"]["index"] = json!(index);
        }
    }
    items
}

struct Now {
    id: String,
    name: String,
    items: Vec<Value>,
}

async fn now(rt: &Arc<Runtime>, playlist_id: &str) -> Result<Now, StepError> {
    if !crate::agent_tools::pp_configured(rt) {
        return err(NO_PP);
    }
    let reason = |answer: crate::validation::Json| {
        StepError(
            answer.1["detail"]
                .as_str()
                .unwrap_or("ProPresenter could not be read just now.")
                .to_string(),
        )
    };
    let known = read_playlists(rt).await.map_err(reason)?;
    let Some(listed) = known.iter().find(|p| p.id == playlist_id) else {
        return err("ProPresenter has no playlist with that id. Use an id from list_propresenter_playlists.");
    };
    let name = listed.name.clone();
    let value = playlist_value(rt, playlist_id).await.map_err(reason)?;
    let items = value["items"].as_array().cloned().unwrap_or_default();
    if items.len() > MAX_ITEMS {
        return err(format!(
            "That playlist has more than {MAX_ITEMS} entries; this step does not change one that long."
        ));
    }
    Ok(Now {
        id: playlist_id.to_string(),
        name,
        items,
    })
}

/// Nothing is changed while a song plays or the service timer runs. (Something live on the screen is handled by the screen guard, only
/// for the steps that use the screen: a write of the entries needs no clear screen.)
fn quiet(rt: &Arc<Runtime>) -> Result<(), StepError> {
    if song_is_playing(rt) {
        return err(PLAYING_WORDS);
    }
    Ok(())
}

// ---- the plan --------------------------------------------------------------------------------------------------------------

struct Plan {
    playlist: Now,
    names: Vec<String>,
    /// The entries that stay, in their new order (indexes of `playlist.items`).
    keep: Vec<usize>,
    removed: Vec<usize>,
}

impl Plan {
    fn changes(&self) -> bool {
        !self.removed.is_empty() || self.keep.iter().enumerate().any(|(at, i)| at != *i)
    }

    fn after(&self) -> Vec<Value> {
        renumbered(
            self.keep
                .iter()
                .map(|i| self.playlist.items[*i].clone())
                .collect(),
        )
    }

    fn digest(&self) -> String {
        sha(&json!({
            "playlist": self.playlist.id, "before": fingerprint(&self.playlist.items),
            "keep": self.keep, "removed": self.removed,
        })
        .to_string())
    }
}

fn listed(names: &[String]) -> String {
    let shown: Vec<String> = names
        .iter()
        .take(40)
        .enumerate()
        .map(|(i, n)| format!("{}. {}", i + 1, clean_text(n, 80, false)))
        .collect();
    let more = names.len().saturating_sub(40);
    format!(
        "{}{}",
        shown.join("; "),
        if more > 0 {
            format!("; and {more} more")
        } else {
            String::new()
        }
    )
}

fn resolve(entries: &[Entry], names: &[String], what: &str) -> Result<Vec<usize>, StepError> {
    let mut out: Vec<usize> = Vec::new();
    for entry in entries {
        let index = match entry {
            Entry::Position(p) => {
                let at = (*p as usize).saturating_sub(1);
                if at >= names.len() {
                    return err(format!(
                        "{what}: position {p} is not in the playlist, which has {} entries.",
                        names.len()
                    ));
                }
                at
            }
            Entry::Name(text) => {
                let found: Vec<usize> = names
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| *n == text)
                    .map(|(i, _)| i)
                    .collect();
                match found.as_slice() {
                    [one] => *one,
                    [] => {
                        return err(format!(
                            "{what}: no entry is named \"{}\". The entries are: {}.",
                            clean_text(text, 80, false),
                            listed(names)
                        ))
                    }
                    several => {
                        return err(format!(
                            "{what}: \"{}\" names {} entries (positions {}). Give the position of the one you mean (1 is first).",
                            clean_text(text, 80, false),
                            several.len(),
                            several.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(", ")
                        ))
                    }
                }
            }
        };
        if out.contains(&index) {
            return err(format!(
                "{what}: entry {} (\"{}\") is listed twice.",
                index + 1,
                clean_text(&names[index], 80, false)
            ));
        }
        out.push(index);
    }
    Ok(out)
}

async fn plan_arrange(rt: &Arc<Runtime>, args: &Map<String, Value>) -> Result<Plan, StepError> {
    let a: ArrangeArgs = strict(args.clone())?;
    let playlist = now(rt, &a.playlist_id).await?;
    let names: Vec<String> = playlist
        .items
        .iter()
        .map(|i| shown_text(&name_of(i)))
        .collect();
    if a.expected != names {
        return err(format!(
            "The playlist \"{}\" does not read as expected. It has {} entries now: {}. Read it with get_propresenter_playlist_items and ask again.",
            clean_text(&playlist.name, 80, false),
            names.len(),
            listed(&names)
        ));
    }
    let removed = resolve(a.remove.as_deref().unwrap_or(&[]), &names, "remove")?;
    let keep = match a.order.as_deref().filter(|o| !o.is_empty()) {
        Some(order) => {
            let wanted = resolve(order, &names, "order")?;
            if let Some(gone) = wanted.iter().find(|i| removed.contains(i)) {
                return err(format!(
                    "order lists entry {} (\"{}\"), which remove takes out. Leave it out of order.",
                    gone + 1,
                    clean_text(&names[*gone], 80, false)
                ));
            }
            let left: Vec<String> = (0..names.len())
                .filter(|i| !removed.contains(i) && !wanted.contains(i))
                .map(|i| format!("{}. {}", i + 1, clean_text(&names[i], 80, false)))
                .collect();
            if !left.is_empty() {
                return err(format!(
                    "order must list every entry that stays. These are missing from it (add them, or put them in remove): {}.",
                    left.join("; ")
                ));
            }
            wanted
        }
        None => (0..names.len()).filter(|i| !removed.contains(i)).collect(),
    };
    if keep.is_empty() {
        return err(
            "That would remove every entry and leave the playlist empty. Leave at least one entry.",
        );
    }
    Ok(Plan {
        playlist,
        names,
        keep,
        removed,
    })
}

// ---- the kept previous list --------------------------------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Kept {
    playlist_id: String,
    playlist_name: String,
    /// The playlist exactly as it was read, every entry (with the arrangement each one reads with).
    before: Vec<Value>,
    /// What the playlist reads like once this request's change is in (kind, name, file and arrangement of each entry).
    written: String,
    /// The change stopped half way or did not read back as written: the playlist may be in any state between the two lists.
    #[serde(default)]
    interrupted: bool,
}

fn keep_dir(rt: &Runtime) -> PathBuf {
    rt.propresenter_add_songs.backup_dir().join("arrange")
}

fn keep_path(dir: &Path, run: &str) -> PathBuf {
    dir.join(format!("{run}.json"))
}

fn save_kept(dir: &Path, run: &str, kept: &Kept) -> Result<(), String> {
    let fail = |e: std::io::Error| {
        format!("StagePilot could not keep a copy of the playlist's list ({e}), so nothing was changed.")
    };
    std::fs::create_dir_all(dir).map_err(fail)?;
    let body = serde_json::to_vec(kept).map_err(|e| e.to_string())?;
    let temp = dir.join(format!(".{run}.tmp"));
    std::fs::write(&temp, body).map_err(fail)?;
    std::fs::rename(&temp, keep_path(dir, run)).map_err(fail)?;
    // The newest KEEP_FILES, none older than 30 days.
    let now = std::time::SystemTime::now();
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .map_err(fail)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
        .collect();
    files.sort();
    let extra = files.len().saturating_sub(KEEP_FILES);
    for (index, (modified, path)) in files.into_iter().enumerate() {
        let old = now
            .duration_since(modified)
            .is_ok_and(|age| age.as_secs() > KEEP_SECONDS);
        if (index < extra || old) && path != keep_path(dir, run) {
            let _ = std::fs::remove_file(path);
        }
    }
    Ok(())
}

fn load_kept(dir: &Path, run: &str) -> Option<Kept> {
    serde_json::from_slice(&std::fs::read(keep_path(dir, run)).ok()?).ok()
}

// ---- how the change is made -------------------------------------------------------------------------------------------------

/// How a change is made: by writing the entries (provably loses nothing), or on ProPresenter's own screen.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Way {
    Write,
    /// On the screen; the reason the write is not used.
    Screen(String),
}

async fn link(rt: &Arc<Runtime>) -> Result<Arc<dyn ProPresenterHost>, StepError> {
    match rt.propresenter_link.connect().await {
        Some((_, host)) => Ok(host),
        None => err("The ProPresenter Link is not set up in StagePilot, so StagePilot cannot read the song files that tell whether ProPresenter's playlist write keeps the arrangements, and cannot use ProPresenter's screen."),
    }
}

fn plain_names(items: &[Value]) -> bool {
    items.iter().all(|i| {
        let name = name_of(i);
        stagepilot_propresenter::link::paths::screen_name(&name).is_ok()
    })
}

/// `Ok` when the playlist can be changed on ProPresenter's screen right now: this computer can do it, the names can be passed to the
/// script, and the screen guard lets it (nobody at the computer when something is live). `why` is why the write is not used.
async fn screen_usable(
    host: &Arc<dyn ProPresenterHost>,
    api: &Arc<dyn ProPresenterApi>,
    items: &[Value],
    removes_header: bool,
    why: &str,
) -> Result<(), StepError> {
    // The reason comes first: a step's refusal is cut at 300 characters.
    let refuse = |reason: &str| -> Result<(), StepError> {
        err(format!(
            "The screen cannot be used for this: {reason} Nothing was changed. (Why it is needed: {why})"
        ))
    };
    if let Err(words) = host.row_steps_available().await {
        return refuse(&words);
    }
    if removes_header {
        return refuse("a header cannot be taken out on screen, only by writing the playlist.");
    }
    if !plain_names(items) || items.len() > stagepilot_propresenter::link::MAX_SCREEN_ROWS {
        return refuse("an entry has a name the screen steps cannot work with (empty, over 120 characters or with a control character), or the playlist is too long.");
    }
    if let Err(words) = ScreenGuard::begin(&**host, &**api).await {
        return refuse(&words);
    }
    Ok(())
}

async fn choose_way(
    rt: &Arc<Runtime>,
    plan: &Plan,
) -> Result<(Way, Arc<dyn ProPresenterHost>), StepError> {
    let host = link(rt).await?;
    let api = rt.propresenter_add_songs.api_for(rt);
    let after = plan.after();
    match put_loses_nothing(&*host, &*api, &after).await {
        Ok(()) => Ok((Way::Write, host)),
        Err(why) => {
            let removes_header = plan
                .removed
                .iter()
                .any(|i| kind_of(&plan.playlist.items[*i]) == "header");
            screen_usable(&host, &api, &plan.playlist.items, removes_header, &why).await?;
            Ok((Way::Screen(why), host))
        }
    }
}

/// The screen steps an arrange needs: removals, then the fewest drags.
fn arrange_steps(plan: &Plan) -> (Vec<usize>, Vec<usize>) {
    let mut removed = plan.removed.clone();
    removed.sort_unstable_by(|a, b| b.cmp(a));
    let rest: Vec<usize> = (0..plan.names.len())
        .filter(|i| !plan.removed.contains(i))
        .collect();
    let desired: Vec<usize> = plan
        .keep
        .iter()
        .filter_map(|o| rest.iter().position(|r| r == o))
        .collect();
    (removed, desired)
}

// ---- the preview ---------------------------------------------------------------------------------------------------------------

fn way_warning(way: &Way, removals: usize, drags: usize) -> String {
    match way {
        Way::Write => "The change is written as one new list of entries: StagePilot checked that ProPresenter keeps every entry's arrangement when it does.".into(),
        Way::Screen(why) => format!(
            "{why} So StagePilot makes the change on ProPresenter's own screen, with the mouse and one menu press and no key: {removals} entr{} taken out and {drags} drag{}. Every step is read back; a delete is never repeated; it may run while something is live only when nobody has used the computer for {} seconds, and it stops when what is on screen changes. Nothing is cleared.",
            if removals == 1 { "y" } else { "ies" },
            if drags == 1 { "" } else { "s" },
            stagepilot_propresenter::link::playlist_steps::MIN_IDLE_SECONDS
        ),
    }
}

fn arrange_preview(plan: &Plan, way: &Way) -> Preview {
    let moved = plan
        .keep
        .iter()
        .enumerate()
        .filter(|(at, i)| at != *i)
        .count();
    let mut changes: Vec<String> = Vec::new();
    for i in &plan.removed {
        changes.push(format!(
            "Take out entry {}: \"{}\".",
            i + 1,
            clean_text(&plan.names[*i], 80, false)
        ));
    }
    let room = 56usize.saturating_sub(changes.len());
    let order: Vec<String> = plan
        .keep
        .iter()
        .enumerate()
        .map(|(at, i)| {
            format!(
                "{}. {}{}{}",
                at + 1,
                clean_text(&plan.names[*i], 80, false),
                match arrangement_of(&plan.playlist.items[*i]) {
                    "" => String::new(),
                    arrangement => format!(" [{}]", clean_text(arrangement, 40, false)),
                },
                if at == *i { "" } else { " (moves)" }
            )
        })
        .collect();
    changes.extend(order.iter().take(room).cloned());
    if order.len() > room {
        changes.push(format!("...and {} more entries.", order.len() - room));
    }
    let (removals, desired) = arrange_steps(plan);
    Preview {
        summary: format!(
            "Rearrange the ProPresenter playlist \"{}\": {} entr{} stay ({moved} in a new place), {} taken out.",
            clean_text(&plan.playlist.name, 80, false),
            plan.keep.len(),
            if plan.keep.len() == 1 { "y" } else { "ies" },
            plan.removed.len()
        ),
        changes,
        warnings: vec![
            NOTHING_ELSE.into(),
            "Every entry keeps the arrangement it has now (shown in [ ]). The list as it is now is kept for 30 days, and restore_propresenter_playlist with this request's id puts it back.".into(),
            way_warning(way, removals.len(), plan_moves(&desired).len()),
        ],
        writes_external: plan.changes(),
        content_digest: Some(plan.digest()),
    }
}

pub(crate) async fn dry_run(
    rt: &Arc<Runtime>,
    tool: &str,
    args: &Map<String, Value>,
    earlier: &[Planned],
) -> Result<Preview, StepError> {
    match tool {
        ARRANGE => {
            if earlier.iter().any(|p| {
                p.tool == crate::agent_setup::ADD_SONGS
                    || (p.tool == ARRANGE && p.args.get("playlist_id") == args.get("playlist_id"))
            }) {
                return err("Put arrange_propresenter_playlist in a new request, after the add step has run: expected must be the entry names the playlist has then (read them with get_propresenter_playlist_items).");
            }
            let plan = plan_arrange(rt, args).await?;
            if !plan.changes() {
                return Ok(Preview {
                    summary: format!(
                        "No change needed: the playlist \"{}\" already has these entries in this order.",
                        clean_text(&plan.playlist.name, 80, false)
                    ),
                    changes: vec![],
                    warnings: vec![NOTHING_ELSE.into()],
                    writes_external: false,
                    content_digest: Some(plan.digest()),
                });
            }
            quiet(rt)?;
            let (way, _) = choose_way(rt, &plan).await?;
            Ok(arrange_preview(&plan, &way))
        }
        RESTORE => {
            let plan = plan_restore(rt, args).await?;
            let way = if plan.state == State::AlreadyBack {
                Way::Write
            } else {
                restore_way(rt, &plan).await?.0
            };
            Ok(restore_preview(&plan, &way))
        }
        _ => err("That is not a playlist step."),
    }
}

// ---- the change ---------------------------------------------------------------------------------------------------------------------

/// Why the write of the entries did not happen.
enum Put {
    /// ProPresenter answered 404 and wrote nothing.
    Refused,
    /// The list was written, but it does not read back as written (or cannot be read back).
    Unsure(String),
    Failed(StepError),
}

/// Writes `list` as the playlist and reads it back (names, order AND arrangements).
async fn write_list(rt: &Arc<Runtime>, playlist: &Now, list: &[Value]) -> Result<(), Put> {
    let api = rt.propresenter_add_songs.api_for(rt);
    match api.put_playlist(&playlist.id, list).await {
        Ok(()) => {}
        Err(ApiError::NotFound) => return Err(Put::Refused),
        Err(error) => {
            return Err(Put::Failed(StepError(format!(
                "{} Nothing was changed.",
                clean_text(&error.words(), 200, false)
            ))))
        }
    }
    rt.propresenter_add_songs.forget_playlists();
    let back = api.playlist(&playlist.id).await.map_err(|e| {
        Put::Unsure(format!(
            "The playlist was written, but reading it back failed: {}",
            clean_text(&e.words(), 200, false)
        ))
    })?;
    let back: Vec<Value> = back["items"].as_array().cloned().unwrap_or_default();
    if fingerprint(&back) != fingerprint(list) {
        return Err(Put::Unsure("ProPresenter did not keep the list as written: reading it back shows another order, other entries or other arrangements.".into()));
    }
    Ok(())
}

fn stopped_words(words: &str, run: &str) -> StepError {
    StepError(format!(
        "{words} Some steps may have been made before it stopped. The list from before is kept: restore_propresenter_playlist with the request id {run} puts it back from wherever the playlist is now."
    ))
}

/// Marks a kept list as one whose change stopped half way, so the restore may run from any state.
fn mark_interrupted(rt: &Runtime, run: &str) {
    let dir = keep_dir(rt);
    if let Some(mut kept) = load_kept(&dir, run) {
        kept.interrupted = true;
        let _ = save_kept(&dir, run, &kept);
    }
}

/// Makes the change of an arrange on the screen, step by step, each proven by the read-back. Returns the number of screen steps.
async fn arrange_on_screen(
    rt: &Arc<Runtime>,
    host: &Arc<dyn ProPresenterHost>,
    plan: &Plan,
    gate: &AgentGate,
    run: &str,
) -> Result<u32, StepError> {
    let api = rt.propresenter_add_songs.api_for(rt);
    let guard = ScreenGuard::begin(&**host, &*api)
        .await
        .map_err(StepError)?;
    let mut steps = Steps::new(
        &**host,
        &*api,
        guard,
        &plan.playlist.id,
        &plan.playlist.name,
    );
    let mut cur = steps.read().await.map_err(|stopped| StepError(stopped.0))?;
    if cur != entries_of(&plan.playlist.items) {
        return err(CHANGED);
    }
    let (removals, desired) = arrange_steps(plan);
    let outcome: Result<(), String> = async {
        for at in &removals {
            gate.check()?;
            cur = steps.remove_entry(&cur, *at).await.map_err(|s| s.0)?;
        }
        let mut order: Vec<usize> = (0..cur.len()).collect();
        for mv in plan_moves(&desired) {
            gate.check()?;
            let (from, to) = place_of(&order, mv);
            cur = steps.move_entry(&cur, from, to).await.map_err(|s| s.0)?;
            order = moved(&order, from, to);
        }
        Ok(())
    }
    .await;
    if let Err(words) = outcome {
        mark_interrupted(rt, run);
        return Err(stopped_words(&words, run));
    }
    rt.propresenter_add_songs.forget_playlists();
    if cur != entries_of(&plan.after()) {
        mark_interrupted(rt, run);
        return Err(stopped_words(
            &format!(
                "The playlist does not read as planned after the last step. It reads {}.",
                describe(&cur)
            ),
            run,
        ));
    }
    Ok(steps.steps)
}

pub(crate) async fn execute(
    rt: &Arc<Runtime>,
    tool: &str,
    args: &Map<String, Value>,
    approved: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    let gate = AgentGate::new(rt, run);
    gate.check().map_err(StepError)?;
    match tool {
        ARRANGE => {
            let plan = plan_arrange(rt, args).await?;
            if approved.content_digest.as_deref() != Some(&plan.digest()) {
                return err(CHANGED);
            }
            let names_now: Vec<String> = plan.names.clone();
            if !plan.changes() {
                return Ok(StepOutcome::Done(json!({
                    "message": "No change needed: the playlist already had these entries in this order. Nothing was written.",
                    "items_now": names_now,
                    "nothing_deleted": true,
                })));
            }
            quiet(rt)?;
            let (mut way, host) = choose_way(rt, &plan).await?;
            let after = plan.after();
            // The earlier list is kept BEFORE anything is changed: if it cannot be kept, nothing is changed.
            let kept = Kept {
                playlist_id: plan.playlist.id.clone(),
                playlist_name: plan.playlist.name.clone(),
                before: plan.playlist.items.clone(),
                written: fingerprint(&after),
                interrupted: false,
            };
            save_kept(&keep_dir(rt), run, &kept).map_err(StepError)?;
            gate.check().map_err(StepError)?;
            let mut screen_steps = 0;
            if way == Way::Write {
                match write_list(rt, &plan.playlist, &after).await {
                    Ok(()) => {}
                    Err(Put::Failed(error)) => return Err(error),
                    Err(Put::Unsure(words)) => {
                        mark_interrupted(rt, run);
                        return Err(stopped_words(&words, run));
                    }
                    Err(Put::Refused) => {
                        // ProPresenter answered 404 and wrote nothing: the screen is the way, when it can be used.
                        let api = rt.propresenter_add_songs.api_for(rt);
                        let why = "ProPresenter refused to write the playlist (404, it does not take a file it has not registered) and changed nothing.";
                        let removes_header = plan
                            .removed
                            .iter()
                            .any(|i| kind_of(&plan.playlist.items[*i]) == "header");
                        screen_usable(&host, &api, &plan.playlist.items, removes_header, why)
                            .await?;
                        way = Way::Screen(why.into());
                    }
                }
            }
            if let Way::Screen(_) = &way {
                screen_steps = arrange_on_screen(rt, &host, &plan, &gate, run).await?;
            }
            let removed: Vec<String> = plan
                .removed
                .iter()
                .map(|i| plan.names[*i].clone())
                .collect();
            let now_names: Vec<String> = plan.keep.iter().map(|i| plan.names[*i].clone()).collect();
            Ok(StepOutcome::Done(json!({
                "message": format!(
                    "The playlist \"{}\" now has {} entries in the new order; {} taken out. {} No song file was touched and nothing was shown.",
                    clean_text(&plan.playlist.name, 80, false),
                    now_names.len(),
                    removed.len(),
                    if matches!(way, Way::Screen(_)) {
                        format!("Done on ProPresenter's own screen in {screen_steps} step(s), each read back; every entry kept its arrangement.")
                    } else {
                        "Every entry kept its arrangement.".to_string()
                    }
                ),
                "previous_items": names_now,
                "items_now": now_names,
                "removed": removed,
                "made_by": if matches!(way, Way::Screen(_)) { "screen" } else { "playlist_write" },
                "screen_steps": screen_steps,
                "nothing_deleted": true,
                "restore": {
                    "proposal_id": run, "restore_with": RESTORE, "keeps_for_days": 30,
                    "note": "Puts the previous list back (taken-out songs are added again with Add to, in their place and with their arrangement), only while nobody has changed the playlist since.",
                },
            })))
        }
        RESTORE => {
            let plan = plan_restore(rt, args).await?;
            if approved.content_digest.as_deref() != Some(&restore_digest(&plan)) {
                return err(CHANGED);
            }
            if plan.state == State::AlreadyBack {
                return Ok(StepOutcome::Done(json!({
                    "message": "The playlist already has the earlier list. Nothing was written.",
                    "nothing_deleted": true,
                })));
            }
            quiet(rt)?;
            gate.check().map_err(StepError)?;
            let (way, host) = restore_way(rt, &plan).await?;
            let before = renumbered(plan.kept.before.clone());
            let mut screen_steps = 0;
            match way {
                Way::Write => match write_list(rt, &plan.playlist, &before).await {
                    Ok(()) => {}
                    Err(Put::Failed(error)) => return Err(error),
                    Err(Put::Unsure(words)) => {
                        mark_interrupted(rt, &plan.request);
                        return Err(stopped_words(&words, &plan.request));
                    }
                    Err(Put::Refused) => {
                        screen_steps = restore_on_screen(rt, &host, &plan, &gate, true).await?;
                    }
                },
                Way::Screen(_) => {
                    screen_steps = restore_on_screen(rt, &host, &plan, &gate, false).await?;
                }
            }
            Ok(StepOutcome::Done(json!({
                "message": format!(
                    "Put the earlier list back in the playlist \"{}\" ({} entries){}. No song file was touched.",
                    clean_text(&plan.playlist.name, 80, false),
                    before.len(),
                    if screen_steps > 0 { format!(", on ProPresenter's own screen in {screen_steps} step(s), each read back") } else { String::new() }
                ),
                "items_now": before.iter().map(|i| shown_text(&name_of(i))).collect::<Vec<_>>(),
                "screen_steps": screen_steps,
                "nothing_deleted": true,
            })))
        }
        _ => err("That is not a playlist step."),
    }
}

// ---- restore ------------------------------------------------------------------------------------------------------------------------

#[derive(PartialEq, Eq)]
enum State {
    /// The playlist still reads as that request left it, or the request stopped half way: it can be put back.
    Ready,
    AlreadyBack,
}

struct RestorePlan {
    /// The arrange request this puts back.
    request: String,
    kept: Kept,
    playlist: Now,
    state: State,
}

async fn plan_restore(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
) -> Result<RestorePlan, StepError> {
    let a: RestoreArgs = strict(args.clone())?;
    if !is_proposal_id(&a.proposal_id) {
        return err("proposal_id is the id propose_setup gave for the arrange request to undo.");
    }
    let Some(kept) = load_kept(&keep_dir(rt), &a.proposal_id) else {
        return err("StagePilot kept no earlier playlist list for that request (it was not an arrange request, it changed nothing, or it is older than the copy is kept).");
    };
    let playlist = now(rt, &kept.playlist_id).await?;
    let here = fingerprint(&playlist.items);
    let state = if here == fingerprint(&kept.before) {
        State::AlreadyBack
    } else if here == kept.written || kept.interrupted {
        State::Ready
    } else {
        return err("The playlist was changed since that request, so it is left as it is. Read it with get_propresenter_playlist_items and arrange it again if you want.");
    };
    Ok(RestorePlan {
        request: a.proposal_id,
        kept,
        playlist,
        state,
    })
}

fn restore_digest(plan: &RestorePlan) -> String {
    sha(&format!(
        "{}\n{}\n{}",
        plan.kept.playlist_id,
        fingerprint(&plan.kept.before),
        fingerprint(&plan.playlist.items)
    ))
}

/// For every entry of the earlier list (in order), the place of the entry of the playlist now that is the same entry, or `None` when
/// it has to be added back. `Err`: the playlist holds an entry the earlier list did not have.
fn match_entries(now: &[Row], target: &[Row]) -> Result<Vec<Option<usize>>, String> {
    let mut used = vec![false; now.len()];
    let mut out = Vec::with_capacity(target.len());
    for wanted in target {
        let found = now
            .iter()
            .enumerate()
            .find(|(at, e)| !used[*at] && e.same_entry(wanted))
            .map(|(at, _)| at);
        if let Some(at) = found {
            used[at] = true;
        }
        out.push(found);
    }
    match now.iter().zip(&used).find(|(_, used)| !**used) {
        Some((extra, _)) => Err(format!(
            "The playlist holds \"{}\", which the earlier list did not have.",
            clean_text(&extra.name, 80, false)
        )),
        None => Ok(out),
    }
}

async fn restore_way(
    rt: &Arc<Runtime>,
    plan: &RestorePlan,
) -> Result<(Way, Arc<dyn ProPresenterHost>), StepError> {
    let host = link(rt).await?;
    let api = rt.propresenter_add_songs.api_for(rt);
    let before = renumbered(plan.kept.before.clone());
    // Neither way may drop an entry somebody added since (possible when the arrange stopped half way).
    let target = entries_of(&before);
    let matched = match_entries(&entries_of(&plan.playlist.items), &target)
        .map_err(|w| StepError(format!("{w} Nothing was changed.")))?;
    match put_loses_nothing(&*host, &*api, &before).await {
        Ok(()) => Ok((Way::Write, host)),
        Err(why) => {
            let ids = file_ids(&*api).await.map_err(|e| {
                StepError(format!(
                    "{why} The libraries could not be read ({}). Nothing was changed.",
                    clean_text(&e.words(), 120, false)
                ))
            })?;
            let missing_header = target
                .iter()
                .zip(&matched)
                .any(|(e, m)| m.is_none() && e.is_header());
            let unknown = target
                .iter()
                .zip(&matched)
                .find(|(e, m)| m.is_none() && !e.is_header() && !ids.contains_key(&e.uuid))
                .map(|(e, _)| e.name.clone());
            if let Some(name) = unknown {
                return err(format!(
                    "{why} \"{}\" was taken out and ProPresenter lists no library file for it, so it cannot be added back on screen. Nothing was changed.",
                    clean_text(&name, 80, false)
                ));
            }
            screen_usable(&host, &api, &plan.playlist.items, missing_header, &why).await?;
            Ok((Way::Screen(why), host))
        }
    }
}

/// Puts the earlier list back on the screen: adds the taken-out songs (Add to, by title), moves every entry to its place with the
/// fewest drags and sets every arrangement that differs. Returns the number of screen steps.
async fn restore_on_screen(
    rt: &Arc<Runtime>,
    host: &Arc<dyn ProPresenterHost>,
    plan: &RestorePlan,
    gate: &AgentGate,
    after_refused_write: bool,
) -> Result<u32, StepError> {
    let _ = after_refused_write;
    let api = rt.propresenter_add_songs.api_for(rt);
    let guard = ScreenGuard::begin(&**host, &*api)
        .await
        .map_err(StepError)?;
    let mut steps = Steps::new(
        &**host,
        &*api,
        guard,
        &plan.playlist.id,
        &plan.playlist.name,
    );
    let places = api
        .playlists()
        .await
        .map_err(|e| StepError(clean_text(&e.words(), 160, false)))?;
    if let Some(at) = places.iter().position(|p| p.uuid == plan.playlist.id) {
        steps.playlist_place = Some((
            u32::try_from(at).unwrap_or(0),
            u32::try_from(places.len()).unwrap_or(1),
        ));
    }
    let libraries = u32::try_from(api.libraries().await.map(|l| l.len()).unwrap_or(0)).unwrap_or(0);
    let ids = file_ids(&*api)
        .await
        .map_err(|e| StepError(clean_text(&e.words(), 160, false)))?;
    let target = entries_of(&renumbered(plan.kept.before.clone()));
    let mut cur = steps.read().await.map_err(|stopped| StepError(stopped.0))?;
    if fingerprint(&plan.playlist.items) != fingerprint(&now(rt, &plan.playlist.id).await?.items) {
        return err(CHANGED);
    }
    let outcome: Result<(), String> = async {
        let matched = match_entries(&cur, &target)?;
        // 1. the taken-out songs, each added at the end (the arrangement their file selects)
        for (wanted, found) in target.iter().zip(&matched) {
            if found.is_some() {
                continue;
            }
            gate.check()?;
            let file = ids.get(&wanted.uuid).ok_or_else(|| {
                format!("\"{}\" has no library file to add it from.", wanted.name)
            })?;
            cur = steps
                .add_entry(&cur, &file.library, &file.stem, libraries)
                .await
                .map_err(|s| s.0)?;
        }
        // 2. every entry to its place
        let matched = {
            // The added songs are at the end now, in the order they were added: match again, which finds them as the same entries.
            match_entries(&cur, &target)?
        };
        let desired: Vec<usize> = matched
            .iter()
            .map(|m| m.expect("every entry is there now"))
            .collect();
        let mut order: Vec<usize> = (0..cur.len()).collect();
        for mv in plan_moves(&desired) {
            gate.check()?;
            let (from, to) = place_of(&order, mv);
            cur = steps.move_entry(&cur, from, to).await.map_err(|s| s.0)?;
            order = moved(&order, from, to);
        }
        // 3. the arrangements
        for (at, wanted) in target.iter().enumerate() {
            if wanted.is_header() || cur[at].arrangement == wanted.arrangement {
                continue;
            }
            gate.check()?;
            cur = steps
                .set_arrangement(&cur, at, &wanted.arrangement)
                .await
                .map_err(|s| s.0)?;
        }
        Ok(())
    }
    .await;
    if let Err(words) = outcome {
        return Err(StepError(format!(
            "{words} Some steps may have been made before it stopped; the earlier list is still kept, and the same request can be asked again from where the playlist is now."
        )));
    }
    rt.propresenter_add_songs.forget_playlists();
    if cur != target {
        return err(format!(
            "The playlist does not read as the earlier list after the last step. It reads {}.",
            describe(&cur)
        ));
    }
    Ok(steps.steps)
}

fn restore_preview(plan: &RestorePlan, way: &Way) -> Preview {
    let names: Vec<String> = plan
        .kept
        .before
        .iter()
        .map(|i| shown_text(&name_of(i)))
        .collect();
    let mut warnings = vec![NOTHING_ELSE.into()];
    if let Way::Screen(why) = way {
        warnings.push(format!(
            "{why} So the earlier list is put back on ProPresenter's own screen (taken-out songs with Add to, drags, and the arrangement list), with no key; each step is read back."
        ));
    }
    Preview {
        summary: if plan.state == State::AlreadyBack {
            format!(
                "No change needed: the playlist \"{}\" already has the earlier list.",
                clean_text(&plan.playlist.name, 80, false)
            )
        } else {
            format!(
                "Put the earlier list ({} entries) back in the ProPresenter playlist \"{}\".",
                names.len(),
                clean_text(&plan.playlist.name, 80, false)
            )
        },
        changes: if plan.state == State::AlreadyBack {
            vec![]
        } else {
            vec![format!("The list will read: {}.", listed(&names))]
        },
        warnings,
        writes_external: plan.state == State::Ready,
        content_digest: Some(restore_digest(plan)),
    }
}
