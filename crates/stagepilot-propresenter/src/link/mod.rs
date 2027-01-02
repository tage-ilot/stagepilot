//! The ProPresenter Link: StagePilot's reach into the files and the screen of the ProPresenter computer.
//!
//! One trait, [`ProPresenterHost`], two ways to reach it:
//!
//! * [`local::LocalHost`] when StagePilot runs on the ProPresenter computer itself: the files are read and written
//!   directly and the screen scripts are started with `osascript`. No helper, no key.
//! * [`helper::HelperHost`] when ProPresenter is on another computer: the ProPresenter Link helper
//!   (`assets/propresenter-link/propresenter_link.py`, port 8790) answers signed requests that mirror the trait.
//!
//! Both follow the same rules, so callers cannot tell them apart:
//!
//! * Every path is relative to ProPresenter's data folder and is built from a library name and a file name, never
//!   from a path. `..`, separators, absolute paths and symlinks that lead out of the folder are refused.
//! * Reading is free; writing is not. The only things that can be written are a new `.pro` file in the library named
//!   [`PLAYBACK_LIBRARY`] (create-only: a name that is taken is never replaced) and a new library folder (never
//!   `Songs`). Nothing is ever edited, renamed or deleted.
//! * [`ProPresenterHost::search_import`] (and [`ProPresenterHost::import_song`]) drives ProPresenter's own Search on screen (macOS Accessibility) and is
//!   the only way a file is added to the `Songs` library.
//!
//! [`fake::FakeHost`] is an in-memory host with the same rules, for tests.

pub mod add_songs;
pub mod api;
pub mod companion;
pub mod fake;
pub mod folder_scope;
pub mod helper;
pub mod local;
#[cfg(test)]
pub(crate) mod log_capture;
pub mod paths;
pub mod playlist_steps;
pub mod protobuf;
pub mod screen;
pub mod status;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// The one library StagePilot may add files to.
pub const PLAYBACK_LIBRARY: &str = "Playback";
/// ProPresenter's own song library. Nothing here writes to it directly; only ProPresenter's import does.
pub const SONGS_LIBRARY: &str = "Songs";
/// The largest `.pro` file that is read or written.
pub const MAX_FILE_BYTES: usize = 40 * 1024 * 1024;
/// How long a song import may take from the first click to the file on disk.
pub const IMPORT_WAIT_SECONDS: u64 = 30;

/// What a host says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    /// The version of the helper (or, for the local host, of the copy bundled in this StagePilot).
    pub version: String,
    /// ProPresenter's own version, when it could be found.
    #[serde(default)]
    pub propresenter_version: Option<String>,
    /// `macOS`, `Linux`, `Windows`...
    pub os: String,
    pub data_folder: String,
    /// The `Libraries` folder is there.
    #[serde(default)]
    pub data_folder_exists: bool,
    /// The library folders under `Libraries`, sorted.
    #[serde(default)]
    pub libraries: Vec<String>,
    /// A song can be imported through ProPresenter's Search from here (macOS and the Accessibility permission).
    pub can_import: bool,
    /// Why not, in plain words.
    #[serde(default)]
    pub import_blocker: Option<String>,
    /// App Store edition, this computer: whether the person has chosen ProPresenter's folder and macOS still lets StagePilot open it.
    /// Left out in the direct-download edition and for a helper.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_access: Option<folder_scope::FolderAccess>,
}

/// One `.pro` file of a library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryFile {
    pub name: String,
    pub size: u64,
    /// Seconds since the epoch.
    pub mtime: i64,
}

/// One song file found under `Libraries/*`, with its MultiTracks number when the file holds one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    pub library: String,
    pub file: String,
    #[serde(default)]
    pub multitracks_id: Option<u64>,
}

/// One import through ProPresenter's Search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportRequest {
    /// The MultiTracks number, digits only.
    pub multitracks_id: String,
    /// The name of the new file in the Songs library (no dots).
    pub name: String,
    /// The playlist the Import dialog adds the song to (none for none).
    pub playlist: Option<String>,
    /// The song's title as Playback has it: the screen script reads the Search result and imports only when the one result row
    /// shows this title (ProPresenter can show the answer for the number typed one digit earlier). `None`: not checked.
    pub title: Option<String>,
    /// Playback's lines per slide (1, 2 or 4) for the Import dialog's "Lines Per Slide" slider. `None`: left as ProPresenter has it (1).
    pub lines_per_slide: Option<u8>,
}

