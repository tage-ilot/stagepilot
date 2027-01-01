//! ProPresenter song files (`.pro`, protobuf): reading what StagePilot needs and making a copy with one more arrangement.
//!
//! This is the Rust port of the reference scripts that were proven on four real songs (`build_copy.py`, `build_test_pro.py`).
//! There is no protobuf library and no schema file: the file is read and written on the wire level.
//!
//! * **Reading** ([`Song::read`]): the name, the song's uuid, the groups (name, uuid, the cues in it), the arrangements and the
//!   selected one, the key (`music`) and the MultiTracks number.
//! * **Mapping** ([`resolve`]): the section names Playback plays are matched to the song's groups; a name that fits several groups gets one of them as a named guess, a name no group has is missing.
//! * **Copying** ([`build_copy`]): the bytes of a new song file that has ALL the original arrangements plus one more (named
//!   `Playback` by the caller), selected, the key written in, a new presentation uuid, every inner uuid replaced consistently
//!   and fresh dates. Only the fields that change are rewritten: every other field, known or not, is copied as the bytes it
//!   was, so a copy differs from the song only where it has to. The same input, uuid source and clock give the same bytes.
//!
//! Field numbers (ProPresenter 19 `presentation.proto`): `Presentation` 2 uuid, 3 name, 4 last_date_used,
//! 5 last_modified_date, 7 notes, 10 selected_arrangement, 11 arrangements, 12 cue_groups, 13 cues, 14 ccli, 21 multi_tracks_licensing,
//! 23 music. What a copy may fill besides the arrangement and the key (notes, ccli, music.original) is in [`metadata`].

use std::collections::HashMap;

#[path = "gliding_layout.rs"]
pub mod gliding_layout;

/// Chord tokens as stored on text ranges, in original slide-text coordinates.
pub(crate) fn cue_chords(data: &[u8]) -> Option<HashMap<String, Vec<(usize, String)>>> {
    fn all(b: &[u8], n: u32) -> impl Iterator<Item = &[u8]> {
        records(b)
            .into_iter()
            .flatten()
            .filter(move |r| r.wire == 2 && r.number == n)
            .map(move |r| payload(b, &r))
    }
    fn inner<'a>(b: &'a [u8], path: &[u32]) -> Option<&'a [u8]> {
        path.iter().try_fold(b, |b, &n| first(b, &records(b)?, n))
    }
    let mut out = HashMap::new();
    for cue in all(data, 13) {
        let Some(id) = inner(cue, &[1]).and_then(uuid_text) else {
            continue;
        };
        let mut chords = Vec::new();
        for action in all(cue, 10) {
            let Some(slide) = inner(action, &[23, 2, 1]) else {
                continue;
            };
            for e in all(slide, 1) {
                let Some(a) = inner(e, &[1, 13, 3]) else {
                    continue;
                };
                for c in all(a, 13) {
                    let Some(chord) = inner(c, &[7]).and_then(|b| std::str::from_utf8(b).ok())
                    else {
                        continue;
                    };
                    if chord.len() > 128 {
                        continue;
                    }
                    let index = inner(c, &[1])
                        .and_then(|b| {
                            let r = records(b)?
                                .into_iter()
                                .find(|r| r.wire == 0 && r.number == 1)?;
                            usize::try_from(varint_at(b, r.body)?.0).ok()
                        })
                        .unwrap_or(0);
                    chords.push((index, chord.to_owned()));
                }
            }
        }
        chords.sort_unstable();
        out.insert(id.to_ascii_uppercase(), chords);
    }
    Some(out)
}

// ---- the wire format ------------------------------------------------------------------------------------------------

/// A file that is not a ProPresenter song, or one that cannot be copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProError {
    /// Not protobuf, or cut short.
    NotASong,
    /// The sections could not all be mapped (the copy is never made); the list is the whole mapping.
    Unmapped(Vec<Mapped>),
    /// The copy did not read back as intended (a bug or an odd file); nothing is written.
    CopyCheckFailed(String),
}

impl ProError {
    pub fn words(&self) -> String {
        match self {
            Self::NotASong => "That file is not a ProPresenter song StagePilot can read.".into(),
            Self::Unmapped(map) => format!(
                "These sections have no single matching group in the song: {}.",
                unmapped_names(map).join(", ")
            ),
            Self::CopyCheckFailed(why) => {
                format!("The copy did not check out ({why}). Nothing was written.")
            }
        }
    }
}

impl std::fmt::Display for ProError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.words())
    }
}

impl std::error::Error for ProError {}

/// One record of a message: where it sits in the bytes.
#[derive(Debug, Clone, Copy)]
struct Rec {
    number: u32,
    wire: u8,
    /// The whole record, tag included: `data[start..end]`.
    start: usize,
    end: usize,
    /// The value: for a length-delimited record the payload, else the bytes after the tag.
    body: usize,
}

const MAX_DEPTH: usize = 40;
/// More records than any real message has. Keeps a damaged file of tiny records from filling the memory.
const MAX_RECORDS: usize = 1 << 20;

fn varint_at(data: &[u8], at: usize) -> Option<(u64, usize)> {
    let mut value = 0u64;
    for index in 0..10usize {
        let byte = *data.get(at + index)?;
        let part = u64::from(byte & 0x7f);
        if index == 9 && part > 1 {
            return None;
        }
        value |= part << (7 * index);
        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
    }
    None
}

/// The records of one message. `None` when the bytes are not a whole, valid message (wire types 3 and 4, field 0, a length that
/// runs past the end, a truncated value).
fn records(data: &[u8]) -> Option<Vec<Rec>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < data.len() {
        if out.len() >= MAX_RECORDS {
            return None;
        }
        let start = at;
        let (tag, used) = varint_at(data, at)?;
        at += used;
        let number = u32::try_from(tag >> 3)
            .ok()
            .filter(|n| *n > 0 && *n < (1 << 29))?;
        let wire = (tag & 7) as u8;
        let body = at;
        match wire {
            0 => at += varint_at(data, at)?.1,
            1 => at = at.checked_add(8).filter(|e| *e <= data.len())?,
            5 => at = at.checked_add(4).filter(|e| *e <= data.len())?,
            2 => {
                let (len, used) = varint_at(data, at)?;
                at += used;
                let len = usize::try_from(len).ok()?;
                let end = at.checked_add(len).filter(|e| *e <= data.len())?;
                out.push(Rec {
                    number,
                    wire,
                    start,
                    end,
                    body: at,
                });
                at = end;
                continue;
            }
            _ => return None,
        }
        out.push(Rec {
            number,
            wire,
            start,
            end: at,
            body,
        });
    }
    Some(out)
}

fn push_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// A length-delimited record (tag, length, payload).
fn len_record(number: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 6);
    push_varint(&mut out, u64::from(number) << 3 | 2);
    push_varint(&mut out, payload.len() as u64);
    out.extend_from_slice(payload);
    out
}

fn varint_record(number: u32, value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    push_varint(&mut out, u64::from(number) << 3);
    push_varint(&mut out, value);
    out
}

fn payload<'a>(data: &'a [u8], rec: &Rec) -> &'a [u8] {
    &data[rec.body..rec.end]
}

fn first<'a>(data: &'a [u8], recs: &[Rec], number: u32) -> Option<&'a [u8]> {
    recs.iter()
        .find(|r| r.number == number && r.wire == 2)
        .map(|r| payload(data, r))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `rv.data.UUID { string string = 1 }`: its text.
fn uuid_text(message: &[u8]) -> Option<String> {
    let recs = records(message)?;
    first(message, &recs, 1).map(text)
}

fn uuid_message(value: &str) -> Vec<u8> {
    len_record(1, value.as_bytes())
}

