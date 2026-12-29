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
