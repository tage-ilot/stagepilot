//! Turns what StagePilot knows about each plan song into "can it be followed, and how": the song's Playback data (sections,
//! lyric cues), where it lives in ProPresenter (the binding), the song file read through the Presenter Link host and the
//! schedule (`super::build_schedule`). Slow (it reads ProPresenter's playlist and files), so it never runs on the following
//! path: the follower only reads its last result.

use super::binding::{
    bindings_in_playlist, bindings_of_items, playlist_items, Binding, BindingStore, FileCache,
    LookError, PlaylistItem,
};
use super::{
    build_schedule_in, Alignment, CueProblem, LyricCue, Schedule, Section, SongMap, Unfollowable,
    HASH_VERSION, MIN_CUES,
};
use crate::link::api::{ApiError, ProPresenterApi};
use crate::link::ProPresenterHost;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use ts_rs::TS;

/// What the status shows for a song, in church-operator words (`SPEC.md`, "Per-song readiness").
pub const FOLLOWING_BY_CUES: &str = "Following by Playback cues";
/// A series whose cues per section are not the file's slides (a real 4 Line template): each section is spread over its slides.
pub const CUES_BY_SECTION: &str = "Aligned by section (Playback has fewer slides than the file)";
pub const NO_CUES_TEXT: &str = "Not available: Playback has no lyric cues for this song";
/// The Lyrics Bus template that fits a file whose text slides usually have `lines` lines (what the advice names).
pub fn template_phrase(lines: Option<usize>) -> String {
    match lines {
        // The usual case keeps the words it always had.
        Some(1) => "a ProPresenter 1 Line Template".to_string(),
        Some(n @ (2 | 4)) => format!("the ProPresenter {n} Line Template"),
        _ => "a ProPresenter Line Template that matches the file".to_string(),
    }
}

/// The name of the Playback template for a file with `lines` lines per slide, when it is one of Playback's three.
pub fn template_name(lines: Option<usize>) -> Option<String> {
    matches!(lines, Some(1 | 2 | 4))
        .then(|| format!("ProPresenter {} Line Template", lines.unwrap_or(0)))
}
pub const ARRANGEMENT_CHANGED: &str = "Arrangement was changed in ProPresenter";
pub const NOT_IN_PLAYLIST: &str = "Not in the ProPresenter playlist";
/// ProPresenter has no active playlist (`GET /v1/playlist/active` says `playlist: null`: at startup and after "clear layers"), so a
/// song with no remembered binding cannot be looked for. That is not a miss: one click on an item of the service playlist fixes it.
pub const NO_ACTIVE_PLAYLIST: &str =
    "ProPresenter has not shown anything from a playlist yet; click any item of the service playlist once";
/// Import preview only: the song is not in ProPresenter yet, so its copy (and so the verdict) exists only after the import.
pub const CHECKED_AFTER_IMPORT: &str = "Checked after the import";
pub const LINK_NOT_READY: &str = "ProPresenter Link not ready";
pub const SWITCH_OFF: &str = "Switch is off";
/// Two more cases the design list does not name.
pub const NOT_IN_PLAYBACK: &str = "Not in Playback's setlist";
pub const SECTIONS_CHANGED: &str =
    "The song's sections changed in Playback since it was added to ProPresenter";
pub const LIBRARY_NOT_READY: &str = "Playback's Library Link not ready";
pub const NO_SECTIONS: &str = "Playback has not given this song's sections yet";

/// What a plan song needs to be judged, taken from the Playback library plan.
#[derive(Debug, Clone, PartialEq)]
pub struct SongInput {
    /// The plan song's key (`LibraryPlanSong::key`).
    pub key: String,
    pub title: String,
    /// Playback's own number for the song in its setlist (what its heartbeat names); `None` when the song is not in Playback.
    pub playback_song_id: Option<i64>,
    /// The MultiTracks number.
    pub content_id: Option<u64>,
    pub sections: Vec<Section>,
    /// Per section, the part of the original recording it plays, `(from, to)` seconds (empty when not known): with it a cue list made
    /// on the original clock is repaired ([`super::clock`]).
    pub original: Vec<Option<(f64, f64)>>,
    pub cues: Vec<LyricCue>,
}

