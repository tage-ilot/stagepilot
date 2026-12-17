//! The song information a copy carries besides its arrangement and key (AG-19c): the original key (`music.original`, 23), the
//! album (`ccli.album`, 14.8), the artist (`ccli.artist_credits`, 14.2), one line of notes (`notes`, 7) and, only as a fallback,
//! the CCLI facts of the paired Planning Center song (`ccli.song_number` 14.6, `ccli.author` 14.1, `ccli.publisher` 14.4,
//! `ccli.copyright_year` 14.5). Field numbers: ProPresenter's `presentation.proto` (checked against the community schema on
//! 2026-12-16; no real `.pro` was opened, so a rig look must confirm them in a real file).
//!
//! **One rule decides every field, and the preview and the copy use the same function ([`resolve`]):**
//! 1. a value the song file already has (the MultiTracks import) always stays;
//! 2. else Playback's value is written;
//! 3. else Planning Center's value is written, and the preview says to check it;
//! 4. else the field stays blank.
//!
//! Planning Center never overwrites anything. A lower source that says something else is named in the preview, never used.
//! `ccli.display`, `ccli.song_title`, the artwork, `category` and `music_key` are never read or changed: they stay the bytes the
//! base file has. Text from Playback and Planning Center is cleaned (no control or direction characters, one line, capped).

use super::{
    body_of, first, join, len_record, parse_key, read_music, records, set_record, split, text,
    varint_at, varint_record, KeyScale, ProError,
};

/// The mark at the start of the one notes line StagePilot writes; text from outside never carries it.
pub const MARKER: &str = "[StagePilot]";

/// The most characters of a one-line text field (author, publisher, artist, album).
pub const MAX_TEXT: usize = 200;
/// The most characters of the notes line.
pub const MAX_NOTES: usize = 300;

/// Where a value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The song file the copy is made from (a MultiTracks import, or an earlier copy of it).
    MultiTracksFile,
    Playback,
    PlanningCenter,
}

impl Source {
    /// `from Playback`.
    pub fn from_words(self) -> &'static str {
        match self {
            Self::MultiTracksFile => "from MultiTracks file",
            Self::Playback => "from Playback",
            Self::PlanningCenter => "from Planning Center",
        }
    }

    fn who(self) -> &'static str {
        match self {
            Self::MultiTracksFile => "The MultiTracks file",
            Self::Playback => "Playback",
            Self::PlanningCenter => "Planning Center",
        }
    }

    fn owner(self) -> &'static str {
        match self {
            Self::MultiTracksFile => "the MultiTracks file's",
            Self::Playback => "Playback's",
            Self::PlanningCenter => "Planning Center's",
        }
    }
}

/// One field of the song file this fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    OriginalKey,
    Album,
    ArtistCredits,
    Notes,
    SongNumber,
    Author,
    Publisher,
    CopyrightYear,
}

impl Field {
    pub const ALL: [Field; 8] = [
        Self::OriginalKey,
        Self::Album,
        Self::ArtistCredits,
        Self::Notes,
        Self::SongNumber,
        Self::Author,
        Self::Publisher,
        Self::CopyrightYear,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::OriginalKey => "Original key",
            Self::Album => "Album",
            Self::ArtistCredits => "Artist",
            Self::Notes => "Notes",
            Self::SongNumber => "CCLI number",
            Self::Author => "Author",
            Self::Publisher => "Publisher",
            Self::CopyrightYear => "Copyright year",
        }
    }

    /// Where the field sits in the `.pro` (`Presentation` field number, `.` the inner one).
    pub fn pro_field(self) -> &'static str {
        match self {
            Self::OriginalKey => "23.1 + 23.3",
            Self::Album => "14.8",
            Self::ArtistCredits => "14.2",
            Self::Notes => "7",
            Self::SongNumber => "14.6",
            Self::Author => "14.1",
            Self::Publisher => "14.4",
            Self::CopyrightYear => "14.5",
        }
    }
}

/// What Playback says about the song (all optional; text is cleaned again here).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlaybackFacts {
    /// The key it is played in.
    pub key: Option<String>,
    pub original_key: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub bpm: Option<f64>,
    pub meter: Option<String>,
    pub arrangement: Option<String>,
}

/// What the paired Planning Center song says (read only), as Planning Center gives it. It has one `copyright` line: the year
/// and the publisher are taken from it ([`split_copyright`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanningCenterFacts {
    pub ccli_number: Option<String>,
    pub author: Option<String>,
    pub copyright: Option<String>,
}