/// The text of a canonical UUID (`8-4-4-4-12` hex digits) when `message` is exactly a `UUID` message and nothing else.
fn exact_uuid(message: &[u8]) -> Option<&str> {
    if message.len() != 38 || message[0] != 0x0a || message[1] != 36 {
        return None;
    }
    let body = std::str::from_utf8(&message[2..]).ok()?;
    let ok = body.bytes().enumerate().all(|(i, b)| {
        if matches!(i, 8 | 13 | 18 | 23) {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    });
    ok.then_some(body)
}

const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

/// Every `UUID` message inside `message`, at any depth, replaced by a new one (the same old uuid always becomes the same new
/// one, whatever its letter case). Returns the new bytes only when something changed; a payload that is not a message (text,
/// pictures) is left exactly as it is.
fn remap_uuids(
    message: &[u8],
    map: &mut HashMap<String, String>,
    new_uuid: &mut dyn FnMut() -> String,
    depth: usize,
) -> Option<Vec<u8>> {
    replace_uuid_records(message, depth, &mut |old| {
        (old != NIL_UUID).then(|| {
            map.entry(old.to_ascii_lowercase())
                .or_insert_with(&mut *new_uuid)
                .clone()
        })
    })
}

fn replace_uuid_records(
    message: &[u8],
    depth: usize,
    replacement: &mut dyn FnMut(&str) -> Option<String>,
) -> Option<Vec<u8>> {
    if depth > MAX_DEPTH || message.len() < 2 {
        return None;
    }
    let recs = records(message)?;
    let mut out: Vec<u8> = Vec::new();
    let mut changed = false;
    let mut copied_to = 0usize;
    for rec in recs.iter().filter(|r| r.wire == 2) {
        let inner = payload(message, rec);
        let replaced = if let Some(old) = exact_uuid(inner) {
            replacement(old).map(|new| uuid_message(&new))
        } else {
            replace_uuid_records(inner, depth + 1, replacement)
        };
        if let Some(bytes) = replaced {
            out.extend_from_slice(&message[copied_to..rec.start]);
            let mut tag = Vec::new();
            push_varint(&mut tag, u64::from(rec.number) << 3 | 2);
            out.extend_from_slice(&tag);
            push_varint(&mut out, bytes.len() as u64);
            out.extend_from_slice(&bytes);
            copied_to = rec.end;
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    out.extend_from_slice(&message[copied_to..]);
    Some(out)
}

// ---- reading ----------------------------------------------------------------------------------------------------------

/// A key and its scale as ProPresenter stores them (`MusicKeyScale`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyScale {
    /// `MusicKeyScale.MusicKey`: 0 A flat, 1 A, 2 A sharp, 3 B flat ... 20 G sharp.
    pub key: u32,
    pub minor: bool,
}

impl KeyScale {
    fn to_message(self) -> Vec<u8> {
        // proto3: a zero is not written.
        let mut out = Vec::new();
        if self.key != 0 {
            out.extend(varint_record(1, u64::from(self.key)));
        }
        if self.minor {
            out.extend(varint_record(2, 1));
        }
        out
    }

    fn from_message(message: &[u8]) -> Option<Self> {
        let recs = records(message)?;
        let number = |n: u32| {
            recs.iter()
                .find(|r| r.number == n && r.wire == 0)
                .and_then(|r| varint_at(message, r.body))
                .map_or(0, |(v, _)| v)
        };
        Some(Self {
            key: u32::try_from(number(1)).ok().filter(|k| *k <= 20)?,
            minor: number(2) == 1,
        })
    }

    /// The key as Playback writes it: `Eb`, `F#`, `Am`.
    pub fn name(self) -> String {
        const NAMES: [&str; 21] = [
            "Ab", "A", "A#", "Bb", "B", "B#", "Cb", "C", "C#", "Db", "D", "D#", "Eb", "E", "E#",
            "Fb", "F", "F#", "Gb", "G", "G#",
        ];
        format!(
            "{}{}",
            NAMES.get(self.key as usize).copied().unwrap_or("?"),
            if self.minor { "m" } else { "" }
        )
    }
}

/// Playback's key text (`Eb`, `F#`, `Bb`, `Am`, `C♯ minor`) as ProPresenter's key. `None` for anything else.
pub fn parse_key(text: &str) -> Option<KeyScale> {
    let t = text.trim();
    let mut chars = t.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let base: u32 = match letter {
        'A' => 1,
        'B' => 4,
        'C' => 7,
        'D' => 10,
        'E' => 13,
        'F' => 16,
        'G' => 19,
        _ => return None,
    };
    let rest: String = chars.collect();
    let (shift, rest): (i32, &str) = if let Some(r) = rest.strip_prefix(['#', '♯']) {
        (1, r)
    } else if let Some(r) = rest.strip_prefix('♭') {
        (-1, r)
    } else if let Some(r) = rest.strip_prefix('b') {
        // `Bb` is B flat; a lone `b` after the letter is never the start of "minor"/"major".
        (-1, r)
    } else {
        (0, rest.as_str())
    };
    let scale = rest.trim().to_ascii_lowercase();
    let minor = match scale.as_str() {
        "" | "maj" | "major" => false,
        "m" | "min" | "minor" | "-" => true,
        _ => return None,
    };
    Some(KeyScale {
        key: u32::try_from(i64::from(base) + i64::from(shift)).ok()?,
        minor,
    })
}

/// A group of the song (a verse, a chorus...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub uuid: String,
    pub name: String,
    /// The cues (slides) in it, in order.
    pub cue_ids: Vec<String>,
    /// For each cue of the group, in the same order as `cue_ids`: whether the slide has a text element with at least one
    /// visible character. A blank slide, a background-only slide and a text element that holds only spaces are `false`.
    pub cue_has_text: Vec<bool>,
    /// For each cue of the group, in the same order: how many lines of text its slide shows (the most of any text element;
    /// a line is a stretch of text between line breaks, blank lines not counted). 0 for a slide with no text.
    pub cue_lines: Vec<usize>,
    /// What its slides say (the text of every text element), to tell two groups of the same name apart.
    signature: Vec<Vec<Vec<u8>>>,
}

impl Group {
    /// The words of each slide ([`words_of`]), in the order of `cue_ids`; empty for a slide that has none.
    pub fn cue_words(&self) -> Vec<String> {
        self.signature
            .iter()
            .map(|texts| texts.iter().map(|text| words_of(text)).collect())
            .collect()
    }

    /// Per slide, in the order of `cue_ids`: whether its first letter is a small one (the line of the slide before goes on).
    pub fn cue_goes_on(&self) -> Vec<bool> {
        self.signature
            .iter()
            .map(|texts| texts.iter().find_map(|text| first_letter(text)))
            .map(|letter| letter.is_some_and(char::is_lowercase))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrangement {
    pub uuid: String,
    pub name: String,
    pub group_ids: Vec<String>,
}

/// `Presentation.music`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Music {
    pub original_text: String,
    pub user_text: String,
    pub original: Option<KeyScale>,
    pub user: Option<KeyScale>,
}

/// What StagePilot reads of a song file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Song {
    pub name: String,
    pub uuid: String,
    pub groups: Vec<Group>,
    pub arrangements: Vec<Arrangement>,
    /// The uuid of the selected arrangement.
    pub selected: Option<String>,
    pub music: Music,
    /// `multi_tracks_licensing.song_identifier`.
    pub multitracks_id: Option<u64>,
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The text of every text element of one cue, in order (`actions[].slide.presentation.base_slide.elements[].element.text.rtf_data`).
fn cue_texts(cue: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let Some(recs) = records(cue) else {
        return out;
    };
    for action in recs.iter().filter(|r| r.number == 10 && r.wire == 2) {
        let action = payload(cue, action);
        let Some(arecs) = records(action) else {
            continue;
        };
        let Some(slide) = first(action, &arecs, 23) else {
            continue;
        };
        let Some(srecs) = records(slide) else {
            continue;
        };
        let Some(presentation) = first(slide, &srecs, 2) else {
            continue;
        };
        let Some(precs) = records(presentation) else {
            continue;
        };
        let Some(base) = first(presentation, &precs, 1) else {
            continue;
        };
        let Some(brecs) = records(base) else {
            continue;
        };
        for element in brecs.iter().filter(|r| r.number == 1 && r.wire == 2) {
            let element = payload(base, element);
            let Some(erecs) = records(element) else {
                continue;
            };
            let Some(graphic) = first(element, &erecs, 1) else {
                continue;
            };
            let Some(grecs) = records(graphic) else {
                continue;
            };
            if let Some(text_message) = first(graphic, &grecs, 13) {
                let rtf = records(text_message)
                    .and_then(|t| first(text_message, &t, 5).map(<[u8]>::to_vec))
                    .unwrap_or_default();
                out.push(rtf);
            }
        }
    }
    out
}

/// What the RTF walker sees: a character that shows, or a line break that shows nothing itself.
enum RtfEvent {
    Visible(char),
    LineBreak,
}

/// Walks the text of one text element (the `rtf_data` ProPresenter keeps, or plain text) and tells `event` about every
/// character that shows and every line break (`\\par`, `\\line`, a backslash before a new line, a new line in plain text).
/// RTF control words, font and colour tables and spaces are skipped. The walk stops when `event` says `false`.
fn walk_rtf(rtf: &[u8], mut event: impl FnMut(RtfEvent) -> bool) {
    const SKIPPED: [&str; 14] = [
        "fonttbl",
        "colortbl",
        "expandedcolortbl",
        "stylesheet",
        "info",
        "pict",
        "header",
        "footer",
        "listtable",
        "listoverridetable",
        "generator",
        "filetbl",
        "themedata",
        "latentstyles",
    ];
    let visible = |b: u8| b > 0x20 && b != 0x7f;
    let rtf = rtf.trim_ascii_start();
    if !rtf.starts_with(b"{\\rtf") {
        for c in String::from_utf8_lossy(rtf).chars() {
            let go = if c == '\n' {
                event(RtfEvent::LineBreak)
            } else if !c.is_whitespace() && !c.is_control() {
                event(RtfEvent::Visible(c))
            } else {
                true
            };
            if !go {
                return;
            }
        }
        return;
    }
    // One entry per open group: true while inside a part that never shows (a table, a `{\*...}` destination).
    let mut skipping: Vec<bool> = Vec::new();
    // How many plain characters stand in for a `\u` character (`\uc`: one unless the file says so).
    let mut stand_ins = 1usize;
    let mut i = 0;
    while i < rtf.len() {
        let b = rtf[i];
        match b {
            b'{' => {
                let inherited = skipping.last().copied().unwrap_or(false);
                let rest = &rtf[i + 1..];
                let hidden = rest.starts_with(b"\\*") || {
                    let word: String = rest
                        .strip_prefix(b"\\")
                        .unwrap_or(&[])
                        .iter()
                        .take_while(|c| c.is_ascii_alphabetic())
                        .map(|c| char::from(*c))
                        .collect();
                    SKIPPED.contains(&word.as_str())
                };
                skipping.push(inherited || hidden);
                i += 1;
            }
            b'}' => {
                skipping.pop();
                i += 1;
            }
            b'\\' => {
                let hidden = skipping.last().copied().unwrap_or(false);
                let Some(&next) = rtf.get(i + 1) else {
                    break;
                };
                if next.is_ascii_alphabetic() {
                    let end = rtf[i + 1..]
                        .iter()
                        .position(|c| !c.is_ascii_alphabetic())
                        .map_or(rtf.len(), |n| i + 1 + n);
                    let word = &rtf[i + 1..end];
                    let mut at = end;
                    if rtf.get(at) == Some(&b'-') {
                        at += 1;
                    }
                    while rtf.get(at).is_some_and(u8::is_ascii_digit) {
                        at += 1;
                    }
                    if rtf.get(at) == Some(&b' ') {
                        at += 1;
                    }
                    if !hidden && (word == b"par" || word == b"line") && !event(RtfEvent::LineBreak)
                    {
                        return;
                    }
                    let number = || {
                        let digits = String::from_utf8_lossy(&rtf[end..at]);
                        digits.trim().parse::<i32>().ok()
                    };
                    if word == b"uc" {
                        stand_ins = number()
                            .and_then(|n| usize::try_from(n).ok())
                            .unwrap_or(1)
                            .min(4);
                    }
                    if word == b"u" && !hidden {
                        // A unicode character, then the plain characters (or `\'xx`) that stand in for it. Numbers over 32767 are
                        // written as negative ones.
                        if let Some(n) = number().filter(|n| *n != 32 && *n != 160) {
                            let code = if n < 0 { n + 65536 } else { n };
                            let shown = u32::try_from(code).ok().and_then(char::from_u32);
                            if !event(RtfEvent::Visible(shown.unwrap_or('\u{fffd}'))) {
                                return;
                            }
                        }
                        for _ in 0..stand_ins {
                            if rtf.get(at..).is_some_and(|r| r.starts_with(b"\\'")) {
                                at += 4;
                            } else {
                                at += 1;
                            }
                        }
                    }
                    i = at.min(rtf.len());
                } else if next == b'\'' {
                    if !hidden {
                        let hex = rtf.get(i + 2..i + 4).unwrap_or(&[]);
                        let value = std::str::from_utf8(hex)
                            .ok()
                            .and_then(|h| u8::from_str_radix(h, 16).ok());
                        if let Some(v) = value.filter(|v| *v != 0xa0 && (visible(*v) || *v >= 0x80))
                        {
                            if !event(RtfEvent::Visible(windows_1252(v))) {
                                return;
                            }
                        }
                    }
                    i += 4;
                } else {
                    // `\\`, `\{`, `\}` are visible characters; `\~` (a hard space), `\-`, `\_` and the like are not. A backslash
                    // before a new line is a line break.
                    if !hidden {
                        let go = if matches!(next, b'\\' | b'{' | b'}') {
                            event(RtfEvent::Visible(char::from(next)))
                        } else if matches!(next, b'\n' | b'\r') {
                            event(RtfEvent::LineBreak)
                        } else {
                            true
                        };
                        if !go {
                            return;
                        }
                    }
                    i += 2;
                }
            }
            _ => {
                if !skipping.last().copied().unwrap_or(false)
                    && visible(b)
                    && !event(RtfEvent::Visible(char::from(b)))
                {
                    return;
                }
                i += 1;
            }
        }
    }
}

/// Whether the text of one text element (the `rtf_data` ProPresenter keeps, or plain text) shows at least one character:
/// RTF control words, font and colour tables, spaces and line breaks do not count.
pub fn rtf_has_visible_text(rtf: &[u8]) -> bool {
    let mut found = false;
    walk_rtf(rtf, |event| {
        found = matches!(event, RtfEvent::Visible(_));
        !found
    });
    found
}

/// How many lines of text one text element shows: the stretches between line breaks that have a visible character in them
/// (an empty line, a trailing line break or a line of spaces is not a line).
pub fn rtf_visible_lines(rtf: &[u8]) -> usize {
    let (mut lines, mut open) = (0, false);
    walk_rtf(rtf, |event| {
        match event {
            RtfEvent::Visible(_) => open = true,
            RtfEvent::LineBreak => {
                lines += usize::from(open);
                open = false;
            }
        }
        true
    });
    lines + usize::from(open)
}

/// The words of a text, for comparing slides: its letters and digits in lower case, nothing else (so a line break, a quote mark or
/// capitals never make two slides differ). ProPresenter's API gives a slide's text plainly, the song file as RTF; both come out the
/// same.
pub fn words_of(text: &[u8]) -> String {
    let mut words = String::new();
    walk_rtf(text, |event| {
        if let RtfEvent::Visible(c) = event {
            words.extend(c.to_lowercase().filter(|c| c.is_alphanumeric()));
        }
        true
    });
    words
}

/// The first letter a text shows.
fn first_letter(text: &[u8]) -> Option<char> {
    let mut letter = None;
    walk_rtf(text, |event| {
        if let RtfEvent::Visible(c) = event {
            letter = Some(c).filter(|c| c.is_alphabetic());
        }
        letter.is_none()
    });
    letter
}

/// The character a byte of an RTF `\'xx` stands for (Windows-1252; only the letters differ from Latin-1 in a way that matters).
fn windows_1252(byte: u8) -> char {
    match byte {
        0x8a => 'Š',
        0x8c => 'Œ',
        0x8e => 'Ž',
        0x9a => 'š',
        0x9c => 'œ',
        0x9e => 'ž',
        0x9f => 'Ÿ',
        0x80..=0x9f => '\'',
        _ => char::from(byte),
    }
}

fn read_music(message: &[u8]) -> Music {
    let Some(recs) = records(message) else {
        return Music::default();
    };
    let key = |n: u32| first(message, &recs, n).and_then(KeyScale::from_message);
    Music {
        original_text: first(message, &recs, 1).map(text).unwrap_or_default(),
        user_text: first(message, &recs, 2).map(text).unwrap_or_default(),
        original: key(3),
        user: key(4),
    }
}

impl Song {
    /// Reads a song file. `Err` when it is not a protobuf message with the parts of a presentation.
    pub fn read(data: &[u8]) -> Result<Self, ProError> {
        let recs = records(data).ok_or(ProError::NotASong)?;
        let mut song = Self {
            name: String::new(),
            uuid: String::new(),
            groups: Vec::new(),
            arrangements: Vec::new(),
            selected: None,
            music: Music::default(),
            multitracks_id: None,
        };
        let mut cues: HashMap<String, Vec<Vec<u8>>> = HashMap::new();
        let mut group_cues: Vec<(usize, Vec<String>)> = Vec::new();
        for rec in recs.iter().filter(|r| r.wire == 2) {
            let body = payload(data, rec);
            match rec.number {
                2 => song.uuid = uuid_text(body).ok_or(ProError::NotASong)?,
                3 => song.name = text(body),
                10 => song.selected = uuid_text(body).filter(|u| !u.is_empty()),
                11 => {
                    let arecs = records(body).ok_or(ProError::NotASong)?;
                    song.arrangements.push(Arrangement {
                        uuid: first(body, &arecs, 1)
                            .and_then(uuid_text)
                            .ok_or(ProError::NotASong)?,
                        name: first(body, &arecs, 2).map(text).unwrap_or_default(),
                        group_ids: arecs
                            .iter()
                            .filter(|r| r.number == 3 && r.wire == 2)
                            .filter_map(|r| uuid_text(payload(body, r)))
                            .collect(),
                    });
                }
                12 => {
                    let grecs = records(body).ok_or(ProError::NotASong)?;
                    let group = first(body, &grecs, 1).ok_or(ProError::NotASong)?;
                    let inner = records(group).ok_or(ProError::NotASong)?;
                    let ids: Vec<String> = grecs
                        .iter()
                        .filter(|r| r.number == 2 && r.wire == 2)
                        .filter_map(|r| uuid_text(payload(body, r)))
                        .collect();
                    group_cues.push((song.groups.len(), ids.clone()));
                    song.groups.push(Group {
                        uuid: first(group, &inner, 1)
                            .and_then(uuid_text)
                            .ok_or(ProError::NotASong)?,
                        name: first(group, &inner, 2).map(text).unwrap_or_default(),
                        cue_ids: ids,
                        cue_has_text: Vec::new(),
                        cue_lines: Vec::new(),
                        signature: Vec::new(),
                    });
                }
                13 => {
                    let crecs = records(body).ok_or(ProError::NotASong)?;
                    if let Some(id) = first(body, &crecs, 1).and_then(uuid_text) {
                        cues.insert(id.to_ascii_lowercase(), cue_texts(body));
                    }
                }
                21 => {
                    let lrecs = records(body).ok_or(ProError::NotASong)?;
                    song.multitracks_id = lrecs
                        .iter()
                        .find(|r| r.number == 1 && r.wire == 0)
                        .and_then(|r| varint_at(body, r.body))
                        .map(|(v, _)| v)
                        .filter(|v| *v > 0 && *v < (1 << 63));
                }
                23 => song.music = read_music(body),
                _ => {}
            }
        }
        for (index, ids) in group_cues {
            song.groups[index].signature = ids
                .iter()
                .map(|id| {
                    cues.get(&id.to_ascii_lowercase())
                        .cloned()
                        .unwrap_or_default()
                })
                .collect();
            song.groups[index].cue_has_text = song.groups[index]
                .signature
                .iter()
                .map(|texts| texts.iter().any(|rtf| rtf_has_visible_text(rtf)))
                .collect();
            song.groups[index].cue_lines = song.groups[index]
                .signature
                .iter()
                .map(|texts| {
                    texts
                        .iter()
                        .map(|rtf| rtf_visible_lines(rtf))
                        .max()
                        .unwrap_or(0)
                })
                .collect();
        }
        if song.uuid.is_empty() && song.groups.is_empty() && song.arrangements.is_empty() {
            return Err(ProError::NotASong);
        }
        Ok(song)
    }

    fn group(&self, uuid: &str) -> Option<&Group> {
        self.groups.iter().find(|g| same(&g.uuid, uuid))
    }

    /// The usual number of lines of text on a slide that has text (the commonest count; the smaller one when two tie), which says
    /// which Lyrics Bus template of Playback fits the file (1, 2 or 4 lines). `None` when no slide has text.
    pub fn usual_lines(&self) -> Option<usize> {
        let mut counts: std::collections::BTreeMap<usize, usize> =
            std::collections::BTreeMap::new();
        for group in &self.groups {
            for (lines, has_text) in group.cue_lines.iter().zip(&group.cue_has_text) {
                if *has_text && *lines > 0 {
                    *counts.entry(*lines).or_default() += 1;
                }
            }
        }
        counts
            .into_iter()
            .max_by_key(|(lines, count)| (*count, std::cmp::Reverse(*lines)))
            .map(|(lines, _)| lines)
    }

    /// The arrangement the file has selected.
    pub fn selected_arrangement(&self) -> Option<&Arrangement> {
        let selected = self.selected.as_deref()?;
        self.arrangements.iter().find(|a| same(&a.uuid, selected))
    }

    /// The names of the groups of an arrangement, in order (a blank group has a blank name).
    pub fn arrangement_group_names(&self, arrangement: &Arrangement) -> Vec<String> {
        arrangement
            .group_ids
            .iter()
            .filter_map(|id| self.group(id).map(|g| g.name.clone()))
            .collect()
    }

    /// Whether the selected arrangement plays exactly these sections (same groups by name, same order) and, when the key can
    /// be understood, is in this key. This is "the copy already says what Playback plays now".
    pub fn already_plays(&self, sections: &[String], key: Option<&str>) -> bool {
        self.already_plays_with(sections, &[], key)
    }

    /// [`Self::already_plays`] for a copy whose arrangement was built from Playback's lyric cues (`cues`: their slide numbers in time
    /// order, empty when the song has none): then the arrangement to compare with is the cue sequence's, not the section names.
    pub fn already_plays_with(&self, sections: &[String], cues: &[u32], key: Option<&str>) -> bool {
        self.already_plays_cued(sections, CopyCues::numbers(cues), key)
    }

    /// [`Self::already_plays_with`] with everything known of the cues.
    pub fn already_plays_cued(
        &self,
        sections: &[String],
        cues: CopyCues<'_>,
        key: Option<&str>,
    ) -> bool {
        let Some(selected) = self.selected_arrangement() else {
            return false;
        };
        let have: Vec<String> = self
            .arrangement_group_names(selected)
            .iter()
            .map(|n| normalise(n))
            .collect();
        if have.len() != selected.group_ids.len() {
            return false;
        }
        let (mapping, from_cues) = resolve_cued(self, sections, cues);
        let mapping = from_cues.then_some(mapping);
        let want: Vec<String> = match &mapping {
            Some(mapping) => mapping
                .iter()
                .map(|m| normalise(m.group_name.as_deref().unwrap_or_default()))
                .collect(),
            None => {
                // A copy that reuses a similar group (Chorus 2 -> Chorus) is the same copy next time: compare with the groups the
                // names resolve to when every one of them does.
                let resolved = resolve(self, sections);
                if resolved.iter().all(Mapped::is_mapped) {
                    resolved
                        .iter()
                        .map(|m| normalise(m.group_name.as_deref().unwrap_or_default()))
                        .collect()
                } else {
                    sections.iter().map(|s| section_key(s)).collect()
                }
            }
        };
        if have != want || want.is_empty() {
            return false;
        }
        // Names are not enough when several groups share one: The Christ And Cornerstone's two Bridges. A copy built from the section
        // names plays the first Bridge twice, the cues play both, and the two lists read the same by name. When the cues give the
        // groups themselves, the copy must play those very groups (a copy older than the cue-built arrangement is made again).
        if let Some(mapping) = &mapping {
            let ids: Option<Vec<&str>> = mapping.iter().map(|m| m.group_uuid.as_deref()).collect();
            if let Some(ids) = ids {
                if ids.len() != selected.group_ids.len()
                    || !ids
                        .iter()
                        .zip(&selected.group_ids)
                        .all(|(want, have)| want.eq_ignore_ascii_case(have))
                {
                    return false;
                }
            }
        }
        match key.and_then(parse_key) {
            Some(wanted) => self.music.user == Some(wanted),
            None => true,
        }
    }
}

// ---- mapping the sections ---------------------------------------------------------------------------------------------

/// Lower case, letters and digits only.
pub fn normalise(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// A Playback section name as compared with a group name: the same, and "Count Off" is the group with a blank name.
fn section_key(section: &str) -> String {
    let n = normalise(section);
    if n == "countoff" {
        String::new()
    } else {
        n
    }
}

/// How a section was matched to a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// In the same place as the same name in the song's own `Full` arrangement.
    Full,
    /// The only group with that name (or, for Count Off, the only blank group).
    Only,
    /// Several groups have that name and say the same thing: the one in the same turn.
    Identical,
    /// Several groups have that name and they differ: one is guessed (see [`Guess`]) and the person checks it in ProPresenter.
    Guessed,
    /// Count Off, and the file has no blank group (a song ProPresenter's own MultiTracks import made): the copy gets a new blank
    /// group with one blank slide at its start, so that Count Off is slide 0 as Playback's lyric cues assume.
    AddedCountOff,
    /// AG-24 item 3b rule 3: no group has that name, but the file is the right song and a group of a similar name does (`Chorus 2`
    /// -> `Chorus`, see [`similar_groups`]). Only used where there would be `Missing`; the person checks the words in the preview.
    Similar,
    /// No group has that name.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapped {
    /// The section as Playback names it.
    pub section: String,
    pub how: How,
    /// The group's uuid (original, not remapped); `None` for `Missing` and `AddedCountOff` (a group the copy makes).
    pub group_uuid: Option<String>,
    /// The group's name as the song has it.
    pub group_name: Option<String>,
    /// Set for `Guessed`: which group of the same name was taken and why.
    pub guess: Option<Guess>,
}

/// Which rule picked the group of a guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuessRule {
    /// The Nth use takes the Nth group of that name, in the order the song has them.
    InOrder,
    /// Playback uses the name once more than the song has groups: the extra use takes the last group again.
    LastReused,
    /// Playback uses the name at least twice more than the song has groups: the groups are used in turn, round and round.
    RepeatInTurn,
}

impl GuessRule {
    pub fn word(self) -> &'static str {
        match self {
            Self::InOrder => "in_order",
            Self::LastReused => "last_reused",
            Self::RepeatInTurn => "repeat_in_turn",
        }
    }
}

