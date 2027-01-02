//! Wire-preserving Stage/Workspace edits for the local Gliding lyrics setup.
//! Field numbers: ProPresenter7-Proto, Proto 19beta (MIT); layout depth and alpha verified in 19.1.

use super::{
    first, len_record, payload, records, replace_uuid_records, rtf_has_visible_text, uuid_message,
    uuid_text, varint_at, varint_record, Rec,
};
use base64::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use uuid::Uuid;

/// Our video sources as ProPresenter names them, one for each layout that is animated at the same time.
const SOURCES: [&str; 2] = [
    "stagepilot-stage - StagePilot Stage Lyrics",
    "stagepilot-stage - StagePilot Stage Lyrics 2",
];
pub const MAX_LAYOUTS: usize = SOURCES.len();
const BAD: &str = "The ProPresenter stage configuration could not be read.";
const MISSING: &str =
    "Choose a layout with a visible current-text box. Notes and slide pictures do not count.";
const ROTATED: &str = "Stage Screen Animated Movement cannot use rotated or flipped lyric boxes.";
const WHITE: [f64; 4] = [1.; 4];
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Debug, Clone, Serialize)]
pub struct LayoutChoice {
    pub id: String,
    pub name: String,
    pub unavailable: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Scene {
    pub id: String,
    pub canvas: [f64; 2],
    pub frame: [f64; 4],
    pub boxes: Vec<LyricBox>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LyricBox {
    role: &'static str,
    pub chords: Option<Chords>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    rtf: Option<String>,
    style: Style,
    scale: u64,
    valign: u64,
    margins: [f64; 4],
    link_transform: u64,
    caps: u64,
    opacity: f64,
    rotation: f64,
    shadow: Option<Shadow>,
    stroke: Option<Stroke>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Chords {
    color: [f64; 4],
    pub notation: u64,
}

#[derive(Debug, Clone, Serialize)]
struct Style {
    font: String,
    size: f64,
    color: [f64; 4],
    align: u64,
}

#[derive(Debug, Clone, Serialize)]
struct Shadow {
    angle: f64,
    offset: f64,
    radius: f64,
    color: [f64; 4],
    opacity: f64,
}

#[derive(Debug, Clone, Serialize)]
struct Stroke {
    width: f64,
    color: [f64; 4],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub original_id: String,
    pub copy_id: String,
    pub input_id: String,
    pub other_design: String,
    /// The generated layout as we made it, to see whether the person has edited it.
    #[serde(default)]
    pub copy_design: String,
    /// Which of our video sources it shows.
    #[serde(default)]
    pub slot: usize,
}
impl Installed {
    fn source(&self) -> &'static str {
        SOURCES.get(self.slot).copied().unwrap_or(SOURCES[0])
    }
    /// The name the helper gives the source; ProPresenter puts the name of the program before it.
    pub fn source_name(&self) -> &'static str {
        self.source().split_once(" - ").map_or("", |(_, name)| name)
    }
}

pub struct Install {
    pub stage: Vec<u8>,
    pub workspace: Vec<u8>,
    pub installed: Installed,
    pub scene: Scene,
}

pub struct Removal {
    pub stage: Vec<u8>,
    pub workspace: Vec<u8>,
    pub input_left: bool,
}

fn rs(b: &[u8]) -> Result<Vec<Rec>> {
    records(b).ok_or(BAD)
}
fn sub<'a>(b: &'a [u8], path: &[u32]) -> Option<&'a [u8]> {
    path.iter().try_fold(b, |b, &n| first(b, &records(b)?, n))
}
fn fields(b: &[u8], n: u32) -> Result<Vec<&[u8]>> {
    Ok(rs(b)?
        .into_iter()
        .filter(|r| r.number == n && r.wire == 2)
        .map(|r| payload(b, &r))
        .collect())
}
fn raw(b: &[u8], n: u32, wire: u8) -> Option<&[u8]> {
    let r = records(b)?
        .into_iter()
        .find(|r| r.number == n && r.wire == wire)?;
    Some(payload(b, &r))
}
fn uint(b: &[u8], n: u32) -> u64 {
    raw(b, n, 0)
        .and_then(|v| varint_at(v, 0))
        .map_or(0, |(v, _)| v)
}
fn double(b: &[u8], n: u32) -> Option<f64> {
    let x = f64::from_le_bytes(raw(b, n, 1)?.try_into().ok()?);
    x.is_finite().then_some(x)
}
fn d(b: &[u8], n: u32) -> f64 {
    double(b, n).unwrap_or(0.)
}
fn colour(b: Option<&[u8]>) -> [f64; 4] {
    b.map_or(WHITE, |c| {
        [1, 2, 3, 4].map(|n| {
            let f = raw(c, n, 5)
                .and_then(|v| v.try_into().ok())
                .map_or(0., f32::from_le_bytes);
            if f.is_finite() {
                f64::from(f)
            } else {
                0.
            }
        })
    })
}
fn uid(b: &[u8], path: &[u32]) -> Option<String> {
    Some(
        Uuid::parse_str(&uuid_text(sub(b, path)?)?)
            .ok()?
            .to_string()
            .to_uppercase(),
    )
}
fn newid() -> String {
    Uuid::new_v4().to_string().to_uppercase()
}
fn digest(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

// Apple's expanded RTF color table carries alpha as the fourth \cssrgb component
// (\c0 is fully transparent). Only count foreground colors selected in the body.
fn rtf_transparent(rtf: &[u8]) -> bool {
    let s = String::from_utf8_lossy(rtf);
    let Some((_, tail)) = s.split_once("\\expandedcolortbl") else {
        return false;
    };
    let Some((table, body)) = tail.split_once('}') else {
        return false;
    };
    let mut selected = body
        .split("\\cf")
        .skip(1)
        .filter_map(|part| {
            let end = part
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(part.len());
            part[..end].parse::<usize>().ok()
        })
        .peekable();
    selected.peek().is_some()
        && selected.all(|i| table.split(';').nth(i).is_some_and(|c| c.ends_with("\\c0")))
}

fn lyric(g: &[u8], t: &[u8], link: &[u8], role: &'static str) -> LyricBox {
    let a = sub(t, &[3]).unwrap_or_default();
    let chord = sub(t, &[12]).unwrap_or_default();
    let margins = sub(t, &[8]).unwrap_or_default();
    let origin = sub(g, &[3, 1]).unwrap_or_default();
    let size = sub(g, &[3, 2]).unwrap_or_default();
    let rtf =
        sub(t, &[5]).filter(|r| r.windows(3).any(|w| w == b"\\fs") && rtf_has_visible_text(r));
    LyricBox {
        role,
        x: d(origin, 1),
        y: d(origin, 2),
        w: d(size, 1),
        h: d(size, 2),
        rtf: rtf.map(|r| BASE64_STANDARD.encode(r)),
        style: Style {
            font: sub(a, &[1, 1])
                .and_then(|b| std::str::from_utf8(b).ok())
                .filter(|s| !s.is_empty())
                .unwrap_or("Helvetica")
                .to_owned(),
            size: double(sub(a, &[1]).unwrap_or_default(), 2)
                .filter(|&s| s > 0.)
                .unwrap_or(42.),
            color: colour(sub(a, &[3])),
            align: uint(sub(a, &[6]).unwrap_or_default(), 1),
        },
        scale: uint(t, 7),
        valign: uint(t, 6),
        margins: [1, 2, 3, 4].map(|n| d(margins, n)),
        link_transform: uint(link, 5),
        caps: fields(a, 13)
            .unwrap_or_default()
            .iter()
            .map(|b| uint(b, 2))
            .rfind(|&n| n != 0)
            .unwrap_or(0),
        opacity: double(g, 5).unwrap_or(1.),
        rotation: d(g, 4),
        chords: (uint(chord, 1) != 0).then(|| Chords {
            color: colour(sub(chord, &[3])),
            notation: uint(chord, 2),
        }),
        shadow: sub(t, &[4]).filter(|s| uint(s, 7) != 0).map(|s| Shadow {
            angle: d(s, 2),
            offset: d(s, 3),
            radius: d(s, 4),
            color: colour(sub(s, &[5])),
            opacity: d(s, 6),
        }),
        stroke: (d(a, 11) > 0.).then(|| Stroke {
            width: d(a, 11),
            color: colour(sub(a, &[12])),
        }),
    }
}

struct Analysis<'a> {
    layout: &'a [u8],
    slide: &'a [u8],
    selection: Vec<usize>,
    scene: Scene,
}

