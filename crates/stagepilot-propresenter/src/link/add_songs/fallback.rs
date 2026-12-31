//! The way out for a song whose MultiTracks number has no usable file in ProPresenter, and the checks before a screen step.
//!
//! Rule of the product: the Playback song's number is the identity. A file of the same title but another number is NEVER used
//! by the normal path. It is only offered here, as ONE pre-selected default that a person confirms with Continue; the copy then
//! carries Playback's number in its licence record, so everything built around the exact Playback song (the arrangement, the
//! Auto-Presenter's binding) finds it by that number.

use super::plan::{clean_name, same_key, stem, World};
use super::{AddSongs, Fallback, FallbackKind, FallbackOffer, SongPlan, WantedSong};
use crate::link::{IndexEntry, PLAYBACK_LIBRARY, SONGS_LIBRARY};
use crate::pro_file::{resolve_cued, How};
use serde::Serialize;
use ts_rs::TS;

/// Files that are opened to look for a same-title file or a pattern.
const MAX_LOOKED_AT: usize = 6;

/// The label every file is written as in the offers and picks: `Songs / Firm Foundation.pro`.
fn label(library: &str, file: &str) -> String {
    format!("{library} / {file}")
}

/// What a song that has a file with another number is called when it is offered (`18885`).
fn other_number(id: Option<u64>) -> String {
    id.map_or_else(|| "none".to_string(), |n| n.to_string())
}

/// The sentence of the same-title default.
pub(super) fn same_title_words(other: Option<u64>, playback: u64) -> String {
    match other {
        Some(n) => format!(
            "Same title, different MultiTracks number ({n}, Playback has {playback}). Mapped by section names."
        ),
        None => format!(
            "Same title, but the file has no MultiTracks number (Playback has {playback}). Mapped by section names."
        ),
    }
}

/// What is said when no file offers itself as a default: a song is never made without its lyrics, so the way out is the person's.
const NO_DEFAULT_WORDS: &str = "No other ProPresenter song maps every section of Playback by its name. Try the import again, pick another ProPresenter song, or skip this song.";

impl AddSongs {
    /// The files of ProPresenter's Songs library, written as a pick writes them (`Songs / Firm Foundation.pro`), by name. For the
    /// chooser of "Pick another ProPresenter song": the Songs library only, nothing else can be picked.
    pub async fn songs_files(&self) -> Result<Vec<String>, super::PlanError> {
        let mut files: Vec<String> = self
            .host
            .list_library(SONGS_LIBRARY)
            .await
            .map_err(super::PlanError::Host)?
            .into_iter()
            .filter(|f| !super::is_key_file(&f.name))
            .map(|f| label(SONGS_LIBRARY, &f.name))
            .collect();
        files.sort_by_key(|f| f.to_lowercase());
        Ok(files)
    }