/// One song added to a playlist through ProPresenter's own screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenAdd {
    /// The library the song's row is in (`Playback`).
    pub library: String,
    /// The song's row, as ProPresenter lists it (the file's name without `.pro`).
    pub item: String,
    /// The playlist's name.
    pub playlist: String,
    /// The playlist's place (from 0) among the `playlists` ProPresenter lists, and how many there are: the unnamed entries of
    /// the Add to menu are chosen by this, and only when the menu has exactly that many.
    pub playlist_index: u32,
    pub playlists: u32,
    /// How many libraries ProPresenter lists: Add to holds them before the playlists, so the playlist's entry is that many
    /// arrow-key presses down (the library that is open is greyed out and skipped).
    #[serde(default)]
    pub libraries: u32,
    /// The item that stays just above the song once it is moved (the last item of the section it goes in); `None` leaves it at
    /// the end of the playlist, where ProPresenter puts it.
    pub after: Option<String>,
}

/// One row of a playlist that is selected on ProPresenter's screen with a single click (it is not shown, not triggered).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSelect {
    /// The playlist's name (its row in the sidebar is clicked first when the item's row is not on screen).
    pub playlist: String,
    /// The item's row, as ProPresenter lists it in the playlist (the file's name without `.pro`).
    pub item: String,
}

/// One row of a playlist, addressed the way a person finds it: by the playlist, its place (from 0) AND its name. The names of every row
/// of the playlist, in order, as the API lists them, come with it: the screen script reads the rows of the playlist panel and does
/// nothing unless they are exactly these names in this order (a name that repeats is told apart by its place).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenRow {
    pub playlist: String,
    pub position: u32,
    pub name: String,
    pub rows: Vec<String>,
}

/// Which side of the other row a moved row goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowSide {
    Before,
    After,
}

/// Move `row` before or after the row at `target` (its place from 0 and its name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenMove {
    pub row: ScreenRow,
    pub target: u32,
    pub target_name: String,
    pub side: RowSide,
}

/// The most rows of one playlist the row steps work with.
pub const MAX_SCREEN_ROWS: usize = 300;

impl ScreenRow {
    /// Refuses a request the screen could not carry out safely: names that cannot be passed to the script, a place outside the list, or
    /// a name that is not the one at its place.
    pub fn check(&self) -> Result<(), LinkError> {
        paths::screen_name(&self.playlist)?;
        paths::screen_name(&self.name)?;
        if self.rows.is_empty() || self.rows.len() > MAX_SCREEN_ROWS {
            return Err(LinkError::BadPath(
                "The playlist has no rows or too many for a screen step.".into(),
            ));
        }
        for row in &self.rows {
            paths::screen_name(row)?;
        }
        match self.rows.get(self.position as usize) {
            Some(at) if *at == self.name => Ok(()),
            _ => Err(LinkError::BadPath(
                "The row's place and name are not the same row of the playlist.".into(),
            )),
        }
    }
}

impl ScreenMove {
    pub fn check(&self) -> Result<(), LinkError> {
        self.row.check()?;
        match self.row.rows.get(self.target as usize) {
            Some(at) if *at == self.target_name && self.target != self.row.position => Ok(()),
            _ => Err(LinkError::BadPath(
                "The row to move to is not another row of the playlist.".into(),
            )),
        }
    }
}

/// What `select_library` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectOutcome {
    pub tried: bool,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Why a call to a host did not work. Every case has one plain sentence ([`LinkError::words`]) and a short code that the
