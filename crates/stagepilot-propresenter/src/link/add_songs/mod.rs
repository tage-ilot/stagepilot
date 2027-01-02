//! Putting the songs Playback plays into a ProPresenter playlist, with the arrangement and key Playback plays them in.
//!
//! Two steps, and the second can only be asked for after the first:
//!
//! * [`AddSongs::preview`] writes nothing. It says, for every chosen song, whether ProPresenter has it (found by its
//!   MultiTracks number), whether a copy that already plays the right sections exists in the `Playback` library, or what would be
//!   made: an import through ProPresenter's own Search, then a copy `<Song> (n)` in the library `Playback` whose selected
//!   arrangement is the one Playback plays. It also says where in the playlist the songs go and what stays as it is.
//! * [`AddSongs::apply`] does it, for a preview whose `plan_id` still matches what is true now. It backs up the playlist, makes
//!   the files (never replacing or editing any), waits for ProPresenter to load them and then writes the playlist ONCE, whole,
//!   with every item that was there exactly as it was read. It reads the playlist back and reports every difference.
//!
//! Nothing is ever deleted or overwritten in ProPresenter, no file in `Songs` is edited (only ProPresenter's own import adds
//! one). A section that fits more than one group of a song is guessed (see `pro_file::resolve`) and the guess is named in the
//! preview and in the result; a section no group has blocks that song until the person leaves it out.

mod apply;
mod as_is;
mod authorize;
mod fallback;
mod key_import;
mod old_copy;
mod own_rows;
mod plan;
mod screen_add;
mod screen_reason;
mod template;

pub use apply::{
    ApplyOutcome, ApplyRefusal, ApplyReport, Event, Guard, Prepared, Progress, SongResult,
    SongStatus, Step, StepState, Timing, NOT_AUTHORISED_WORDS,
};
pub use as_is::{TitleFound, TitleMatch};
pub use authorize::{Left, NotReady};
pub use fallback::{CheckState, Preflight, PreflightCheck};
pub use key_import::{is_key_file, KeyImport};
pub use old_copy::OLD_COPY_CODE;
pub use own_rows::{Opened, OwnRow, Swapped};
pub use plan::{clean_name, copy_file_name, PlanError};
pub use screen_add::unconfirmed_words;
pub use screen_reason::{LOCKED_WORDS, NO_WINDOW_WORDS};
pub use template::{
    could_set_words, template_id, will_set_words, TemplateOutcome, TemplateResult, TemplateSetter,
    TEMPLATE_FAILED, TEMPLATE_NOT_OFFERED, TEMPLATE_REFUSED, TEMPLATE_SET, USER_CUES,
};

use super::api::ProPresenterApi;
use super::ProPresenterHost;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use ts_rs::TS;

/// The name of the arrangement StagePilot adds to a copy.
pub const PLAYBACK_ARRANGEMENT: &str = "Playback";

/// At most this many songs in one change.
pub const MAX_SONGS: usize = 60;

use crate::follow::key::SongKey;
use crate::follow::prepare::{AutoPresenterVerdict, SongInput};
use crate::follow::TimedCues;
use crate::pro_file::CopyCues;

/// The most groups one custom arrangement may list.
pub const MAX_CUSTOM_GROUPS: usize = 64;

/// The arrangement a song gets when its name is not given.
pub const CUSTOM_ARRANGEMENT: &str = "Custom";

/// An arrangement a person (or an AI) wants instead of the one Playback plays: the song file's own group names in the order they
/// are to play (`Verse 1`, `Chorus`, `Verse 2`, `Chorus`). Built into a NEW file by the same copy builder; the song's own file is never edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomArrangement {
    /// The new arrangement's name; never one the song already has.
    pub name: String,
    /// The group names in playing order, repeats included. Every one must be a group of the song's file.
    pub groups: Vec<String>,
}