fn inspect(layout: &[u8]) -> Result<Analysis<'_>> {
    let id = uid(layout, &[1]).ok_or(BAD)?;
    let slide = sub(layout, &[3]).ok_or(MISSING)?;
    let size = sub(slide, &[6]).unwrap_or_default();
    let [w, h] = [d(size, 1), d(size, 2)];
    let mut boxes = Vec::with_capacity(3);
    let mut selection = Vec::with_capacity(3);
    let (mut current, mut next, mut chords_only) = (false, false, false);
    for (i, r) in rs(slide)?
        .iter()
        .enumerate()
        .filter(|(_, r)| r.number == 1 && r.wire == 2)
    {
        let e = payload(slide, r);
        let Some(link) = fields(e, 6)?.into_iter().find_map(|l| sub(l, &[10])) else {
            continue;
        };
        let src = uint(link, 1);
        if uint(link, 2) != 0 || src > 1 {
            continue;
        }
        let Some(g) = sub(e, &[1]) else { continue };
        let t = sub(g, &[13]).unwrap_or_default();
        if uint(g, 16) != 0 || double(g, 5).is_some_and(|x| x <= 0.) {
            continue;
        }
        let b = lyric(g, t, link, if src == 0 { "current" } else { "next" });
        let transparent = if b.rtf.is_some() {
            sub(t, &[5]).is_some_and(rtf_transparent)
        } else {
            b.style.color[3] <= 0.
        };
        if b.rotation != 0. || uint(g, 15) != 0 {
            return Err(ROTATED);
        }
        if b.w <= 0. || b.h <= 0. {
            continue;
        }
        let chosen = match (src, transparent) {
            (0, false) if !current => {
                current = true;
                true
            }
            (1, false) if !next => {
                next = true;
                true
            }
            (0, true) if !chords_only && b.chords.is_some() => {
                chords_only = true;
                true
            }
            _ => false,
        };
        if chosen {
            selection.push(i);
            boxes.push(b);
        }
    }
    if !current {
        return Err(MISSING);
    }
    // The helper receives one rendered chord name per character, shared by all boxes.
    let mut notation = boxes
        .iter()
        .filter_map(|b| b.chords.as_ref().map(|c| c.notation));
    if let Some(first) = notation.next() {
        if notation.any(|n| n != first) {
            return Err(
                "Use the same chord notation in the stage lyric boxes to glide this layout.",
            );
        }
    }
    if w <= 0. || h <= 0. || w > 32768. || h > 32768. {
        return Err("This stage layout has an unsupported canvas size.");
    }
    let (fw, fh) = if w >= h * (16. / 9.) {
        (w, w * (9. / 16.))
    } else {
        (h * (16. / 9.), h)
    };
    Ok(Analysis {
        layout,
        slide,
        selection,
        scene: Scene {
            id: format!("{id}-{}", digest(layout)),
            canvas: [w, h],
            frame: [(w - fw) / 2., (h - fh) / 2., fw, fh],
            boxes,
        },
    })
}