/// helper uses on the wire ([`LinkError::code`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// A name or path that is not allowed (a separator, `..`, an absolute path, a path that leaves the folder, not `.pro`).
    BadPath(String),
    NotFound(String),
    /// Create-only: the name is taken.
    AlreadyExists(String),
    TooLarge,
    /// The bytes did not match the checksum that came with them.
    HashMismatch,
    /// A write somewhere other than the library named `Playback`.
    NotAllowed(String),
    /// A song cannot be imported from here, and why.
    CannotImport(String),
    /// The on-screen steps stopped; which step and why.
    Screen {
        step: String,
        message: String,
    },
    /// ProPresenter's folder is not on that computer.
    FolderMissing(String),
    Busy(String),
    Timeout(String),
    /// Nothing answered.
    NoAnswer,
    /// The helper refused this StagePilot (HTTP 401, 403 or 429).
    Refused(u16),
    /// The answer was not in the expected shape, or too big.
    Unreadable,
    /// A file operation failed on this computer.
    Io(String),
}

impl LinkError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::BadPath(_) => "bad_path",
            Self::NotFound(_) => "not_found",
            Self::AlreadyExists(_) => "exists",
            Self::TooLarge => "too_large",
            Self::HashMismatch => "hash_mismatch",
            Self::NotAllowed(_) => "not_allowed",
            Self::CannotImport(_) => "cannot_import",
            Self::Screen { .. } => "screen",
            Self::FolderMissing(_) => "folder_missing",
            Self::Busy(_) => "busy",
            Self::Timeout(_) => "timeout",
            Self::NoAnswer => "no_answer",
            Self::Refused(_) => "refused",
            Self::Unreadable => "unreadable",
            Self::Io(_) => "io",
        }
    }

    /// One plain sentence. It never holds a key or a signature.
    pub fn words(&self) -> String {
        match self {
            Self::BadPath(m)
            | Self::NotFound(m)
            | Self::AlreadyExists(m)
            | Self::NotAllowed(m)
            | Self::CannotImport(m)
            | Self::FolderMissing(m)
            | Self::Busy(m)
            | Self::Timeout(m)
            | Self::Io(m) => m.clone(),
            Self::TooLarge => "That file is larger than 40 MB.".to_string(),
            Self::HashMismatch => {
                "The file arrived changed (its checksum does not match). Nothing was added."
                    .to_string()
            }
            // The add that was too slow says so in its own sentence (see `screen::slow_words`), not as a step that stopped.
            Self::Screen { message, .. } if message.starts_with(screen::SLOW_WORDS) => {
                message.clone()
            }
            Self::Screen { step, message } => {
                format!("The import stopped at the step \"{step}\": {message}")
            }
            Self::NoAnswer => "The ProPresenter computer did not answer.".to_string(),
            Self::Refused(_) => {
                "The Presenter Link refused this StagePilot. Run the setup command again."
                    .to_string()
            }
            Self::Unreadable => {
                "The Presenter Link answered, but not in a way StagePilot understands.".to_string()
            }
        }
    }

    /// The error a helper's JSON answer `{error, code}` stands for.
    pub fn from_wire(status: u16, code: &str, message: &str) -> Self {
        let message = message.chars().take(300).collect::<String>();
        match (status, code) {
            (401 | 429, _) | (403, "") => Self::Refused(status),
            (_, "bad_path" | "bad_name" | "bad_id" | "bad_hash") => Self::BadPath(message),
            (_, "not_found") => Self::NotFound(message),
            (_, "exists") => Self::AlreadyExists(message),
            (_, "too_large") => Self::TooLarge,
            (_, "hash_mismatch") => Self::HashMismatch,
            (_, "not_allowed") => Self::NotAllowed(message),
            (_, "cannot_import") => Self::CannotImport(message),
            (_, "folder_missing") => Self::FolderMissing(message),
            (_, "busy") => Self::Busy(message),
            (_, "timeout") => Self::Timeout(message),
            (_, "screen") => Self::Screen {
                step: "on screen".to_string(),
                message,
            },
            _ => Self::Unreadable,
        }
    }
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.words())
    }
}

impl std::error::Error for LinkError {}

/// When StagePilot's own last screen step ended, and where it left the mouse pointer.
#[derive(Debug, Clone, Copy)]
pub struct OwnInput {
    pub at: std::time::Instant,
    pub pointer: (i64, i64),
}