/// A song from Playback's plan as far as this needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct WantedSong {
    /// What the person (and the caller) calls this song in a request: the Playback setlist-song number as text.
    pub ref_id: String,
    pub title: String,
    /// Place in the Playback setlist (songs are added in this order).
    pub position: u32,
    /// The MultiTracks number.
    pub content_id: Option<u64>,
    /// Playback's content type of the item (`None`: not known). Only a song has a MultiTracks song number: see [`not_a_song`].
    pub content_type_id: Option<u32>,
    /// Playback's key text.
    pub key: Option<String>,
    /// The arrangement Playback plays: its sections in order, repeats included.
    pub sections: Vec<String>,
    /// The slide numbers of Playback's lyric cues for the song, in time order (empty: none known). When they fit the song file the
    /// copy's arrangement is built from them (groups in the order they are cued, repeats as cued), not from the section names.
    pub cues: Vec<u32>,
    /// The same timed cues and sections the follower reads; none for a title-only add.
    pub follow: Option<SongInput>,
    /// The rental ran out.
    pub rental_expired: bool,
    /// Only the title is known (the person has no Playback data for it): the song is added AS IT IS, the one entry of
    /// ProPresenter's Songs library with this title. Never imported, never copied, no arrangement or key changed; a title the
    /// library does not have blocks the song.
    pub as_is: bool,
    /// The plan song's own name, when a person paired the plan song with this Playback song by hand and the names differ.
    /// A copy StagePilot makes for it (and so its playlist entry) is named after this, not after the Playback title; every
    /// other rule, the title rule included, still reads `title`. `None` for every song matched by name.
    pub plan_name: Option<String>,
    /// Playback's Lyrics Bus lines per slide for this song (1, 2 or 4): the Import dialog's "Lines Per Slide" is set to it so the
    /// imported file's slides match Playback's cue numbers. `None` (not known) leaves ProPresenter's 1.
    pub lines_per_slide: Option<u8>,
    /// Playback's Lyrics Bus choice for the song (`-1` User Cues, `0` the ProPresenter 1 Line Template); `None` when the Library Link does
    /// not say (an older helper). Only a song whose choice is User Cues can be offered the template fix.
    pub lyric_cue_type_id: Option<i64>,
    /// The song information that fills what the copy's source file leaves blank: Playback's first, Planning Center's CCLI facts
    /// only where neither the file nor Playback has the field. Used only when a copy is made. Never part of the "No change needed"
    /// match (a copy that is there is not made again because this differs).
    pub metadata: crate::pro_file::metadata::CopyMetadata,
    /// A custom arrangement: the copy plays exactly these groups, whatever Playback's sections and cues say. Works with or without
    /// Playback data (a song asked for by its title is then copied from the one Songs file with that title instead of added as it is).
    pub custom: Option<CustomArrangement>,
}

impl WantedSong {
    /// The name of the arrangement the copy gets and the playlist item reads back with.
    pub fn arrangement_name(&self) -> &str {
        self.custom
            .as_ref()
            .map_or(PLAYBACK_ARRANGEMENT, |c| c.name.as_str())
    }

    /// The lyric cues the copy is built by: none for a custom arrangement (it is the person's order, not the cues').
    pub fn copy_cues(&self) -> &[u32] {
        if self.custom.is_some() {
            &[]
        } else {
            &self.cues
        }
    }