/// Everything outside the song file that may fill it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CopyMetadata {
    pub playback: PlaybackFacts,
    /// `None`: the song has no paired Planning Center song, or it could not be read (see `planning_center_problem`).
    pub planning_center: Option<PlanningCenterFacts>,
    /// A plain sentence when Planning Center was to be asked and could not answer.
    pub planning_center_problem: Option<String>,
}

impl CopyMetadata {
    /// Nothing is known outside the file: a copy writes nothing and the preview says nothing about song information.
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// What the song file holds now (blank = `None`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Existing {
    pub original_key: Option<String>,
    pub album: Option<String>,
    pub artist_credits: Option<String>,
    pub notes: Option<String>,
    pub song_number: Option<u32>,
    pub author: Option<String>,
    pub publisher: Option<String>,
    pub copyright_year: Option<u32>,
}

fn nonblank(text: String) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

impl Existing {
    /// Reads the fields from the top-level records of a song file.
    pub(super) fn of_top(top: &[(u32, Vec<u8>)]) -> Self {
        let body = |n: u32| {
            top.iter()
                .find(|(number, _)| *number == n)
                .and_then(|(_, bytes)| body_of(bytes))
        };
        let mut out = Self {
            notes: body(7).and_then(|b| nonblank(text(b))),
            ..Self::default()
        };
        if let Some(music) = body(23) {
            let music = read_music(music);
            out.original_key =
                nonblank(music.original_text).or_else(|| music.original.map(|scale| scale.name()));
        }
        if let Some(ccli) = body(14) {
            if let Some(recs) = records(ccli) {
                let string = |n: u32| first(ccli, &recs, n).and_then(|b| nonblank(text(b)));
                let number = |n: u32| {
                    recs.iter()
                        .find(|r| r.number == n && r.wire == 0)
                        .and_then(|r| varint_at(ccli, r.body))
                        .and_then(|(v, _)| u32::try_from(v).ok())
                        .filter(|v| *v > 0)
                };
                out.author = string(1);
                out.artist_credits = string(2);
                out.publisher = string(4);
                out.copyright_year = number(5);
                out.song_number = number(6);
                out.album = string(8);
            }
        }
        out
    }

    /// The fields of a song file's bytes; `None` when they are not a song.
    pub fn of_bytes(data: &[u8]) -> Option<Self> {
        Some(Self::of_top(&split(data)?))
    }

    /// The value of one field as text, `None` when blank.
    pub fn value(&self, field: Field) -> Option<String> {
        match field {
            Field::OriginalKey => self.original_key.clone(),
            Field::Album => self.album.clone(),
            Field::ArtistCredits => self.artist_credits.clone(),
            Field::Notes => self.notes.clone(),
            Field::SongNumber => self.song_number.map(|n| n.to_string()),
            Field::Author => self.author.clone(),
            Field::Publisher => self.publisher.clone(),
            Field::CopyrightYear => self.copyright_year.map(|n| n.to_string()),
        }
    }
}

// ---- cleaning what comes from outside ---------------------------------------------------------------------------------