/// The files and the screen of the ProPresenter computer. Object safe: StagePilot holds a `dyn ProPresenterHost`.
#[async_trait]
pub trait ProPresenterHost: Send + Sync {
    /// Version, system, folder, libraries and whether a song can be imported from here.
    async fn info(&self) -> Result<HostInfo, LinkError>;

    /// The `.pro` files of one library (nothing else), sorted by name.
    async fn list_library(&self, name: &str) -> Result<Vec<LibraryFile>, LinkError>;

    /// One file's bytes; at most [`MAX_FILE_BYTES`].
    async fn read_file(&self, library: &str, file: &str) -> Result<Vec<u8>, LinkError>;

    /// Makes the library folder when it is not there. `true` when it was made. Never `Songs`.
    async fn ensure_library(&self, name: &str) -> Result<bool, LinkError>;

    /// Adds a NEW file to the library named [`PLAYBACK_LIBRARY`]: create-only, `*.pro`, at most [`MAX_FILE_BYTES`], the
    /// bytes must match `sha256` (lower-case hex). An existing name is an error whatever it holds.
    async fn create_file(
        &self,
        library: &str,
        file: &str,
        bytes: &[u8],
        sha256: &str,
    ) -> Result<(), LinkError>;

    /// Every `.pro` file under `Libraries/*` with its MultiTracks number when it has one.
    async fn song_index(&self) -> Result<Vec<IndexEntry>, LinkError>;

    /// Imports one song through ProPresenter's Search (MultiTracks) on screen into the library `Songs`, under `name`
    /// (no dots), added to `playlist` when one is named. Returns the new file's name.
    async fn search_import(
        &self,
        multitracks_id: &str,
        name: &str,
        playlist: Option<String>,
    ) -> Result<String, LinkError>;

    /// [`Self::search_import`] with the song's title (the screen script imports only when the one result row shows it) and the
    /// lines per slide for the Import dialog. A host that cannot pass them ignores them.
    async fn import_song(&self, request: &ImportRequest) -> Result<String, LinkError> {
        self.search_import(
            &request.multitracks_id,
            &request.name,
            request.playlist.clone(),
        )
        .await
    }

    /// Adds `request.item` of the library `request.library` to the playlist through ProPresenter's OWN screen (right-click, Add to,
    /// the playlist) and moves it after `request.after` by dragging its row. macOS only. For a copy ProPresenter lists but has
    /// not opened, which its API refuses in a playlist. The caller reads the playlist back to see what happened. `Ok(Some(why))`:
    /// the song was added but the screen script could not move it, and says why.
    async fn playlist_add_by_screen(
        &self,
        _request: &ScreenAdd,
    ) -> Result<Option<String>, LinkError> {
        Err(LinkError::CannotImport(
            "This ProPresenter computer cannot add a song to a playlist on screen from here."
                .into(),
        ))
    }

    /// Only the move of `playlist_add_by_screen`, for a song that is already in the playlist: the playlist is selected again and the
    /// row dragged after `request.after`. Nothing is added. A computer that cannot do it (an older helper or Companion) refuses,
    /// so a song is never added twice.
    async fn playlist_move_by_screen(
        &self,
        _request: &ScreenAdd,
    ) -> Result<Option<String>, LinkError> {
        Err(LinkError::CannotImport(
            "This ProPresenter computer cannot move a song in a playlist on screen from here."
                .into(),
        ))
    }

    /// Selects ONE row of a playlist on screen with a single mouse click (never a double click, never Return or Space: nothing is
    /// shown or triggered). A computer that cannot (not a Mac, an older helper or Companion) refuses with `CannotImport`, and nothing
    /// was clicked. The caller checks that the click took (`GET /v1/playlist/focused`).
    async fn select_item_by_screen(&self, _request: &ScreenSelect) -> Result<(), LinkError> {
        Err(LinkError::CannotImport(
            "This ProPresenter computer cannot select a playlist row on screen from here.".into(),
        ))
    }