/// Whether and how a song is followed.
#[derive(Debug, Clone, PartialEq)]
pub enum Readiness {
    Cues,
    /// Followed by cues, but the file has slides Playback does not number (blank or background slides someone added), so the
    /// numbers were matched to the file by [`super::align`]: Check. `section` is the one whose first slide is worth a look.
    CuesAligned {
        section: String,
    },
    /// Followed by cues that Playback numbers with another number of lines per slide than the file has: mapped by lines. Check.
    CuesByLines {
        playback: usize,
        file: usize,
    },
    /// Followed by cues whose count per section is not the file's, whatever the lines (a real 4 Line series): each section's
    /// slides are spread over the file's slides of that section. Check.
    CuesBySection,
    /// Followed by cues, with something to say about them: the list was on the original recording's clock and its times were
    /// repaired, and/or `skipped` cues were left out (their slide is in no entry of the arrangement, like a cut Intro's lyrics, or
    /// they lie inside a cut): those are not fired and the slide before stays up. `base` is how the cues were matched to the file.
    CuesNoted {
        base: Box<Readiness>,
        notes: CueNotes,
    },
    /// No usable lyric cues. Keep the file's lines per slide even though there is no schedule.
    CuesUnavailable {
        problem: CueProblem,
        lines: Option<usize>,
    },
    NotInPlayback,
    NotInPlaylist,
    /// ProPresenter has no active playlist, so the song could not be looked for (see [`NO_ACTIVE_PLAYLIST`]).
    NoActivePlaylist,
    /// Import preview only (a song that is imported first): the copy does not exist yet, so the card gives the verdict after the add.
    CheckedAfterImport,
    ArrangementChanged,
    SectionsChanged,
    NoSections,
    LinkNotReady,
    /// Playback's Library Link does not answer, so the song's sections and cues are not known.
    LibraryNotReady,
    SwitchOff,
}

/// What was done to a cue list on the way to following it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CueNotes {
    /// The cues were made while the song was not loaded in Playback: their times were mapped through the arrangement's cuts.
    pub repaired: bool,
    /// Cues left out: no slide of the arrangement shows them, or they lie inside a cut.
    pub skipped: usize,
    /// Cues left out because they come at or after the end of the arranged song (Playback stops first).
    pub after_end: usize,
}

impl CueNotes {
    /// The words in brackets after the status: `the cues were made while this song was not loaded in Playback: times repaired; 1 cue
    /// of a cut section skipped`.
    pub fn words(&self) -> String {
        let mut parts = Vec::new();
        if self.repaired {
            parts.push(
                "the cues were made while this song was not loaded in Playback: times repaired"
                    .to_string(),
            );
        }
        if self.skipped > 0 {
            parts.push(format!(
                "{} cue{} of a cut section skipped",
                self.skipped,
                if self.skipped == 1 { "" } else { "s" }
            ));
        }
        if self.after_end > 0 {
            parts.push(if self.after_end == 1 {
                "1 cue after the end of the arranged song was left out".to_string()
            } else {
                format!(
                    "{} cues after the end of the arranged song were left out",
                    self.after_end
                )
            });
        }
        parts.join("; ")
    }
}

