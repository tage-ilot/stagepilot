//! `import_media_to_propresenter`: the AI's pictures and videos (and, if it sends them, sermon notes) become ONE new presentation in
//! ProPresenter's library, through VerseVision's own engine in this process (VerseVision 1.2.0: `graphics`, `plan_for_transport`,
//! `apply_reviewed`). Never VerseVision's web page, never a path on this computer: the files come from the staging area of
//! `agent_uploads` by their upload ids, and VerseVision's intake is the only thing that opens them.
//!
//! VerseVision copies each file into ProPresenter's `Media/Assets` folder (ProPresenter's API cannot add media), never overwriting:
//! the same bytes already there are reused, a different file of the same name gets a number, a failed import takes its copies out
//! again, and a person's Undo in VerseVision's history removes them. Nothing is shown, triggered or put live.

use crate::{
    agent_setup::id_ok,
    agent_uploads::{self, size_words, upload_root, Gone, Kind},
    agent_versevision::{
        add_to_playlist, err, guard, plain, plan_playlist, playlist_of, vv_words, with_work,
        JobState, PlaylistPlan, Release, Work, BUSY, CHANGED, LINE_CHARS, NOTHING_SHOWN,
        NO_LIBRARY, NO_TEMPLATE, PREVIEW_LINES, TITLE_CHARS,
    },
    agent_versevision_into::{self as into_mod, IntoSpec, Swap},
    propresenter_add_songs::AgentGate,
    Runtime,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::Digest;
use stagepilot_agent::{
    engine::{Job, StepError, StepOutcome},
    proposals::{canonical, clean_text, sha, Preview, RunStep},
};
use std::{collections::BTreeSet, path::Path, sync::Arc};
use tokio::runtime::Handle;
use versevision_core::{
    notes::title::safe_presentation_name,
    plan::{DecisionKind, NotesImportResult, ReviewChoices, Tier},
};
use versevision_pp::{
    graphics::{
        media_assets_folder, safe_file_name, suggest_anchors, Anchor, Graphic, GraphicKind,
        GraphicsJob, ReadError,
    },
    pipeline::{plan_for_transport, source_fingerprint, Planned},
    run::{apply_reviewed, report_value, ReviewedImport},
    transport::sha256_file,
};

pub(crate) const IMPORT_MEDIA: &str = "import_media_to_propresenter";

const CAPTION_CHARS: usize = 100;
const PASSAGES_PER_LINE: usize = 6;
const MAX_PASSAGE_LINES: usize = 3;
const UNDO_MEDIA: &str = "A person can undo this import from VerseVision's history (Configuration > Presentation > VerseVision): that removes the presentation and the copies this import made in Media/Assets. StagePilot does not undo it for an AI.";
const NO_UPLOAD: &str = "You have no uploaded file with that id (it may have expired or been used). Send it again with upload_media_chunk or PUT /api/v1/agent/uploads.";
const GONE: &str =
    "An uploaded file is gone or changed since it was checked. Upload it again and ask again.";
const NO_CONVERTER: &str =
    "this computer has no video converter, so a movie that cannot just be re-wrapped is left out";

// ---- the request ----------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Start,
    End,
    After(usize),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MediaArgs {
    /// Pictures and videos. May be empty (or left out) when `notes_upload_id` is given: the notes alone become the presentation.
    #[serde(default)]
    uploads: Vec<UploadArg>,
    notes_upload_id: Option<String>,
    title: Option<String>,
    playlist_id: Option<String>,
    header: Option<String>,
    /// Said in words, not as an unknown field: the way to change a presentation that exists is `into`.
    append_to_presentation: Option<Value>,
    into: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadArg {
    upload_id: String,
    place: Option<Value>,
    caption: Option<String>,
}

#[derive(Clone, Debug)]
struct Item {
    id: String,
    place: Option<Place>,
    caption: Option<String>,
}

#[derive(Clone, Debug)]
struct Request {
    items: Vec<Item>,
    notes: Option<String>,
    title: Option<String>,
    playlist: Option<(String, Option<String>)>,
    /// AG-24 item 4: append to, or replace VerseVision's slides in, a presentation that exists.
    into: Option<IntoSpec>,
}

fn upload_id(text: &str) -> Result<String, StepError> {
    if id_ok(text) && text.len() == 32 {
        Ok(text.to_string())
    } else {
        err("An upload_id is the 32-character id that upload_media_chunk or the upload route gave you.")
    }
}

fn place_of(value: &Value) -> Result<Place, StepError> {
    match value {
        Value::String(word) if word == "start" => Ok(Place::Start),
        Value::String(word) if word == "end" => Ok(Place::End),
        Value::Object(map) if map.len() == 1 => match map.get("after").and_then(Value::as_u64) {
            Some(n) if n < 1000 => Ok(Place::After(n as usize)),
            _ => err("place {after: n} needs the number of a verse or point of the notes (0 is the first)."),
        },
        _ => err("place is \"start\", \"end\" or {after: n} (the number of a verse or point of the notes)."),
    }
}

fn parse(args: &Map<String, Value>) -> Result<Request, StepError> {
    let bad = |_| StepError("Those arguments are not accepted by this step.".into());
    let a: MediaArgs = serde_json::from_value(Value::Object(args.clone())).map_err(bad)?;
    if a.append_to_presentation.is_some() {
        return err("append_to_presentation is not used. To put these into a presentation that already exists, give into: {mode: \"append\" or \"replace\", presentation: its exact name, library?: its library}.");
    }
    if a.uploads.len() > agent_uploads::MAX_FILES {
        return err(format!(
            "Give at most {} uploaded pictures and videos.",
            agent_uploads::MAX_FILES
        ));
    }
    if a.uploads.is_empty() && a.notes_upload_id.is_none() {
        return err(format!(
            "Give between 1 and {} uploaded pictures or videos, or a notes_upload_id (the notes alone then become the presentation).",
            agent_uploads::MAX_FILES
        ));
    }
    let mut items: Vec<Item> = Vec::new();
    for entry in &a.uploads {
        let id = upload_id(&entry.upload_id)?;
        if items.iter().any(|i| i.id == id) {
            return err("The same upload is listed twice.");
        }
        items.push(Item {
            id,
            place: entry.place.as_ref().map(place_of).transpose()?,
            caption: entry
                .caption
                .as_deref()
                .map(|c| plain(c, CAPTION_CHARS, "A caption"))
                .transpose()?,
        });
    }
    let notes = a.notes_upload_id.as_deref().map(upload_id).transpose()?;
    if notes
        .as_ref()
        .is_some_and(|n| items.iter().any(|i| &i.id == n))
    {
        return err("The notes file is also listed among the pictures and videos.");
    }
    if notes.is_none() && items.iter().any(|i| i.place.is_some()) {
        return err("place only means something with notes (notes_upload_id): the pictures and videos then go among the verses and points. Without notes they are in the order you list them.");
    }
    Ok(Request {
        items,
        notes,
        title: a
            .title
            .as_deref()
            .map(|t| plain(t, TITLE_CHARS, "The title"))
            .transpose()?,
        playlist: playlist_of(a.playlist_id, a.header)?,
        into: into_mod::parse_into(a.into)?,
    })
}

/// The arguments as they are stored and digested.
pub(crate) fn prepare(args: Map<String, Value>) -> Result<Map<String, Value>, StepError> {
    let request = parse(&args)?;
    let mut out = Map::new();
    out.insert(
        "uploads".into(),
        Value::Array(
            request
                .items
                .iter()
                .map(|i| {
                    let mut row = Map::new();
                    row.insert("upload_id".into(), json!(i.id));
                    match i.place {
                        Some(Place::Start) => row.insert("place".into(), json!("start")),
                        Some(Place::End) => row.insert("place".into(), json!("end")),
                        Some(Place::After(n)) => row.insert("place".into(), json!({"after": n})),
                        None => None,
                    };
                    if let Some(c) = &i.caption {
                        row.insert("caption".into(), json!(c));
                    }
                    Value::Object(row)
                })
                .collect(),
        ),
    );
    if let Some(n) = request.notes {
        out.insert("notes_upload_id".into(), json!(n));
    }
    if let Some(t) = request.title {
        out.insert("title".into(), json!(t));
    }
    if let Some((id, header)) = request.playlist {
        out.insert("playlist_id".into(), json!(id));
        if let Some(h) = header {
            out.insert("header".into(), json!(h));
        }
    }
    if let Some(spec) = &request.into {
        into_mod::store(spec, &mut out);
    }
    Ok(out)
}

/// Every upload id the steps of a `propose_setup` request name, for the ownership check and the cleanup.
pub(crate) fn ids_in(steps: &[(String, Map<String, Value>)]) -> Vec<String> {
    let mut ids = Vec::new();
    for (tool, args) in steps {
        let uploads = match tool.as_str() {
            IMPORT_MEDIA => "uploads",
            crate::agent_presentation_pictures::EDIT => "add",
            _ => continue,
        };
        if let Some(rows) = args.get(uploads).and_then(Value::as_array) {
            ids.extend(
                rows.iter()
                    .filter_map(|r| r["upload_id"].as_str().map(String::from)),
            );
        }
        if let Some(n) = args.get("notes_upload_id").and_then(Value::as_str) {
            ids.push(n.to_string());
        }
    }
    ids
}

// ---- planning ---------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Fate {
    /// Goes in as it is, or re-wrapped as an MP4 without re-encoding (the note says which).
    Use,
    /// A movie that has to be re-encoded: slow, needs ffmpeg or avconvert (decided at preview, done when it runs).
    Reencode,
    Left(String),
}

#[derive(Clone, Debug)]
struct ItemPlan {
    item: Item,
    name: String,
    kind: Kind,
    bytes: u64,
    /// The staged file's hash.
    sha: String,
    /// What goes into Media/Assets: its hash (a re-encoded movie has none yet).
    final_name: String,
    final_sha: Option<String>,
    size: Option<(u32, u32)>,
    seconds: Option<f64>,
    converted: Option<&'static str>,
    fate: Fate,
    anchor: Anchor,
    /// Why VerseVision put it there (`None`: the AI said where, or there are no notes).
    guess: Option<String>,
    stored: Option<(String, bool)>,
}

impl ItemPlan {
    fn kept(&self) -> bool {
        !matches!(self.fate, Fate::Left(_))
    }
}

struct NotesPlan {
    slides: usize,
    passages: Vec<(usize, String)>,
    content: String,
}

struct Prep {
    name: String,
    library: String,
    pp_running: bool,
    items: Vec<ItemPlan>,
    notes: Option<NotesPlan>,
    planned: Planned,
    report: Value,
    source: String,
    ours: bool,
    exists: bool,
    /// AG-24 item 4: the presentation the slides go into, as it is now.
    swap: Option<Swap>,
}

fn anchor_word(a: Anchor) -> String {
    match a {
        Anchor::Start => "start".into(),
        Anchor::End => "end".into(),
        Anchor::After(n) => format!("after{n}"),
    }
}

fn mp4_name(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case("mov") => format!("{stem}.mp4"),
        _ => name.to_string(),
    }
}