    /// [`Self::copy_cues`] with their times and sections, when they are known for these very cues.
    pub(super) fn copy_cued(&self) -> CopyCues<'_> {
        let slides = self.copy_cues();
        let timed = self.follow.as_ref().filter(|song| {
            !slides.is_empty()
                && song.cues.iter().map(|c| c.slide).eq(slides.iter().copied())
                && song.sections.iter().map(|s| &s.name).eq(&self.sections)
        });
        CopyCues {
            slides,
            timed: timed.map(|song| TimedCues {
                sections: &song.sections,
                original: &song.original,
                cues: &song.cues,
            }),
        }
    }

    /// The opening Click / Count Off sections, or why the Click is refused. The Click check is the follower's own
    /// ([`crate::follow::clock::repair_for`]); the preview has no song file to score the cue list's clock by names, so it refuses
    /// only what that function proves without one (a cue inside the Click on the played clock) and says nothing about a clock it
    /// cannot decide: whether the song can be followed is the Auto-Presenter verdict's to say, as for any song.
    pub(super) fn click_lead_in(&self) -> Result<usize, crate::follow::CueProblem> {
        use crate::follow::{click_lead_in, clock, CueProblem};
        if self.custom.is_some() {
            return Ok(0);
        }
        let count = click_lead_in(self.sections.iter().map(String::as_str))?;
        if count > 0 {
            let timed = self.follow.as_ref();
            if (!self.cues.is_empty()
                && timed.is_none_or(|song| song.cues.len() != self.cues.len()))
                || timed.is_some_and(|song| {
                    !song.sections.iter().map(|s| &s.name).eq(&self.sections)
                        || clock::repair_for(
                            None,
                            &song.sections,
                            &song.original,
                            &song.cues,
                            count,
                        ) == Err(CueProblem::ClickNotLeadIn)
                })
            {
                return Err(CueProblem::ClickNotLeadIn);
            }
        }
        Ok(count)
    }

    /// The preview rejects an invalid Click before looking for a copy. The valid lead-in has one
    /// arrangement entry, regardless of how many opening Click/Count Off sections Playback reports.
    pub(super) fn copy_sections(&self) -> std::borrow::Cow<'_, [String]> {
        if let Some(custom) = &self.custom {
            return std::borrow::Cow::Borrowed(&custom.groups);
        }
        match self.click_lead_in() {
            Ok(count) if count > 0 => std::borrow::Cow::Owned(
                std::iter::once("Count Off".to_string())
                    .chain(self.sections[count..].iter().cloned())
                    .collect(),
            ),
            _ => std::borrow::Cow::Borrowed(&self.sections),
        }
    }
}

/// Playback's usual content type of a MultiTracks song (the helper's `content_type_id`).
pub const SONG_CONTENT_TYPE: u32 = 26;

/// The second content type real MultiTracks songs come as (measured: Silent Night 10999, O Come All Ye Faithful 18376).
pub const SONG_CONTENT_TYPE_ALT: u32 = 13;

/// The content types offered for import. The others measured are not songs: 12 click tracks, 33 soundbeds, 18 and 44 other items.
pub const SONG_CONTENT_TYPES: [u32; 2] = [SONG_CONTENT_TYPE, SONG_CONTENT_TYPE_ALT];

/// What the plan says of an item Playback does not give as a song: the row, with no pick and no failure.
pub const NOT_A_SONG_ROW: &str = "Playback item, not a song: nothing to import";

/// Whether Playback says this item is not a song (a soundbed, a click track...): its `content_id` is then Playback's own number,
/// not a MultiTracks song number, so a lookup or a Search for it finds another song or none (a soundbed with id 70 was offered as
/// MultiTracks song 70, "Our God Saves"). `false` when the type is not known.
pub fn not_a_song(content_type_id: Option<u32>) -> bool {
    content_type_id.is_some_and(|t| !SONG_CONTENT_TYPES.contains(&t))
}

/// Where in the playlist the songs go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// After the last item of the playlist.
    End,
    /// At the end of the section under the header with this name.
    AfterHeader(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlanRequest {
    pub songs: Vec<WantedSong>,
    /// The playlist's id (uuid) as `GET /v1/playlists` lists it.
    pub playlist_id: String,
    pub place: Place,
    /// The file the person picked for a song that has more than one: the song's `ref_id` to the file as `choices` lists it
    /// (`Songs / Firm Foundation.pro`). A key that is no song of this request or a file that is none of THAT song's
    /// candidates is ignored (the song is asked about as before), never an error.
    pub sources: BTreeMap<String, String>,
    /// What the person chose for a song that has no usable ProPresenter file (the song's `ref_id` to the way out). Only read
    /// for a song whose MultiTracks number no file in ProPresenter has: a song that has a file is never changed by it.
    pub fallbacks: BTreeMap<String, Fallback>,
}

/// The way out a person chose for a song whose MultiTracks number has no usable file in ProPresenter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fallback {
    /// Copy the file of the same title that has another MultiTracks number, sections mapped by name.
    SameTitle,
    /// Copy this file of the Songs library (written as `choices` lists it: `Songs / Firm Foundation.pro`).
    Pick(String),
}

/// Which way out a copy was made by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, rename = "AddSongsFallbackKind")]
pub enum FallbackKind {
    SameTitle,
    Pick,
}