fn is_hidden(c: char) -> bool {
    matches!(c,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{2069}' | '\u{FEFF}' | '\u{00AD}' | '\u{061C}')
}

/// Text from outside made inert: control characters and line breaks become one space, direction and zero-width characters are
/// dropped, the StagePilot mark is removed, the whole is cut to `max` characters. `None` when nothing is left.
pub fn clean(input: &str, max: usize) -> Option<String> {
    let mut out = String::new();
    let mut gap = false;
    for c in input.chars() {
        if is_hidden(c) {
            continue;
        }
        if c.is_control() || c.is_whitespace() {
            gap = !out.is_empty();
            continue;
        }
        if gap {
            out.push(' ');
            gap = false;
        }
        out.push(c);
    }
    // The mark appears once, and only on the line StagePilot makes.
    loop {
        let at = out.char_indices().map(|(i, _)| i).find(|i| {
            out[*i..]
                .get(..MARKER.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(MARKER))
        });
        match at {
            Some(i) => out.replace_range(i..i + MARKER.len(), " "),
            None => break,
        }
    }
    let flat = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = flat.chars().take(max).collect();
    let cut = cut.trim().to_string();
    (!cut.is_empty()).then_some(cut)
}

fn number_of(input: &str) -> Option<u32> {
    let t = input.trim();
    if t.is_empty() || t.len() > 10 || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    t.parse::<u32>().ok().filter(|n| *n > 0)
}

/// The year and the publisher of a Planning Center copyright line (`© 2015 Hillsong Music Publishing`): the first four-digit
/// number from 1900 to 2100 that stands alone is the year; the rest, without `©`, `(c)` and `copyright` and the punctuation
/// around it, is the publisher. Either may be missing.
pub fn split_copyright(input: &str) -> (Option<u32>, Option<String>) {
    let line = clean(input, MAX_TEXT * 2).unwrap_or_default();
    let bytes = line.as_bytes();
    let mut year = None;
    let mut span = (0, 0);
    let mut i = 0;
    while i + 4 <= bytes.len() {
        let digits = bytes[i..i + 4].iter().all(u8::is_ascii_digit);
        let before = i == 0 || !bytes[i - 1].is_ascii_digit();
        let after = i + 4 == bytes.len() || !bytes[i + 4].is_ascii_digit();
        if digits && before && after {
            if let Ok(n) = line[i..i + 4].parse::<u32>() {
                if (1900..=2100).contains(&n) {
                    year = Some(n);
                    span = (i, i + 4);
                    break;
                }
            }
        }
        i += 1;
    }
    let mut rest = if year.is_some() {
        format!("{} {}", &line[..span.0], &line[span.1..])
    } else {
        line.clone()
    };
    for word in ["(c)", "(C)", "©", "Copyright", "copyright", "COPYRIGHT"] {
        rest = rest.replace(word, " ");
    }
    let publisher = clean(
        rest.trim_matches(|c: char| c.is_whitespace() || ",.;:-–—/".contains(c)),
        MAX_TEXT,
    );
    (year, publisher)
}

fn same_key(a: &str, b: &str) -> bool {
    match (parse_key(a), parse_key(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a.trim().eq_ignore_ascii_case(b.trim()),
    }
}

/// The one line of notes StagePilot writes, or `None` when Playback says nothing about the song.
pub fn notes_line(facts: &PlaybackFacts) -> Option<String> {
    let key = facts.key.as_deref().and_then(|k| clean(k, 16));
    let original = facts.original_key.as_deref().and_then(|k| clean(k, 16));
    let mut parts: Vec<String> = Vec::new();
    match (&key, &original) {
        (Some(key), Some(orig)) if !same_key(key, orig) => {
            parts.push(format!("Key {key} (original {orig})"));
        }
        (Some(key), _) => parts.push(format!("Key {key}")),
        (None, Some(orig)) => parts.push(format!("Original key {orig}")),
        (None, None) => {}
    }
    if let Some(bpm) = facts
        .bpm
        .filter(|b| b.is_finite() && *b > 0.0 && *b < 1000.0)
    {
        parts.push(if (bpm - bpm.round()).abs() < 0.05 {
            format!("{} BPM", bpm.round() as i64)
        } else {
            format!("{bpm:.1} BPM")
        });
    }
    if let Some(meter) = facts.meter.as_deref().and_then(|m| clean(m, 24)) {
        parts.push(format!("Meter {meter}"));
    }
    if let Some(arrangement) = facts.arrangement.as_deref().and_then(|a| clean(a, 60)) {
        parts.push(format!("Arrangement {arrangement}"));
    }
    if parts.is_empty() {
        return None;
    }
    let line: String = format!("{MARKER} {}", parts.join(" | "))
        .chars()
        .take(MAX_NOTES)
        .collect();
    Some(line.trim_end().to_string())
}

// ---- the rule ---------------------------------------------------------------------------------------------------------

/// What one field comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub field: Field,
    /// The value the copy has for the field (`None`: blank).
    pub value: Option<String>,
    /// Where it comes from (`None` when blank).
    pub source: Option<Source>,
    /// Plain sentences about the field: another source that says something else, a value that could not be used, a check to make.
    pub extra: Vec<String>,
}

impl Resolved {
    /// The copy has to write this value (it does not come from the file).
    pub fn writes(&self) -> bool {
        matches!(self.source, Some(Source::Playback | Source::PlanningCenter))
    }

    /// The preview's lines for the field: its value and source (or that it is left blank), then `extra`.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        let label = self.field.label();
        match (&self.value, self.source) {
            (Some(value), Some(source)) => {
                // The notes line StagePilot makes carries its own mark; everything else is cleaned (so a mark never appears twice).
                let shown = if self.field == Field::Notes && source == Source::Playback {
                    value.clone()
                } else {
                    clean(value, 120).unwrap_or_default()
                };
                out.push(format!("{label}: {shown} ({}).", source.from_words()));
            }
            _ => out.push(format!("{label}: left blank.")),
        }
        out.extend(self.extra.iter().cloned());
        out
    }
}