pub fn choices(stage: &[u8]) -> Result<Vec<LayoutChoice>> {
    fields(stage, 2)?
        .into_iter()
        .map(|b| {
            Ok(LayoutChoice {
                id: uid(b, &[1]).ok_or(BAD)?,
                name: String::from_utf8_lossy(sub(b, &[2]).unwrap_or_default()).into_owned(),
                unavailable: inspect(b).err(),
            })
        })
        .collect()
}

fn find_layout<'a>(stage: &'a [u8], id: &str) -> Result<&'a [u8]> {
    fields(stage, 2)?
        .into_iter()
        .find(|b| uid(b, &[1]).is_some_and(|u| u.eq_ignore_ascii_case(id)))
        .ok_or("That stage layout is not in ProPresenter anymore.")
}

/// Hash the shape of the copy with placeholder lyric records. Box-only edits do not
/// change this hash; moving the video behind a differently ordered object does.
fn other_design(a: &Analysis<'_>) -> Result<String> {
    let mut slide = Vec::new();
    for (i, r) in rs(a.slide)?.iter().enumerate() {
        if a.selection.first() == Some(&i) {
            slide.extend(len_record(1, b""));
        }
        if !a.selection.contains(&i) {
            slide.extend(&a.slide[r.start..r.end]);
        }
    }
    Ok(design(&replace_sub(a.layout, 3, &slide)?))
}