/// What VerseVision's copy step would name each copy and whether it would make it: the same walk as its `stage_graphics`, read-only.
fn plan_copies(folder: &Path, wanted: &[(String, Option<String>)]) -> Vec<(String, bool)> {
    let mut taken: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for (name, sha) in wanted {
        let safe = safe_file_name(name);
        let (stem, ext) = match safe.rsplit_once('.') {
            Some((s, e)) => (s.to_string(), format!(".{e}")),
            None => (safe.clone(), String::new()),
        };
        let mut number = 1usize;
        let mut chosen: Option<(String, bool)> = None;
        while number <= 500 {
            let candidate = if number == 1 {
                safe.clone()
            } else {
                format!("{stem} {number}{ext}")
            };
            number += 1;
            if taken.contains(&candidate.to_lowercase()) {
                continue;
            }
            let path = folder.join(&candidate);
            if path.exists() {
                match (sha256_file(&path), sha) {
                    (Ok(have), Some(want)) if &have == want => {
                        chosen = Some((candidate, false));
                        break;
                    }
                    _ => continue,
                }
            }
            chosen = Some((candidate, true));
            break;
        }
        let (stored, created) = chosen.unwrap_or((safe, true));
        taken.insert(stored.to_lowercase());
        out.push((stored, created));
    }
    out
}