fn same_value(field: Field, a: &str, b: &str) -> bool {
    match field {
        Field::OriginalKey => same_key(a, b),
        Field::SongNumber | Field::CopyrightYear => {
            let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
            digits(a) == digits(b)
        }
        _ => {
            let norm = |s: &str| {
                s.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase()
            };
            norm(a) == norm(b)
        }
    }
}

/// The first source with a value wins; a lower one that says something else is named.
fn decide(field: Field, candidates: [(Source, Option<String>); 3]) -> Resolved {
    let mut chosen: Option<(Source, String)> = None;
    let mut extra = Vec::new();
    for (source, value) in candidates {
        let Some(value) = value else { continue };
        match &chosen {
            None => chosen = Some((source, value)),
            Some((winner, kept)) => {
                if !same_value(field, kept, &value) {
                    let other = clean(&value, 60).unwrap_or_default();
                    extra.push(format!(
                        "{} has a different {} ({other}); {} ({}) is used.",
                        source.who(),
                        field.label(),
                        winner.owner(),
                        clean(kept, 60).unwrap_or_default()
                    ));
                }
            }
        }
    }
    if let Some((Source::PlanningCenter, _)) = &chosen {
        extra.push(if field == Field::SongNumber {
            "CCLI number from Planning Center: check it. A wrong number can file a wrong usage report with CCLI.".to_string()
        } else {
            format!("{} from Planning Center: check it.", field.label())
        });
    }
    Resolved {
        field,
        value: chosen.as_ref().map(|(_, v)| v.clone()),
        source: chosen.map(|(s, _)| s),
        extra,
    }
}

/// Resolves every field for a song file that holds `existing` and the facts in `meta`. Pure: the same input gives the same answer,
/// so the preview and the copy agree.
pub fn resolve(existing: &Existing, meta: &CopyMetadata) -> Vec<Resolved> {
    let file = |field: Field| existing.value(field);
    let pb = &meta.playback;
    let pco = meta.planning_center.as_ref();
    let mut problems: Vec<(Field, String)> = Vec::new();

    // Playback's original key must be one StagePilot can write.
    let pb_original = pb
        .original_key
        .as_deref()
        .and_then(|k| clean(k, 16))
        .and_then(|k| match parse_key(&k) {
            Some(scale) => Some(scale.name()),
            None => {
                problems.push((
                    Field::OriginalKey,
                    format!("Playback's original key \"{k}\" is not one StagePilot knows: it is not written."),
                ));
                None
            }
        });
    let pb_album = pb.album.as_deref().and_then(|v| clean(v, MAX_TEXT));
    let pb_artist = pb.artist.as_deref().and_then(|v| clean(v, MAX_TEXT));

    let pco_number = pco
        .and_then(|p| p.ccli_number.as_deref())
        .and_then(|n| match (number_of(n), clean(n, 24)) {
            (Some(number), _) => Some(number.to_string()),
            (None, Some(shown)) => {
                problems.push((
                    Field::SongNumber,
                    format!("Planning Center's CCLI number \"{shown}\" is not a number StagePilot can use: it is not written."),
                ));
                None
            }
            (None, None) => None,
        });
    let pco_author = pco
        .and_then(|p| p.author.as_deref())
        .and_then(|v| clean(v, MAX_TEXT));
    let (pco_year, pco_publisher) = pco
        .and_then(|p| p.copyright.as_deref())
        .map_or((None, None), split_copyright);

    // The notes line: blank is filled, StagePilot's own earlier single line is renewed, anything else stays.
    let line = notes_line(pb);
    let notes = match file(Field::Notes) {
        Some(old)
            if !(line.is_some() && old.trim_start().starts_with(MARKER) && !old.contains('\n')) =>
        {
            let mut kept = decide(
                Field::Notes,
                [
                    (Source::MultiTracksFile, Some(old.clone())),
                    (Source::Playback, None),
                    (Source::PlanningCenter, None),
                ],
            );
            if line.is_some() {
                kept.extra
                    .push("The notes already have text, so StagePilot's line is not added.".into());
            }
            kept
        }
        _ => decide(
            Field::Notes,
            [
                (Source::Playback, line),
                (Source::PlanningCenter, None),
                (Source::MultiTracksFile, None),
            ],
        ),
    };

    let mut out = vec![
        decide(
            Field::OriginalKey,
            [
                (Source::MultiTracksFile, file(Field::OriginalKey)),
                (Source::Playback, pb_original),
                (Source::PlanningCenter, None),
            ],
        ),
        decide(
            Field::Album,
            [
                (Source::MultiTracksFile, file(Field::Album)),
                (Source::Playback, pb_album),
                (Source::PlanningCenter, None),
            ],
        ),
        decide(
            Field::ArtistCredits,
            [
                (Source::MultiTracksFile, file(Field::ArtistCredits)),
                (Source::Playback, pb_artist),
                (Source::PlanningCenter, None),
            ],
        ),
        notes,
        decide(
            Field::SongNumber,
            [
                (Source::MultiTracksFile, file(Field::SongNumber)),
                (Source::Playback, None),
                (Source::PlanningCenter, pco_number),
            ],
        ),
        decide(
            Field::Author,
            [
                (Source::MultiTracksFile, file(Field::Author)),
                (Source::Playback, None),
                (Source::PlanningCenter, pco_author),
            ],
        ),
        decide(
            Field::Publisher,
            [
                (Source::MultiTracksFile, file(Field::Publisher)),
                (Source::Playback, None),
                (Source::PlanningCenter, pco_publisher),
            ],
        ),
        decide(
            Field::CopyrightYear,
            [
                (Source::MultiTracksFile, file(Field::CopyrightYear)),
                (Source::Playback, None),
                (Source::PlanningCenter, pco_year.map(|y| y.to_string())),
            ],
        ),
    ];
    for (field, sentence) in problems {
        if let Some(r) = out.iter_mut().find(|r| r.field == field) {
            r.extra.push(sentence);
        }
    }
    out
}