/// A section that fits more than one group of the song and was given one of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guess {
    /// Which use of this name in Playback's list it is, from 1.
    pub position: usize,
    /// How many times Playback uses the name.
    pub uses: usize,
    /// Which of the song's groups with that name was taken, from 1.
    pub group_index: usize,
    /// How many groups of the song have that name.
    pub groups: usize,
    pub rule: GuessRule,
}

/// `1st`, `2nd`, `3rd`, `4th`, `11th`, `21st`.
pub fn ordinal(n: usize) -> String {
    let suffix = match (n % 100, n % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

impl Guess {
    /// The plain sentence for the person: which group was taken, and the rule.
    pub fn words(&self, section: &str, group_name: &str) -> String {
        let group = if group_name.is_empty() {
            format!("the {} blank-named group", ordinal(self.group_index))
        } else {
            format!("the {} \"{group_name}\" group", ordinal(self.group_index))
        };
        let why = match self.rule {
            GuessRule::InOrder => "The song's groups with that name are used in the order the song has them.",
            GuessRule::LastReused => "Playback uses the name once more than the song has groups, so the last group is used again.",
            GuessRule::RepeatInTurn => "Playback uses the name more often than the song has groups, so the groups are used in turn, round and round.",
        };
        format!(
            "{section} ({} use) uses {group}: check it in ProPresenter. {why}",
            ordinal(self.position)
        )
    }
}

impl Mapped {
    /// `Full` is exact; everything else that maps needs a line in the preview.
    pub fn is_exact(&self) -> bool {
        self.how == How::Full
    }

    pub fn is_mapped(&self) -> bool {
        matches!(
            self.how,
            How::Full
                | How::Only
                | How::Identical
                | How::Guessed
                | How::AddedCountOff
                | How::Similar
        )
    }

    /// The plain sentence for a group that is used in place of the one the section names (`None` for every other match).
    pub fn similar_words(&self) -> Option<String> {
        if self.how != How::Similar {
            return None;
        }
        let group = self.group_name.as_deref().unwrap_or_default();
        let lyrics = {
            let word = parts(&self.section).0;
            ["verse", "bridge", "tag", "outro", "ending"]
                .iter()
                .any(|w| word.starts_with(w))
        };
        Some(format!(
            "{} is not in this song's file: {} is used instead.{}",
            self.section,
            group,
            if lyrics { " Check the words." } else { "" }
        ))
    }

    /// Whether a group of another name was used for this section, so the file is only partly the song as Playback names it.
    pub fn is_similar(&self) -> bool {
        self.how == How::Similar
    }
}

/// The same mapping with every [`How::Similar`] given back as [`How::Missing`]: for a file nobody has confirmed is the right song.
pub fn without_similar(mut mapping: Vec<Mapped>) -> Vec<Mapped> {
    for m in &mut mapping {
        if m.how == How::Similar {
            m.how = How::Missing;
            m.group_uuid = None;
            m.group_name = None;
        }
    }
    mapping
}

/// `chorus2b` -> (`chorus`, Some(2), `b`): a normalised name as its word, its number and what follows the number.
fn parts(normalised: &str) -> (String, Option<u32>, String) {
    let n = normalise(normalised);
    let word: String = n.chars().take_while(char::is_ascii_alphabetic).collect();
    let rest = &n[word.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let suffix = rest[digits.len()..].to_string();
    (word, digits.parse().ok(), suffix)
}

/// Names that mean the same (rule d of the order). The first list is wordless sections, the others carry words.
const SAME_MEANING: [(&[&str], bool); 4] = [
    (&["prechorus", "pre", "lift"], false),
    (&["chorus", "refrain"], false),
    (&["outro", "ending", "tag"], false),
    (
        &[
            "intro",
            "interlude",
            "instrumental",
            "turnaround",
            "break",
            "solo",
        ],
        true,
    ),
];

/// A section or group name without its number, and names that mean the same as one: `Chorus 2` and `Refrain` are `chorus`.
pub(crate) fn base_word(name: &str) -> String {
    let word = parts(name).0;
    SAME_MEANING
        .iter()
        .find(|(names, _)| names.contains(&word.as_str()))
        .map_or(word, |(names, _)| names[0].to_string())
}

/// The groups (by index) of `song` that stand in for a section no group is named after, in the fixed order of AG-24 rule 3, or an
/// empty list when none is similar. The first rule that has a hit decides; the answer depends on the names only.
///   a. same word, same number, another suffix (`Verse 1a` -> `Verse 1`);
///   b. same word without a number (`Chorus 2` -> `Chorus`), and the reverse (`Chorus` -> `Chorus 1`: the lowest number);
///   c. same word, the nearest lower number, else the nearest higher one (`Chorus 3` -> `Chorus 2`);
///   d. the short fixed list of names that mean the same ([`SAME_MEANING`]); a wordless section never takes a group with lyrics.
/// No text matching beyond that.
pub fn similar_groups(song: &Song, section: &str) -> Vec<usize> {
    let (word, number, suffix) = parts(section);
    if word.is_empty() {
        return Vec::new();
    }
    let groups: Vec<(usize, String, Option<u32>, String)> = song
        .groups
        .iter()
        .enumerate()
        .map(|(j, g)| {
            let (w, n, x) = parts(&g.name);
            (j, w, n, x)
        })
        .collect();
    let same_word: Vec<&(usize, String, Option<u32>, String)> =
        groups.iter().filter(|g| g.1 == word).collect();
    let ids = |list: Vec<&(usize, String, Option<u32>, String)>| -> Vec<usize> {
        list.iter().map(|g| g.0).collect()
    };
    // a
    if let Some(n) = number {
        let hit: Vec<_> = same_word
            .iter()
            .copied()
            .filter(|g| g.2 == Some(n) && g.3 != suffix)
            .collect();
        if !hit.is_empty() {
            return ids(hit);
        }
        // b: without the number
        let hit: Vec<_> = same_word
            .iter()
            .copied()
            .filter(|g| g.2.is_none())
            .collect();
        if !hit.is_empty() {
            return ids(hit);
        }
        // c: the nearest lower number, else the nearest higher
        let numbered: Vec<_> = same_word
            .iter()
            .copied()
            .filter(|g| g.2.is_some())
            .collect();
        let lower = numbered.iter().filter_map(|g| g.2).filter(|&m| m < n).max();
        let pick = lower.or_else(|| numbered.iter().filter_map(|g| g.2).filter(|&m| m > n).min());
        if let Some(pick) = pick {
            return ids(numbered.into_iter().filter(|g| g.2 == Some(pick)).collect());
        }
    } else {
        // b, the reverse: the lowest number
        let numbered: Vec<_> = same_word
            .iter()
            .copied()
            .filter(|g| g.2.is_some())
            .collect();
        if let Some(lowest) = numbered.iter().filter_map(|g| g.2).min() {
            return ids(numbered
                .into_iter()
                .filter(|g| g.2 == Some(lowest))
                .collect());
        }
    }
    // d
    let Some((list, wordless)) = SAME_MEANING
        .iter()
        .find(|(list, _)| list.contains(&word.as_str()))
    else {
        return Vec::new();
    };
    for name in list.iter().filter(|name| **name != word) {
        let found: Vec<_> = groups
            .iter()
            .filter(|g| g.1 == *name)
            .filter(|g| {
                // A wordless section never takes a group with lyrics.
                !*wordless || !song.groups[g.0].cue_has_text.iter().any(|t| *t)
            })
            .collect();
        if found.is_empty() {
            continue;
        }
        let want = number;
        let exact: Vec<_> = found.iter().copied().filter(|g| g.2 == want).collect();
        if !exact.is_empty() {
            return ids(exact);
        }
        let lowest = found.iter().filter_map(|g| g.2).min();
        let first: Vec<_> = found.iter().copied().filter(|g| g.2 == lowest).collect();
        return ids(first);
    }
    Vec::new()
}

/// The section names that could not be mapped (without repeats).
pub fn unmapped_names(map: &[Mapped]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in map.iter().filter(|m| !m.is_mapped()) {
        let label = format!("{} (no group has that name)", entry.section);
        if !out.contains(&label) {
            out.push(label);
        }
    }
    out
}

/// The pairs `(i, j)` with `a[i] == b[j]` that Python's `difflib.SequenceMatcher(None, a, b, autojunk=False)` puts in its
/// "equal" blocks: repeatedly the longest block (the first one, in `a` and then in `b`, when several are as long), then the
/// same on each side of it.
fn matching_pairs(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    let mut b2j: HashMap<&str, Vec<usize>> = HashMap::new();
    for (j, item) in b.iter().enumerate() {
        b2j.entry(item.as_str()).or_default().push(j);
    }
    let longest = |alo: usize, ahi: usize, blo: usize, bhi: usize| -> (usize, usize, usize) {
        let (mut best_i, mut best_j, mut best_k) = (alo, blo, 0usize);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for (i, item) in a.iter().enumerate().take(ahi).skip(alo) {
            let mut next: HashMap<usize, usize> = HashMap::new();
            if let Some(js) = b2j.get(item.as_str()) {
                for &j in js {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = j2len.get(&j.wrapping_sub(1)).copied().unwrap_or(0) + 1;
                    next.insert(j, k);
                    if k > best_k {
                        best_i = i + 1 - k;
                        best_j = j + 1 - k;
                        best_k = k;
                    }
                }
            }
            j2len = next;
        }
        (best_i, best_j, best_k)
    };
    let mut pairs = Vec::new();
    let mut queue = vec![(0usize, a.len(), 0usize, b.len())];
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest(alo, ahi, blo, bhi);
        if k == 0 {
            continue;
        }
        pairs.extend((0..k).map(|d| (i + d, j + d)));
        if alo < i && blo < j {
            queue.push((alo, i, blo, j));
        }
        if i + k < ahi && j + k < bhi {
            queue.push((i + k, ahi, j + k, bhi));
        }
    }
    pairs
}

/// Matches Playback's section names (in playing order, repeats as separate entries, "Count Off" included) to the groups of
/// `song`. First by laying the names alongside the song's own `Full` arrangement (longest matching runs), then by the one group
/// with that name. When several groups have the name and they differ, one is guessed ([`How::Guessed`], with its [`Guess`]):
/// the person checks it in ProPresenter. A name no group has stays [`How::Missing`].
pub fn resolve(song: &Song, sections: &[String]) -> Vec<Mapped> {
    let gname: Vec<String> = song.groups.iter().map(|g| normalise(&g.name)).collect();
    // The Full arrangement as (group index) per entry; an entry naming no group is left out.
    let full: Vec<usize> = song
        .arrangements
        .iter()
        .find(|a| a.name == "Full")
        .map(|a| {
            a.group_ids
                .iter()
                .filter_map(|id| song.groups.iter().position(|g| same(&g.uuid, id)))
                .collect()
        })
        .unwrap_or_default();
    let fn_names: Vec<String> = full.iter().map(|&g| gname[g].clone()).collect();
    let wanted: Vec<String> = sections.iter().map(|s| normalise(s)).collect();
    let mut chosen: Vec<Option<(usize, How)>> = vec![None; sections.len()];
    for (i, j) in matching_pairs(&wanted, &fn_names) {
        chosen[i] = Some((full[j], How::Full));
    }
    // How many times Playback uses each name (all uses, also the ones `Full` already placed).
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for name in &wanted {
        *uses.entry(name.as_str()).or_insert(0) += 1;
    }
    let mut guesses: Vec<Option<Guess>> = vec![None; sections.len()];
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for (i, name) in wanted.iter().enumerate() {
        let turn = {
            let count = seen.entry(name.as_str()).or_insert(0);
            let turn = *count;
            *count += 1;
            turn
        };
        if chosen[i].is_some() {
            continue;
        }
        let blank = name == "countoff";
        let candidates: Vec<usize> = gname
            .iter()
            .enumerate()
            .filter(|(_, g)| if blank { g.is_empty() } else { *g == name })
            .map(|(j, _)| j)
            .collect();
        chosen[i] = Some(match candidates.as_slice() {
            // A file with no blank group: only the FIRST section may be Count Off, and the copy then makes the blank group.
            [] if blank && i == 0 => (usize::MAX, How::AddedCountOff),
            [] if blank => (usize::MAX, How::Missing),
            [] => {
                let similar = similar_groups(song, &sections[i]);
                match similar.as_slice() {
                    [] => (usize::MAX, How::Missing),
                    [only] => (*only, How::Similar),
                    many => (
                        guess_group(
                            &full,
                            many,
                            turn,
                            uses.get(name.as_str()).copied().unwrap_or(1),
                        )
                        .0,
                        How::Similar,
                    ),
                }
            }
            [only] => (*only, How::Only),
            many => {
                let first_sig = &song.groups[many[0]].signature;
                if many.iter().all(|&j| &song.groups[j].signature == first_sig) {
                    (many[turn.min(many.len() - 1)], How::Identical)
                } else {
                    let (at, guess) = guess_group(
                        &full,
                        many,
                        turn,
                        uses.get(name.as_str()).copied().unwrap_or(1),
                    );
                    guesses[i] = Some(guess);
                    (at, How::Guessed)
                }
            }
        });
    }
    sections
        .iter()
        .zip(chosen)
        .zip(guesses)
        .map(|((section, found), guess)| {
            let (index, how) = found.unwrap_or((usize::MAX, How::Missing));
            let group = song.groups.get(index);
            Mapped {
                section: section.clone(),
                how,
                group_uuid: group.map(|g| g.uuid.clone()),
                // The group a copy makes for Count Off has a blank name, like every blank Count Off group.
                group_name: group
                    .map(|g| g.name.clone())
                    .or_else(|| (how == How::AddedCountOff).then(String::new)),
                guess,
            }
        })
        .collect()
}

/// Playback's lyric cues of a song as the arrangement of its copy is built from them.
#[derive(Debug, Clone, Copy)]
pub struct CopyCues<'a> {
    /// The slide numbers in time order (empty: none known).
    pub slides: &'a [u32],
    /// The same cues with their times and the sections of the arrangement; `None` when only the numbers are known.
    pub timed: Option<crate::follow::TimedCues<'a>>,
}

impl<'a> CopyCues<'a> {
    /// The slide numbers alone.
    pub fn numbers(slides: &'a [u32]) -> Self {
        Self {
            slides,
            timed: None,
        }
    }
}

/// The arrangement the copy gets: Playback's lyric cues as the groups they name, in the order they are cued (BUILD-20, root cause R4).
///
/// A copy built from the section NAMES loses which group is meant when several groups share a name: The Christ And Cornerstone's
/// two Bridge groups came out as the first Bridge twice, and 8 cues had no entry. A cue names its slide, a slide is in exactly one
/// group, so the cue sequence is the arrangement: groups in the order they are cued, a group cued again after another (or from its
/// first slide again) as a repeat, a group no cue uses left out. A group no Playback section is named after is a cut section's
/// (The Christ And Cornerstone's Intro, cued inside Verse 1): its cues are left out too. Count Off is always the first entry.
///
/// `slides` are the cues' slide numbers in time order. `None` (the section names are used) when there are fewer than
/// [`crate::follow::MIN_CUES`] cues or their numbers do not fit the file (see [`crate::follow::walk::shifts`]).
pub fn resolve_by_cues(song: &Song, sections: &[String], slides: &[u32]) -> Option<Vec<Mapped>> {
    resolve_by_cued(song, sections, CopyCues::numbers(slides))
}

/// [`resolve_by_cues`] with everything known of the cues. With their times they are read as the follower reads them (AG-35): on the
/// played clock, a repeated piece both times, and with the slide numbers the follower settles on ([`crate::follow::walk::settle`]).
fn resolve_by_cued(song: &Song, sections: &[String], cues: CopyCues<'_>) -> Option<Vec<Mapped>> {
    use crate::follow::{file_groups, FileGroup};
    if cues.slides.len() < crate::follow::MIN_CUES || sections.is_empty() {
        return None;
    }
    let mut groups = file_groups(song);
    let blank = song
        .groups
        .iter()
        .position(|g| normalise(&g.name).is_empty());
    // A file with no blank group gets one in front, with one blank slide: Count Off is slide 0 as Playback's cues assume.
    if blank.is_none() {
        groups.insert(
            0,
            FileGroup {
                uuid: String::new(),
                name: String::new(),
                cues: 1,
                has_text: vec![false],
                lines: vec![0],
            },
        );
    }
    let blank_group = blank.unwrap_or(0);
    let entries = cue_entries(&groups, blank_group, sections, cues)?;
    let made_blank = blank.is_none();
    Some(
        entries
            .into_iter()
            .map(|group| {
                // With a blank group made by the copy, its index in `groups` is one more than in the song's own list.
                let own = if made_blank {
                    group.checked_sub(1)
                } else {
                    Some(group)
                };
                let found = own.and_then(|g| song.groups.get(g));
                let name = groups[group].name.clone();
                Mapped {
                    section: if name.trim().is_empty() {
                        "Count Off".to_string()
                    } else {
                        name.clone()
                    },
                    how: if found.is_none() {
                        How::AddedCountOff
                    } else {
                        How::Full
                    },
                    group_uuid: found.map(|g| g.uuid.clone()),
                    group_name: Some(name),
                    guess: None,
                }
            })
            .collect(),
    )
}

/// The arrangement entries (indexes into `groups`) [`resolve_by_cues`] builds from the cue sequence: ONE place for the rule, so
/// the follower can ask how many entries a copy made for the CURRENT sections and cues has (BUILD-25B) and cannot disagree with
/// the add. `groups` is the file's groups with a blank one (`blank_group`) in them; `None` when the numbers do not fit the file.
pub(crate) fn cue_entries(
    groups: &[crate::follow::FileGroup],
    blank_group: usize,
    sections: &[String],
    cues: CopyCues<'_>,
) -> Option<Vec<usize>> {
    use crate::follow::{slides_played, walk, CueProblem, SongMap, MAX_EXTRA_CUES};
    let map = SongMap::new(groups.to_vec(), Vec::new()).ok()?;
    let slides = cues.slides;
    let raws: Vec<usize> = match cues.timed.map(|song| slides_played(&map, song)) {
        Some(Ok(raws)) => raws,
        // Which slides the numbers mean is not known: the section names say more than a guess.
        Some(Err(CueProblem::Divided | CueProblem::AddedText)) => return None,
        // The numbers alone, in the order they come.
        None | Some(Err(_)) => {
            let total = map.cue_total();
            let numbered = *slides.iter().max()? as usize + 1;
            if numbered > total || total - numbered > MAX_EXTRA_CUES {
                return None;
            }
            let mut distinct = slides.to_vec();
            distinct.sort_unstable();
            distinct.dedup();
            let shift = walk::shifts(&map, &distinct, total - numbered)?;
            slides
                .iter()
                .map(|s| *s as usize + shift.get(s).copied().unwrap_or(0))
                .collect()
        }
    };
    let named: std::collections::HashSet<String> =
        sections.iter().map(|s| section_key(s)).collect();
    let mut entries: Vec<usize> = Vec::new();
    let mut last: Option<(usize, usize)> = None;
    for raw in raws {
        let Some(group) = map.group_of_raw(raw) else {
            continue;
        };
        if group != blank_group && !named.contains(&normalise(&map.groups()[group].name)) {
            continue;
        }
        let again = match last {
            Some((before, at)) => {
                before != group || raw < at || (raw == at && map.groups()[group].cues == 1)
            }
            None => true,
        };
        if again {
            entries.push(group);
        }
        last = Some((group, raw));
    }
    if entries.first() != Some(&blank_group) {
        entries.insert(0, blank_group);
    }
    Some(entries)
}

/// [`resolve`], or the cue sequence's arrangement ([`resolve_by_cues`]) when the song has cues that fit the file. The flag says which.
pub fn resolve_for(song: &Song, sections: &[String], cues: &[u32]) -> (Vec<Mapped>, bool) {
    resolve_cued(song, sections, CopyCues::numbers(cues))
}

/// [`resolve_for`] with everything known of the cues.
pub fn resolve_cued(song: &Song, sections: &[String], cues: CopyCues<'_>) -> (Vec<Mapped>, bool) {
    if let Some(mapping) = resolve_by_cued(song, sections, cues) {
        return (mapping, true);
    }
    let by_names = resolve(song, sections);
    // The cues do not say which slides they mean, and the names do not fit either: the order of the numbers is still a copy to click.
    if cues.timed.is_some() && !by_names.iter().all(Mapped::is_mapped) {
        if let Some(mapping) = resolve_by_cues(song, sections, cues.slides) {
            return (mapping, true);
        }
    }
    (by_names, false)
}

/// Which of several groups with one name the `turn`th use (from 0) of that name takes, when Playback uses the name `uses`
/// times in all. The groups are taken in the order the song's own `Full` arrangement first plays them when it plays every one
/// of them, else in the song's group order. With no more uses than groups the Nth use takes the Nth group; with exactly one use
/// too many the extra use takes the last group again (A, B, B); with two or more too many the groups go round and round
/// (A, B, A, B, A).
fn guess_group(full: &[usize], candidates: &[usize], turn: usize, uses: usize) -> (usize, Guess) {
    let first_in_full = |g: usize| full.iter().position(|&f| f == g);
    let mut ordered: Vec<usize> = candidates.to_vec();
    if ordered.iter().all(|&g| first_in_full(g).is_some()) {
        ordered.sort_by_key(|&g| first_in_full(g));
    }
    let groups = ordered.len();
    let extra = uses.saturating_sub(groups);
    let (slot, rule) = match extra {
        0 => (turn, GuessRule::InOrder),
        1 if turn < groups => (turn, GuessRule::InOrder),
        1 => (groups - 1, GuessRule::LastReused),
        _ => (turn % groups, GuessRule::RepeatInTurn),
    };
    (
        ordered[slot],
        Guess {
            position: turn + 1,
            uses,
            group_index: slot + 1,
            groups,
            rule,
        },
    )
}

// ---- making the copy --------------------------------------------------------------------------------------------------

/// What happened to the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    /// Written into the copy (the text as stored).
    Written(String),
    /// Playback has a key but its text is not one StagePilot knows: the song's key was left alone.
    Unknown(String),
    /// Playback gave no key.
    NotGiven,
}