fn note_for(g: &Graphic) -> Option<&'static str> {
    g.note.as_deref().map(|n| {
        if n.starts_with("Converted from MOV") {
            "converted from MOV to MP4 without re-encoding (picture and sound untouched)"
        } else {
            "re-encoded to an MP4"
        }
    })
}

/// A stand-in with a name only, which is all VerseVision's guess of a place reads.
fn named_only(index: usize, name: &str, kind: GraphicKind) -> Graphic {
    Graphic {
        id: index,
        path: name.to_string(),
        name: name.to_string(),
        kind,
        bytes: Arc::new(Vec::new()),
        sha256: String::new(),
        width: 0,
        height: 0,
        video: None,
        note: None,
    }
}

fn read_item(
    rt: &Arc<Runtime>,
    root: &Path,
    owner: Option<i64>,
    item: &Item,
) -> Result<ItemPlan, StepError> {
    let (staged, bytes) = match rt.agent_uploads.read_verified(root, owner, &item.id) {
        Ok(found) => found,
        Err(Gone::Missing) => return err(NO_UPLOAD),
        Err(Gone::Changed) => return err(GONE),
    };
    let gk = match staged.kind {
        Kind::Picture => GraphicKind::Image,
        Kind::Video => GraphicKind::Video,
        Kind::Notes => {
            return err(format!(
                "\"{}\" is a notes file. Give it as notes_upload_id, not among the pictures and videos.",
                staged.name
            ))
        }
    };
    let mut plan = ItemPlan {
        item: item.clone(),
        name: staged.name.clone(),
        kind: staged.kind,
        bytes: staged.bytes,
        sha: staged.sha256.clone(),
        final_name: staged.name.clone(),
        final_sha: None,
        size: None,
        seconds: None,
        converted: None,
        fate: Fate::Use,
        anchor: Anchor::End,
        guess: None,
        stored: None,
    };
    match Graphic::read_quick(0, &staged.name, gk, bytes) {
        Ok(g) => {
            plan.final_name = g.name.clone();
            plan.final_sha = Some(g.sha256.clone());
            plan.size = Some((g.width, g.height));
            plan.seconds = g.video.as_ref().map(|v| v.duration);
            plan.converted = note_for(&g);
        }
        Err(ReadError::NeedsEncoding { .. }) => {
            plan.final_name = mp4_name(&staged.name);
            if versevision_pp::mov::can_encode() {
                plan.fate = Fate::Reencode;
            } else {
                plan.fate = Fate::Left(format!("{}.", NO_CONVERTER));
            }
        }
        Err(ReadError::Failed(why)) => {
            plan.fate = Fate::Left(clean_text(&why, 160, false));
        }
    }
    Ok(plan)
}