impl Readiness {
    /// The words shown for the song.
    pub fn text(&self) -> String {
        match self {
            Self::Cues => FOLLOWING_BY_CUES.to_string(),
            Self::CuesAligned { section } => format!(
                "{FOLLOWING_BY_CUES}, aligned with extra slides (check the first slide of {})",
                if section.trim().is_empty() {
                    "Count Off"
                } else {
                    section.trim()
                }
            ),
            Self::CuesByLines { playback, file } => format!(
                "Aligned by lines (Playback {playback} per slide, the file {file} per slide)"
            ),
            Self::CuesBySection => CUES_BY_SECTION.to_string(),
            Self::CuesNoted { base, notes } => format!("{} ({})", base.text(), notes.words()),
            Self::CuesUnavailable { problem, .. } => match problem {
                CueProblem::NoCues => NO_CUES_TEXT.to_string(),
                CueProblem::TooFew { cues } => format!(
                    "Not available: only {cues} lyric cues (at least {MIN_CUES} are needed)"
                ),
                CueProblem::Mismatch { max_slide, file_cues } => format!(
                    "Not available: the cues do not match the file (cues go to slide {max_slide}, file has {file_cues} cues)"
                ),
                other => format!("Not available: the cues cannot be placed ({})", other.words()),
            },
            Self::NotInPlayback => NOT_IN_PLAYBACK.to_string(),
            Self::NotInPlaylist => NOT_IN_PLAYLIST.to_string(),
            Self::NoActivePlaylist => NO_ACTIVE_PLAYLIST.to_string(),
            Self::CheckedAfterImport => CHECKED_AFTER_IMPORT.to_string(),
            Self::ArrangementChanged => ARRANGEMENT_CHANGED.to_string(),
            Self::SectionsChanged => SECTIONS_CHANGED.to_string(),
            Self::NoSections => NO_SECTIONS.to_string(),
            Self::LinkNotReady => LINK_NOT_READY.to_string(),
            Self::LibraryNotReady => LIBRARY_NOT_READY.to_string(),
            Self::SwitchOff => SWITCH_OFF.to_string(),
        }
    }

    /// A second line that says what to do, when there is something to do, for a file whose slides have one line of text.
    pub fn advice(&self) -> Option<String> {
        self.advice_for(match self {
            Self::CuesUnavailable { lines, .. } => *lines,
            _ => Some(1),
        })
    }

    /// [`Self::advice`] naming the Playback template that fits a file whose text slides usually have `lines` lines.
    pub fn advice_for(&self, lines: Option<usize>) -> Option<String> {
        match self {
            Self::CuesUnavailable { problem, .. } => Some(match problem {
                CueProblem::NoCues => format!(
                    "In Playback open the song, Lyrics Bus, and choose {}. If Playback only offers \"Request Production Cues\", MultiTracks has not made cues for this song yet.",
                    template_phrase(lines)
                ),
                CueProblem::TooFew { .. } | CueProblem::Mismatch { .. } => format!(
                    "In Playback choose {} for this song", template_phrase(lines)
                ),
                _ => "Open the song in Playback and check its Lyrics Bus cues".into(),
            }),
            Self::CuesNoted { base, .. } => base.advice_for(lines),
            Self::CuesByLines { .. } | Self::CuesBySection => Some(format!(
                "Matching the template is still best: in Playback choose {} for this song",
                template_phrase(lines)
            )),
            _ => None,
        }
    }

    /// `cues` when the song is followed, else `None`.
    pub fn following(&self) -> Option<&'static str> {
        match self {
            Self::Cues
            | Self::CuesAligned { .. }
            | Self::CuesByLines { .. }
            | Self::CuesBySection
            | Self::CuesNoted { .. } => Some("cues"),
            _ => None,
        }
    }

    /// A short code for the window.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cues => "cues",
            Self::CuesAligned { .. } => "cues_aligned",
            Self::CuesByLines { .. } => "cues_by_lines",
            Self::CuesBySection => "cues_by_section",
            Self::CuesNoted { notes, .. } if notes.repaired => "cues_repaired",
            Self::CuesNoted { .. } => "cues_skipping",
            Self::CuesUnavailable { problem, .. } => match problem {
                CueProblem::NoCues => "no_cues",
                CueProblem::TooFew { .. } => "too_few_cues",
                CueProblem::Mismatch { .. } => "cues_do_not_match",
                _ => "cues_unusable",
            },
            Self::NotInPlayback => "not_in_playback",
            Self::NotInPlaylist => "not_in_playlist",
            Self::NoActivePlaylist => "no_active_playlist",
            Self::CheckedAfterImport => "checked_after_import",
            Self::ArrangementChanged => "arrangement_changed",
            Self::SectionsChanged => "sections_changed",
            Self::NoSections => "no_sections",
            Self::LinkNotReady => "link_not_ready",
            Self::LibraryNotReady => "library_not_ready",
            Self::SwitchOff => "switch_off",
        }
    }
}