/// What [`build_copy`] gives back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub bytes: Vec<u8>,
    pub mapping: Vec<Mapped>,
    pub key: KeyOutcome,
    /// The new presentation's uuid.
    pub uuid: String,
    /// The song had no blank Count Off group, so the copy has a new one (one blank slide) in front of its groups.
    pub added_count_off: bool,
    /// What each song-information field came to (empty when the request had no metadata): its value and where it comes from.
    pub metadata: Vec<metadata::Resolved>,
}

/// Puts `new` where `number` belongs: replacing the records of that number, or before the first record of a higher number.
fn set_record(records: &mut Vec<(u32, Vec<u8>)>, number: u32, new: Vec<u8>) {
    if let Some(at) = records.iter().position(|(n, _)| *n == number) {
        records[at] = (number, new);
        let mut seen = false;
        records.retain(|(n, _)| {
            if *n != number {
                return true;
            }
            let keep = !seen;
            seen = true;
            keep
        });
        return;
    }
    let at = records
        .iter()
        .position(|(n, _)| *n > number)
        .unwrap_or(records.len());
    records.insert(at, (number, new));
}

/// Adds a record of a repeated field after the last one of that number (or where it belongs).
fn add_record(records: &mut Vec<(u32, Vec<u8>)>, number: u32, new: Vec<u8>) {
    let at = records
        .iter()
        .rposition(|(n, _)| *n == number)
        .map(|p| p + 1)
        .or_else(|| records.iter().position(|(n, _)| *n > number))
        .unwrap_or(records.len());
    records.insert(at, (number, new));
}

