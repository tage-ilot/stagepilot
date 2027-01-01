//! AG-24 item 4: `into: {mode, presentation, library?}` for the three VerseVision steps (`import_verses_to_propresenter`,
//! `import_sermon_points_to_propresenter`, `import_media_to_propresenter`): the slides are appended to, or replace VerseVision's earlier
//! verse and point slides in, a presentation that already exists, through VerseVision's OWN swap (`plan_for_transport` with the target,
//! then `apply_reviewed` with `mode` `append` or `replace`, which ends in `publish_swap`: it keeps a backup, keeps the presentation's id
//! and writes the playlists that hold it). The VerseVision crate is not changed.
//!
//! Nothing is guessed: the presentation is a name with exactly one match (else the matches are listed), the preview says how many slides
//! it has, how many are added and, for replace, how many earlier verse and point slides go and how many other slides stay. The digest
//! holds the target file's sha256, so an edit between the check and the run is refused, and a presentation that is on screen now is
//! refused. After the swap the arrangement a person chose in every playlist that holds the presentation is set again on ProPresenter's
//! screen when the write of the playlists reset it.

use crate::{
    agent_versevision::{err, vv_words, Work},
    Runtime,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use stagepilot_agent::{engine::StepError, proposals::clean_text};
use stagepilot_propresenter::link::playlist_steps::repair_arrangements;
use std::sync::Arc;
use versevision_pp::{
    model::{casefold, read_presentation},
    pipeline::{target_from_api, Target},
    writer::generated_cue_uuids,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IntoArg {
    mode: String,
    presentation: String,
    library: Option<String>,
}

/// `into`, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IntoSpec {
    pub(crate) replace: bool,
    pub(crate) presentation: String,
    pub(crate) library: Option<String>,
}

impl IntoSpec {
    pub(crate) fn mode(&self) -> &'static str {
        if self.replace {
            "replace"
        } else {
            "append"
        }
    }
}

/// The text of a name as the plain one-line text a request may carry (no control characters, at most 120).
fn plain_name(text: &str, what: &str) -> Result<String, StepError> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 120 || trimmed.chars().any(char::is_control)
    {
        return err(format!(
            "{what} is the exact name of a presentation: 1 to 120 characters of plain text."
        ));
    }
    Ok(trimmed.to_string())
}

pub(crate) fn parse_into(value: Option<Value>) -> Result<Option<IntoSpec>, StepError> {
    let Some(value) = value else { return Ok(None) };
    if value.is_null() {
        return Ok(None);
    }
    let arg: IntoArg = serde_json::from_value(value).map_err(|_| {
        StepError(
            "into is {mode: \"append\" or \"replace\", presentation: a name, library?: a name}."
                .into(),
        )
    })?;
    let replace = match arg.mode.as_str() {
        "append" => false,
        "replace" => true,
        _ => return err("into.mode is \"append\" or \"replace\"."),
    };
    Ok(Some(IntoSpec {
        replace,
        presentation: plain_name(&arg.presentation, "into.presentation")?,
        library: arg
            .library
            .as_deref()
            .map(|l| plain_name(l, "into.library"))
            .transpose()?,
    }))
}

/// The arguments as they are stored and digested.
pub(crate) fn store(spec: &IntoSpec, out: &mut Map<String, Value>) {
    let mut into = Map::new();
    into.insert("mode".into(), json!(spec.mode()));
    into.insert("presentation".into(), json!(spec.presentation));
    if let Some(library) = &spec.library {
        into.insert("library".into(), json!(library));
    }
    out.insert("into".into(), Value::Object(into));
}

/// A playlist that holds the presentation, as it was read before the swap.
#[derive(Clone, Debug)]
pub(crate) struct Holder {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) items: Vec<Value>,
}

/// The target presentation, read now.
#[derive(Clone)]
pub(crate) struct Swap {
    pub(crate) spec: IntoSpec,
    pub(crate) target: Target,
    pub(crate) library: String,
    pub(crate) sha256: String,
    /// The slides the file has now.
    pub(crate) slides: usize,
    /// How many of them are verse or sermon-point slides of VerseVision's own kind (a replace takes them out).
    pub(crate) generated: usize,
}

