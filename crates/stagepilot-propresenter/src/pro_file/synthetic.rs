//! Tiny made-up song files for tests (never a real song, never real lyrics): the same protobuf layout ProPresenter 19 uses, with
//! unknown fields on purpose so that a test can see them survive a copy byte for byte.

use super::{len_record, uuid_message, varint_record, KeyScale};

/// One made-up song.
#[derive(Debug, Clone)]
pub struct SyntheticSong {
    title: String,
    multitracks: Option<u64>,
    /// (group name, the text of each of its slides; `None` is a slide with no text element, a background only)
    groups: Vec<(String, Vec<Option<String>>)>,
    /// The number the uuid of each group is made from (its position unless `group_with_key` said otherwise).
    group_keys: Vec<Option<u32>>,
    /// The number the uuid of each slide of a group is made from (its position in the song unless `group_with_cues` said otherwise).
    cue_keys: Vec<(usize, Vec<u32>)>,
    /// (arrangement name, indexes into `groups`)
    arrangements: Vec<(String, Vec<usize>)>,
    selected: Option<usize>,
    key: Option<(KeyScale, String)>,
    seed: u32,
    unknown: bool,
    notes: Option<String>,
    ccli: Option<SyntheticCcli>,
    user_key_only: bool,
}

/// What a made-up song's `ccli` record holds (`display` and the artwork are there so a test can see them survive a copy).
#[derive(Debug, Clone, Default)]
pub struct SyntheticCcli {
    pub author: Option<String>,
    pub artist_credits: Option<String>,
    pub song_title: Option<String>,
    pub publisher: Option<String>,
    pub copyright_year: Option<u32>,
    pub song_number: Option<u32>,
    pub display: bool,
    pub album: Option<String>,
    pub artwork: bool,
}

/// `8-4-4-4-12` uuid text made from two numbers.
pub fn fake_uuid(seed: u32, n: u32) -> String {
    format!("{seed:08X}-0000-4000-8000-{n:012X}")
}

impl SyntheticSong {
    pub fn new(title: &str) -> Self {
        Self {
            title: title.to_string(),
            multitracks: None,
            groups: Vec::new(),
            group_keys: Vec::new(),
            cue_keys: Vec::new(),
            arrangements: Vec::new(),
            selected: None,
            key: None,
            seed: 0xA000_0000,
            unknown: true,
            notes: None,
            ccli: None,
            user_key_only: false,
        }
    }

    #[must_use]
    pub fn id(mut self, id: u64) -> Self {
        self.multitracks = Some(id);
        self
    }

    /// Uuids are made from this number, so two songs never share one by accident.
    #[must_use]
    pub fn seed(mut self, seed: u32) -> Self {
        self.seed = seed;
        self
    }

    /// A group with one slide per text. An empty name is the blank group (Count Off).
    #[must_use]
    pub fn group(mut self, name: &str, slides: &[&str]) -> Self {
        self.groups.push((
            name.to_string(),
            slides.iter().map(|s| Some((*s).to_string())).collect(),
        ));
        self.group_keys.push(None);
        self
    }

    /// A group whose slides may have no text element at all (`None`: a background only, like a blank Count Off or an
    /// instrumental slide). `Some("")` is a text element that shows nothing.
    #[must_use]
    pub fn group_with_blanks(mut self, name: &str, slides: &[Option<&str>]) -> Self {
        self.groups.push((
            name.to_string(),
            slides.iter().map(|s| s.map(str::to_string)).collect(),
        ));
        self.group_keys.push(None);
        self
    }

    /// Like `group_with_blanks`, but the group's uuid is made from `key` instead of its position: a group put in front of
    /// others keeps the uuids the others had (what ProPresenter does when someone adds a group to a song).
    #[must_use]
    pub fn group_with_key(mut self, key: u32, name: &str, slides: &[Option<&str>]) -> Self {
        self = self.group_with_blanks(name, slides);
        if let Some(last) = self.group_keys.last_mut() {
            *last = Some(key);
        }
        self
    }

    /// Like `group_with_key`, with a number for each slide's uuid too: the slides of a song someone edits keep their ids.
    #[must_use]
    pub fn group_with_cues(mut self, key: u32, name: &str, slides: &[(u32, Option<&str>)]) -> Self {
        let texts: Vec<Option<&str>> = slides.iter().map(|(_, text)| *text).collect();
        self = self.group_with_key(key, name, &texts);
        let keys = slides.iter().map(|(cue, _)| *cue).collect();
        self.cue_keys.push((self.groups.len() - 1, keys));
        self
    }