fn split(data: &[u8]) -> Option<Vec<(u32, Vec<u8>)>> {
    Some(
        records(data)?
            .iter()
            .map(|r| (r.number, data[r.start..r.end].to_vec()))
            .collect(),
    )
}

fn join(records: &[(u32, Vec<u8>)]) -> Vec<u8> {
    records
        .iter()
        .flat_map(|(_, bytes)| bytes.iter().copied())
        .collect()
}

fn timestamp(seconds: i64) -> Vec<u8> {
    // `Timestamp { int64 seconds = 1; int32 nanos = 2 }` with nanos 0 (not written).
    varint_record(1, u64::try_from(seconds).unwrap_or(0))
}

/// How a copy is asked for.
#[derive(Debug, Clone)]
pub struct CopyRequest<'a> {
    /// The sections Playback plays, in order (repeats included, "Count Off" included).
    pub sections: &'a [String],
    /// Playback's key text.
    pub key: Option<&'a str>,
    /// The new arrangement's name (`Playback`).
    pub arrangement_name: &'a str,
    /// Seconds since the epoch for `last_date_used` and `last_modified_date`.
    pub now: i64,
    /// The song information that may fill what the file leaves blank (AG-19c); `None` writes none.
    pub metadata: Option<&'a metadata::CopyMetadata>,
}