/// The preview's lines for a song file that holds `existing` (`None`: the file is not there yet, an import comes first).
pub fn describe(existing: Option<&Existing>, meta: &CopyMetadata) -> Vec<String> {
    let mut out = Vec::new();
    if meta.is_empty() {
        return out;
    }
    if existing.is_none() {
        out.push("The imported file's own song information stays; only what it leaves blank is filled, from the values below.".to_string());
    }
    if let Some(problem) = &meta.planning_center_problem {
        out.push(clean(problem, 200).unwrap_or_default());
    }
    let blank = Existing::default();
    for resolved in resolve(existing.unwrap_or(&blank), meta) {
        out.extend(resolved.lines());
    }
    out
}

// ---- writing it -------------------------------------------------------------------------------------------------------

/// Writes the values that come from Playback or Planning Center into the top-level records, and nothing else. Every other record
/// and every other field inside `music` and `ccli` stays the bytes it was.
pub(super) fn write(top: &mut Vec<(u32, Vec<u8>)>, resolved: &[Resolved]) -> Result<(), ProError> {
    let inner_of = |top: &[(u32, Vec<u8>)], number: u32| -> Result<Vec<(u32, Vec<u8>)>, ProError> {
        match top.iter().find(|(n, _)| *n == number) {
            None => Ok(Vec::new()),
            Some((_, bytes)) => {
                let body = body_of(bytes).ok_or(ProError::NotASong)?;
                split(body).ok_or(ProError::NotASong)
            }
        }
    };
    let mut ccli: Option<Vec<(u32, Vec<u8>)>> = None;
    for r in resolved.iter().filter(|r| r.writes()) {
        let Some(value) = &r.value else { continue };
        match r.field {
            Field::Notes => set_record(top, 7, len_record(7, value.as_bytes())),
            Field::OriginalKey => {
                let scale: KeyScale = parse_key(value).ok_or(ProError::NotASong)?;
                let mut music = inner_of(top, 23)?;
                set_record(&mut music, 1, len_record(1, scale.name().as_bytes()));
                set_record(&mut music, 3, len_record(3, &scale.to_message()));
                set_record(top, 23, len_record(23, &join(&music)));
            }
            field => {
                let record = match ccli.as_mut() {
                    Some(record) => record,
                    None => ccli.insert(inner_of(top, 14)?),
                };
                let number = |v: &str| {
                    v.parse::<u64>()
                        .map_err(|_| ProError::CopyCheckFailed("a number did not read back".into()))
                };
                match field {
                    Field::Author => set_record(record, 1, len_record(1, value.as_bytes())),
                    Field::ArtistCredits => set_record(record, 2, len_record(2, value.as_bytes())),
                    Field::Publisher => set_record(record, 4, len_record(4, value.as_bytes())),
                    Field::CopyrightYear => set_record(record, 5, varint_record(5, number(value)?)),
                    Field::SongNumber => set_record(record, 6, varint_record(6, number(value)?)),
                    Field::Album => set_record(record, 8, len_record(8, value.as_bytes())),
                    Field::Notes | Field::OriginalKey => {}
                }
            }
        }
    }
    if let Some(record) = ccli {
        set_record(top, 14, len_record(14, &join(&record)));
    }
    Ok(())
}