/// What is offered for a song that has no usable file: ONE pre-selected default, applied by a Continue that asks for it. The
/// other ways out (try the import again, pick another song, skip) are always there and need nothing from the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsOffer")]
pub struct FallbackOffer {
    /// The default: `same_title`; `None` when no other song maps every section by name (the person then tries again, picks another song or skips).
    pub default: Option<FallbackKind>,
    /// The plain sentence of the default: `Same title, different MultiTracks number (18885, Playback has 28708). Mapped by section names.`
    pub text: String,
    /// The file the default copies from, `Songs / I Thank God.pro`.
    pub source: Option<String>,
    /// The other file's MultiTracks number (`same_title`).
    #[ts(type = "number | null")]
    pub other_id: Option<u64>,
    /// What the copy will be called, without `.pro`.
    pub file: Option<String>,
}

/// How the file of a song with more than one candidate was settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, rename = "AddSongsChosenBy")]
pub enum ChosenBy {
    /// The person picked it (this request's `sources`).
    Pick,
    /// Exactly one candidate's file name is the song's title: the one rule StagePilot uses before asking.
    Title,
}

/// What will happen to one song.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, rename = "AddSongsAction")]
pub enum SongAction {
    /// A copy that already plays what Playback plays is in the Playback library: it is used, nothing is made.
    Reuse,
    /// A new file `<Song> (n)` is made in the Playback library from the song ProPresenter has.
    Copy,
    /// ProPresenter does not have the song: it is imported through ProPresenter's Search, then copied as above.
    ImportThenCopy,
    /// The song is the one entry of ProPresenter's Songs library with this title and goes into the playlist as it is: no copy,
    /// no import, no arrangement or key change.
    AsIs,
    /// More than one file in ProPresenter could be this song and StagePilot does not guess which.
    NeedsChoice,
    /// No file in ProPresenter has this song's MultiTracks number and the import cannot be tried now (`reason` says why): the
    /// song is not added by this change and goes to its offered default when the person says Continue. Never stuck.
    NeedsFallback,
    /// Nothing can be done for this song, and `reason` says why.
    Blocked,
    /// Playback says the item is not a song (a soundbed, a click track): there is nothing to import or copy. It is a plain row, not
    /// stuck and not a failure; the rest of the setlist still applies.
    NotASong,
}

impl SongAction {
    /// The song must be left out (listed in `skip`) before the change can be applied.
    pub fn is_stuck(self) -> bool {
        matches!(self, Self::NeedsChoice | Self::Blocked)
    }
}

/// A section that fits more than one group of the song and was given one of them. It never blocks; the person checks it in
/// ProPresenter after the import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsGuess")]
pub struct SongGuess {
    /// The section as Playback names it.
    pub section: String,
    /// Which use of this name in Playback's list it is, from 1.
    pub position: u32,
    /// How many times Playback uses the name.
    pub uses: u32,
    /// The group's name in the song (blank for Count Off).
    pub group_name: String,
    /// Which of the song's groups with that name was taken, from 1.
    pub group_index: u32,
    /// How many groups of the song have that name.
    pub groups: u32,
    /// The rule that picked it: `in_order`, `last_reused` or `repeat_in_turn`.
    pub rule: String,
    /// The plain sentence: `Interlude (3rd use) uses the 2nd "Interlude" group: check it in ProPresenter. ...`.
    pub text: String,
}

/// The guesses of a mapping, in playing order.
pub fn guesses_of(mapping: &[crate::pro_file::Mapped]) -> Vec<SongGuess> {
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    mapping
        .iter()
        .filter_map(|m| {
            let guess = m.guess.as_ref()?;
            let group_name = m.group_name.clone().unwrap_or_default();
            Some(SongGuess {
                section: m.section.clone(),
                position: count(guess.position),
                uses: count(guess.uses),
                group_index: count(guess.group_index),
                groups: count(guess.groups),
                rule: guess.rule.word().to_string(),
                text: guess.words(&m.section, &group_name),
                group_name,
            })
        })
        .collect()
}