/// The same readiness words used by the follower and the Presenter Link import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct AutoPresenterVerdict {
    pub works: bool,
    pub code: String,
    pub text: String,
    pub advice: Option<String>,
    /// `set_template` when StagePilot could make the song work by setting its Lyrics Bus template in Playback during the import (the song
    /// has no cues, Playback's choice for it is User Cues, and the file's lines per slide match one of Playback's three templates). Left
    /// out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fix: Option<String>,
    /// The template that fix would set, in Playback's own words (`ProPresenter 1 Line Template`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub template: Option<String>,
    /// What the preview says about the fix, before it happens: that StagePilot will do it, or that it could and how to switch that on.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fix_words: Option<String>,
    /// The file's usual lines per slide, when it was read. Not sent anywhere: the fix needs it to name the template.
    #[serde(skip)]
    #[ts(skip)]
    pub lines: Option<usize>,
}

/// The one fix StagePilot can offer for a song that is not available.
pub const FIX_SET_TEMPLATE: &str = "set_template";

impl AutoPresenterVerdict {
    pub fn new(readiness: &Readiness, lines: Option<usize>) -> Self {
        Self {
            works: readiness.following().is_some(),
            code: readiness.code().into(),
            text: readiness.text(),
            advice: readiness.advice_for(lines),
            fix: None,
            template: None,
            fix_words: None,
            lines,
        }
    }
}

/// Status rollup in the same order as the plan, with one reason per unavailable song.
#[derive(Debug, Default, Serialize, TS)]
#[ts(export)]
pub struct FollowSummary {
    pub followable: u32,
    pub total: u32,
    pub not_available: Vec<NotAvailableSong>,
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct NotAvailableSong {
    pub key: String,
    pub title: String,
    pub code: String,
    pub text: String,
    pub advice: Option<String>,
}

/// Judge exactly the same arrangement and cue data, whether preparing the live schedule or previewing an import.
pub(crate) fn assess(map: &SongMap, song: &SongInput) -> (Readiness, Option<Schedule>) {
    let schedule = match build_schedule_in(map, &song.sections, &song.original, &song.cues) {
        Ok(schedule) => schedule,
        Err(error) => {
            let readiness = match error {
                Unfollowable::NoSections => Readiness::NoSections,
                Unfollowable::ArrangementDiffers { .. } => Readiness::SectionsChanged,
                Unfollowable::File(_) => Readiness::ArrangementChanged,
                Unfollowable::Cues(problem) => Readiness::CuesUnavailable {
                    problem,
                    lines: map.lines_per_slide(),
                },
            };
            return (readiness, None);
        }
    };
    let base = match &schedule.alignment {
        None => Readiness::Cues,
        Some(Alignment {
            lines: Some(fit), ..
        }) => Readiness::CuesByLines {
            playback: fit.playback,
            file: fit.file,
        },
        Some(Alignment {
            by_section: true, ..
        }) => Readiness::CuesBySection,
        Some(alignment) => Readiness::CuesAligned {
            section: song
                .sections
                .get(alignment.check_section)
                .map(|section| section.name.clone())
                .unwrap_or_default(),
        },
    };
    let notes = CueNotes {
        repaired: schedule.clock_repaired,
        // `skipped_cues` counts the cues after the arranged end too; they have their own words.
        skipped: schedule.skipped_cues - schedule.after_end_cues,
        after_end: schedule.after_end_cues,
    };
    let readiness = if notes == CueNotes::default() {
        base
    } else {
        Readiness::CuesNoted {
            base: Box::new(base),
            notes,
        }
    };
    (readiness, Some(schedule))
}

/// Everything the follower needs for one followable song.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub key: String,
    pub title: String,
    pub schedule: Schedule,
    pub binding: Binding,
    /// The name of each section (arrangement entry), in playing order.
    pub section_names: Vec<String>,
    /// The usual lines of text per slide in the song file (which Playback Lyrics Bus template fits it).
    pub lines_per_slide: Option<usize>,
    /// Playback's lines per slide (its Lyrics Bus template: 1, 2 or 4), worked out from its cues; `None` when it has none or they
    /// do not say.
    pub playback_lines: Option<usize>,
}

