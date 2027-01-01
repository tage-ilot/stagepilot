//! An agent can edit a reviewed set of picture cues, not send presentation bytes.
//! The only publisher is VerseVision's existing swap, with the same StagePilot
//! screen checks, playlist arrangement repair and human undo as other imports.

mod edit;
#[cfg(test)]
mod tests;

use self::edit::Slides;
use crate::{
    agent_uploads::{upload_root, Kind, Staged},
    agent_versevision::{
        err, guard, plain, vv_words, with_work, JobState, Release, Work, BUSY, UNDO,
    },
    agent_versevision_into::{repair_inner, target_holders, target_on_screen},
    propresenter_add_songs::AgentGate,
    Runtime,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use stagepilot_agent::{
    engine::{Job, StepError, StepOutcome},
    proposals::{clean_text, Preview},
    registry::{ToolError, ToolSpec},
};
use std::{collections::HashSet, fs, io::Read, path::Path, sync::Arc};
use uuid::Uuid;
use versevision_pp::{
    errors::VvError,
    graphics::{
        ledger_path, ledger_record, remove_staged, stage_graphics, Anchor, Graphic, GraphicKind,
    },
    model::{read_presentation, uuid_of},
    pb::Message,
    pipeline::{publish_edited_presentation, Target},
};

pub(crate) const LIST: &str = "list_presentation_slides";
pub(crate) const EDIT: &str = "edit_presentation_pictures";
pub(crate) const CHANGED: &str = "The presentation or its staged pictures changed after review. Read it again and make a new request.";
const MAX_SLIDES: usize = 128;
const MAX_EDITS: usize = 20;
const FILE_CAP: u64 = 16 * 1024 * 1024;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Name {
    presentation: String,
    library: Option<String>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Expected {
    cue_id: Uuid,
    label: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Add {
    upload_id: String,
    label: String,
    after: Option<Uuid>,
    instead_of: Option<Uuid>,
}

impl Add {
    fn anchor(&self) -> Uuid {
        self.after.or(self.instead_of).expect("checked anchor")
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    presentation: String,
    library: Option<String>,
    expected: Vec<Expected>,
    #[serde(default)]
    remove: Vec<Uuid>,
    #[serde(default)]
    add: Vec<Add>,
}

impl Request {
    fn name(&self) -> Name {
        Name {
            presentation: self.presentation.clone(),
            library: self.library.clone(),
        }
    }

    fn removed(&self) -> HashSet<Uuid> {
        self.remove
            .iter()
            .copied()
            .chain(self.add.iter().filter_map(|a| a.instead_of))
            .collect()
    }
}

fn check_name(name: &Name) -> Result<(), StepError> {
    let leaf = |s: &str| {
        !s.trim().is_empty()
            && !matches!(s, "." | "..")
            && s.chars().count() <= 120
            && !s.contains(['/', '\\', ':'])
            && !s.chars().any(char::is_control)
    };
    if !leaf(&name.presentation) || name.library.as_deref().is_some_and(|l| !leaf(l)) {
        return err("Give the exact presentation name (and library, if needed), not a path. Each name can be up to 120 characters.");
    }
    Ok(())
}

fn parse(args: &Map<String, Value>) -> Result<Request, StepError> {
    let mut req: Request = serde_json::from_value(Value::Object(args.clone())).map_err(|_| StepError(
        "Use presentation, library?, expected [{cue_id, label}], remove [cue IDs] and add [{upload_id, label, after or instead_of}].".into()))?;
    check_name(&req.name())?;
    if req.expected.len() > MAX_SLIDES
        || req
            .expected
            .iter()
            .any(|e| e.label.chars().count() > 120 || e.cue_id.is_nil())
        || req.remove.len() + req.add.len() == 0
        || req.remove.len() + req.add.len() > MAX_EDITS
    {
        return err(
            "Send the complete slide list (up to 128 slides) and between 1 and 20 picture edits.",
        );
    }
    let mut replacements = HashSet::new();
    let mut uploads = HashSet::new();
    for add in &mut req.add {
        if add.after.is_some() == add.instead_of.is_some() || add.anchor().is_nil() {
            return err("Give exactly one cue ID as instead_of or after for each new picture.");
        }
        if add.upload_id.len() != 32
            || !add.upload_id.bytes().all(|b| b.is_ascii_hexdigit())
            || !uploads.insert(add.upload_id.clone())
        {
            return err("Each new picture needs a different upload_id from upload_media_chunk or the upload route.");
        }
        if add.instead_of.is_some_and(|id| !replacements.insert(id)) {
            return err("Each slide can be replaced only once.");
        }
        add.label = plain(&add.label, 120, "Picture label")?;
    }
    let removed = req.removed();
    if req.remove.iter().copied().collect::<HashSet<_>>().len() != req.remove.len()
        || req
            .add
            .iter()
            .any(|a| a.after.is_some_and(|id| removed.contains(&id)))
    {
        return err("List each removed cue once and place new pictures only after cues that stay.");
    }
    Ok(req)
}

pub(crate) fn prepare(args: Map<String, Value>) -> Result<Map<String, Value>, StepError> {
    Ok(json!(parse(&args)?)
        .as_object()
        .expect("request object")
        .clone())
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, StepError> {
    let error =
        || StepError("StagePilot could not read that presentation's local file safely.".into());
    if !path.symlink_metadata().map_err(|_| error())?.is_file() {
        return Err(error());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(FILE_CAP + 1).read_to_end(&mut bytes))
        .map_err(|_| error())?;
    if bytes.len() as u64 > FILE_CAP {
        return Err(error());
    }
    Ok(bytes)
}

struct Snapshot {
    target: Target,
    bytes: Vec<u8>,
    doc: Message,
}

fn snapshot(work: &Work, name: &Name) -> Result<Snapshot, StepError> {
    // Only exact leaf files in VerseVision's configured, local Libraries folder.
    // Do not use a path from the API or trust case-folding on a case-insensitive disk.
    let root = work.transport.library_folder("");
    let wanted = format!("{}.pro", name.presentation);
    let missing = || {
        StepError("No local presentation with that exact name was found. Include any trailing space and, if needed, the library.".into())
    };
    let mut matches = Vec::new();
    for folder in fs::read_dir(&root).map_err(|_| missing())?.flatten() {
        let Some(library) = folder.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.library.as_ref().is_some_and(|l| *l != library)
            || !folder.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        let path = folder.path();
        if let Ok(files) = fs::read_dir(&path) {
            if files.flatten().any(|file| {
                file.file_name() == wanted.as_str() && file.file_type().is_ok_and(|t| t.is_file())
            }) {
                matches.push((library, path.join(&wanted)));
                if matches.len() > 1 {
                    return err(
                        "More than one library has that presentation. Give its exact library name.",
                    );
                }
            }
        }
    }
    let (library, path) = matches.pop().ok_or_else(missing)?;
    let bytes = read_bytes(&path)?;
    let doc = read_presentation(&bytes)
        .map_err(|_| StepError("That presentation file could not be read.".into()))?;
    let uuid = uuid_of(&doc);
    if doc.str("name") != name.presentation || Uuid::parse_str(uuid).map_or(true, |id| id.is_nil())
    {
        return err("The library file does not have the expected presentation identity.");
    }
    let target = Target {
        library,
        uuid: uuid.into(),
        name: name.presentation.clone(),
        path: path.to_string_lossy().into_owned(),
        detail: Value::Null,
    };
    Ok(Snapshot { target, bytes, doc })
}

#[derive(Serialize)]
struct ListReply<'a> {
    available: bool,
    presentation: &'a str,
    library: &'a str,
    slides: Vec<edit::Slide>,
}

pub(crate) fn spec() -> ToolSpec {
    let mut tool = ToolSpec::read(LIST, "List presentation slides", "Read every slide of one existing local ProPresenter presentation in group order (not arrangements). Keep spaces in its exact name. Send all cue_id and label pairs in order as expected for edit_presentation_pictures. No text content or paths are returned.", |ctx, caller, args| ctx.act(caller, LIST, args));
    tool.input_schema = json!({"type":"object","additionalProperties":false,"required":["presentation"],"properties":{"presentation":{"type":"string","maxLength":120},"library":{"type":"string","maxLength":120}}});
    tool
}

pub(crate) async fn list(rt: &Arc<Runtime>, args: Map<String, Value>) -> Result<Value, ToolError> {
    let name: Name =
        serde_json::from_value(Value::Object(args)).map_err(|_| ToolError::InvalidArguments)?;
    let reject = |StepError(words)| ToolError::Rejected(words);
    check_name(&name).map_err(reject)?;
    let listed = with_work(rt, false, move |work, _| -> Result<Value, StepError> {
        let snap = snapshot(work, &name)?;
        let slides = Slides::read(&snap.doc)?;
        Ok(json!(ListReply {
            available: true,
            presentation: &snap.target.name,
            library: &snap.target.library,
            slides: slides.rows
        }))
    })
    .await
    .and_then(|result| result);
    Ok(listed.unwrap_or_else(
        |StepError(reason)| json!({"available": false, "reason": reason, "slides": []}),
    ))
}

struct Prepared {
    snap: Snapshot,
    request: Request,
    uploads: Vec<Staged>,
    preview: Preview,
}

fn plan(
    rt: &Runtime,
    work: &Work,
    request: Request,
    owner: Option<i64>,
) -> Result<Prepared, StepError> {
    let snap = snapshot(work, &request.name())?;
    let slides = Slides::read(&snap.doc)?;
    let changes = slides.review(&snap.doc, &request)?;
    if !work.transport.is_running() {
        return err("Open ProPresenter before editing an existing presentation.");
    }
    let uploads = if request.add.is_empty() {
        Vec::new()
    } else {
        let root = upload_root(rt)
            .map_err(|_| StepError("The uploads folder could not be used.".into()))?;
        request
            .add
            .iter()
            .map(|a| {
                rt.agent_uploads
                    .find(&root, owner, &a.upload_id)
                    .filter(|s| s.kind == Kind::Picture)
                    .ok_or_else(|| {
                        StepError(
                            "Each add needs a staged picture from this access, not video or notes."
                                .into(),
                        )
                    })
            })
            .collect::<Result<_, _>>()?
    };
    let target = &snap.target;
    let fingerprint = json!({"presentation": target.name, "library": target.library, "path": target.path, "file": digest(&snap.bytes),
        "uploads": uploads.iter().map(|s| (&s.id, &s.name, &s.sha256)).collect::<Vec<_>>()});
    let preview = Preview {
        summary: format!(
            "Edit picture slides in \"{}\" (\"{}\").",
            clean_text(&target.name, 80, false),
            clean_text(&target.library, 65, false)
        ),
        changes,
        warnings: vec![
            UNDO.into(),
            "Nothing is triggered. The presentation cannot be edited while it is on screen.".into(),
        ],
        writes_external: true,
        content_digest: Some(digest(fingerprint.to_string().as_bytes())),
    };
    Ok(Prepared {
        snap,
        request,
        uploads,
        preview,
    })
}

async fn check_screen(rt: &Arc<Runtime>, target: &Target) -> Result<(), StepError> {
    guard(rt, true).await?;
    if let Some(words) = target_on_screen(rt, target).await {
        return err(words);
    }
    Ok(())
}

pub(crate) async fn preview(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
) -> Result<Preview, StepError> {
    let request = parse(args)?;
    let inner = rt.clone();
    let prep = with_work(rt, false, move |work, _| plan(&inner, work, request, None)).await??;
    check_screen(rt, &prep.snap.target).await?;
    Ok(prep.preview)
}

pub(crate) async fn start(
    rt: &Arc<Runtime>,
    args: &Map<String, Value>,
    approved: &Preview,
    run: &str,
) -> Result<StepOutcome, StepError> {
    let owner = rt
        .agent
        .store()
        .ok()
        .and_then(|s| s.proposal_token(run).ok().flatten())
        .ok_or_else(|| StepError("Agent Access is unavailable.".into()))?;
    let request = parse(args)?;
    let id = Uuid::new_v4().simple().to_string();
    if !rt.versevision_agent.begin(&id) {
        return err(BUSY);
    }
    let rt = rt.clone();
    let gate = AgentGate::new(&rt, run);
    let (job, approved) = (id.clone(), approved.content_digest.clone());
    tokio::spawn(async move {
        let mut release = Release {
            rt: rt.clone(),
            id: job.clone(),
            done: false,
        };
        let inner = rt.clone();
        let result = with_work(&rt, true, move |work, handle| {
            gate.check().map_err(StepError)?;
            let prep = plan(&inner, work, request, Some(owner))?;
            if prep.preview.content_digest != approved {
                return err(CHANGED);
            }
            handle.block_on(check_screen(&inner, &prep.snap.target))?;
            let holders = handle.block_on(target_holders(&inner, &prep.snap.target, true))?;
            inner.versevision_agent.progress(
                &job,
                "Checking the pictures and replacing the reviewed presentation.",
            );
            let target = prep.snap.target.clone();
            let may_have_written = std::cell::Cell::new(false);
            let result = publish(&inner, work, prep, owner, &gate, &may_have_written, &|| {
                handle
                    .block_on(check_screen(&inner, &target))
                    .map_err(|StepError(s)| VvError::write(s))?;
                gate.check().map_err(VvError::write)
            });
            Ok::<_, StepError>((
                result,
                if may_have_written.get() {
                    holders
                } else {
                    Vec::new()
                },
            ))
        })
        .await;
        let state = match result {
            Ok(Ok((result, holders))) => {
                let (mut result, saved) = match result {
                    Ok(result) => (result, true),
                    Err(StepError(words)) => (json!({"message": words, "undo": UNDO}), false),
                };
                let (not_kept, repaired) = repair_inner(&rt, &holders, true).await;
                result["arrangements_set_again_on_screen"] = json!(repaired);
                if !not_kept.is_empty() {
                    if saved {
                        result["message"] = json!("The picture edit was saved, but some playlist arrangements could not be checked or restored.");
                    }
                    result["arrangements_not_kept"] = json!(not_kept);
                }
                if saved && result.get("arrangements_not_kept").is_none() {
                    JobState::Done(result)
                } else {
                    JobState::Failed(result)
                }
            }
            Ok(Err(StepError(words))) | Err(StepError(words)) => {
                JobState::Failed(json!({"message": words, "undo": UNDO}))
            }
        };
        rt.versevision_agent.finish(&release.id, state);
        release.done = true;
    });
    Ok(StepOutcome::Running(Job { id }))
}

fn publish(
    rt: &Runtime,
    work: &Work,
    prep: Prepared,
    owner: i64,
    gate: &AgentGate,
    may_have_written: &std::cell::Cell<bool>,
    before_write: &dyn Fn() -> Result<(), VvError>,
) -> Result<Value, StepError> {
    let Prepared {
        snap,
        request,
        uploads,
        ..
    } = prep;
    let root = if uploads.is_empty() {
        None
    } else {
        Some(
            upload_root(rt)
                .map_err(|_| StepError("The uploads folder could not be used.".into()))?,
        )
    };
    let mut staged = Vec::new();
    let sha = digest(&snap.bytes);
    let swap = (|| {
        let temp = tempfile::tempdir()
            .map_err(|_| StepError("VerseVision's temporary folder could not be used.".into()))?;
        let slides = Slides::read(&snap.doc)?;
        for (index, file) in uploads.iter().enumerate() {
            gate.check().map_err(StepError)?;
            let (read, bytes) = rt
                .agent_uploads
                .read_verified(root.as_deref().expect("upload root"), Some(owner), &file.id)
                .map_err(|_| StepError(CHANGED.into()))?;
            if read.sha256 != file.sha256 || read.kind != Kind::Picture {
                return err(CHANGED);
            }
            let picture = Graphic::read(index, &file.name, GraphicKind::Image, bytes)
                .map_err(|_| StepError("A staged picture could not be decoded.".into()))?;
            staged.extend(
                stage_graphics(&*work.transport, &[(picture, Anchor::End)], temp.path())
                    .map_err(|e| StepError(vv_words(&e)))?,
            );
        }
        let edited = slides.rewrite(&snap.bytes, &request, &staged)?;
        let mut ctx = work.ctx();
        let result = publish_edited_presentation(
            &mut ctx,
            &*work.transport,
            &snap.target,
            &edited,
            &sha,
            &|| {
                before_write()?;
                may_have_written.set(true);
                Ok(())
            },
        )
        .map_err(|e| StepError(vv_words(&e)))?;
        ledger_record(
            &ledger_path(&ctx.dirs.history_path()),
            &result.import_id,
            &staged,
        );
        Ok(
            json!({"message": "Edited the picture slides and kept a backup. No slides were triggered.", "presentation": snap.target.name,
            "library": snap.target.library, "import_id": result.import_id, "removed": request.removed().len(), "added": request.add.len(), "undo": UNDO}),
        )
    })();
    if swap.is_err()
        && (!may_have_written.get()
            || read_bytes(Path::new(&snap.target.path)).is_ok_and(|bytes| bytes == snap.bytes))
    {
        // Only take copies back out if the original is back in its place. If the
        // swap or its rollback could not finish, keep media the new file may need.
        let made: Vec<_> = staged
            .into_iter()
            .filter(|s| s.created)
            .map(|s| (s.absolute_path, s.graphic.sha256))
            .collect();
        remove_staged(&*work.transport, &made, &Default::default());
    }
    swap
}