/// Makes the bytes of a copy of `source`: all its arrangements kept, one more added from the sections and selected, the key
/// written in, every uuid new (`new_uuid` gives them; the presentation's own too), fresh dates. The song's name is not changed.
/// Fails (and makes nothing) when a section has no single group, or when the result does not read back as intended.
pub fn build_copy(
    source: &[u8],
    request: &CopyRequest<'_>,
    new_uuid: &mut dyn FnMut() -> String,
) -> Result<Copy, ProError> {
    build_copy_for(source, request, None, new_uuid)
}

/// The presentation's own uuid; `None` when the bytes are no song or it has none.
pub fn presentation_uuid(bytes: &[u8]) -> Option<String> {
    let recs = records(bytes)?;
    uuid_text(first(bytes, &recs, 2)?).filter(|u| !u.is_empty() && u != NIL_UUID)
}

/// The song with its presentation uuid set to `uuid` (the stand-in for ProPresenter: files it made itself).
#[doc(hidden)]
pub fn with_presentation_uuid(bytes: &[u8], uuid: &str) -> Option<Vec<u8>> {
    presentation_uuid(bytes)?;
    let mut top = split(bytes)?;
    set_record(&mut top, 2, len_record(2, &uuid_message(uuid)));
    Some(join(&top))
}