/// One plan song's verdict.
#[derive(Debug, Clone, PartialEq)]
pub struct SongStatus {
    pub key: String,
    pub title: String,
    pub playback_song_id: Option<i64>,
    pub readiness: Readiness,
    /// Present when the song is followed.
    pub prepared: Option<Arc<Prepared>>,
    /// ProPresenter answers 403 for the song's file: MultiTracks has not authorised it, so ProPresenter may refuse to show it. A
    /// warning only: the song is followed as before.
    pub not_authorised: bool,
}

impl SongStatus {
    /// The usual lines of text per slide in the song's file, when the file was read.
    pub fn lines_per_slide(&self) -> Option<usize> {
        match &self.readiness {
            Readiness::CuesUnavailable { lines, .. } => *lines,
            _ => self.prepared.as_ref().and_then(|p| p.lines_per_slide),
        }
    }

    /// Playback's lines per slide as its cues say, when they do.
    pub fn playback_lines(&self) -> Option<usize> {
        self.prepared.as_ref().and_then(|p| p.playback_lines)
    }

    /// The second line that says what to do, naming the template that fits the file.
    pub fn advice(&self) -> Option<String> {
        self.readiness.advice_for(self.lines_per_slide())
    }
}

/// The reader of ProPresenter's playlists and song files.
pub struct Preparer {
    store: Arc<dyn BindingStore>,
    cache: tokio::sync::Mutex<FileCache>,
    /// What ProPresenter answered about each presentation's authorisation, and when.
    authorised: std::sync::Mutex<HashMap<String, (std::time::Instant, bool)>>,
}

fn lock_map<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What one pass has already read, so each playlist is read once however many songs ask.
#[derive(Default)]
struct Looked {
    playlists: HashMap<String, Option<Vec<PlaylistItem>>>,
    /// The followable songs of the active playlist (`Err`: it could not be read).
    active: Option<Result<Vec<Binding>, ()>>,
    /// ProPresenter said it has no active playlist.
    no_active_playlist: bool,
}

enum Lookup {
    Found(Binding),
    Missing,
    /// ProPresenter has no active playlist: the song could not be looked for.
    NoActivePlaylist,
    Down,
}

impl Preparer {
    pub fn new(store: Arc<dyn BindingStore>) -> Self {
        Self {
            store,
            cache: tokio::sync::Mutex::new(FileCache::default()),
            authorised: std::sync::Mutex::new(HashMap::new()),
        }
    }

    pub fn store(&self) -> &Arc<dyn BindingStore> {
        &self.store
    }

    /// Reads the playlist of a job that has just added songs and remembers the songs it can bind (`only`: the files the job
    /// added or found, with `.pro`). Returns how many were remembered.
    pub async fn remember_playlist(
        &self,
        host: &dyn ProPresenterHost,
        api: &dyn ProPresenterApi,
        playlist_id: &str,
        only: &std::collections::BTreeSet<String>,
    ) -> Result<usize, LookError> {
        let mut cache = self.cache.lock().await;
        cache.refresh(host).await?;
        let playlist = api.playlist(playlist_id).await?;
        let found = bindings_of_items(
            host,
            &mut cache,
            playlist_id,
            &playlist_items(&playlist),
            Some(only),
        )
        .await?;
        let mut kept = 0;
        for binding in found {
            if self.store.remember(binding).is_ok() {
                kept += 1;
            }
        }
        Ok(kept)
    }

