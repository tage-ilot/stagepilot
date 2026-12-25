//! `arrange_propresenter_playlist` and `restore_propresenter_playlist`: reorder and remove the ENTRIES of one ProPresenter playlist,
//! and nothing else.
//!
//! * Only the playlist's list of entries is written (`PUT /v1/playlist/{id}`, the whole list, every kept entry exactly as it was
//!   read). No library file is created, edited, renamed or deleted; no entry is created; nothing is triggered, cleared or shown.
//! * The step names what the playlist holds now (`expected`, the entry names in order, exactly what `get_propresenter_playlist_items`
//!   shows). A playlist that reads differently when the step is checked, or when it runs, is refused: nothing is guessed.
//! * Before the write the previous list is kept (30 days, beside the playlist backups) and the outcome names it; the matching
//!   `restore_propresenter_playlist {proposal_id}` puts it back, only while the playlist still is what the arrange wrote.
//! * ProPresenter answers 404 to a PUT whose list holds a file it has not opened. The add-songs screen fallback only ADDS a song; it
//!   cannot reorder or remove, so it is not used here: the step is refused, naming the entries, and says what a person must do
//!   (open that library in ProPresenter). Nothing has been changed when that happens.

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

/// What makes an entry the same entry: its kind, its name and, for a song, the file's id. Durations and colours are not part of it.
fn identity(item: &Value) -> String {
    let id = if kind_of(item) == "presentation" {
        presentation_id(item).to_ascii_uppercase()
    } else {
        String::new()
    };
    format!("{}\u{1f}{}\u{1f}{id}", kind_of(item), name_of(item))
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

/// The same guard the add-songs request has: nothing is written while a song plays or something is on a screen.
async fn quiet(rt: &Arc<Runtime>) -> Result<(), StepError> {
    if song_is_playing(rt) {
        return err(PLAYING_WORDS);
    }
    match rt.propresenter_add_songs.api_for(rt).layers().await {
        Ok(layers) if !layers.on_screen().is_empty() => err(format!(
            "ProPresenter is showing {}. Wait until the screen is clear.",
            layers.on_screen().join(", ")
        )),
        Err(_) => err("StagePilot could not tell whether the ProPresenter screen is clear."),
        _ => Ok(()),
    }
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

/// The kept entries ProPresenter has listed but not opened: it answers 404 (and writes nothing) to a playlist that holds one.
async fn unopened(api: &Arc<dyn ProPresenterApi>, items: &[Value]) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(4);
    let mut out: Vec<String> = Vec::new();
    for item in items.iter().filter(|i| kind_of(i) == "presentation") {
        let id = presentation_id(item);
        if plain_id(&id).is_err() {
            continue;
        }
        let asked = tokio::time::timeout_at(deadline, api.presentation_opened(&id)).await;
        if matches!(asked, Ok(Ok(false))) {
            let name = clean_text(&name_of(item), 80, false);
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

fn unopened_words(names: &[String], playlist: &str) -> String {
    format!(
        "ProPresenter will not take a new order for the playlist \"{}\": it answers 404 to a playlist that holds a file it has not opened, here {}. Nothing was changed. A person must open that library once in ProPresenter (select the library in its Library panel so the file loads), then this can be asked again. StagePilot does not use ProPresenter's screen for this step: that can only add a song, not reorder or remove.",
        clean_text(playlist, 80, false),
        names
            .iter()
            .map(|n| format!("\"{n}\""))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

// ---- the kept previous list --------------------------------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct Kept {
    playlist_id: String,
    playlist_name: String,
    /// The playlist exactly as it was read, every entry.
    before: Vec<Value>,
    /// What the playlist reads like once this request's write is in (kind, name and file of each entry).
    written: String,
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

// ---- the preview ---------------------------------------------------------------------------------------------------------------

fn arrange_preview(plan: &Plan) -> Preview {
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
                "{}. {}{}",
                at + 1,
                clean_text(&plan.names[*i], 80, false),
                if at == *i { "" } else { " (moves)" }
            )
        })
        .collect();
    changes.extend(order.iter().take(room).cloned());
    if order.len() > room {
        changes.push(format!("...and {} more entries.", order.len() - room));
    }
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
            "The list as it is now is kept for 30 days, and restore_propresenter_playlist with this request's id puts it back (only while nobody has changed the playlist since).".into(),
        ],
        writes_external: plan.changes(),
        content_digest: Some(plan.digest()),
    }
}

async fn refuse_if_unopened(rt: &Arc<Runtime>, plan: &Plan) -> Result<(), StepError> {
    let api = rt.propresenter_add_songs.api_for(rt);
    let kept: Vec<Value> = plan
        .keep
        .iter()
        .map(|i| plan.playlist.items[*i].clone())
        .collect();
    let names = unopened(&api, &kept).await;
    if names.is_empty() {
        Ok(())
    } else {
        err(unopened_words(&names, &plan.playlist.name))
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
            quiet(rt).await?;
            refuse_if_unopened(rt, &plan).await?;
            Ok(arrange_preview(&plan))
        }
        RESTORE => {
            let plan = plan_restore(rt, args).await?;
            Ok(restore_preview(&plan))
        }
        _ => err("That is not a playlist step."),
    }
}