/// The same song as another file: every uuid in it is a new one, nothing else changes.
pub fn with_new_uuids(
    bytes: &[u8],
    new_uuid: &mut dyn FnMut() -> String,
) -> Result<Vec<u8>, ProError> {
    let mut top = split(bytes).ok_or(ProError::NotASong)?;
    remap_top(&mut top, new_uuid)?;
    Ok(join(&top))
}

/// Every uuid of the top-level records replaced by a new one (the same old uuid always by the same new one); the map says which.
fn remap_top(
    top: &mut [(u32, Vec<u8>)],
    new_uuid: &mut dyn FnMut() -> String,
) -> Result<HashMap<String, String>, ProError> {
    let mut map: HashMap<String, String> = HashMap::new();
    for (number, bytes) in top.iter_mut() {
        let rec = records(bytes)
            .and_then(|r| r.into_iter().next())
            .ok_or(ProError::NotASong)?;
        if rec.wire != 2 {
            continue;
        }
        let inner = &bytes[rec.body..rec.end];
        let replaced = if let Some(old) = exact_uuid(inner).filter(|u| *u != NIL_UUID) {
            let new = map
                .entry(old.to_ascii_lowercase())
                .or_insert_with(&mut *new_uuid)
                .clone();
            Some(uuid_message(&new))
        } else {
            remap_uuids(inner, &mut map, new_uuid, 1)
        };
        if let Some(new_payload) = replaced {
            *bytes = len_record(*number, &new_payload);
        }
    }
    Ok(map)
}

/// The licence record (`multi_tracks_licensing`, 21) with its `song_identifier` (field 1) set to `id`; the record's other fields
/// are kept, the record is made when the file has none.
fn set_licence_id(top: &mut Vec<(u32, Vec<u8>)>, id: u64) -> Result<(), ProError> {
    let old = top
        .iter()
        .find(|(n, _)| *n == 21)
        .and_then(|(_, bytes)| records(bytes).map(|r| (bytes.clone(), r)));
    let mut inner = match old {
        Some((bytes, recs)) => match recs.first() {
            Some(rec) => split(&bytes[rec.body..rec.end]).ok_or(ProError::NotASong)?,
            None => Vec::new(),
        },
        None => Vec::new(),
    };
    set_record(&mut inner, 1, varint_record(1, id));
    set_record(top, 21, len_record(21, &join(&inner)));
    Ok(())
}

/// Writes Playback's key into the `music` record (made when the file has none).
fn write_key(top: &mut Vec<(u32, Vec<u8>)>, key: Option<&str>) -> Result<KeyOutcome, ProError> {
    Ok(match key.map(str::trim).filter(|k| !k.is_empty()) {
        None => KeyOutcome::NotGiven,
        Some(text) => match parse_key(text) {
            None => KeyOutcome::Unknown(text.to_string()),
            Some(scale) => {
                let old = top
                    .iter()
                    .find(|(n, _)| *n == 23)
                    .and_then(|(_, bytes)| records(bytes).map(|r| (bytes.clone(), r)));
                let mut music = match old {
                    Some((bytes, recs)) => {
                        let rec = recs.first().ok_or(ProError::NotASong)?;
                        split(&bytes[rec.body..rec.end]).ok_or(ProError::NotASong)?
                    }
                    None => Vec::new(),
                };
                let name = scale.name();
                set_record(&mut music, 2, len_record(2, name.as_bytes()));
                set_record(&mut music, 4, len_record(4, &scale.to_message()));
                set_record(top, 23, len_record(23, &join(&music)));
                KeyOutcome::Written(name)
            }
        },
    })
}

/// The payload of a record kept as `(number, bytes)`: the bytes without the tag and the length.
fn body_of(record: &[u8]) -> Option<&[u8]> {
    let rec = records(record)?.into_iter().next()?;
    Some(&record[rec.body..rec.end])
}

/// The cue (field 13 of the file) with this uuid, as its bytes without the record's own tag and length.
fn cue_payload(top: &[(u32, Vec<u8>)], uuid: &str) -> Option<Vec<u8>> {
    top.iter().filter(|(n, _)| *n == 13).find_map(|(_, bytes)| {
        let inner = body_of(bytes)?;
        let recs = records(inner)?;
        let id = first(inner, &recs, 1).and_then(uuid_text)?;
        same(&id, uuid).then(|| inner.to_vec())
    })
}

/// A blank slide made from `cue`: the same cue with every element of its slide dropped (the text, the shapes), a new uuid for the
/// cue and for each of its actions. What is left is the slide's own background, which is what a blank Count Off slide is.
fn blank_cue(cue: &[u8], new_uuid: &mut dyn FnMut() -> String) -> Option<Vec<u8>> {
    let mut parts = split(cue)?;
    for (number, bytes) in &mut parts {
        match *number {
            1 => *bytes = len_record(1, &uuid_message(&new_uuid())),
            2 => *bytes = len_record(2, b""),
            10 => {
                let rec = records(bytes)?.into_iter().next()?;
                let mut action = split(&bytes[rec.body..rec.end])?;
                for (n, inner) in &mut action {
                    if *n == 1 {
                        *inner = len_record(1, &uuid_message(&new_uuid()));
                    } else if *n == 23 {
                        let rec = records(inner)?.into_iter().next()?;
                        let mut slide = split(&inner[rec.body..rec.end])?;
                        for (sn, sbytes) in &mut slide {
                            if *sn != 2 {
                                continue;
                            }
                            let rec = records(sbytes)?.into_iter().next()?;
                            let mut presentation = split(&sbytes[rec.body..rec.end])?;
                            for (pn, pbytes) in &mut presentation {
                                if *pn != 1 {
                                    continue;
                                }
                                let rec = records(pbytes)?.into_iter().next()?;
                                let mut base = split(&pbytes[rec.body..rec.end])?;
                                base.retain(|(bn, _)| *bn != 1);
                                *pbytes = len_record(1, &join(&base));
                            }
                            *sbytes = len_record(2, &join(&presentation));
                        }
                        *inner = len_record(23, &join(&slide));
                    }
                }
                *bytes = len_record(10, &join(&action));
            }
            _ => {}
        }
    }
    Some(join(&parts))
}