    /// Whether ProPresenter's "Unable to authorize the presentation ..." panel is open in its main window. Only reads. A computer that
    /// cannot tell (an older helper or Companion, not a Mac) refuses with `CannotImport`.
    async fn authorize_panel(&self) -> Result<screen::AuthorizePanel, LinkError> {
        Err(LinkError::CannotImport(screen::NO_AUTHORIZE_PANEL.into()))
    }

    /// Looks again and presses the one Retry of that panel, and nothing else. `Ok(Retry)`: it was pressed; any other answer: nothing was.
    async fn press_authorize_retry(&self) -> Result<screen::AuthorizePanel, LinkError> {
        Err(LinkError::CannotImport(screen::NO_AUTHORIZE_PANEL.into()))
    }

    /// [`Self::playlist_add_by_screen`] that chooses Add to by the TITLES of its list (no key, so it may run while something is live).
    /// The arrow keys are only the fallback for a list with no readable titles and only when `keys_allowed` (the caller saw a clear
    /// screen). A host that does not know the difference adds the old way when keys are allowed and refuses otherwise.
    async fn playlist_add_by_screen_titles(
        &self,
        request: &ScreenAdd,
        keys_allowed: bool,
    ) -> Result<Option<String>, LinkError> {
        if keys_allowed {
            self.playlist_add_by_screen(request).await
        } else {
            Err(LinkError::CannotImport(
                "This ProPresenter computer cannot add a song to a playlist on screen without a key from here.".into(),
            ))
        }
    }

    /// Moves ONE playlist row before or after another with the mouse (a drag; no key). `Ok(Some(why))`: the pointer let go somewhere
    /// other than the place asked for. Only the playlist read back says where the row is. Local macOS host only; the others refuse.
    async fn playlist_row_move_by_screen(
        &self,
        _request: &ScreenMove,
    ) -> Result<Option<String>, LinkError> {
        Err(LinkError::CannotImport(screen::NO_ROW_STEPS.into()))
    }

    /// Removes ONE playlist row through its right-click menu (AXPress on the delete entry; no key). `Ok` only says the entry was
    /// pressed. Never repeat it without reading the playlist back.
    async fn playlist_row_remove_by_screen(&self, _request: &ScreenRow) -> Result<(), LinkError> {
        Err(LinkError::CannotImport(screen::NO_ROW_STEPS.into()))
    }

    /// Chooses the arrangement of ONE playlist row through the Arrangement list of its right-click menu (by title; no key).
    async fn playlist_row_arrangement_by_screen(
        &self,
        _request: &ScreenRow,
        _arrangement: &str,
    ) -> Result<(), LinkError> {
        Err(LinkError::CannotImport(screen::NO_ROW_STEPS.into()))
    }

    /// `Ok` when this host can move, remove and set the arrangement of playlist rows on screen right now (a Mac with StagePilot allowed
    /// to control ProPresenter); `Err` says why not, in plain words. Asked BEFORE a job changes anything.
    async fn row_steps_available(&self) -> Result<(), String> {
        Err(screen::NO_ROW_STEPS.to_string())
    }

    /// Seconds since the person at this computer last used the keyboard or the mouse; `None` when this host cannot tell (never guessed:
    /// the caller counts an unknown time as "in use").
    async fn input_idle_seconds(&self) -> Option<u64> {
        None
    }

    /// The last screen step StagePilot itself made on this computer with something live, if any: the operating system counts StagePilot's
    /// own clicks as use of the computer.
    fn own_input(&self) -> Option<OwnInput> {
        None
    }

    /// Remembers it.
    fn note_own_input(&self, _step: OwnInput) {}

    /// Where the mouse pointer is on this computer's screen; `None` when this host cannot tell.
    async fn pointer_position(&self) -> Option<(i64, i64)> {
        None
    }

    /// Best effort: select the library's row on screen so ProPresenter loads the files added there.
    async fn select_library(&self, name: &str) -> Result<SelectOutcome, LinkError>;

    /// Whether the screen of the ProPresenter computer is locked (nothing can be typed or clicked then). `None` when this host
    /// cannot tell (another computer's helper, a computer that is not a Mac): the answer is never guessed.
    async fn screen_locked(&self) -> Option<bool> {
        None
    }
}