fn design(layout: &[u8]) -> String {
    let mut plain = Vec::new();
    settle(layout, &mut plain);
    digest(&plain)
}

/// ProPresenter writes the whole layout again after any edit, and numbers can differ in the last bit then.
/// That is no change of the design. Everything else counts, also a zero that was not there before.
fn settle(b: &[u8], out: &mut Vec<u8>) {
    let text = std::str::from_utf8(b).is_ok_and(|s| !s.chars().any(char::is_control));
    let Some(records) = (!text).then(|| rs(b).ok()).flatten() else {
        out.extend(b);
        return;
    };
    for r in records {
        let whole = &b[r.start..r.end];
        let number = match r.wire {
            1 => whole.last_chunk().map(|x| f64::from_le_bytes(*x)),
            5 => whole
                .last_chunk()
                .map(|x| f64::from(f32::from_le_bytes(*x))),
            _ => None,
        };
        if let Some(x) = number {
            out.extend(r.number.to_le_bytes());
            out.extend(((x * 1e4).round() + 0.).to_le_bytes()); // + 0: no minus zero
        } else if r.wire == 2 {
            let mut inner = Vec::new();
            settle(payload(b, &r), &mut inner);
            out.extend(len_record(r.number, &inner));
        } else {
            out.extend(whole);
        }
    }
}

pub fn refresh(stage: &[u8], installed: &Installed) -> Result<(Scene, bool)> {
    let a = inspect(find_layout(stage, &installed.original_id)?)?;
    let changed = other_design(&a)? != installed.other_design;
    Ok((a.scene, changed))
}

/// Where our input stands among the video inputs. Boxes refer to an input by this number.
fn input_at(workspace: &[u8], installed: &Installed) -> Result<Option<usize>> {
    Ok(fields(workspace, 5)?.iter().position(|b| {
        uid(b, &[1]).is_some_and(|id| id.eq_ignore_ascii_case(&installed.input_id))
            && sub(b, &[3, 3]) == Some(installed.source().as_bytes())
    }))
}

pub fn input_is_registered(workspace: &[u8], installed: &Installed) -> Result<bool> {
    Ok(fields(workspace, 5)?.into_iter().any(|b| {
        uid(b, &[1]).is_some_and(|id| id.eq_ignore_ascii_case(&installed.input_id))
            && sub(b, &[3, 3]) == Some(installed.source().as_bytes())
            && uint(b, 9) == 2
    }))
}

fn replace_sub(b: &[u8], n: u32, body: &[u8]) -> Result<Vec<u8>> {
    let r = rs(b)?
        .into_iter()
        .find(|r| r.number == n && r.wire == 2)
        .ok_or(BAD)?;
    Ok([&b[..r.start], &len_record(n, body), &b[r.end..]].concat())
}
fn df(n: u32, x: f64) -> Vec<u8> {
    let mut out = Vec::new();
    super::push_varint(&mut out, u64::from(n) << 3 | 1);
    out.extend(x.to_le_bytes());
    out
}
fn ff(n: u32, x: f32) -> Vec<u8> {
    let mut out = Vec::new();
    super::push_varint(&mut out, u64::from(n) << 3 | 5);
    out.extend(x.to_le_bytes());
    out
}
/// A complete video box as ProPresenter itself writes it, without any content. ProPresenter does not
/// ignore an incomplete box: it drops the whole Stage file and starts with one default layout.
const VIDEO_BOX: &[u8] = include_bytes!("gliding_video_box.bin");

fn replace_path(b: &[u8], path: &[u32], body: &[u8]) -> Result<Vec<u8>> {
    match path {
        [] => Ok(body.to_vec()),
        [n, rest @ ..] => {
            let inner = replace_path(sub(b, &[*n]).ok_or(BAD)?, rest, body)?;
            replace_sub(b, *n, &inner)
        }
    }
}