    /// The files of another library entry with the same title and another (or no) MultiTracks number, Songs first. Never the
    /// song's own number (that is the normal path) and never a copy StagePilot made in the Playback library.
    pub(super) fn same_title_files<'a>(
        &self,
        wanted: &WantedSong,
        id: u64,
        world: &'a World,
    ) -> Vec<&'a IndexEntry> {
        let title = same_key(&wanted.title);
        let mut files: Vec<&IndexEntry> = world
            .index
            .iter()
            .filter(|e| e.multitracks_id != Some(id) && e.library != PLAYBACK_LIBRARY)
            .filter(|e| !title.is_empty() && same_key(stem(&e.file)) == title)
            .collect();
        files.sort_by(|a, b| {
            (a.library != SONGS_LIBRARY, &a.library, &a.file).cmp(&(
                b.library != SONGS_LIBRARY,
                &b.library,
                &b.file,
            ))
        });
        files.truncate(MAX_LOOKED_AT);
        files
    }

    /// The first file among `files` whose every Playback section maps by its exact name (`full`), read now.
    pub(super) async fn first_full_map<'a>(
        &self,
        wanted: &WantedSong,
        files: &[&'a IndexEntry],
    ) -> Option<&'a IndexEntry> {
        for entry in files {
            if let Some(song) = self.song_of(&entry.library, &entry.file).await {
                let (mapping, _) = resolve_cued(&song, &wanted.copy_sections(), wanted.copy_cued());
                if !mapping.is_empty() && mapping.iter().all(|m| m.how == How::Full) {
                    return Some(entry);
                }
            }
        }
        None
    }

    /// What is offered for a song with no file of its number: the same-title copy when every section maps by name, else
    /// nothing (and the sentence says why). Never a song without its lyrics.
    pub(super) async fn offer_for(
        &self,
        wanted: &WantedSong,
        id: u64,
        world: &World,
        taken: &mut std::collections::BTreeSet<String>,
    ) -> FallbackOffer {
        let same = self.same_title_files(wanted, id, world);
        if let Some(entry) = self.first_full_map(wanted, &same).await {
            let base = clean_name(wanted.plan_name.as_deref().unwrap_or(&wanted.title));
            return FallbackOffer {
                default: Some(FallbackKind::SameTitle),
                text: same_title_words(entry.multitracks_id, id),
                source: Some(label(&entry.library, &entry.file)),
                other_id: entry.multitracks_id,
                file: Some(super::plan::peek_copy_name(&base, taken)),
            };
        }
        FallbackOffer {
            default: None,
            text: NO_DEFAULT_WORDS.to_string(),
            source: None,
            other_id: None,
            file: None,
        }
    }

    /// Fills `plan` for the way out the person chose. A way out that cannot be made says why and blocks the song (the offer stays).
    pub(super) async fn plan_fallback(
        &self,
        mut plan: SongPlan,
        wanted: &WantedSong,
        id: u64,
        world: &World,
        taken: &mut std::collections::BTreeSet<String>,
        chosen: &Fallback,
    ) -> SongPlan {
        let base = clean_name(wanted.plan_name.as_deref().unwrap_or(&wanted.title));
        match chosen {
            Fallback::SameTitle | Fallback::Pick(_) => {
                let entry: Option<IndexEntry> = match chosen {
                    Fallback::SameTitle => {
                        let same = self.same_title_files(wanted, id, world);
                        self.first_full_map(wanted, &same).await.cloned()
                    }
                    Fallback::Pick(picked) => world
                        .index
                        .iter()
                        .find(|e| {
                            e.library == SONGS_LIBRARY && label(&e.library, &e.file) == *picked
                        })
                        .cloned(),
                };
                let Some(entry) = entry else {
                    plan.reason = Some(match chosen {
                        Fallback::Pick(_) => "That file is not in ProPresenter's Songs library any more. Pick another song.".to_string(),
                        _ => "No file of the same title maps every section of Playback by its name any more. Look at the offer again.".to_string(),
                    });
                    return plan;
                };
                let Some((song, bytes)) = self.song_with_bytes(&entry.library, &entry.file).await
                else {
                    plan.reason = Some(
                        "ProPresenter's file for this song could not be read, so nothing can be copied from it."
                            .into(),
                    );
                    return plan;
                };
                let (mapping, from_cues) =
                    resolve_cued(&song, &wanted.copy_sections(), wanted.copy_cued());
                if from_cues {
                    plan.notes.push(super::plan::cue_arrangement_note(
                        mapping.len(),
                        wanted.sections.len(),
                    ));
                }
                plan.mapping = mapping
                    .iter()
                    .map(|m| super::MappingLine {
                        section: m.section.clone(),
                        group: m.group_name.clone(),
                        how: super::plan::how_word(m.how).to_string(),
                        line: None,
                    })
                    .collect();
                if mapping.iter().any(|m| !m.is_mapped()) {
                    plan.reason = Some(format!(
                        "These sections have no group with that name in the song: {}. Nothing is made for this song.",
                        crate::pro_file::unmapped_names(&mapping).join(", ")
                    ));
                    return plan;
                }
                plan.guesses = super::guesses_of(&mapping);
                plan.action = super::SongAction::Copy;
                plan.metadata = super::plan::metadata_lines(wanted, Some(&bytes));
                plan.auto_presenter = self.preview_follow_copy(wanted, &bytes, Some(id));
                plan.via = Some(if matches!(chosen, Fallback::Pick(_)) {
                    FallbackKind::Pick
                } else {
                    FallbackKind::SameTitle
                });
                plan.file = Some(super::plan::claim_copy_name_pub(&base, taken));
                plan.source = Some(label(&entry.library, &entry.file));
                plan.source_file = Some((entry.library.clone(), entry.file.clone()));
                let words = if plan.via == Some(FallbackKind::SameTitle) {
                    same_title_words(entry.multitracks_id, id)
                } else {
                    format!(
                        "You picked \"{}\" (MultiTracks number {}, Playback has {id}). Mapped by section names.",
                        stem(&entry.file),
                        other_number(entry.multitracks_id)
                    )
                };
                plan.notes.insert(0, words);
                plan.notes.push(format!(
                    "The copy says MultiTracks number {id} so that StagePilot and the Auto-Presenter find it as Playback's song."
                ));
                plan
            }
        }
    }

    // ---- the checks before a screen step ------------------------------------------------------------------------------------

    /// What a screen step needs: the screen unlocked, StagePilot allowed to control ProPresenter, ProPresenter's Search reachable.
    /// Reads and asks only; nothing is typed or clicked. A check that cannot be made from here is `Unknown` and never blocks.
    pub(crate) async fn preflight(&self, typed: bool) -> Preflight {
        let mut checks: Vec<PreflightCheck> = Vec::new();
        // 1. the screen
        let locked = self.host.screen_locked().await;
        checks.push(match locked {
            Some(true) => PreflightCheck::new(
                "screen_unlocked",
                CheckState::NotReady,
                "The screen of the ProPresenter computer is locked.",
                Some("Unlock the ProPresenter computer's screen before you import."),
            ),
            Some(false) => PreflightCheck::new(
                "screen_unlocked",
                CheckState::Ready,
                "The screen of the ProPresenter computer is unlocked.",
                None,
            ),
            None => PreflightCheck::new(
                "screen_unlocked",
                CheckState::Unknown,
                "StagePilot cannot tell from here whether the ProPresenter computer's screen is locked.",
                Some("Make sure that screen is unlocked."),
            ),
        });
        // 2. permission
        let info = self.host.info().await;
        checks.push(match &info {
            Ok(info) if info.can_import => PreflightCheck::new(
                "may_control",
                CheckState::Ready,
                "StagePilot may control ProPresenter (Accessibility and Automation).",
                None,
            ),
            Ok(info) => PreflightCheck::new(
                "may_control",
                CheckState::NotReady,
                info.import_blocker
                    .clone()
                    .unwrap_or_else(|| "StagePilot may not control ProPresenter on screen.".into()),
                Some(
                    "On the ProPresenter computer allow StagePilot in System Settings > Privacy & Security > Accessibility and Automation, then press Continue.",
                ),
            ),
            Err(error) => PreflightCheck::new(
                "may_control",
                CheckState::NotReady,
                error.words(),
                Some("Check the Presenter Link, then press Continue."),
            ),
        });
        // 3. ProPresenter's Search can be opened: ProPresenter answers and nothing is live on screen
        checks.push(match self.api.version().await {
            Err(error) => PreflightCheck::new(
                "search_reachable",
                CheckState::NotReady,
                error.words(),
                Some("Open ProPresenter and turn its Network setting on, then press Continue."),
            ),
            Ok(_) => match self.api.layers().await {
                Err(_) => PreflightCheck::new(
                    "search_reachable",
                    CheckState::NotReady,
                    "StagePilot could not read what ProPresenter is showing on screen, so it does not touch the screen.",
                    Some("Check that ProPresenter is open and its Network setting is on, then press Continue."),
                ),
                Ok(layers) => {
                    let showing = layers.on_screen();
                    if showing.is_empty() {
                        PreflightCheck::new(
                            "search_reachable",
                            CheckState::Ready,
                            "ProPresenter answers and shows nothing on screen, so its Search can be opened.",
                            None,
                        )
                    } else if !typed {
                        // AG-24: no song of this change is typed into ProPresenter's Search, so what is live is no reason by itself: the
                        // screen steps left (Add to by its titles, a drag) press no key. The job checks again before every step.
                        PreflightCheck::new(
                            "search_reachable",
                            CheckState::Ready,
                            format!(
                                "ProPresenter is showing something on screen ({}). No song of this change is typed into ProPresenter's Search, so the screen steps press no key and may run while it is shown, when nobody has used this computer for 60 seconds.",
                                showing.join(", ")
                            ),
                            None,
                        )
                    } else {
                        PreflightCheck::new(
                            "search_reachable",
                            CheckState::NotReady,
                            format!(
                                "ProPresenter is showing something on screen ({}).",
                                showing.join(", ")
                            ),
                            Some("Clear what ProPresenter shows, or wait until the song has ended, then press Continue."),
                        )
                    }
                }
            },
        });
        let ready = checks.iter().all(|c| c.state != CheckState::NotReady);
        Preflight { checks, ready }
    }
}

