//! Use group order, not the protobuf's cue storage order. Decode for inspection;
//! splice only edited records so non-target cues and unrelated groups stay byte-for-byte intact.

use super::{Add, Expected, Request, MAX_SLIDES};
use crate::agent_versevision::err;
use serde::Serialize;
use stagepilot_agent::{engine::StepError, proposals::clean_text};
use stagepilot_propresenter::pro_file::{map_delimited, ProError};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;
use versevision_pp::{
    graphics::{file_url, StagedGraphic},
    model::{base_slide, base_slide_mut, cue_name, has_text, set_uuid, uuid_of},
    pb::Message,
};

// ProPresenter 19 presentation.proto / UUID: repeated arrangements/groups/cues,
// group cue_identifiers, arrangement group_identifiers, UUID.string.
const ARRANGEMENT: u32 = 11;
const GROUP: u32 = 12;
const CUE: u32 = 13;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Picture,
    Text,
    Other,
}

#[derive(Serialize)]
pub(super) struct Slide {
    position: usize,
    #[serde(flatten)]
    pub(super) identity: Expected,
    kind: Kind,
    media_file_name: Option<String>,
    auto_advance_seconds: Option<f64>,
}

fn frame(cue: &Message) -> Option<&Message> {
    let mut slides = cue.msgs("actions").into_iter().filter(|a| a.has("slide"));
    let frame = base_slide(slides.next()?)?;
    slides.next().is_none().then_some(frame)
}

fn media(cue: &Message) -> Option<(&Message, &Message)> {
    let mut media = cue
        .msgs("actions")
        .into_iter()
        .filter_map(|a| a.msg("media"));
    let action = media.next()?;
    let element = action.msg("element")?;
    media.next().is_none().then_some((action, element))
}

fn media_name(element: &Message) -> Option<String> {
    // Only the basename of a local path. Never emit an absolute URL, host or directory.
    let url = element
        .msg("url")
        .and_then(|u| u.msg("local"))
        .or_else(|| {
            ["image", "video", "audio"].into_iter().find_map(|field| {
                element
                    .msg(field)?
                    .msg("file")?
                    .msg("local_url")?
                    .msg("local")
            })
        })?;
    let name = url.str("path").rsplit(['/', '\\']).next()?;
    (!name.is_empty()).then(|| clean_text(name, 160, false))
}

fn key(id: &str) -> Result<Uuid, StepError> {
    Uuid::parse_str(id)
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or_else(unreadable)
}

fn unreadable() -> StepError {
    StepError("That presentation's slide groups or cue IDs could not be read safely.".into())
}

pub(super) struct Slides<'a> {
    cues: HashMap<Uuid, &'a Message>,
    groups: Vec<&'a Message>,
    pub(super) rows: Vec<Slide>,
}