/// Written as ProPresenter itself does, without zeros: it saves our layout again together with the person's,
/// and then it must still be the one we made.
fn video(id: &str, index: u64, [x, y, w, h]: [f64; 4]) -> Result<Vec<u8>> {
    let at = |n, v: f64| if v == 0. { vec![] } else { df(n, v) };
    let bounds = [
        len_record(1, &[at(1, x), at(2, y)].concat()),
        len_record(2, &[at(1, w), at(2, h)].concat()),
    ]
    .concat();
    let index = if index == 0 {
        vec![]
    } else {
        varint_record(3, index)
    };
    let b = replace_path(VIDEO_BOX, &[1, 1], &uuid_message(id))?;
    let b = replace_path(&b, &[1, 3], &bounds)?;
    let b = replace_path(&b, &[1, 9, 3, 1], &uuid_message(&newid()))?;
    replace_path(&b, &[1, 9, 3, 7, 3], &index)
}

pub fn install(stage: &[u8], workspace: &[u8], original_id: &str, slot: usize) -> Result<Install> {
    let (copy, made) = build(stage, workspace, original_id, slot, newid())?;
    Ok(Install {
        stage: [stage, &len_record(2, &copy)].concat(),
        ..made
    })
}

/// Makes the generated layouts again where the person has changed the design. They keep their ids and their
/// inputs, so nothing else has to change, and the file is good before and after. One whose original cannot
/// be used, or which the person has edited, stays as it is. `None`: nothing to do.
pub fn rebuild(
    stage: &[u8],
    workspace: &[u8],
    all: &[Installed],
) -> Result<Option<(Vec<u8>, Vec<Installed>)>> {
    let (mut out, mut now, mut any) = (stage.to_vec(), all.to_vec(), false);
    for i in &mut now {
        if !matches!(refresh(stage, i), Ok((_, true))) || !input_is_registered(workspace, i)? {
            continue;
        }
        let Ok((copy, made)) = build(stage, workspace, &i.original_id, i.slot, i.copy_id.clone())
        else {
            continue;
        };
        let old = rs(&out)?.into_iter().find(|r| {
            r.number == 2
                && r.wire == 2
                && uid(payload(&out, r), &[1]).is_some_and(|u| u.eq_ignore_ascii_case(&i.copy_id))
        });
        let Some(old) = old.filter(|r| {
            made.installed.input_id == i.input_id && design(payload(&out, r)) == i.copy_design
        }) else {
            continue;
        };
        out = [&out[..old.start], &len_record(2, &copy), &out[old.end..]].concat();
        *i = made.installed;
        any = true;
    }
    Ok(any.then_some((out, now)))
}

/// The generated layout and all that belongs to it; `stage` is still the one before.
fn build(
    stage: &[u8],
    workspace: &[u8],
    original_id: &str,
    slot: usize,
    copy_id: String,
) -> Result<(Vec<u8>, Install)> {
    let source = *SOURCES.get(slot).ok_or(BAD)?;
    let a = inspect(find_layout(stage, original_id)?)?;
    let original_id = uid(a.layout, &[1]).ok_or(BAD)?;
    let inputs = fields(workspace, 5)?;
    // An input of ours which had to stay, because others follow it, is used again.
    let reused = inputs
        .iter()
        .position(|b| sub(b, &[3, 3]) == Some(source.as_bytes()) && uint(b, 9) == 2)
        .and_then(|i| Some((i, uid(inputs[i], &[1])?)));
    let input_id = reused.as_ref().map_or_else(newid, |(_, id)| id.clone());
    let media_id = newid();
    // ProPresenter often gives a layout and its slide the same id. The layout's own entry has
    // to win, or the saved copy id is not the one in the file.
    let mut map = HashMap::from([(uid(a.slide, &[7]).ok_or(BAD)?, newid())]);
    map.insert(original_id.clone(), copy_id.clone());
    let mut slide = Vec::new();
    for (i, r) in rs(a.slide)?.iter().enumerate() {
        if r.number == 1 && r.wire == 2 {
            let id = uid(payload(a.slide, r), &[1, 1]).ok_or(BAD)?;
            let id_new = if a.selection.contains(&i) {
                media_id.clone()
            } else {
                newid()
            };
            if map.insert(id, id_new).is_some() {
                return Err(BAD);
            }
        }
        if a.selection.first() == Some(&i) {
            slide.extend(len_record(
                1,
                &video(
                    &media_id,
                    reused.as_ref().map_or(inputs.len(), |(i, _)| *i) as u64,
                    a.scene.frame,
                )?,
            ));
        }
        if !a.selection.contains(&i) {
            slide.extend(&a.slide[r.start..r.end]);
        }
    }
    let copy = replace_sub(a.layout, 3, &slide)?;
    let copy = replace_uuid_records(&copy, 0, &mut |old| {
        map.get(&old.to_ascii_uppercase()).cloned()
    })
    .ok_or(BAD)?;
    let mut name = sub(a.layout, &[2]).ok_or(BAD)?.to_vec();
    name.extend(b" (animated)");
    let copy = replace_sub(&copy, 2, &name)?;
    let installed = Installed {
        original_id,
        copy_id,
        input_id,
        other_design: other_design(&a)?,
        copy_design: design(&copy),
        slot,
    };
    let dev = [
        varint_record(1, 5),
        len_record(2, source.as_bytes()),
        len_record(3, source.as_bytes()),
        len_record(6, &len_record(4, b"")),
    ]
    .concat();
    let colour = [(1, 0.13), (2, 0.05), (3, 0.29), (4, 1.)]
        .map(|(n, x)| ff(n, x))
        .concat();
    let input = [
        len_record(1, &uuid_message(&installed.input_id)),
        len_record(2, installed.source_name().as_bytes()),
        len_record(3, &dev),
        len_record(4, &colour),
        varint_record(8, 1),
        varint_record(9, 2),
    ]
    .concat();
    let made = Install {
        stage: vec![],
        workspace: if reused.is_some() {
            workspace.to_vec()
        } else {
            [workspace, &len_record(5, &input)].concat()
        },
        installed,
        scene: a.scene,
    };
    Ok((copy, made))
}