/// Whether one check is ready, not ready, or cannot be told from here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, rename = "AddSongsCheckState")]
pub enum CheckState {
    Ready,
    NotReady,
    Unknown,
}

/// One thing a screen step needs, and what to do when it is not so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsCheck")]
pub struct PreflightCheck {
    /// `screen_unlocked`, `may_control` or `search_reachable`.
    pub id: String,
    pub state: CheckState,
    pub text: String,
    /// The one line that says what to do (`Do this`), when something is not as it should be.
    pub do_this: Option<String>,
}

impl PreflightCheck {
    fn new(id: &str, state: CheckState, text: impl Into<String>, do_this: Option<&str>) -> Self {
        Self {
            id: id.to_string(),
            state,
            text: text.into(),
            do_this: do_this.map(str::to_string),
        }
    }
}

/// The checks before the screen is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, rename = "AddSongsPreflight")]
pub struct Preflight {
    pub checks: Vec<PreflightCheck>,
    /// No check is `not_ready`. A preflight that is not ready never stops an apply: the songs that need the screen go to their offered default.
    pub ready: bool,
}

impl Preflight {
    /// The first check that is not ready: why the screen cannot be used.
    pub fn first_problem(&self) -> Option<&PreflightCheck> {
        self.checks.iter().find(|c| c.state == CheckState::NotReady)
    }
}