/// How one section was matched to a group of the song.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsMapping")]
pub struct MappingLine {
    pub section: String,
    /// The group's name in the song (blank for Count Off).
    pub group: Option<String>,
    /// `full`, `only`, `identical`, `guessed` or `missing`.
    pub how: String,
    /// A plain sentence when the match is not the exact one.
    pub line: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsSong")]
pub struct SongPlan {
    pub ref_id: String,
    pub title: String,
    pub position: u32,
    #[ts(type = "number | null")]
    pub content_id: Option<u64>,
    /// Playback's content type of the item (the helper's `content_type_id`; a MultiTracks song is 26 or 13); `None` when not known.
    #[ts(type = "number | null")]
    pub content_type_id: Option<u32>,
    pub action: SongAction,
    /// The Playback-library file that will be used (reuse) or made (copy), without `.pro`.
    pub file: Option<String>,
    /// Where a copy is made from: `Songs / Alpha.pro`.
    pub source: Option<String>,
    #[serde(skip)]
    #[ts(skip)]
    pub source_file: Option<(String, String)>,
    /// What the imported file will be called (without `.pro`), for `import_then_copy`.
    pub import_as: Option<String>,
    /// Why nothing can be done (`blocked`) or why a choice is needed (`needs_choice`).
    pub reason: Option<String>,
    /// The files that could be this song, as `Songs / Firm Foundation.pro`: for `needs_choice` the ones to pick from; for a
    /// song settled by a pick or by the title rule the same list, so the person can pick another.
    pub choices: Vec<String>,
    /// What is offered when no file has this song's number (the import is planned or cannot be tried).
    pub offer: Option<FallbackOffer>,
    /// The way out this copy is made by (the person asked for it).
    pub via: Option<FallbackKind>,
    #[serde(skip)]
    #[ts(skip)]
    pub template_file: Option<(String, String)>,
    /// Set when `choices` had more than one file and one was used: by the person's pick or by the title rule.
    pub chosen_by: Option<ChosenBy>,
    /// The file used, written as in `choices`, when `chosen_by` is set.
    pub chosen_file: Option<String>,
    /// Plain lines about this song: how sections were matched, what happens to the key.
    pub notes: Vec<String>,
    /// The group names of the song's file that is used or copied, in the file's order (a name once). A custom arrangement is
    /// written with these. Empty when the file is not there yet (a song that is imported first) or cannot be read.
    pub groups: Vec<String>,
    /// The groups the arrangement plays, in order, repeats included (a blank Count Off group is `Count Off`).
    pub arrangement: Vec<String>,
    /// The name of the arrangement the playlist item will have (`Playback`, a custom name, or the one the file has selected).
    pub arrangement_name: Option<String>,
    /// For a song that is copied: each song-information field of the copy (original key, album, artist, notes, CCLI) with where its
    /// value comes from or that it is left blank, and what to check. Empty when no copy is made.
    pub metadata: Vec<String>,
    pub mapping: Vec<MappingLine>,
    /// Sections that fit more than one group and were given one: check them in ProPresenter. Never blocks.
    pub guesses: Vec<SongGuess>,
    pub sections: u32,
    pub key: Option<String>,
    /// The song's copy is already an item of the playlist: it is not added a second time.
    pub already_in_playlist: bool,
    /// Advisory only; never changes the add action.
    pub auto_presenter: AutoPresenterVerdict,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsPlaylist")]
pub struct PlaylistPlan {
    pub id: String,
    pub name: String,
    pub folder: Option<String>,
    /// A plain sentence: `at the end of the playlist`, `at the end of the section under the header "Worship"`.
    pub place: String,
    /// Position among the items where the new songs go (0 is first).
    pub insert_at: u32,
    pub total_items: u32,
    /// The item just before and just after the place.
    pub before: Option<String>,
    pub after: Option<String>,
    /// How many items stay exactly as they are (all of them).
    pub untouched: u32,
    /// Set when the playlist side cannot be done.
    pub blocked: Option<String>,
    /// A fingerprint of the items as read (names, kinds, durations): a change makes the plan stale.
    pub items_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsPlan")]
pub struct Plan {
    /// Names exactly this plan; `apply` refuses when what is true now would give another.
    pub plan_id: String,
    pub playlist: PlaylistPlan,
    pub songs: Vec<SongPlan>,
    /// Songs that would be added (not stuck).
    pub to_add: u32,
    /// Songs that are `blocked` or `needs_choice`.
    pub stuck: u32,
    /// Songs that go to their offered default only when the person says Continue (`needs_fallback`).
    pub needs_choice: u32,
    /// Before any screen step: what is ready for it and what is not. Not part of the plan's identity.
    pub preflight: Option<Preflight>,
    /// The playlist side is fine and at least one song can be added.
    pub can_apply: bool,
    /// ProPresenter's own words (`ProPresenter 19.0.1 (API v1)`), not part of the plan's identity.
    pub propresenter: Option<String>,
    /// A song can be imported through ProPresenter's Search from here.
    pub can_import: bool,
    pub warnings: Vec<String>,
    /// The songs that go in from the Songs library with `Full`, in the file's own key, because Playback's setlist does not have them. Named
    /// so that nobody takes them for the songs that will be played. Set by the server, which knows the setlist.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub not_in_setlist: Vec<String>,
}

/// The engine: a ProPresenter computer's files and screen, and ProPresenter's HTTP API.
pub struct AddSongs {
    pub(crate) host: Arc<dyn ProPresenterHost>,
    pub(crate) api: Arc<dyn ProPresenterApi>,
    pub(crate) backup_dir: PathBuf,
    pub(crate) timing: Timing,
    pub(crate) now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub(crate) new_uuid: Arc<dyn Fn() -> String + Send + Sync>,
    /// Sets a song's Lyrics Bus template in Playback during the apply. `None` (the default): the person has not allowed it, so the plan only
    /// says what could be fixed and nothing is ever asked of Playback.
    pub(crate) templates: Option<Arc<dyn TemplateSetter>>,
    pub(crate) preferred_template: Option<u8>,
    /// File names StagePilot remembers having made (a new copy never gets one of them).
    pub(crate) used_names: Vec<String>,
    /// The song's own `Songs` row is switched to its copy (a person's add). Off for Live mode, which touches no row it did not add.
    pub(crate) switch_originals: bool,
    /// What StagePilot learned of how Playback counts its songs: the verdict of a copy is the follower's.
    pub(crate) song_keys: Vec<SongKey>,
}

impl AddSongs {
    /// `backup_dir` is where playlist backups are kept (beside the settings file); `now` gives seconds since the epoch and
    /// `new_uuid` an upper-case uuid.
    pub fn new(
        host: Arc<dyn ProPresenterHost>,
        api: Arc<dyn ProPresenterApi>,
        backup_dir: PathBuf,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
        new_uuid: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self {
            host,
            api,
            backup_dir,
            timing: Timing::default(),
            now,
            new_uuid,
            templates: None,
            preferred_template: None,
            used_names: Vec::new(),
            switch_originals: true,
            song_keys: Vec::new(),
        }
    }

