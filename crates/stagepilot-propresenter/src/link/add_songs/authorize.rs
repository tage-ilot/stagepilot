//! ProPresenter's message "Unable to authorize the presentation for use with the MultiTracks organization" (AG-42). ProPresenter shows it
//! often, also for good songs: it has not caught up with its MultiTracks status yet. What a person does is press Retry and load the song
//! again, and [`AddSongs::settle_authorization`] does just that, for every step that has ProPresenter load a song of an import.
//!
//! The proof is the message on screen, or a 403 for the presentation; a 404 says nothing (a good copy that StagePilot made has it too). A
//! 403 alone is never a reason to click: only the message with its one Retry is, and with a Continue in it (that can spend a MultiTracks
//! credit) nothing is pressed. Nothing is imported, copied, shown or triggered here, and no key is sent.

use super::apply::{listing_of, Listing, NOT_AUTHORISED_WORDS};
use super::{AddSongs, Guard};
use crate::link::api::ApiError;
use crate::link::playlist_steps::{
    entries, note_own_step, who_is_at, AtComputer, Entry, MIN_IDLE_SECONDS,
};
use crate::link::screen::AuthorizePanel;
use crate::link::{LinkError, ScreenSelect, SONGS_LIBRARY};
use serde::{Deserialize, Serialize};

/// How often Retry is pressed for one song at most.
const ROUNDS: u32 = 3;

/// Why a song that is in the playlist cannot be shown yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotReady {
    /// ProPresenter has never opened the copy: it answers 403 when it is triggered.
    #[default]
    NotOpened,
    /// ProPresenter has not authorized it with MultiTracks yet.
    NotAuthorized,
    /// ProPresenter asks whether to go on with the song, which can spend a MultiTracks credit.
    LicenceQuestion,
}

impl NotReady {
    /// What the song says, with what helps. Plain, and the same everywhere.
    pub fn words(self, title: &str) -> String {
        match self {
            Self::NotOpened => super::unconfirmed_words(title),
            Self::NotAuthorized => format!(
                "ProPresenter has not authorized {title} with MultiTracks yet. Press Retry in ProPresenter, then load the song again."
            ),
            Self::LicenceQuestion => format!(
                "ProPresenter asks about the MultiTracks licence of {title}. Answer it in ProPresenter; StagePilot presses nothing there."
            ),
        }
    }
}

/// What an import leaves for later, for a song that is in the playlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Left {
    pub why: NotReady,
    /// StagePilot may still do it itself when the screen is free; else only a person.
    pub again: bool,
}

/// The song ProPresenter was just made to load.
#[derive(Debug, Clone, Copy)]
pub(super) struct LoadedSong<'a> {
    /// Its file without `.pro`: also the name of its row.
    pub name: &'a str,
    /// The playlist its row is in (the id, the name). An import puts a song in none: then it cannot be loaded again by its row.
    pub playlist: Option<(&'a str, &'a str)>,
    /// The presentation, when it is known; else the row says it.
    pub uuid: Option<&'a str>,
}

/// What came of [`AddSongs::settle_authorization`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Authorized {
    /// Nothing says that ProPresenter refuses the song. `pressed`: Retry was needed.
    Yes { pressed: bool },
    /// It does, and only a person can do more.
    No(NotReady),
    /// It answers 403, and there is no message on screen that says what to press: nothing was pressed.
    Unseen,
    /// It does, and the screen cannot be used now, and why.
    Later(String),
    /// Something reached the outputs right after a step: nothing more is clicked.
    Hazard(String),
}

/// Why no click may be made now.
pub(super) enum NoClick {
    /// It goes away by itself.
    Later(String),
    /// It does not.
    Never(String),
}

/// Takes the message out of a song's warning once ProPresenter answers normally; what else the warning says stays.
pub(super) fn no_longer_refused(warning: &mut Option<String>, title: &str) {
    let Some(said) = warning.take() else { return };
    let rest = said
        .replace(&NotReady::NotAuthorized.words(title), "")
        .replace(NOT_AUTHORISED_WORDS, "");
    let rest = rest.split_whitespace().collect::<Vec<_>>().join(" ");
    *warning = (!rest.is_empty()).then_some(rest);
}