    /// Every song with the same reason, nothing read from anywhere (a song Playback does not have is said so instead).
    pub fn unavailable(songs: &[SongInput], why: Readiness) -> Vec<SongStatus> {
        songs
            .iter()
            .map(|song| SongStatus {
                key: song.key.clone(),
                title: song.title.clone(),
                playback_song_id: song.playback_song_id,
                readiness: if song.playback_song_id.is_none() && why != Readiness::SwitchOff {
                    Readiness::NotInPlayback
                } else {
                    why.clone()
                },
                prepared: None,
                not_authorised: false,
            })
            .collect()
    }

    /// Judges every song. `link_ready`: the ProPresenter Link and API are set up (nothing is read from ProPresenter when not).
    pub async fn prepare(
        &self,
        host: &dyn ProPresenterHost,
        api: &dyn ProPresenterApi,
        songs: &[SongInput],
        link_ready: bool,
    ) -> Vec<SongStatus> {
        let verdict = |song: &SongInput, readiness: Readiness| SongStatus {
            key: song.key.clone(),
            title: song.title.clone(),
            playback_song_id: song.playback_song_id,
            readiness,
            prepared: None,
            not_authorised: false,
        };
        if !link_ready {
            return Self::unavailable(songs, Readiness::LinkNotReady);
        }
        let mut cache = self.cache.lock().await;
        if cache.refresh(host).await.is_err() {
            return songs
                .iter()
                .map(|s| verdict(s, Readiness::LinkNotReady))
                .collect();
        }
        let stored = self.store.all();
        let mut looked = Looked::default();
        let mut out = Vec::with_capacity(songs.len());
        for song in songs {
            if song.playback_song_id.is_none() {
                out.push(verdict(song, Readiness::NotInPlayback));
                continue;
            }
            let Some(content_id) = song.content_id else {
                out.push(verdict(song, Readiness::NotInPlaylist));
                continue;
            };
            let lookup = self
                .binding_for(
                    host,
                    api,
                    content_id,
                    stored.get(&content_id),
                    &mut cache,
                    &mut looked,
                )
                .await;
            let binding = match lookup {
                Lookup::Found(b) => b,
                Lookup::Missing => {
                    out.push(verdict(song, Readiness::NotInPlaylist));
                    continue;
                }
                Lookup::NoActivePlaylist => {
                    out.push(verdict(song, Readiness::NoActivePlaylist));
                    continue;
                }
                Lookup::Down => {
                    out.push(verdict(song, Readiness::LinkNotReady));
                    continue;
                }
            };
            let uuid = binding.presentation_uuid.clone();
            match self.judge(host, song, binding, &mut cache).await {
                Ok((readiness, prepared)) => {
                    let not_authorised = self.not_authorised(api, &uuid).await;
                    out.push(SongStatus {
                        key: song.key.clone(),
                        title: song.title.clone(),
                        playback_song_id: song.playback_song_id,
                        readiness,
                        prepared: prepared.map(Arc::new),
                        not_authorised,
                    });
                }
                Err(readiness) => out.push(verdict(song, readiness)),
            }
        }
        out
    }

    /// Whether ProPresenter answers 403 for this presentation (MultiTracks has not authorised the file). Asked at most once in five
    /// minutes for one presentation: the answer is a big one and does not change by itself. An answer that is not a clear 403 says no.
    async fn not_authorised(&self, api: &dyn ProPresenterApi, uuid: &str) -> bool {
        const KEEP: std::time::Duration = std::time::Duration::from_secs(300);
        // A 403 may be the one MultiTracks answers before it authorises the song: it is looked at again soon.
        if let Some((at, said)) = lock_map(&self.authorised).get(uuid) {
            if at.elapsed()
                < if *said {
                    std::time::Duration::from_secs(20)
                } else {
                    KEEP
                }
            {
                return *said;
            }
        }
        let said = matches!(
            api.presentation_opened(uuid).await,
            Err(ApiError::Status(403))
        );
        lock_map(&self.authorised).insert(uuid.to_string(), (std::time::Instant::now(), said));
        said
    }