    /// An arrangement of the groups at these positions (0-based, in the order the groups were added).
    #[must_use]
    pub fn arrangement(mut self, name: &str, groups: &[usize]) -> Self {
        self.arrangements.push((name.to_string(), groups.to_vec()));
        self
    }

    /// The arrangement (position in the order added) that is selected.
    #[must_use]
    pub fn selected(mut self, arrangement: usize) -> Self {
        self.selected = Some(arrangement);
        self
    }

    /// The song's own key (`music.original` and `music.user`).
    #[must_use]
    pub fn key(mut self, scale: KeyScale, text: &str) -> Self {
        self.key = Some((scale, text.to_string()));
        self
    }

    /// The song's `notes` (field 7).
    #[must_use]
    pub fn notes(mut self, notes: &str) -> Self {
        self.notes = Some(notes.to_string());
        self
    }

    /// The song's `ccli` record (field 14).
    #[must_use]
    pub fn ccli(mut self, ccli: SyntheticCcli) -> Self {
        self.ccli = Some(ccli);
        self
    }

    /// The key is written as the user's key only (`music.user`, 2 and 4): `music.original` stays blank.
    #[must_use]
    pub fn user_key_only(mut self) -> Self {
        self.user_key_only = true;
        self
    }

    /// No unknown fields (the default has some, at the top and inside a group).
    #[must_use]
    pub fn without_unknown_fields(mut self) -> Self {
        self.unknown = false;
        self
    }

    pub fn group_uuid(&self, index: usize) -> String {
        let key = self.group_keys.get(index).copied().flatten();
        fake_uuid(self.seed, 100 + key.unwrap_or(index as u32))
    }

    pub fn arrangement_uuid(&self, index: usize) -> String {
        fake_uuid(self.seed, 200 + index as u32)
    }

    pub fn uuid(&self) -> String {
        fake_uuid(self.seed, 1)
    }

    /// The bytes of the `.pro`.
    pub fn build(&self) -> Vec<u8> {
        let mut out = Vec::new();
        // 1 application_info: something opaque
        out.extend(len_record(1, &[0x08, 0x01, 0x12, 0x03, b'1', b'9', b'0']));
        out.extend(len_record(2, &uuid_message(&self.uuid())));
        out.extend(len_record(3, self.title.as_bytes()));
        out.extend(len_record(4, &varint_record(1, 1_600_000_000)));
        out.extend(len_record(5, &varint_record(1, 1_600_000_001)));
        out.extend(len_record(6, b"a category"));
        if let Some(notes) = &self.notes {
            out.extend(len_record(7, notes.as_bytes()));
        }
        if let Some(i) = self.selected {
            out.extend(len_record(10, &uuid_message(&self.arrangement_uuid(i))));
        }
        for (i, (name, groups)) in self.arrangements.iter().enumerate() {
            let mut body = len_record(1, &uuid_message(&self.arrangement_uuid(i)));
            body.extend(len_record(2, name.as_bytes()));
            for g in groups {
                body.extend(len_record(3, &uuid_message(&self.group_uuid(*g))));
            }
            out.extend(len_record(11, &body));
        }
        let mut cue_number = 0u32;
        let mut cues = Vec::new();
        for (g, (name, slides)) in self.groups.iter().enumerate() {
            let mut group = len_record(1, &uuid_message(&self.group_uuid(g)));
            group.extend(len_record(2, name.as_bytes()));
            // a colour (an opaque message)
            group.extend(len_record(3, &[0x0d, 0, 0, 0x80, 0x3f]));
            if self.unknown {
                // an unknown field inside a group
                group.extend(len_record(15, b"group extra"));
            }
            // the same uuid again as the group's "application group" (it is remapped like every other)
            group.extend(len_record(
                5,
                &uuid_message(&fake_uuid(self.seed, 900 + g as u32)),
            ));
            let mut body = len_record(1, &group);
            let keys = self.cue_keys.iter().find(|(at, _)| *at == g);
            for (s, text) in slides.iter().enumerate() {
                cue_number += 1;
                let number = keys.map_or(1000 + cue_number, |(_, keys)| 100_000 + keys[s]);
                let cue_uuid = fake_uuid(self.seed, number);
                body.extend(len_record(2, &uuid_message(&cue_uuid)));
                let mut cue = len_record(1, &uuid_message(&cue_uuid));
                cue.extend(len_record(2, format!("cue {cue_number}").as_bytes()));
                if let Some(text) = text {
                    let rtf = len_record(5, text.as_bytes());
                    let graphic = len_record(13, &rtf);
                    let element = len_record(1, &graphic);
                    let base = len_record(1, &element);
                    let presentation = len_record(1, &base);
                    let slide = len_record(2, &presentation);
                    let action = len_record(23, &slide);
                    cue.extend(len_record(10, &action));
                }
                cues.push(len_record(13, &cue));
            }
            out.extend(len_record(12, &body));
        }
        for cue in cues {
            out.extend(cue);
        }
        if let Some(c) = &self.ccli {
            let mut record = Vec::new();
            let mut text = |n: u32, v: &Option<String>| {
                if let Some(v) = v {
                    record.extend(len_record(n, v.as_bytes()));
                }
            };
            text(1, &c.author);
            text(2, &c.artist_credits);
            text(3, &c.song_title);
            text(4, &c.publisher);
            if let Some(year) = c.copyright_year {
                record.extend(varint_record(5, u64::from(year)));
            }
            if let Some(number) = c.song_number {
                record.extend(varint_record(6, u64::from(number)));
            }
            if c.display {
                record.extend(varint_record(7, 1));
            }
            if let Some(album) = &c.album {
                record.extend(len_record(8, album.as_bytes()));
            }
            if c.artwork {
                record.extend(len_record(9, &[0x89, b'P', b'N', b'G', 0, 1, 2]));
            }
            out.extend(len_record(14, &record));
        }
        if let Some(id) = self.multitracks {
            let mut record = varint_record(1, id);
            record.extend(len_record(2, b"customer"));
            record.extend(len_record(3, &varint_record(1, 1_900_000_000)));
            out.extend(len_record(21, &record));
        }
        if let Some((scale, text)) = &self.key {
            let mut music = Vec::new();
            if !self.user_key_only {
                music.extend(len_record(1, text.as_bytes()));
                music.extend(len_record(3, &scale.to_message()));
            } else {
                music.extend(len_record(2, text.as_bytes()));
            }
            music.extend(len_record(4, &scale.to_message()));
            out.extend(len_record(23, &music));
        }
        if self.unknown {
            out.extend(varint_record(40, 7));
            out.extend(len_record(41, b"unknown message \x00\xff"));
            let mut fixed = Vec::new();
            super::push_varint(&mut fixed, 42 << 3 | 5);
            fixed.extend([1, 2, 3, 4]);
            out.extend(fixed);
        }
        out
    }
}