impl AddSongs {
    /// The guards right before a click that no person just asked for: no song plays, the screen is unlocked and free, nobody uses the
    /// computer.
    pub(super) async fn may_click(&self, guard: &dyn Guard) -> Result<(), NoClick> {
        guard.check().map_err(NoClick::Later)?;
        if let Some(block) = self.screen_problem().await {
            return Err(NoClick::Later(block.words()));
        }
        match who_is_at(&*self.host, self.host.pointer_position().await).await {
            AtComputer::Nobody => Ok(()),
            AtComputer::Person(idle) => Err(NoClick::Later(format!(
                "Someone used the ProPresenter computer {idle} seconds ago. StagePilot clicks when nobody has for {MIN_IDLE_SECONDS} seconds."
            ))),
            AtComputer::Unknown => Err(NoClick::Never(
                "StagePilot cannot tell whether someone is using the ProPresenter computer, so it does not click.".into(),
            )),
        }
    }

    /// [`Self::settle_authorization`] for the file an import has just put in the Songs library: ProPresenter loads it by itself. `None`:
    /// nothing says that it refuses the song. With the words when something reached the outputs.
    pub(super) async fn settle_import(
        &self,
        made: &str,
        guard: &dyn Guard,
    ) -> (Option<NotReady>, Option<String>) {
        let name = super::plan::stem(made);
        let listed = self.library_entries(SONGS_LIBRARY).await;
        let uuid = match listing_of(&listed.unwrap_or_default(), SONGS_LIBRARY, name) {
            Listing::Id(uuid) => Some(uuid),
            _ => None,
        };
        let song = LoadedSong {
            name,
            playlist: None,
            uuid: uuid.as_deref(),
        };
        match self.settle_authorization(song, guard).await {
            Authorized::Yes { .. } => (None, None),
            Authorized::No(why) => (Some(why), None),
            // What holds the next steps up is asked again, and said, by themselves.
            Authorized::Unseen | Authorized::Later(_) => (Some(NotReady::NotAuthorized), None),
            Authorized::Hazard(words) => (Some(NotReady::NotAuthorized), Some(words)),
        }
    }

    async fn is_refused(&self, uuid: &str) -> bool {
        matches!(
            self.api.presentation_opened(uuid).await,
            Err(ApiError::Status(403))
        )
    }