    /// The song's binding: the remembered one while its item is still in its playlist, else the one found in the active playlist
    /// (and then remembered).
    async fn binding_for(
        &self,
        host: &dyn ProPresenterHost,
        api: &dyn ProPresenterApi,
        content_id: u64,
        remembered: Option<&Binding>,
        cache: &mut FileCache,
        looked: &mut Looked,
    ) -> Lookup {
        if let Some(binding) = remembered {
            if !looked.playlists.contains_key(&binding.playlist_id) {
                let read = match api.playlist(&binding.playlist_id).await {
                    Ok(value) => Some(playlist_items(&value)),
                    Err(ApiError::NotFound) => None,
                    Err(_) => return Lookup::Down,
                };
                looked.playlists.insert(binding.playlist_id.clone(), read);
            }
            let item = looked
                .playlists
                .get(&binding.playlist_id)
                .and_then(Option::as_ref)
                .and_then(|items| {
                    items
                        .iter()
                        .find(|i| i.presentation_uuid == binding.presentation_uuid)
                });
            if let Some(item) = item {
                let mut binding = binding.clone();
                binding.item_index = item.index;
                return Lookup::Found(binding);
            }
        }
        if looked.active.is_none() {
            looked.active = Some(match api.active_playlist().await {
                Ok(None) => {
                    looked.no_active_playlist = true;
                    Ok(Vec::new())
                }
                Ok(Some(found)) => {
                    match find_all_in(host, api, cache, &found.playlist_uuid).await {
                        Ok(list) => Ok(list),
                        Err(_) => Err(()),
                    }
                }
                Err(_) => Err(()),
            });
        }
        match looked.active.as_ref() {
            Some(Ok(list)) => match list.iter().find(|b| b.content_id == content_id) {
                Some(found) => {
                    let _ = self.store.remember(found.clone());
                    Lookup::Found(found.clone())
                }
                None if looked.no_active_playlist => Lookup::NoActivePlaylist,
                None => Lookup::Missing,
            },
            Some(Err(())) => Lookup::Down,
            None => Lookup::Missing,
        }
    }

    /// Reads the song's file and builds its schedule; the file must be the arrangement the binding remembers.
    async fn judge(
        &self,
        host: &dyn ProPresenterHost,
        song: &SongInput,
        binding: Binding,
        cache: &mut FileCache,
    ) -> Result<(Readiness, Option<Prepared>), Readiness> {
        let parsed = match cache.parsed(host, &binding.file).await {
            Ok(Some(parsed)) => parsed,
            // The copy is gone or is not a song any more.
            Ok(None) => return Err(Readiness::NotInPlaylist),
            Err(_) => return Err(Readiness::LinkNotReady),
        };
        let Ok(map) = parsed.map.as_ref() else {
            return Err(Readiness::ArrangementChanged);
        };
        if parsed.multitracks_id != Some(binding.content_id) {
            return Err(Readiness::ArrangementChanged);
        }
        let mut binding = binding;
        if binding.hash_version < HASH_VERSION {
            // Saved when the fingerprint still counted every group's slides: slides added since are no reason to stop. It is
            // rebuilt from the file as it is now, and remembered.
            binding.arrangement_hash = map.arrangement_hash();
            binding.hash_version = HASH_VERSION;
            binding.group_cues = map.groups().iter().map(|g| g.cues).collect();
            let _ = self.store.remember(binding.clone());
        } else if map.arrangement_hash() != binding.arrangement_hash {
            return Err(Readiness::ArrangementChanged);
        }
        let (readiness, schedule) = assess(map, song);
        let prepared = schedule.map(|schedule| Prepared {
            key: song.key.clone(),
            title: song.title.clone(),
            playback_lines: schedule.playback_lines,
            schedule,
            binding,
            section_names: song.sections.iter().map(|s| s.name.clone()).collect(),
            lines_per_slide: map.lines_per_slide(),
        });
        Ok((readiness, prepared))
    }
}