// ---- the write ---------------------------------------------------------------------------------------------------------------------

/// Writes `list` as the playlist and reads it back. `Err` says why nothing was written, or what the read-back shows.
async fn write_list(rt: &Arc<Runtime>, playlist: &Now, list: &[Value]) -> Result<(), StepError> {
    let api = rt.propresenter_add_songs.api_for(rt);
    match api.put_playlist(&playlist.id, list).await {
        Ok(()) => {}
        Err(ApiError::NotFound) => {
            // The whole write was refused: which entries has ProPresenter not opened?
            let names = unopened(&api, list).await;
            return err(if names.is_empty() {
                format!(
                    "ProPresenter refused the new order for the playlist \"{}\" (404) and did not say why. Nothing was changed. Open the libraries that hold its songs in ProPresenter once, then ask again.",
                    clean_text(&playlist.name, 80, false)
                )
            } else {
                unopened_words(&names, &playlist.name)
            });
        }
        Err(error) => {
            return err(format!(
                "{} Nothing was changed.",
                clean_text(&error.words(), 200, false)
            ))
        }
    }
    rt.propresenter_add_songs.forget_playlists();
    let back = api.playlist(&playlist.id).await.map_err(|e| {
        StepError(format!(
            "The playlist was written, but reading it back failed: {}",
            clean_text(&e.words(), 200, false)
        ))
    })?;
    let back: Vec<Value> = back["items"].as_array().cloned().unwrap_or_default();
    if fingerprint(&back) != fingerprint(list) {
        return err("ProPresenter did not keep the list as written: reading it back shows another order or other entries. Read the playlist with get_propresenter_playlist_items; restore_propresenter_playlist can put the earlier list back.");
    }
    Ok(())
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
            quiet(rt).await?;
            refuse_if_unopened(rt, &plan).await?;
            let after = plan.after();
            // The earlier list is kept BEFORE anything is written: if it cannot be kept, nothing is changed.
            let kept = Kept {
                playlist_id: plan.playlist.id.clone(),
                playlist_name: plan.playlist.name.clone(),
                before: plan.playlist.items.clone(),
                written: fingerprint(&after),
            };
            save_kept(&keep_dir(rt), run, &kept).map_err(StepError)?;
            gate.check().map_err(StepError)?;
            write_list(rt, &plan.playlist, &after).await?;
            let removed: Vec<String> = plan
                .removed
                .iter()
                .map(|i| plan.names[*i].clone())
                .collect();
            let now_names: Vec<String> = plan.keep.iter().map(|i| plan.names[*i].clone()).collect();
            Ok(StepOutcome::Done(json!({
                "message": format!(
                    "The playlist \"{}\" now has {} entries in the new order; {} taken out. No song file was touched and nothing was shown.",
                    clean_text(&plan.playlist.name, 80, false),
                    now_names.len(),
                    removed.len()
                ),
                "previous_items": names_now,
                "items_now": now_names,
                "removed": removed,
                "nothing_deleted": true,
                "restore": {
                    "proposal_id": run, "restore_with": RESTORE, "keeps_for_days": 30,
                    "note": "Puts the previous list back, only while nobody has changed the playlist since.",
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
            quiet(rt).await?;
            gate.check().map_err(StepError)?;
            let before = renumbered(plan.kept.before.clone());
            write_list(rt, &plan.playlist, &before).await?;
            Ok(StepOutcome::Done(json!({
                "message": format!(
                    "Put the earlier list back in the playlist \"{}\" ({} entries). No song file was touched.",
                    clean_text(&plan.playlist.name, 80, false),
                    before.len()
                ),
                "items_now": before.iter().map(|i| shown_text(&name_of(i))).collect::<Vec<_>>(),
                "nothing_deleted": true,
            })))
        }
        _ => err("That is not a playlist step."),
    }
}

// ---- restore ------------------------------------------------------------------------------------------------------------------------

#[derive(PartialEq, Eq)]
enum State {
    /// The playlist still reads as that request left it: it can be put back.
    Ready,
    AlreadyBack,
}

struct RestorePlan {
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
    let state = if here == kept.written {
        State::Ready
    } else if here == fingerprint(&kept.before) {
        State::AlreadyBack
    } else {
        return err("The playlist was changed since that request, so it is left as it is. Read it with get_propresenter_playlist_items and arrange it again if you want.");
    };
    Ok(RestorePlan {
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

fn restore_preview(plan: &RestorePlan) -> Preview {
    let names: Vec<String> = plan
        .kept
        .before
        .iter()
        .map(|i| shown_text(&name_of(i)))
        .collect();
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
        warnings: vec![NOTHING_ELSE.into()],
        writes_external: plan.state == State::Ready,
        content_digest: Some(restore_digest(plan)),
    }
}