impl std::fmt::Debug for Swap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Swap")
            .field("presentation", &self.target.name)
            .field("library", &self.library)
            .finish()
    }
}

/// Finds the ONE presentation named so (else says which ones match), and reads its file.
pub(crate) fn resolve(work: &Work, spec: &IntoSpec) -> Result<Swap, StepError> {
    let found = work
        .transport
        .find_presentation(&spec.presentation, spec.library.as_deref());
    match found.len() {
        0 => {
            return err(format!(
                "ProPresenter's libraries have no presentation named \"{}\"{}. Give its exact name (and library).",
                clean_text(&spec.presentation, 80, false),
                spec.library
                    .as_deref()
                    .map(|l| format!(" in the library \"{}\"", clean_text(l, 60, false)))
                    .unwrap_or_default()
            ))
        }
        1 => {}
        _ => {
            let shown: Vec<String> = found
                .iter()
                .take(8)
                .map(|path| {
                    let parts: Vec<&str> = path.rsplit(['/', '\\']).take(2).collect();
                    match parts.as_slice() {
                        [file, library] => format!(
                            "{}: {}",
                            clean_text(library, 60, false),
                            clean_text(file.trim_end_matches(".pro"), 80, false)
                        ),
                        _ => clean_text(path, 100, false),
                    }
                })
                .collect();
            return err(format!(
                "More than one presentation is named \"{}\": {}. Give the library too (into.library).",
                clean_text(&spec.presentation, 80, false),
                shown.join("; ")
            ));
        }
    }
    let mut ctx = work.ctx();
    let target = target_from_api(
        &mut ctx,
        &*work.transport,
        None,
        Some(&spec.presentation),
        spec.library.as_deref(),
    )
    .map_err(|e| StepError(vv_words(&e)))?;
    let bytes = std::fs::read(&target.path).map_err(|_| {
        StepError(
            "StagePilot could not read that presentation's file on this computer, so it does not change it."
                .into(),
        )
    })?;
    let message = read_presentation(&bytes).map_err(|_| {
        StepError("That presentation's file could not be read, so it is left alone.".into())
    })?;
    let generated = work
        .config
        .presentation_template
        .as_ref()
        .map_or(0, |definition| {
            generated_cue_uuids(&message, definition).len()
        });
    Ok(Swap {
        spec: spec.clone(),
        library: target.library.clone(),
        sha256: hex::encode(Sha256::digest(&bytes)),
        slides: message.len("cues"),
        generated,
        target,
    })
}

/// The preview lines of a swap: what it is, how many slides it has, what is added and what a replace takes out and leaves.
pub(crate) fn preview_lines(swap: &Swap, added: usize) -> Vec<String> {
    let name = clean_text(&swap.target.name, 80, false);
    let library = clean_text(&swap.library, 60, false);
    let mut lines = vec![format!(
        "Presentation \"{name}\" in the library \"{library}\" has {} slide(s) now.",
        swap.slides
    )];
    if swap.spec.replace {
        lines.push(format!(
            "Replace: take out {} verse and sermon-point slide(s) VerseVision made earlier, keep the other {} slide(s), add {added} new slide(s).",
            swap.generated,
            swap.slides.saturating_sub(swap.generated)
        ));
    } else {
        lines.push(format!(
            "Append: add {added} new slide(s) after the {} it has; none is taken out.",
            swap.slides
        ));
    }
    lines
}

/// The words for a presentation that is on screen now (or may be: it cannot be read), or `None`.
pub(crate) async fn on_screen(rt: &Arc<Runtime>, swap: &Swap) -> Option<String> {
    target_on_screen(rt, &swap.target).await
}