/// A made-up song with the shape of a real one that Playback counts two lines per slide while the church has one (AG-40): the pairs are
/// not regular, so only an import with two lines per slide says which lines share a number.
#[derive(Debug, Clone)]
pub struct PairedSong {
    pub title: &'static str,
    pub id: u64,
}

/// Group, its lines, and how many of them each slide of the 2-line import has.
type Lines = (&'static str, &'static [&'static str], &'static [usize]);

const PAIRED: [Lines; 6] = [
    (
        "Verse 1",
        &[
            "Lanterns over the harbour",
            "Carry the evening home",
            "Copper and cloud",
            "Seven grey boats are turning",
            "Slow on the silver foam",
            "Paper and pine",
            "Somebody left a window",
            "Open against the cold",
        ],
        &[2, 1, 2, 1, 2],
    ),
    (
        "Chorus",
        &[
            "Ring it across the valley",
            "Ring it across the snow",
            "Every bell in the lowland",
            "Knows the way to go",
        ],
        &[2, 2],
    ),
    (
        "Verse 2",
        &[
            "Gravel beneath the lamplight",
            "Thistle along the wall",
            "Barley and rain",
            "Nobody counts the footsteps",
            "Down in the market hall",
            "Kettle and coal and candle",
            "Ready before the call",
        ],
        &[2, 1, 2, 1, 1],
    ),
    (
        "Verse 3",
        &[
            "Winter has kept the ladder",
            "Leaning against the barn",
            "Feather and frost",
            "Letters are in the kitchen",
            "Knitted in yellow yarn",
            "Marble and moss",
            "Early the road is singing",
            "Under a single star",
        ],
        &[2, 1, 2, 1, 2],
    ),
    (
        "Bridge",
        &[
            "Higher than chimney smoke",
            "Wider than orchard ground",
            "Turn it around",
            "Further than ferry lights",
            "Deeper than river sound",
            "Turn it back round",
        ],
        &[2, 1, 2, 1],
    ),
    ("Ending", &["Knows the way"], &[1]),
];
/// The groups Playback plays, after the Count Off, and the seconds without words behind each.
const PLAYED: [(usize, f64); 8] = [
    (0, 1.0),
    (1, 2.0),
    (2, 1.0),
    (1, 1.0),
    (3, 24.0),
    (4, 1.5),
    (1, 2.0),
    (5, 5.0),
];
/// How long before its words a slide comes.
const AHEAD_S: f64 = 0.4;

impl PairedSong {
    /// The song's file in the Playback library: one line per slide, with the blank Count Off and the arrangement Playback plays.
    pub fn copy(&self, seed: u32) -> SyntheticSong {
        let played: Vec<usize> = PLAYED.iter().map(|(g, _)| g + 1).collect();
        self.copy_playing(seed, &[vec![0], played].concat())
    }

    /// [`Self::copy`] with another arrangement (positions in the file's groups; 0 is the Count Off).
    pub fn copy_playing(&self, seed: u32, played: &[usize]) -> SyntheticSong {
        self.copy_edited(seed, played, |_, _| ())
    }

    /// [`Self::copy_playing`] after a person changed the slides of its groups: `edit(group, slides)`.
    pub fn copy_edited(
        &self,
        seed: u32,
        played: &[usize],
        edit: impl Fn(&str, &mut Vec<Option<&'static str>>),
    ) -> SyntheticSong {
        let mut song = self.start(seed);
        let blank: Lines = ("", &[], &[]);
        for (name, lines, _) in std::iter::once(blank).chain(PAIRED) {
            let mut slides: Vec<_> = lines.iter().copied().map(Some).collect();
            if name.is_empty() {
                slides.push(None);
            }
            edit(name, &mut slides);
            song = song.group_with_blanks(name, &slides);
        }
        song.arrangement("Playback", played).selected(0)
    }

    /// What ProPresenter's import makes of the song with 1, 2 or 4 lines per slide: no Count Off.
    pub fn import(&self, lines: u8, seed: u32) -> Vec<u8> {
        self.import_with(lines, seed, |_, line| line.to_string())
    }

    /// [`Self::import`] with other lines: `change(group, line)`.
    pub fn import_with(
        &self,
        lines: u8,
        seed: u32,
        change: impl Fn(&str, &str) -> String,
    ) -> Vec<u8> {
        let mut song = self.start(seed);
        for (name, all, pairs) in PAIRED {
            let sizes: Vec<usize> = match lines {
                1 => vec![1; all.len()],
                2 => pairs.to_vec(),
                n => all.chunks(usize::from(n)).map(<[&str]>::len).collect(),
            };
            let mut rest = all.iter().map(|line| change(name, line));
            let slides: Vec<String> = sizes
                .iter()
                .map(|n| rest.by_ref().take(*n).collect::<Vec<_>>().join("\n"))
                .collect();
            let slides: Vec<&str> = slides.iter().map(String::as_str).collect();
            song = song.group(name, &slides);
        }
        let full: Vec<usize> = (0..PAIRED.len()).collect();
        song.arrangement("Full", &full).selected(0).build()
    }

    fn start(&self, seed: u32) -> SyntheticSong {
        SyntheticSong::new(self.title).id(self.id).seed(seed)
    }

    /// When every line is shown when each has its own cue: its section in `sections` and its words. Lines are sung at a pace of their own,
    /// up to a fifth quicker or slower than the song.
    pub fn sung(&self) -> Vec<(f64, usize, &'static str)> {
        self.timed().1
    }

    /// Playback's sections: name, start, end.
    pub fn sections(&self) -> Vec<(&'static str, f64, f64)> {
        self.timed().0
    }

    #[allow(clippy::type_complexity)]
    fn timed(
        &self,
    ) -> (
        Vec<(&'static str, f64, f64)>,
        Vec<(f64, usize, &'static str)>,
    ) {
        let mut sections = vec![("Count Off", 0.0, 4.0)];
        let mut sung = Vec::new();
        let mut at = 4.0;
        for (g, silent) in PLAYED {
            let (name, lines, _) = PAIRED[g];
            let start = at;
            for (i, line) in lines.iter().enumerate() {
                sung.push((at - AHEAD_S, sections.len(), *line));
                let slower = [1.0, 1.2, 0.9, 1.1, 0.8][(i + sections.len()) % 5];
                at += line.len() as f64 * 0.15 * slower;
            }
            at += silent;
            sections.push((name, start, at));
        }
        (sections, sung)
    }

    /// Playback's cues: the times of the first line of each slide of the import with two lines, numbered as that import is (Count Off: 0).
    pub fn cues(&self) -> Vec<(f64, u32)> {
        let sung = self.sung();
        let mut line = 0;
        let mut out = vec![(0.0, 0)];
        for (g, _) in PLAYED {
            let before: usize = PAIRED[..g].iter().map(|(.., pairs)| pairs.len()).sum();
            for (j, size) in PAIRED[g].2.iter().enumerate() {
                out.push((sung[line].0, u32::try_from(1 + before + j).unwrap_or(0)));
                line += size;
            }
        }
        out
    }
}