/// Puts a new blank group with ONE blank slide in front of the song's groups and returns the group's uuid. The group looks like
/// the song's first group (its colour and the rest of what it carries stay), has a blank name and one new cue made by
/// [`blank_cue`] from the first slide of the song. `top` must already hold the copy's own (new) uuids.
fn add_blank_group(
    top: &mut Vec<(u32, Vec<u8>)>,
    new_uuid: &mut dyn FnMut() -> String,
) -> Result<String, ProError> {
    let bad = || ProError::CopyCheckFailed("the song has no group to copy the look of".into());
    let at = top.iter().position(|(n, _)| *n == 12).ok_or_else(bad)?;
    let proto = body_of(&top[at].1).ok_or_else(bad)?.to_vec();
    let parts = split(&proto).ok_or_else(bad)?;
    let group_at = parts.iter().position(|(n, _)| *n == 1).ok_or_else(bad)?;
    // The pattern slide: the first slide of the first group, else any slide of the song.
    let first_cue = parts
        .iter()
        .find(|(n, _)| *n == 2)
        .and_then(|(_, bytes)| uuid_text(body_of(bytes)?));
    let pattern = first_cue.and_then(|id| cue_payload(top, &id)).or_else(|| {
        top.iter()
            .find(|(n, _)| *n == 13)
            .and_then(|(_, bytes)| body_of(bytes).map(<[u8]>::to_vec))
    });
    let cue = match pattern.and_then(|p| blank_cue(&p, new_uuid)) {
        Some(cue) => cue,
        None => {
            // No slide to copy the look of: a slide with an id and no content.
            let mut cue = len_record(1, &uuid_message(&new_uuid()));
            cue.extend(len_record(2, b""));
            cue
        }
    };
    let cue_uuid = {
        let recs = records(&cue).ok_or_else(bad)?;
        first(&cue, &recs, 1).and_then(uuid_text).ok_or_else(bad)?
    };
    // The group: the first group's message with a new uuid, no name and a new application group id.
    let group_uuid = new_uuid();
    let mut group = body_of(&parts[group_at].1)
        .and_then(split)
        .ok_or_else(bad)?;
    set_record(&mut group, 1, len_record(1, &uuid_message(&group_uuid)));
    drop_records(&mut group, &[2]);
    if group.iter().any(|(n, _)| *n == 5) {
        set_record(&mut group, 5, len_record(5, &uuid_message(&new_uuid())));
    }
    let mut body = len_record(1, &join(&group));
    body.extend(len_record(2, &uuid_message(&cue_uuid)));
    top.insert(at, (12, len_record(12, &body)));
    let cue_at = top
        .iter()
        .position(|(n, _)| *n == 13)
        .or_else(|| top.iter().position(|(n, _)| *n > 13))
        .unwrap_or(top.len());
    top.insert(cue_at, (13, len_record(13, &cue)));
    Ok(group_uuid)
}

fn drop_records(top: &mut Vec<(u32, Vec<u8>)>, numbers: &[u32]) {
    top.retain(|(n, _)| !numbers.contains(n));
}

/// [`build_copy`] that also puts `licence` (the MultiTracks number Playback plays the song under) in the copy's licence record
/// when it is given and the song's own number is another one or none. A copy made from a file of the same title but another
/// MultiTracks number then reads as the Playback song, which is how the Auto-Presenter finds it.
pub fn build_copy_for(
    source: &[u8],
    request: &CopyRequest<'_>,
    licence: Option<u64>,
    new_uuid: &mut dyn FnMut() -> String,
) -> Result<Copy, ProError> {
    build_copy_for_cues(source, request, licence, &[], new_uuid)
}

/// [`build_copy_for`] with the song's lyric cues (their slide numbers in time order): when they fit the file the new arrangement is
/// built from them ([`resolve_by_cues`]), else from the section names as before.
pub fn build_copy_for_cues(
    source: &[u8],
    request: &CopyRequest<'_>,
    licence: Option<u64>,
    cues: &[u32],
    new_uuid: &mut dyn FnMut() -> String,
) -> Result<Copy, ProError> {
    build_copy_cued(source, request, licence, CopyCues::numbers(cues), new_uuid)
}

/// [`build_copy_for_cues`] with everything known of the cues.
pub fn build_copy_cued(
    source: &[u8],
    request: &CopyRequest<'_>,
    licence: Option<u64>,
    cues: CopyCues<'_>,
    new_uuid: &mut dyn FnMut() -> String,
) -> Result<Copy, ProError> {
    let song = Song::read(source)?;
    let (mapping, _) = resolve_cued(&song, request.sections, cues);
    if request.sections.is_empty() || mapping.iter().any(|m| !m.is_mapped()) {
        return Err(ProError::Unmapped(mapping));
    }
    // 1. every uuid replaced
    let mut top = split(source).ok_or(ProError::NotASong)?;
    let map = remap_top(&mut top, new_uuid)?;
    // 1b. a file with no blank Count Off group (ProPresenter's own MultiTracks import makes none) gets one, with one blank slide,
    // in front of its other groups.
    let added_count_off = mapping.iter().any(|m| m.how == How::AddedCountOff);
    let blank_group = if added_count_off {
        Some(add_blank_group(&mut top, new_uuid)?)
    } else {
        None
    };
    // 2. the new arrangement from the remapped group ids
    let renamed = |old: &str| -> Result<String, ProError> {
        map.get(&old.to_ascii_lowercase()).cloned().ok_or_else(|| {
            ProError::CopyCheckFailed("a group of the song has no uuid to keep".into())
        })
    };
    let arrangement_uuid = new_uuid();
    let mut arrangement = len_record(1, &uuid_message(&arrangement_uuid));
    arrangement.extend(len_record(2, request.arrangement_name.as_bytes()));
    for entry in &mapping {
        let uuid = match (&blank_group, entry.how) {
            (Some(made), How::AddedCountOff) => made.clone(),
            _ => renamed(entry.group_uuid.as_deref().unwrap_or_default())?,
        };
        arrangement.extend(len_record(3, &uuid_message(&uuid)));
    }
    add_record(&mut top, 11, len_record(11, &arrangement));
    set_record(
        &mut top,
        10,
        len_record(10, &uuid_message(&arrangement_uuid)),
    );
    // 3. dates
    for number in [4, 5] {
        set_record(
            &mut top,
            number,
            len_record(number, &timestamp(request.now)),
        );
    }
    // 4. the key
    let key = write_key(&mut top, request.key)?;
    // 4a. the song information the file leaves blank
    let metadata = match request.metadata {
        Some(meta) if !meta.is_empty() => {
            let resolved = metadata::resolve(&metadata::Existing::of_top(&top), meta);
            metadata::write(&mut top, &resolved)?;
            resolved
        }
        _ => Vec::new(),
    };
    // 4b. the licence number, when it is to change
    if let Some(id) = licence.filter(|id| song.multitracks_id != Some(*id)) {
        set_licence_id(&mut top, id)?;
    }
    let bytes = join(&top);
    // 5. it must read back as intended
    let check = Song::read(&bytes)?;
    if !metadata.is_empty() && !split(&bytes).is_some_and(|t| metadata::reads_back(&t, &metadata)) {
        return Err(ProError::CopyCheckFailed(
            "the song information did not read back".into(),
        ));
    }
    let selected_ok = check
        .selected_arrangement()
        .is_some_and(|a| a.name == request.arrangement_name && a.group_ids.len() == mapping.len());
    let groups_ok = check.selected_arrangement().is_some_and(|a| {
        a.group_ids
            .iter()
            .all(|id| check.groups.iter().any(|g| same(&g.uuid, id)))
    });
    let licence_ok = licence.is_none_or(|id| check.multitracks_id == Some(id));
    if !selected_ok || !groups_ok || !licence_ok || check.name != song.name {
        return Err(ProError::CopyCheckFailed(
            "the new arrangement was not found".into(),
        ));
    }
    if check.arrangements.len() != song.arrangements.len() + 1
        || check.groups.len() != song.groups.len() + usize::from(added_count_off)
    {
        return Err(ProError::CopyCheckFailed(
            "the arrangements or groups changed in number".into(),
        ));
    }
    // The blank group is the first group, has no name and holds exactly one blank slide.
    if added_count_off
        && !check.groups.first().is_some_and(|g| {
            g.name.is_empty() && g.cue_ids.len() == 1 && g.cue_has_text.iter().all(|t| !t)
        })
    {
        return Err(ProError::CopyCheckFailed(
            "the blank Count Off group did not read back as one blank slide".into(),
        ));
    }
    Ok(Copy {
        bytes,
        mapping,
        key,
        uuid: check.uuid,
        added_count_off,
        metadata,
    })
}

pub mod metadata;

#[doc(hidden)]
pub mod synthetic;

#[cfg(test)]
mod tests;