pub(crate) async fn target_on_screen(rt: &Arc<Runtime>, target: &Target) -> Option<String> {
    let api = rt.propresenter_add_songs.api_for(rt);
    match api.active_presentation_identity().await {
        // By id, or by name: ProPresenter and the file can disagree about the id while it re-reads a file.
        Ok(Some(active))
            if active.uuid.eq_ignore_ascii_case(&target.uuid) || active.name == target.name =>
        {
            Some(format!(
                "\"{}\" is on ProPresenter's screen now. It is not changed while it is showing: wait until something else is showing, then ask again.",
                clean_text(&target.name, 80, false)
            ))
        }
        Ok(_) => None,
        Err(error) => Some(format!(
            "StagePilot could not tell what is on ProPresenter's screen ({}), and it may be \"{}\". It is not changed until that can be read.",
            clean_text(&error.words(), 120, false),
            clean_text(&target.name, 80, false)
        )),
    }
}

/// Every playlist that holds the presentation, as it is now: kept before the swap so the arrangements a person chose can be set again.
pub(crate) async fn holders(rt: &Arc<Runtime>, swap: &Swap) -> Vec<Holder> {
    target_holders(rt, &swap.target, false)
        .await
        .unwrap_or_default()
}

/// A picture edit refuses if it cannot capture the playlist state needed for repair.
pub(crate) async fn target_holders(
    rt: &Arc<Runtime>,
    target: &Target,
    strict: bool,
) -> Result<Vec<Holder>, StepError> {
    let api = rt.propresenter_add_songs.api_for(rt);
    let read_error = || {
        StepError("StagePilot could not read the ProPresenter playlists before the edit.".into())
    };
    let Ok(lists) = api.playlists().await else {
        return if strict {
            Err(read_error())
        } else {
            Ok(Vec::new())
        };
    };
    let mut out = Vec::new();
    let target_name = casefold(&target.name);
    for list in lists {
        let Ok(value) = api.playlist(&list.uuid).await else {
            if strict {
                return Err(read_error());
            }
            continue;
        };
        if strict && !value["items"].is_array() {
            return Err(read_error());
        }
        let items: Vec<Value> = value["items"].as_array().cloned().unwrap_or_default();
        // The legacy swap can fall back to the entry name. Do not let it
        // repoint a same-named entry belonging to another library file.
        if strict
            && items.iter().any(|i| {
                i["type"] == "presentation"
                    && i["id"]["name"]
                        .as_str()
                        .is_some_and(|s| casefold(s) == target_name)
                    && !i["presentation_info"]["presentation_uuid"]
                        .as_str()
                        .is_some_and(|id| id.eq_ignore_ascii_case(&target.uuid))
            })
        {
            return err("A playlist has a same-named entry whose presentation ID does not match this file. Resolve the entry in ProPresenter before editing.");
        }
        let holds = items.iter().any(|i| {
            i["type"] == "presentation"
                && (i["id"]["uuid"]
                    .as_str()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&target.uuid))
                    || i["id"]["name"].as_str() == Some(target.name.as_str()))
        });
        if holds {
            out.push(Holder {
                id: list.uuid.clone(),
                name: list.name.clone(),
                items,
            });
        }
    }
    Ok(out)
}

/// After the swap: in each playlist that held the presentation, every entry whose arrangement changed is set again on the screen.
/// Returns the sentences for what could not be set again.
pub(crate) async fn repair(rt: &Arc<Runtime>, holders: &[Holder]) -> (Vec<String>, u32) {
    repair_inner(rt, holders, false).await
}

pub(crate) async fn repair_inner(
    rt: &Arc<Runtime>,
    holders: &[Holder],
    strict: bool,
) -> (Vec<String>, u32) {
    if holders.is_empty() {
        return (Vec::new(), 0);
    }
    let Some((_, host)) = rt.propresenter_link.connect().await else {
        return (
            if strict {
                vec![
                    "StagePilot could not reach Presenter Link to check the playlist arrangements."
                        .into(),
                ]
            } else {
                Vec::new()
            },
            0,
        );
    };
    let api = rt.propresenter_add_songs.api_for(rt);
    let (mut left, mut steps) = (Vec::new(), 0);
    for holder in holders {
        let (more, made) =
            repair_arrangements(&*host, &*api, &holder.id, &holder.name, &holder.items).await;
        left.extend(more);
        steps += made;
    }
    (left, steps)
}