    /// Right after a step that had ProPresenter load the song: when ProPresenter cannot authorize it, presses Retry and loads the song
    /// again, at most [`ROUNDS`] times.
    pub(super) async fn settle_authorization(
        &self,
        song: LoadedSong<'_>,
        guard: &dyn Guard,
    ) -> Authorized {
        let rows: Vec<Entry> = match song.playlist {
            Some((id, _)) => match self.api.playlist(id).await {
                Ok(value) => entries(&super::plan::items_of(&value)),
                Err(_) => Vec::new(),
            },
            None => Vec::new(),
        };
        let uuid = song.uuid.map(str::to_string).or_else(|| {
            let own = rows
                .iter()
                .find(|e| !e.is_header() && e.name == song.name)?;
            (!own.uuid.is_empty()).then(|| own.uuid.clone())
        });
        let mut other: Option<Option<String>> = None;
        let mut pressed = false;
        // Nothing to press when it was last looked at.
        let mut unseen = false;
        for round in 0..=ROUNDS {
            let panel = self.host.authorize_panel().await;
            let refused = match &uuid {
                Some(uuid) => self.is_refused(uuid).await,
                None => false,
            };
            match panel {
                Ok(AuthorizePanel::Licence) => return Authorized::No(NotReady::LicenceQuestion),
                Ok(AuthorizePanel::None) | Err(_) if !refused => {
                    return Authorized::Yes { pressed }
                }
                _ if round == ROUNDS => break,
                Ok(AuthorizePanel::Retry) => unseen = false,
                // Refused, or a message that is not as expected: nothing to press. It is looked at once more, a moment later.
                _ if unseen => break,
                _ => {
                    unseen = true;
                    tokio::time::sleep(self.timing.authorise_wait).await;
                    continue;
                }
            }
            match self.may_click(guard).await {
                Ok(()) => {}
                Err(NoClick::Later(why)) => return Authorized::Later(why),
                Err(NoClick::Never(_)) => break,
            }
            let came = self.host.press_authorize_retry().await;
            tracing::info!(round = round + 1, ?came, "authorize_retry");
            if let Some(words) = self.output_hazard(song.name).await {
                return Authorized::Hazard(words);
            }
            tokio::time::sleep(self.timing.authorise_wait).await;
            if came != Ok(AuthorizePanel::Retry) {
                continue;
            }
            pressed = true;
            let Some((_, playlist)) = song.playlist else {
                continue;
            };
            if other.is_none() {
                other = Some(self.another_row(&rows, song.name).await);
            }
            let first = other.clone().flatten();
            for name in first.as_deref().into_iter().chain([song.name]) {
                match self.may_click(guard).await {
                    Ok(()) => {}
                    Err(NoClick::Later(why)) => return Authorized::Later(why),
                    Err(NoClick::Never(_)) => return Authorized::No(NotReady::NotAuthorized),
                }
                let clicked = self
                    .host
                    .select_item_by_screen(&ScreenSelect {
                        playlist: playlist.to_string(),
                        item: name.to_string(),
                    })
                    .await;
                note_own_step(&*self.host).await;
                if let Some(words) = self.output_hazard(name).await {
                    return Authorized::Hazard(words);
                }
                if let Err(error) = clicked {
                    tracing::info!(row = name, error = %error.words(), "authorize_row_not_selected");
                    if matches!(error, LinkError::CannotImport(_)) {
                        return Authorized::No(NotReady::NotAuthorized);
                    }
                }
            }
        }
        if unseen && !pressed {
            return Authorized::Unseen;
        }
        Authorized::No(NotReady::NotAuthorized)
    }

    /// Another presentation of the playlist to select in between, so that the click on the song's row loads it again: the nearest that
    /// ProPresenter gives, else the nearest it does not refuse. Never a row whose name is there twice.
    async fn another_row(&self, rows: &[Entry], name: &str) -> Option<String> {
        let at = rows.iter().position(|e| !e.is_header() && e.name == name)?;
        let mut others: Vec<(usize, &Entry)> = rows
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.kind == "presentation"
                    && e.name != name
                    && rows.iter().filter(|o| o.name == e.name).count() == 1
            })
            .collect();
        others.sort_by_key(|(n, _)| n.abs_diff(at));
        let mut unknown = None;
        for (_, entry) in others {
            match self.api.presentation_opened(&entry.uuid).await {
                Ok(true) => return Some(entry.name.clone()),
                Ok(false) if unknown.is_none() => unknown = Some(entry.name.clone()),
                _ => {}
            }
        }
        unknown
    }

    /// Whether ProPresenter answers normally again for a presentation it had not authorized. Only reads.
    pub async fn authorized_again(&self, uuid: &str) -> bool {
        let is = |named: Option<String>| named.is_some_and(|n| n.eq_ignore_ascii_case(uuid));
        match self.api.presentation_opened(uuid).await {
            Ok(true) => true,
            Err(_) => false,
            // That says nothing. What it shows, or has in its window without the message, it has authorized.
            Ok(false) => {
                if is(self.api.active_presentation().await.ok().flatten()) {
                    return true;
                }
                is(self.api.focused_presentation().await.ok().flatten())
                    && matches!(
                        self.host.authorize_panel().await,
                        Ok(AuthorizePanel::None) | Err(LinkError::CannotImport(_))
                    )
            }
        }
    }
}