/// The copy reads back as resolved: every field the rule gave a value has that value, every blank one is blank.
pub(super) fn reads_back(top: &[(u32, Vec<u8>)], resolved: &[Resolved]) -> bool {
    let after = Existing::of_top(top);
    resolved.iter().all(|r| match &r.value {
        Some(value) => after.value(r.field).as_ref() == Some(value),
        None => after.value(r.field).is_none(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_drops_control_and_direction_characters_and_the_mark() {
        let hostile = "A\u{0}B\r\nC\u{202E}D\u{200B}E [StagePilot] f [stagepilot]g";
        let cleaned = clean(hostile, 100).unwrap();
        assert_eq!(cleaned, "A B CDE f g", "{cleaned:?}");
        assert!(!cleaned.contains(['\n', '\r', '\u{0}', '\u{202E}', '\u{200B}']));
        assert!(!cleaned.to_lowercase().contains("[stagepilot]"));
        assert_eq!(clean(" \n\t ", 10), None);
        assert_eq!(clean(&"x".repeat(500), 40).unwrap().chars().count(), 40);
    }

    #[test]
    fn copyright_lines_give_a_year_and_a_publisher() {
        assert_eq!(
            split_copyright("© 2015 Hillsong Music Publishing"),
            (Some(2015), Some("Hillsong Music Publishing".into()))
        );
        assert_eq!(
            split_copyright("Copyright 1999 Fixture Music (Admin. by X)"),
            (Some(1999), Some("Fixture Music (Admin. by X)".into()))
        );
        assert_eq!(
            split_copyright("Public Domain"),
            (None, Some("Public Domain".into()))
        );
        assert_eq!(split_copyright("2015"), (Some(2015), None));
        // A long number is not a year; 1850 is out of range.
        assert_eq!(
            split_copyright("12015 Foo 1850"),
            (None, Some("12015 Foo 1850".into()))
        );
        assert_eq!(split_copyright(""), (None, None));
    }

    #[test]
    fn one_rule_for_every_source_combination() {
        let f = Source::MultiTracksFile;
        let b = Source::Playback;
        let p = Source::PlanningCenter;
        let run = |file: Option<&str>, pb: Option<&str>, pco: Option<&str>| {
            decide(
                Field::Author,
                [
                    (f, file.map(str::to_string)),
                    (b, pb.map(str::to_string)),
                    (p, pco.map(str::to_string)),
                ],
            )
        };
        assert_eq!(run(None, None, None).source, None);
        assert_eq!(run(None, None, Some("P")).source, Some(p));
        assert_eq!(run(None, Some("B"), None).source, Some(b));
        assert_eq!(run(Some("F"), None, None).source, Some(f));
        let both = run(None, Some("B"), Some("P"));
        assert_eq!((both.source, both.value.as_deref()), (Some(b), Some("B")));
        assert!(both.extra[0]
            .contains("Planning Center has a different Author (P); Playback's (B) is used."));
        let agree = run(None, Some("Same  Name"), Some("same name"));
        assert!(agree.extra.is_empty(), "{:?}", agree.extra);
        let all = run(Some("F"), Some("B"), Some("P"));
        assert_eq!(all.value.as_deref(), Some("F"));
        assert_eq!(all.extra.len(), 2);
        assert!(!all.writes());
    }
}