/// Every followable binding of one playlist (the active one), for a pass that asks about several songs.
async fn find_all_in(
    host: &dyn ProPresenterHost,
    api: &dyn ProPresenterApi,
    cache: &mut FileCache,
    playlist_id: &str,
) -> Result<Vec<Binding>, LookError> {
    bindings_in_playlist(host, api, cache, playlist_id, None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noted(base: Readiness, repaired: bool, skipped: usize) -> Readiness {
        Readiness::CuesNoted {
            base: Box::new(base),
            notes: CueNotes {
                repaired,
                skipped,
                after_end: 0,
            },
        }
    }

    #[test]
    fn the_status_says_what_was_done_to_the_cues() {
        assert_eq!(
            noted(Readiness::Cues, true, 1).text(),
            "Following by Playback cues (the cues were made while this song was not loaded in Playback: times repaired; 1 cue of a cut section skipped)"
        );
        assert_eq!(
            noted(Readiness::Cues, true, 0).text(),
            "Following by Playback cues (the cues were made while this song was not loaded in Playback: times repaired)"
        );
        assert_eq!(
            noted(Readiness::Cues, false, 4).text(),
            "Following by Playback cues (4 cues of a cut section skipped)"
        );
        assert_eq!(
            noted(
                Readiness::CuesAligned {
                    section: "Verse 1".into()
                },
                false,
                1
            )
            .text(),
            "Following by Playback cues, aligned with extra slides (check the first slide of Verse 1) (1 cue of a cut section skipped)"
        );
    }

    #[test]
    fn the_codes_and_the_follow_kind_of_a_noted_song() {
        assert_eq!(noted(Readiness::Cues, true, 0).code(), "cues_repaired");
        assert_eq!(noted(Readiness::Cues, true, 2).code(), "cues_repaired");
        assert_eq!(noted(Readiness::Cues, false, 2).code(), "cues_skipping");
        assert_eq!(noted(Readiness::Cues, false, 2).following(), Some("cues"));
        assert_eq!(noted(Readiness::Cues, false, 2).advice(), None);
    }

    #[test]
    fn all_cue_problems_are_unavailable_with_exact_words_and_advice() {
        let template_advice = "In Playback choose the ProPresenter 2 Line Template for this song";
        let check_advice = "Open the song in Playback and check its Lyrics Bus cues";
        for (problem, code, text, advice) in [
            (CueProblem::NoCues, "no_cues", "Not available: Playback has no lyric cues for this song", "In Playback open the song, Lyrics Bus, and choose the ProPresenter 2 Line Template. If Playback only offers \"Request Production Cues\", MultiTracks has not made cues for this song yet."),
            (CueProblem::TooFew { cues: 2 }, "too_few_cues", "Not available: only 2 lyric cues (at least 3 are needed)", template_advice),
            (CueProblem::Mismatch { max_slide: 30, file_cues: 54 }, "cues_do_not_match", "Not available: the cues do not match the file (cues go to slide 30, file has 54 cues)", template_advice),
            (CueProblem::BadTime, "cues_unusable", "Not available: the cues cannot be placed (a cue has no usable time)", check_advice),
            (CueProblem::AfterEnd { time_s: 50.0, slide: 2 }, "cues_unusable", "Not available: the cues cannot be placed (cue after the song end)", check_advice),
            (CueProblem::NoSection { time_s: 20.0, slide: 2 }, "cues_unusable", "Not available: the cues cannot be placed (a cue is in no section)", check_advice),
            (CueProblem::ClockUnknown, "cues_unusable", "Not available: the cues cannot be placed (cannot tell which clock these cues use)", check_advice),
        ] {
            let readiness = Readiness::CuesUnavailable { problem, lines: Some(2) };
            let got = AutoPresenterVerdict::new(&readiness, Some(2));
            assert_eq!(readiness.following(), None);
            assert!(!got.works);
            assert_eq!(got.code, code);
            assert_eq!(got.text, text);
            assert_eq!(got.advice.as_deref(), Some(advice));
        }
    }
}