    /// Every row that is in the playlist stays as it is, also the song's own `Songs` row: the copy is added beside it.
    #[must_use]
    pub fn leaving_other_rows(mut self) -> Self {
        self.switch_originals = false;
        self
    }

    /// The files of the songs StagePilot remembers: a copy that is gone may still be open in ProPresenter, so its name is not used again.
    #[must_use]
    pub fn with_used_names(mut self, files: Vec<String>) -> Self {
        self.used_names = files;
        self
    }

    /// The keys the follower knows (`follow::key`), so that the preview and the report say of a song what the follower will.
    #[must_use]
    pub fn with_song_keys(mut self, keys: Vec<SongKey>) -> Self {
        self.song_keys = keys;
        self
    }

    /// Allows the `template` step: the setter is asked, before the copy, for every song whose plan offers the fix.
    #[must_use]
    pub fn with_template_setter(mut self, setter: Arc<dyn TemplateSetter>) -> Self {
        self.templates = Some(setter);
        self
    }

    /// The owner's explicit choice takes precedence over the lines in the song file.
    #[must_use]
    pub fn with_preferred_template(mut self, lines: u8) -> Self {
        self.preferred_template = Some(lines);
        self
    }

    /// Other waits than the product's (tests).
    #[must_use]
    pub fn with_timing(mut self, timing: Timing) -> Self {
        self.timing = timing;
        self
    }
}