impl<'a> Slides<'a> {
    pub(super) fn read(doc: &'a Message) -> Result<Self, StepError> {
        if doc.len("cues") > MAX_SLIDES || doc.len("cue_groups") > MAX_SLIDES {
            return err(
                "That presentation has too many slides or groups to review in one request.",
            );
        }
        let cues: HashMap<_, _> = doc
            .msgs("cues")
            .into_iter()
            .map(|c| Ok((key(uuid_of(c))?, c)))
            .collect::<Result<_, StepError>>()?;
        if cues.len() != doc.len("cues") {
            return Err(unreadable());
        }
        let groups = doc.msgs("cue_groups");
        let (mut rows, mut used, mut group_ids) = (Vec::new(), HashSet::new(), HashSet::new());
        for group in &groups {
            let data = group.msg("group").ok_or_else(unreadable)?;
            if !group_ids.insert(key(uuid_of(data))?) {
                return Err(unreadable());
            }
            for entry in group.msgs("cue_identifiers") {
                let id = key(entry.str("string"))?;
                let cue = *cues
                    .get(&id)
                    .filter(|_| used.insert(id))
                    .ok_or_else(unreadable)?;
                let text = cue
                    .msgs("actions")
                    .into_iter()
                    .filter_map(base_slide)
                    .any(|s| s.msgs("elements").into_iter().any(has_text));
                let media = media(cue);
                // VerseVision can carry an empty audio marker even for still images.
                let picture = media.is_some_and(|(action, element)| {
                    element.has("image")
                        && !action.has("video")
                        && !action.has("live_video")
                        && action.msg("audio").is_none_or(Message::is_empty)
                });
                let kind = if text {
                    Kind::Text
                } else if picture && frame(cue).is_some() {
                    Kind::Picture
                } else {
                    Kind::Other
                };
                let position = rows.len() + 1;
                let label = [
                    cue_name(cue),
                    cue.msgs("actions")
                        .into_iter()
                        .find(|a| a.has("slide"))
                        .and_then(|a| a.msg("label"))
                        .map_or("", |m| m.str("text")),
                    data.str("name"),
                ]
                .into_iter()
                .map(|s| clean_text(s, 120, false))
                .find(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Slide {position}"));
                let seconds = cue.float("completion_time");
                rows.push(Slide {
                    position,
                    identity: Expected { cue_id: id, label },
                    kind,
                    media_file_name: media.and_then(|(_, element)| media_name(element)),
                    // AFTER_TIME with a completion target (next/first/explicit cue).
                    auto_advance_seconds: (cue.i32("completion_action_type") == 3
                        && cue.i32("completion_target_type") != 0
                        && seconds.is_finite()
                        && seconds >= 0.0)
                        .then_some(seconds),
                });
            }
        }
        if rows.len() != cues.len() {
            return Err(unreadable());
        }
        Ok(Self { cues, groups, rows })
    }

    pub(super) fn review(&self, doc: &Message, req: &Request) -> Result<Vec<String>, StepError> {
        if !self.rows.iter().map(|r| &r.identity).eq(&req.expected) {
            return err("The slide list changed or does not match expected. Read the presentation again and make a new request.");
        }
        let check = |id: Uuid| -> Result<&str, StepError> {
            let row = self
                .rows
                .iter()
                .find(|r| r.identity.cue_id == id)
                .ok_or_else(|| {
                    StepError("A cue ID does not belong to this presentation.".into())
                })?;
            if row.kind != Kind::Picture {
                return err(format!(
                    "\"{}\" is not a text-free picture slide and cannot be edited here.",
                    row.identity.label
                ));
            }
            Ok(&row.identity.label)
        };
        let removed = req.removed();
        let mut lines = Vec::new();
        for id in &req.remove {
            let label = check(*id)?;
            if !req.add.iter().any(|a| a.instead_of == Some(*id)) {
                if self.cues[id]
                    .msgs("actions")
                    .iter()
                    .any(|a| a.has("playlist_item"))
                {
                    return err(format!("\"{label}\" has a playlist action. Replace the picture to keep that action in place."));
                }
                lines.push(format!("Remove \"{label}\"."));
            }
        }
        for add in &req.add {
            let id = add.anchor();
            let label = check(id)?;
            let template = self.cues[&id];
            // A replacement can retain an existing clear or playlist (e.g. loop)
            // action in the same slot, but an insertion must never duplicate it.
            let action_ok = |a: &&Message| {
                a.unknown_len() == 0
                    && match a.i32("type") {
                        11 => a.has("slide"),
                        2 => a.msg("media").is_some_and(|m| m.len("markers") == 0),
                        5 => add.instead_of.is_some() && a.has("clear"),
                        20 => add.instead_of.is_some() && a.has("playlist_item"),
                        _ => false,
                    }
            };
            if frame(template).is_none_or(|f| !f.msgs("elements").is_empty())
                || template.has("trigger_time")
                || template.len("pending_imports") != 0
                || template.unknown_len() != 0
                || !template.msgs("actions").iter().all(action_ok)
            {
                return err(format!(
                    "\"{label}\" has extra objects or actions and cannot be copied safely."
                ));
            }
            lines.push(if add.instead_of.is_some() {
                format!("Replace \"{label}\" with \"{}\".", add.label)
            } else {
                format!("Add \"{}\" after \"{label}\".", add.label)
            });
        }
        if self.cues.iter().any(|(id, c)| {
            !removed.contains(id)
                && c.msg("completion_target_uuid")
                    .and_then(|u| Uuid::parse_str(u.str("string")).ok())
                    .is_some_and(|u| removed.contains(&u))
        }) || doc.msg("timeline").is_some_and(|t| {
            ["cues", "cues_v2"].iter().any(|f| {
                t.msgs(f).iter().any(|c| {
                    c.msg("cue_id")
                        .and_then(|u| Uuid::parse_str(u.str("string")).ok())
                        .is_some_and(|u| removed.contains(&u))
                })
            })
        }) {
            return err("A slide being taken out is still linked from another slide or the timeline. Remove that link in ProPresenter first.");
        }
        for add in &req.add {
            let c = self.cues[&add.anchor()];
            if c.msg("completion_target_uuid")
                .and_then(|u| Uuid::parse_str(u.str("string")).ok())
                .is_some_and(|u| u != add.anchor() && removed.contains(&u))
            {
                return err("A picture being copied links to a slide being taken out. Remove that link in ProPresenter first.");
            }
        }
        if self.rows.len() - removed.len() + req.add.len() > MAX_SLIDES {
            return err("The new presentation would have too many slides to review.");
        }
        Ok(lines)
    }

    pub(super) fn rewrite(
        &self,
        bytes: &[u8],
        req: &Request,
        staged: &[StagedGraphic],
    ) -> Result<Vec<u8>, StepError> {
        let removed = req.removed();
        let mut new_cues: HashMap<Uuid, Vec<Message>> = HashMap::new();
        for (add, graphic) in req.add.iter().zip(staged) {
            new_cues.entry(add.anchor()).or_default().push(copy_picture(
                self.cues[&add.anchor()],
                add,
                graphic,
            ));
        }
        let emptied: HashSet<_> = self
            .groups
            .iter()
            .filter(|group| {
                let entries = group.msgs("cue_identifiers");
                !entries.is_empty()
                    && entries.iter().all(|id| {
                        key(id.str("string"))
                            .is_ok_and(|id| removed.contains(&id) && !new_cues.contains_key(&id))
                    })
            })
            .map(|g| uuid_of(g.msg("group").expect("reviewed group")))
            .collect();

        let mut cue_index = 0;
        let mut group_index = 0;
        // These iterators follow wire order; `rows` above follows group order.
        let original = versevision_pp::model::read_presentation(bytes).map_err(|_| unreadable())?;
        let cues = original.msgs("cues");
        let result = map_delimited(bytes, |number, body| match number {
            CUE => {
                let id = key(uuid_of(cues[cue_index])).expect("reviewed id");
                cue_index += 1;
                Ok(patch_slide(id, body, &removed, &new_cues, Message::encode))
            }
            GROUP => {
                let group = self.groups[group_index];
                group_index += 1;
                if emptied.contains(uuid_of(group.msg("group").expect("reviewed group"))) {
                    return Ok(Some(vec![]));
                }
                let entries = group.msgs("cue_identifiers");
                let mut index = 0;
                let mut changed = false;
                let patched = map_delimited(body, |field, entry| {
                    if field != 2 {
                        return Ok(None);
                    }
                    let id = key(entries[index].str("string")).expect("reviewed group cue id");
                    index += 1;
                    let patch = patch_slide(id, entry, &removed, &new_cues, |c| {
                        c.msg("uuid").expect("new cue ID").encode()
                    });
                    changed |= patch.is_some();
                    Ok(patch)
                })?;
                Ok(changed.then_some(vec![patched]))
            }
            ARRANGEMENT if !emptied.is_empty() => {
                let mut changed = false;
                let patched = map_delimited(body, |field, entry| {
                    if field != 3 {
                        return Ok(None);
                    }
                    let id = Message::decode_named("rv.data.UUID", entry)
                        .map_err(|_| ProError::NotASong)?;
                    let remove = emptied
                        .iter()
                        .any(|g| id.str("string").eq_ignore_ascii_case(g));
                    changed |= remove;
                    Ok(remove.then(Vec::new))
                })?;
                Ok(changed.then_some(vec![patched]))
            }
            _ => Ok(None),
        })
        .map_err(|_| unreadable())?;
        let checked =
            versevision_pp::model::read_presentation(&result).map_err(|_| unreadable())?;
        let checked = Slides::read(&checked)?;
        let expected: Vec<_> = self
            .rows
            .iter()
            .flat_map(|r| {
                let id = r.identity.cue_id;
                (!removed.contains(&id)).then_some(id).into_iter().chain(
                    new_cues
                        .get(&id)
                        .into_iter()
                        .flatten()
                        .map(|c| key(uuid_of(c)).expect("new uuid")),
                )
            })
            .collect();
        if !checked.rows.iter().map(|r| r.identity.cue_id).eq(expected) {
            return Err(unreadable());
        }
        Ok(result)
    }
}

fn patch_slide(
    id: Uuid,
    body: &[u8],
    removed: &HashSet<Uuid>,
    additions: &HashMap<Uuid, Vec<Message>>,
    encode: impl Fn(&Message) -> Vec<u8>,
) -> Option<Vec<Vec<u8>>> {
    let keep = !removed.contains(&id);
    let new = additions.get(&id);
    if keep && new.is_none() {
        return None;
    }
    Some(
        keep.then(|| body.to_vec())
            .into_iter()
            .chain(new.into_iter().flatten().map(encode))
            .collect(),
    )
}

fn fresh_id() -> String {
    Uuid::new_v4().to_string().to_uppercase()
}

fn copy_picture(original: &Message, add: &Add, graphic: &StagedGraphic) -> Message {
    let mut cue = original.clone();
    let id = fresh_id();
    set_uuid(&mut cue, &id);
    cue.set_str("name", &add.label);
    cue.clear("hot_key"); // a keyboard shortcut belongs to the original, not a second cue
    if cue
        .msg("completion_target_uuid")
        .is_some_and(|u| u.str("string").eq_ignore_ascii_case(uuid_of(original)))
    {
        cue.msg_mut("completion_target_uuid").set_str("string", &id);
    }
    let completion = cue
        .msg("completion_action_uuid")
        .map(|u| u.str("string").to_owned());
    let mut action_target = None;
    for action in cue.msgs_mut("actions") {
        let id = fresh_id();
        if completion
            .as_ref()
            .is_some_and(|c| c.eq_ignore_ascii_case(uuid_of(action)))
        {
            action_target = Some(id.clone());
        }
        set_uuid(action, &id);
        if action.has("label") || action.has("slide") {
            action.msg_mut("label").set_str("text", &add.label);
        }
        if action.has("slide") {
            set_uuid(base_slide_mut(action), &fresh_id());
        } else if action.has("media") {
            let element = action.msg_mut("media").msg_mut("element");
            set_uuid(element, &fresh_id());
            let platform = element.msg("url").map_or(0, |u| u.i32("platform"));
            let url = element.msg_mut("url");
            *url = Message::new_named("rv.data.URL").expect("known URL schema");
            url.set_i32("platform", platform);
            url.set_str("absolute_string", &file_url(&graphic.absolute_path));
            url.msg_mut("local").set_enum("root", "ROOT_SHOW");
            url.msg_mut("local").set_str("path", &graphic.relative_path);
            let url = url.clone();
            element.clear("metadata");
            element
                .msg_mut("metadata")
                .set_str("format", &graphic.graphic.format());
            let image = element.msg_mut("image");
            image.clear("file");
            image.msg_mut("file").set_msg("local_url", url);
            let size = image.msg_mut("drawing").msg_mut("natural_size");
            size.set_f64("width", f64::from(graphic.graphic.width));
            size.set_f64("height", f64::from(graphic.graphic.height));
        }
    }
    if let Some(id) = action_target {
        cue.msg_mut("completion_action_uuid").set_str("string", &id);
    }
    cue
}