/// Several at once, the last input first: then none of ours keeps another one of ours. Says whether an
/// input had to stay.
pub fn remove_all(stage: &[u8], workspace: &[u8], all: &[Installed]) -> Result<Removal> {
    let mut order = all
        .iter()
        .map(|i| Ok((input_at(workspace, i)?, i)))
        .collect::<Result<Vec<_>>>()?;
    order.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    // All our layouts before any input: none of them is a reason to keep one.
    let mut rest = Vec::with_capacity(stage.len());
    for r in rs(stage)? {
        let ours = r.number == 2
            && r.wire == 2
            && uid(payload(stage, &r), &[1]).is_some_and(|u| all.iter().any(|i| i.copy_id == u));
        if !ours {
            rest.extend(&stage[r.start..r.end]);
        }
    }
    let mut done = Removal {
        stage: rest,
        workspace: workspace.to_vec(),
        input_left: false,
    };
    for (_, i) in order {
        let r = remove(&done.stage, &done.workspace, i)?;
        done = Removal {
            input_left: done.input_left || r.input_left,
            ..r
        };
    }
    Ok(done)
}

/// Delete only our records. If anyone added another input, or uses our input
/// from another stage layout, leave it rather than moving or breaking a reference.
pub fn remove(stage: &[u8], workspace: &[u8], installed: &Installed) -> Result<Removal> {
    let mut new_stage = Vec::new();
    let mut new_workspace = Vec::new();
    let inputs = fields(workspace, 5)?;
    let input = input_at(workspace, installed)?;
    let mut keep = input.is_some_and(|i| i + 1 < inputs.len());
    for r in rs(stage)? {
        if r.number == 2 && r.wire == 2 {
            let b = payload(stage, &r);
            if uid(b, &[1]).as_ref() == Some(&installed.copy_id) {
                continue;
            }
            for el in fields(sub(b, &[3]).unwrap_or_default(), 1)? {
                if let Some(device) = sub(el, &[1, 9, 3, 7, 3]) {
                    keep |= input.is_some_and(|i| uint(device, 3) == i as u64);
                }
            }
        }
        new_stage.extend(&stage[r.start..r.end]);
    }
    let mut n = 0;
    for r in rs(workspace)? {
        if r.number == 5 && r.wire == 2 {
            n += 1;
            if !keep && input == Some(n - 1) {
                continue;
            }
        }
        new_workspace.extend(&workspace[r.start..r.end]);
    }
    Ok(Removal {
        stage: new_stage,
        workspace: new_workspace,
        input_left: keep,
    })
}

#[cfg(test)]
#[path = "gliding_layout_tests.rs"]
pub(crate) mod tests;