fn plan_notes(
    rt: &Arc<Runtime>,
    root: &Path,
    owner: Option<i64>,
    work: &Work,
    handle: &Handle,
    id: &str,
    into: Option<&IntoSpec>,
) -> Result<(NotesPlan, Planned, Value, String), StepError> {
    let (staged, bytes) = match rt.agent_uploads.read_verified(root, owner, id) {
        Ok(found) => found,
        Err(Gone::Missing) => return err(NO_UPLOAD),
        Err(Gone::Changed) => return err(GONE),
    };
    if staged.kind != Kind::Notes {
        return err(format!(
            "\"{}\" is not a notes file. notes_upload_id takes plain-text notes.",
            staged.name
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| StepError(GONE.into()))?;
    let mut ctx = work.ctx();
    let (planned, _) = handle
        .block_on(plan_for_transport(
            &mut ctx,
            &text,
            &work.config,
            &*work.transport,
            None,
            None,
            into.map(|i| i.presentation.as_str()),
            into.and_then(|i| i.library.as_deref()),
            false,
            Some(&work.bible),
        ))
        .map_err(|e| StepError(format!("The notes: {}", vv_words(&e))))?;
    let result = &planned.result;
    if result
        .decisions
        .iter()
        .any(|d| d.tier == Tier::Error || d.kind == DecisionKind::Error)
        || !result.failed.is_empty()
    {
        return err("The notes have a Bible reference VerseVision could not get the text for. Check the reference and the Bible settings in VerseVision's Config page.");
    }
    let report = report_value(&planned, "AI import: notes");
    if report["flagged"].as_array().is_some_and(|f| !f.is_empty()) || !result.review.is_empty() {
        return err("VerseVision wants a person to look at these notes first. Open VerseVision's page and check them there.");
    }
    if result.slide_plan.slides.is_empty() {
        return err("VerseVision found no verses or points in those notes.");
    }
    if result.slide_plan.slides.len() > 60 {
        return err("The notes would make more than 60 slides. Send shorter notes.");
    }
    let mut passages: Vec<(usize, String)> = Vec::new();
    for d in result.decisions.iter().filter(|d| {
        d.slide_count > 0 && matches!(d.kind, DecisionKind::Verse | DecisionKind::Point)
    }) {
        if let Some(last) = result
            .slide_plan
            .slides
            .get(d.first_slide + d.slide_count - 1)
        {
            if !passages
                .iter()
                .any(|(n, _)| *n == last.source_passage_index)
            {
                let label = if d.title.is_empty() {
                    &d.text
                } else {
                    &d.title
                };
                passages.push((last.source_passage_index, clean_text(label, 40, false)));
            }
        }
    }
    let content = sha(&canonical(&json!({
        "slides": result.slide_plan.slides.iter().map(|s| json!([s.body_text, s.reference_text, s.version_text])).collect::<Vec<_>>(),
        "text": source_fingerprint(&text),
    })));
    Ok((
        NotesPlan {
            slides: result.slide_plan.slides.len(),
            passages,
            content,
        },
        planned,
        report,
        text,
    ))
}

fn plan_all(
    rt: &Arc<Runtime>,
    root: &Path,
    owner: Option<i64>,
    work: &Work,
    handle: &Handle,
    request: &Request,
) -> Result<Prep, StepError> {
    if work.config.presentation_template.is_none() {
        return err(NO_TEMPLATE);
    }
    if !work.library_present() {
        return err(NO_LIBRARY);
    }
    let mut items: Vec<ItemPlan> = Vec::new();
    for item in &request.items {
        items.push(read_item(rt, root, owner, item)?);
    }
    if !items.is_empty() && !items.iter().any(ItemPlan::kept) {
        return err("None of those files can be imported (see the reasons in the preview of each). Nothing would be made.");
    }
    let (notes, planned, report, notes_text) = match &request.notes {
        Some(id) => {
            let (notes, planned, report, text) =
                plan_notes(rt, root, owner, work, handle, id, request.into.as_ref())?;
            (Some(notes), planned, report, text)
        }
        None => {
            let planned = Planned {
                result: NotesImportResult::empty(),
                looks: None,
            };
            let report = report_value(&planned, "AI import: media");
            (None, planned, report, String::new())
        }
    };
    // Where each one goes: the AI's own `place`, else VerseVision's guess from the names, else the order it was listed in.
    let kept_ids: Vec<usize> = (0..items.len()).filter(|i| items[*i].kept()).collect();
    let stand_ins: Vec<Graphic> = kept_ids
        .iter()
        .enumerate()
        .map(|(n, i)| {
            let gk = if items[*i].kind == Kind::Video {
                GraphicKind::Video
            } else {
                GraphicKind::Image
            };
            named_only(n, &items[*i].final_name, gk)
        })
        .collect();
    let suggestions = if notes.is_some() {
        suggest_anchors(&planned.result, &stand_ins)
    } else {
        Vec::new()
    };
    let valid: Vec<usize> = notes
        .as_ref()
        .map(|n| n.passages.iter().map(|(i, _)| *i).collect())
        .unwrap_or_default();
    for (n, i) in kept_ids.iter().enumerate() {
        let plan = &mut items[*i];
        match plan.item.place {
            Some(Place::Start) => plan.anchor = Anchor::Start,
            Some(Place::End) => plan.anchor = Anchor::End,
            Some(Place::After(p)) => {
                if !valid.contains(&p) {
                    return err(format!(
                        "place {{after: {p}}} is not a verse or point of the notes. The notes have numbers {}.",
                        valid.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")
                    ));
                }
                plan.anchor = Anchor::After(p);
            }
            None => {
                if let Some(s) = suggestions.iter().find(|s| s.graphic == n) {
                    plan.anchor = s.anchor;
                    plan.guess = Some(if s.matched {
                        clean_text(&s.reason, 90, false)
                    } else {
                        "nothing in its name says where, so at the end".to_string()
                    });
                }
            }
        }
    }
    // The copies VerseVision will make in ProPresenter's media folder.
    let folder = media_assets_folder(&*work.transport);
    let wanted: Vec<(String, Option<String>)> = kept_ids
        .iter()
        .map(|i| (items[*i].final_name.clone(), items[*i].final_sha.clone()))
        .collect();
    for (i, stored) in kept_ids
        .iter()
        .zip(plan_copies(Path::new(&folder), &wanted))
    {
        items[*i].stored = Some(stored);
    }
    // What the presentation is called, and whether this very import is already in the library.
    let stem = items
        .iter()
        .find(|i| i.kept())
        .map(|i| {
            i.final_name
                .rsplit_once('.')
                .map_or(i.final_name.clone(), |(s, _)| s.to_string())
        })
        .unwrap_or_default();
    let title = match &request.title {
        Some(t) => t.clone(),
        None if notes.is_some() && !items.iter().any(ItemPlan::kept) => "Sermon Notes".to_string(),
        None if notes.is_some() => "Sermon Notes with media".to_string(),
        None => format!("Media - {stem}"),
    };
    let swap = match &request.into {
        Some(spec) => Some(into_mod::resolve(work, spec)?),
        None => None,
    };
    let name = match &swap {
        Some(swap) => swap.target.name.clone(),
        None => safe_presentation_name(&title, "Media"),
    };
    let mut source = format!("{notes_text}\n\u{1f}ai-media\u{1f}\n{name}\n");
    for plan in items.iter().filter(|i| i.kept()) {
        source.push_str(&format!(
            "{}|{}|{}\n",
            plan.final_sha
                .clone()
                .unwrap_or_else(|| format!("reencode-of-{}", plan.sha)),
            anchor_word(plan.anchor),
            plan.final_name
        ));
    }
    let lib = swap
        .as_ref()
        .map_or_else(|| work.library(), |s| s.library.clone());
    let exists = !work
        .transport
        .find_presentation(&name, Some(&lib))
        .is_empty();
    let mut ours = false;
    if exists && swap.is_none() {
        let fingerprint = source_fingerprint(&source);
        ours = work.history().load().iter().any(|r| {
            r.status == "active"
                && r.mode == "new"
                && r.target_name == name
                && r.source_sha256 == fingerprint
                && r.library
                    .as_deref()
                    .is_some_and(|l| l.eq_ignore_ascii_case(&lib))
        });
        if !ours {
            return err(format!(
                "ProPresenter's library '{lib}' already has a presentation named \"{}\" that StagePilot did not make from these files. It is left alone; give a different title, or remove it in ProPresenter.",
                clean_text(&name, 100, false)
            ));
        }
    }
    Ok(Prep {
        name,
        library: lib,
        pp_running: work.transport.is_running(),
        items,
        notes,
        planned,
        report,
        source,
        ours,
        exists,
        swap,
    })
}

// ---- the preview -------------------------------------------------------------------------------------------------------

struct Prepared {
    prep: Prep,
    playlist: Option<(PlaylistPlan, Vec<Value>)>,
    preview: Preview,
}

fn where_words(plan: &ItemPlan, notes: Option<&NotesPlan>) -> String {
    let at = match plan.anchor {
        Anchor::Start => "at the start, before the first verse or point".to_string(),
        Anchor::End => "at the end".to_string(),
        Anchor::After(n) => {
            let label = notes
                .and_then(|x| x.passages.iter().find(|(i, _)| *i == n))
                .map(|(_, l)| l.as_str())
                .unwrap_or("");
            format!("after passage {n} (\"{label}\")")
        }
    };
    match (&plan.guess, notes) {
        (Some(why), _) => format!("{at}, GUESSED: {why}"),
        (None, Some(_)) => format!("{at}, as you set it"),
        (None, None) => format!("{at} (the order you listed them)"),
    }
}

fn fit(text: String) -> String {
    clean_text(&text, LINE_CHARS + 10, false)
}

async fn prepare_all(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
    owner: Option<i64>,
) -> Result<Prepared, StepError> {
    let request = parse(args)?;
    let root =
        upload_root(rt).map_err(|_| StepError("The uploads folder could not be used.".into()))?;
    let (asked, rt2) = (request.clone(), rt.clone());
    let prep = with_work(rt, false, move |work, handle| {
        plan_all(&rt2, &root, owner, work, handle, &asked)
    })
    .await??;
    guard(rt, prep.pp_running).await?;
    if let Some(swap) = &prep.swap {
        if let Some(words) = into_mod::on_screen(rt, swap).await {
            return err(words);
        }
    }
    let playlist = match &request.playlist {
        Some((id, header)) => {
            Some(plan_playlist(rt, id, header.as_deref(), std::slice::from_ref(&prep.name)).await?)
        }
        None => None,
    };
    let kept: Vec<&ItemPlan> = prep.items.iter().filter(|i| i.kept()).collect();
    let slides = prep.notes.as_ref().map_or(0, |n| n.slides) + kept.len();
    let mut changes: Vec<String> = Vec::new();
    let mut warnings = vec![UNDO_MEDIA.to_string(), NOTHING_SHOWN.to_string()];
    if let Some(n) = &prep.notes {
        changes.push(fit(format!(
            "The notes make {} slide(s). Passages you can place pictures after (number: label):",
            n.slides
        )));
        for line in n.passages.chunks(PASSAGES_PER_LINE).take(MAX_PASSAGE_LINES) {
            changes.push(fit(format!(
                "   {}",
                line.iter()
                    .map(|(i, l)| format!("{i}: {l}"))
                    .collect::<Vec<_>>()
                    .join(" | ")
            )));
        }
    }
    let writes = !prep.ours;
    if let Some(swap) = &prep.swap {
        changes.splice(
            0..0,
            into_mod::preview_lines(swap, slides).into_iter().map(fit),
        );
        warnings.push(fit(format!(
            "VerseVision keeps a backup of \"{}\" before it changes it, and the playlists that hold it keep pointing at it; the arrangement a person chose for it in a playlist is set again on ProPresenter's screen when the write of the playlists reset it.",
            swap.target.name
        )));
    }
    for (n, plan) in prep.items.iter().enumerate() {
        let what = format!("{}, {}", size_words(plan.bytes), plan.kind.word());
        let dims = plan
            .size
            .map(|(w, h)| format!(", {w}x{h}"))
            .unwrap_or_default();
        let secs = plan
            .seconds
            .map(|s| format!(", {s:.0} s"))
            .unwrap_or_default();
        let caption = plan
            .item
            .caption
            .as_ref()
            .map(|c| format!(" caption \"{c}\" (shown here only, not put on the slide)"))
            .unwrap_or_default();
        match &plan.fate {
            Fate::Left(why) => changes.push(fit(format!(
                "{}. \"{}\" ({what}): LEFT OUT: {why}",
                n + 1,
                plan.name
            ))),
            fate => {
                changes.push(fit(format!(
                    "{}. \"{}\" ({what}{dims}{secs}): slide {}{caption}",
                    n + 1,
                    plan.name,
                    where_words(plan, prep.notes.as_ref())
                )));
                let (stored, created) = plan.stored.clone().unwrap_or_default();
                let copy = if !writes {
                    format!("is already in ProPresenter's Media/Assets as \"{stored}\"")
                } else if !created {
                    format!("the same file is already in Media/Assets as \"{stored}\"; it is reused, nothing is copied")
                } else if stored != safe_file_name(&plan.final_name) {
                    format!("copied into Media/Assets as \"{stored}\" (a different file already has the name \"{}\")", safe_file_name(&plan.final_name))
                } else {
                    format!("copied into Media/Assets as \"{stored}\"")
                };
                let how = match (fate, plan.converted) {
                    (Fate::Reencode, _) => " It will be RE-ENCODED to an MP4 with this computer's video converter: that takes minutes and uses the processor.".to_string(),
                    (_, Some(words)) => format!(" It is {words}."),
                    _ => String::new(),
                };
                changes.push(fit(format!("   {copy}.{how}")));
            }
        }
    }
    if changes.len() > PREVIEW_LINES {
        return err(
            "That is too much to be shown in full for checking. Send fewer files or shorter notes.",
        );
    }
    if prep.items.iter().any(|i| matches!(i.fate, Fate::Reencode)) {
        warnings.push("Converting a movie can take minutes and uses a lot of the processor; it only starts when the timer is idle and the screen is clear.".into());
    }
    if prep
        .items
        .iter()
        .any(|i| i.kept() && i.stored.as_ref().is_some_and(|s| s.1))
    {
        warnings.push("Files are copied into ProPresenter's Media/Assets folder; nothing there is overwritten.".into());
    }
    warnings
        .push("The uploaded files are deleted from StagePilot once this request has ended.".into());
    if !prep.pp_running {
        warnings.push(
            "ProPresenter is not open, so it lists the new presentation the next time it opens."
                .into(),
        );
    }
    let mut playlist_adds = 0;
    if let Some((plan, _)) = &playlist {
        playlist_adds = plan.to_add.len();
        changes.push(if plan.to_add.is_empty() {
            format!("No change needed: playlist '{}' already has it.", plan.name)
        } else {
            fit(format!(
                "Add \"{}\" to playlist '{}' {}.",
                prep.name, plan.name, plan.place
            ))
        });
        warnings.push("A copy of the playlist is kept before it is changed.".into());
    }
    let nothing = !writes && playlist_adds == 0;
    let into_playlist = match &playlist {
        Some((p, _)) => format!(" and add it to playlist '{}'", p.name),
        None => String::new(),
    };
    let summary = if let Some(swap) = &prep.swap {
        format!(
            "{} {slides} slide(s) from {} {} the presentation \"{}\" in ProPresenter's library '{}'{into_playlist}.",
            if swap.spec.replace { "Replace the verse and point slides with" } else { "Add" },
            if kept.is_empty() { "the notes alone".to_string() } else { format!("{} file(s)", kept.len()) },
            if swap.spec.replace { "in" } else { "to" },
            prep.name,
            prep.library
        )
    } else if nothing {
        format!(
            "No change needed: \"{}\" is already in ProPresenter's library '{}'.",
            prep.name, prep.library
        )
    } else if !writes {
        format!(
            "\"{}\" is already in ProPresenter's library '{}'; add it to playlist '{}'.",
            prep.name,
            prep.library,
            playlist.as_ref().map_or("", |(p, _)| p.name.as_str())
        )
    } else {
        format!(
            "Make ONE new presentation \"{}\" in ProPresenter's library '{}' with {slides} slide(s) from {}{into_playlist}.",
            prep.name,
            prep.library,
            if kept.is_empty() {
                "the notes alone".to_string()
            } else {
                format!("{} file(s)", kept.len())
            }
        )
    };
    let digest = digest_of(&prep, playlist.as_ref().map(|(p, _)| p));
    Ok(Prepared {
        preview: Preview {
            summary,
            changes,
            warnings,
            writes_external: !nothing,
            content_digest: Some(digest),
        },
        prep,
        playlist,
    })
}

fn digest_of(prep: &Prep, playlist: Option<&PlaylistPlan>) -> String {
    let items: Vec<Value> = prep
        .items
        .iter()
        .map(|i| {
            json!({
                "sha": i.sha, "name": i.name, "kind": i.kind.word(),
                "fate": format!("{:?}", i.fate), "anchor": anchor_word(i.anchor),
                "stored": i.stored, "final": i.final_name,
            })
        })
        .collect();
    sha(&canonical(&json!({
        "v": 1, "library": prep.library, "name": prep.name, "items": items,
        "notes": prep.notes.as_ref().map(|n| n.content.clone()),
        "source": source_fingerprint(&prep.source), "exists": prep.exists, "ours": prep.ours,
        "swap": prep.swap.as_ref().map(|s| json!({"mode": s.spec.mode(), "uuid": s.target.uuid, "sha256": s.sha256, "slides": s.slides, "generated": s.generated})),
        "playlist": playlist.map(|p| json!({"id": p.id, "name": p.name, "header": p.header, "at": p.at, "hash": p.hash, "add": p.to_add})),
    })))
}

pub(crate) async fn preview(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
) -> Result<Preview, StepError> {
    Ok(prepare_all(rt, args, None).await?.preview)
}

// ---- the step ------------------------------------------------------------------------------------------------------------

pub(crate) async fn start(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
    approved: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    // The files must be those of the access whose request this is.
    let token = rt
        .agent
        .store()
        .ok()
        .and_then(|store| store.proposal_token(run).ok().flatten())
        .ok_or_else(|| StepError("Agent Access is unavailable.".into()))?;
    let prepared = prepare_all(rt, args, Some(token)).await?;
    if approved.content_digest != prepared.preview.content_digest {
        return err(CHANGED);
    }
    if !prepared.preview.writes_external {
        return Ok(StepOutcome::Done(json!({
            "message": "No change needed: it is already in ProPresenter's library.",
            "presentation": prepared.prep.name,
            "file": format!("{}/{}.pro", prepared.prep.library, prepared.prep.name),
            "undo": UNDO_MEDIA,
        })));
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    if !rt.versevision_agent.begin(&id) {
        return err(BUSY);
    }
    let (task_rt, task_id) = (rt.clone(), id.clone());
    let gate = AgentGate::new(rt, run);
    tokio::spawn(async move {
        let mut release = Release {
            rt: task_rt.clone(),
            id: task_id.clone(),
            done: false,
        };
        let state = work(&task_rt, &task_id, prepared, gate, token).await;
        task_rt.versevision_agent.finish(&task_id, state);
        release.done = true;
    });
    Ok(StepOutcome::Running(Job { id }))
}

/// Does what the preview said: reads the files, converts what has to be, copies and writes with VerseVision's own apply, then the playlist.
async fn work(
    rt: &Arc<Runtime>,
    id: &str,
    prepared: Prepared,
    gate: AgentGate,
    token: i64,
) -> JobState {
    let Prepared {
        prep,
        playlist,
        preview: _,
    } = prepared;
    let stopped = |why: String| {
        JobState::Failed(json!({
            "message": format!("{why} Nothing was written."),
            "undo": UNDO_MEDIA,
        }))
    };
    if let Err(why) = gate.check() {
        return stopped(why);
    }
    let Ok(root) = upload_root(rt) else {
        return stopped("The uploads folder could not be used.".into());
    };
    let library = prep.library.clone();
    let name = prep.name.clone();
    // AG-24 item 4: the playlists that hold the presentation now, so the arrangements a person chose can be set again after the swap.
    let holders = match &prep.swap {
        Some(swap) => {
            if let Some(words) = into_mod::on_screen(rt, swap).await {
                return stopped(words);
            }
            into_mod::holders(rt, swap).await
        }
        None => Vec::new(),
    };
    let swapped = prep.swap.as_ref().map(|s| s.spec.mode());
    let progress_rt = rt.clone();
    let job = id.to_string();
    let rt2 = rt.clone();
    let gate_in = gate.clone();
    let written = with_work(rt, true, move |work, _| -> Result<Value, (String, bool)> {
        let kept: Vec<&ItemPlan> = prep.items.iter().filter(|i| i.kept()).collect();
        let mut graphics: Vec<(Graphic, Anchor)> = Vec::new();
        for (n, plan) in kept.iter().enumerate() {
            progress_rt.versevision_agent.pause("file", n);
            gate_in.check().map_err(|why| (why, false))?;
            progress_rt.versevision_agent.progress(
                &job,
                &if matches!(plan.fate, Fate::Reencode) {
                    format!(
                        "Converting file {} of {} (this can take minutes).",
                        n + 1,
                        kept.len()
                    )
                } else {
                    format!("Reading file {} of {}.", n + 1, kept.len())
                },
            );
            let (staged, bytes) = rt2
                .agent_uploads
                .read_verified(&root, Some(token), &plan.item.id)
                .map_err(|_| (GONE.to_string(), false))?;
            if staged.sha256 != plan.sha {
                return Err((GONE.to_string(), false));
            }
            let gk = if plan.kind == Kind::Video {
                GraphicKind::Video
            } else {
                GraphicKind::Image
            };
            let graphic = Graphic::read(n, &plan.name, gk, bytes).map_err(|why| {
                (
                    format!("{} Nothing was written.", clean_text(&why, 200, false)),
                    false,
                )
            })?;
            if let Some(expected) = &plan.final_sha {
                if &graphic.sha256 != expected {
                    return Err((GONE.to_string(), false));
                }
            }
            graphics.push((graphic, plan.anchor));
        }
        progress_rt.versevision_agent.pause("copy", 0);
        gate_in.check().map_err(|why| (why, false))?;
        progress_rt
            .versevision_agent
            .progress(&job, "Copying the files and writing the presentation.");
        let mut ctx = work.ctx();
        let (watching, label) = (progress_rt.clone(), job.clone());
        ctx.progress_sink = Some(Box::new(move |message| {
            watching.versevision_agent.progress(&label, message);
        }));
        let graphics_job = GraphicsJob { items: graphics };
        if let Some(swap) = &prep.swap {
            let still = std::fs::read(&swap.target.path)
                .map(|bytes| hex::encode(sha2::Sha256::digest(bytes)) == swap.sha256)
                .unwrap_or(false);
            if !still {
                return Err((
                    "The presentation was changed after the check, so it was left as it is. Check it and ask again."
                        .to_string(),
                    false,
                ));
            }
        }
        let review = ReviewedImport {
            text: &prep.source,
            source_name: if graphics_job.items.is_empty() {
                "AI import: notes"
            } else {
                "AI import: pictures and videos"
            },
            mode: prep.swap.as_ref().map_or("new", |s| s.spec.mode()),
            title: &prep.name,
            library: Some(&prep.library),
            plan: &prep.planned,
            target: prep.swap.as_ref().map(|s| &s.target),
            report: &prep.report,
            run_id: None,
            graphics: (!graphics_job.items.is_empty()).then_some(&graphics_job),
            playlist: None,
        };
        let outcome = apply_reviewed(
            &mut ctx,
            &review,
            false,
            &ReviewChoices::default(),
            &work.config,
            &*work.transport,
        );
        match (outcome.applied, outcome.error) {
            (Some(done), None) => {
                let copies: Vec<Value> = kept
                    .iter()
                    .filter_map(|p| p.stored.as_ref())
                    .map(|(stored, created)| {
                        json!({
                            "file": format!("Media/Assets/{stored}"),
                            "status": if *created { "copied" } else { "already there, reused" },
                        })
                    })
                    .collect();
                let left_out: Vec<Value> = prep
                    .items
                    .iter()
                    .filter_map(|p| match &p.fate {
                        Fate::Left(why) => Some(json!({"name": p.name, "reason": why})),
                        _ => None,
                    })
                    .collect();
                Ok(json!({
                    "presentation": done.presentation_name,
                    "file": format!("{}/{}.pro", prep.library, done.presentation_name),
                    "slides": done.slide_count,
                    "history_entry": done.import_id,
                    "mode": prep.swap.as_ref().map_or("new", |s| s.spec.mode()),
                    "backup": done.backup_path.as_deref().and_then(|p| std::path::Path::new(p).file_name()).map(|n| n.to_string_lossy().to_string()),
                    "removed_slides": done.removed_slides,
                    "verified": done.verified,
                    "copies": copies,
                    "left_out": left_out,
                    "undo": UNDO_MEDIA,
                }))
            }
            (_, error) => Err((
                error.map_or_else(
                    || "VerseVision did not finish this import.".to_string(),
                    |e| vv_words(&e),
                ),
                true,
            )),
        }
    })
    .await;
    let mut result = match written {
        Ok(Ok(value)) => value,
        Ok(Err((why, touched))) => {
            return JobState::Failed(json!({
                "message": if touched {
                    format!("The import failed: {why} VerseVision takes out the copies a failed import made. Check VerseVision's history before trying again.")
                } else {
                    why
                },
                "undo": UNDO_MEDIA,
            }))
        }
        Err(StepError(why)) => {
            return JobState::Failed(json!({"message": why, "undo": UNDO_MEDIA}))
        }
    };
    let mut ok = true;
    if !holders.is_empty() {
        let (left, steps) = into_mod::repair(rt, &holders).await;
        result["arrangements_set_again_on_screen"] = json!(steps);
        if !left.is_empty() {
            ok = false;
            result["arrangements_not_kept"] = json!(left);
        }
    }
    if let Err(why) = gate.check() {
        result["message"] = json!(format!("{why} The presentation and its copies stay in the library and Media/Assets (a person can undo them in VerseVision's history); the playlist was not changed."));
        return JobState::Failed(result);
    }
    if let Some((plan, _)) = &playlist {
        rt.versevision_agent.progress(id, "Adding to the playlist.");
        let outcome = add_to_playlist(rt, plan, &library, std::slice::from_ref(&name)).await;
        ok = outcome["ok"] == true;
        result["playlist"] = outcome;
    }
    result["message"] = json!(if ok && swapped.is_some() {
        "Put the slides into the presentation that exists, with VerseVision's swap: a backup was kept and a person can undo it in VerseVision's history. Nothing was shown on a screen."
    } else if ok {
        "Put one new presentation into ProPresenter's library. Nothing was shown on a screen."
    } else {
        "Put one new presentation into ProPresenter's library, but the playlist was not changed as asked. See playlist."
    });
    if ok {
        JobState::Done(result)
    } else {
        JobState::Failed(result)
    }
}

/// The request ended: the files its steps used are deleted from the staging area.
pub(crate) async fn ended(rt: &Arc<Runtime>, steps: &[RunStep]) {
    let pairs: Vec<(String, Map<String, Value>)> = steps
        .iter()
        .map(|s| (s.tool.clone(), s.args.clone()))
        .collect();
    let ids = ids_in(&pairs);
    if ids.is_empty() {
        return;
    }
    let Ok(root) = upload_root(rt) else { return };
    let rt = rt.clone();
    let _ = tokio::task::spawn_blocking(move || rt.agent_uploads.delete_ids(&root, &ids)).await;
}

/// Before a request is made: every upload it names is one this access sent.
pub(crate) async fn owns_all(rt: &Arc<Runtime>, token: i64, ids: Vec<String>) -> bool {
    if ids.is_empty() {
        return true;
    }
    let Ok(root) = upload_root(rt) else {
        return false;
    };
    let rt = rt.clone();
    tokio::task::spawn_blocking(move || {
        ids.iter()
            .all(|id| id_ok(id) && rt.agent_uploads.find(&root, Some(token), id).is_some())
    })
    .await
    .unwrap_or(false)
}

pub(crate) const NOT_YOURS: &str = NO_UPLOAD;
