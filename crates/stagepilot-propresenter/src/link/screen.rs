//! The screen side of the ProPresenter Link: ProPresenter's own Search and library list, driven with macOS Accessibility.
//!
//! The scripts are bundled files (`assets/gui/`): one AppleScript per job and one small Swift click program. Values (a song
//! number, a name, a playlist) are only ever passed as arguments to `osascript`, never built into a script or a command line.
//! What was chosen: the click program is run by the Swift interpreter (`xcrun swift click.swift X Y`), so there is no compiled
//! file to keep, sign or trust; it is only needed by `select_library`, which is best effort anyway.
//!
//! Nothing here could be proven without a Mac running ProPresenter: the control names are those seen on ProPresenter 19.0.1
//! (see `docs/propresenter.md`).

use super::{
    ImportRequest, LinkError, RowSide, ScreenAdd, ScreenMove, ScreenRow, ScreenSelect,
    SelectOutcome,
};
use async_trait::async_trait;
use stagepilot_core::permissions;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const CHECK_ACCESS: &str = include_str!("../../assets/gui/check_access.applescript");
pub const IMPORT_SONG: &str = include_str!("../../assets/gui/import_song.applescript");
pub const SELECT_LIBRARY: &str = include_str!("../../assets/gui/select_library.applescript");
pub const CLICK_SWIFT: &str = include_str!("../../assets/gui/click.swift");
pub const LOCAL_PLAYLIST_ADD: &str = include_str!("../../assets/gui/playlist_add.applescript");
/// Moves, removes or chooses the arrangement of ONE playlist row with the mouse and AXPress only (no key).
pub const PLAYLIST_ROW: &str = include_str!("../../assets/gui/playlist_row.applescript");
// The parity test in the untouched helper_assets.rs checks the signed helper's copy, not the local script.
// Keep this reference in assets/gui so Git preserves its bytes on Windows. Remove it and check the app script
// again when the helper is next signed.
#[cfg(test)]
pub(crate) const PLAYLIST_ADD: &str =
    include_str!("../../assets/gui/playlist_add_helper_0_1_7.applescript");
pub const POINTER_SWIFT: &str = include_str!("../../assets/gui/pointer.swift");
pub const DRAG_SWIFT: &str = include_str!("../../assets/gui/drag.swift");
pub const RCLICK_SWIFT: &str = include_str!("../../assets/gui/rclick.swift");
pub const SCROLL_SWIFT: &str = include_str!("../../assets/gui/scroll.swift");
/// Tells the scripts where in the window the rows and the open menu are (reads only).
pub const FIND_ROWS_SWIFT: &str = include_str!("../../assets/gui/find_rows.swift");
pub const SELECT_ITEM: &str = include_str!("../../assets/gui/select_item.applescript");
pub const AUTHORIZE_PANEL_SWIFT: &str = include_str!("../../assets/gui/authorize_panel.swift");

/// The names `authorize_panel.swift` looks for, all of them here: the main window, ProPresenter's sentence, the one button it may press and
/// the one that means it must press nothing. From what ProPresenter shows; how they stand in its accessibility tree is not measured yet.
pub const AUTHORIZE_NAMES: [&str; 4] = [
    "ProPresenter",
    "Unable to authorize the presentation for use with the MultiTracks organization",
    "Retry",
    "Continue",
];
const AUTHORIZE_PANEL_TIMEOUT: Duration = Duration::from_secs(60);

/// Why a song cannot be imported on a computer that is not a Mac.
pub const NOT_A_MAC: &str = "Importing a song needs a Mac; this computer is not one.";
/// Why not, when macOS does not honour StagePilot's Accessibility grant. The first update to a Developer ID build leaves the old
/// self-signed grant in the list with its switch on, but macOS no longer matches it to the app ("Failed to match existing code
/// requirement"). StagePilot asks macOS itself (BUILD-18): the person answers the macOS prompt and switches StagePilot on.
pub const NO_ACCESS: &str = "macOS does not trust StagePilot for Accessibility (after an update this happens even while its switch looks on). Press Ask macOS to allow it in the Presenter Link card, answer the macOS prompt, then switch StagePilot on in the pane that opens.";
/// Why not, when macOS did not let StagePilot ask System Events anything.
pub const NO_AUTOMATION: &str = "macOS did not let StagePilot control System Events. Open Privacy & Security > Automation, switch on System Events under StagePilot (if it is not there, remove StagePilot from Accessibility and add it again), then check again.";
/// Why not, when the check got no answer: macOS is most likely asking the person.
pub const ACCESS_ASKING: &str =
    "macOS did not answer in time; it may be asking for permission. Answer it, then check again.";
/// The page of System Settings where the Accessibility list is.
pub const ACCESSIBILITY_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

const OSASCRIPT: &str = "/usr/bin/osascript";
const ACCESS_RECHECK: Duration = Duration::from_secs(30);
/// A "no" is asked again after this, so Check again and a fixed setting are seen at once.
const ACCESS_RECHECK_AFTER_NO: Duration = Duration::from_secs(2);
/// The import types the number one digit at a time and may read the result again (up to 3 times 4 s), so it needs more than a few seconds.
const IMPORT_TIMEOUT: Duration = Duration::from_secs(150);
/// How long StagePilot waits for the local playlist script (and for the drag program), in seconds.
pub const PLAYLIST_ADD_LIMIT_S: u64 = 300;
/// The local script's cooperative work deadline. Before returning `ERR|slow|<stage>` it attempts guarded menu cleanup.
pub const PLAYLIST_ADD_SELF_STOP_S: u64 = 240;
const PLAYLIST_ADD_TIMEOUT: Duration = Duration::from_secs(PLAYLIST_ADD_LIMIT_S);
/// The first words of every sentence that says the add was too slow (from the script's own stop, the limit, the helper or the
/// Companion): the job and the song's result are told by them, and `is_slow` finds them.
pub const SLOW_WORDS: &str = "ProPresenter's screen was too slow";
/// What `ERR|slow|<where it was>` says in the job: the limit, the second the script stopped itself, and where it had got to (the
/// script's own words, which never hold a name from the screen).
pub fn slow_words(reached: &str) -> String {
    let reached: String = reached
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect();
    let reached = if reached.is_empty() {
        "working".to_string()
    } else {
        reached
    };
    format!(
        "{SLOW_WORDS}: the on-screen add may take up to {PLAYLIST_ADD_LIMIT_S} seconds, and it stopped itself after {PLAYLIST_ADD_SELF_STOP_S} seconds while {reached}. It tried to close any menu it had opened."
    )
}
/// What the job says when the script did not answer at all within its limit (it was cut off).
pub fn cut_off_words() -> String {
    format!(
        "{SLOW_WORDS}: the on-screen add did not finish within {PLAYLIST_ADD_LIMIT_S} seconds and was stopped. A right-click menu may still be open in ProPresenter; press Esc there before trying again."
    )
}
/// Whether an error is the add being too slow (it is not a refusal: the playlist is read back to see whether the song went in).
pub fn is_slow(error: &LinkError) -> bool {
    matches!(error, LinkError::Screen { message, .. } | LinkError::Timeout(message) if message.starts_with(SLOW_WORDS))
}
const SELECT_ITEM_TIMEOUT: Duration = Duration::from_secs(150);

/// What the screen can do. The product uses [`MacScreen`]; tests use a stand-in.
#[async_trait]
pub trait Screen: Send + Sync {
    /// Whether the screen can be driven, and if not why, in plain words.
    async fn access(&self) -> (bool, Option<String>);
    /// Runs the import steps up to and including pressing Import and closing ProPresenter's Search panel.
    async fn import(
        &self,
        multitracks_id: &str,
        name: &str,
        playlist: &str,
    ) -> Result<(), LinkError>;
    /// [`Self::import`] with the song's title to check the Search result against and Playback's lines per slide.
    async fn import_request(&self, request: &ImportRequest) -> Result<(), LinkError> {
        self.import(
            &request.multitracks_id,
            &request.name,
            request.playlist.as_deref().unwrap_or_default(),
        )
        .await
    }
    /// Adds a song to a playlist through ProPresenter's own screen and moves its row (see `ProPresenterHost::playlist_add_by_screen`).
    /// `Ok(None)`: it is in place; `Ok(Some(why))`: it was added but the script could not move it, and says why.
    async fn playlist_add(&self, _request: &ScreenAdd) -> Result<Option<String>, LinkError> {
        Err(LinkError::CannotImport(
            "Adding a song to a playlist on screen is not possible from here.".into(),
        ))
    }
    /// Only moves a song that is already in the playlist (the playlist is selected again first), the way `playlist_add` does after
    /// it has added it. A separate job so that a Companion that does not know it refuses it instead of adding the song again.
    async fn playlist_move(&self, _request: &ScreenAdd) -> Result<Option<String>, LinkError> {
        Err(LinkError::CannotImport(
            "Moving a song in a playlist on screen is not possible from here.".into(),
        ))
    }
    /// Selects ONE row of a playlist with one single mouse click (nothing is shown or triggered). `Ok` means the click was made, not
    /// that ProPresenter took it: the caller reads `GET /v1/playlist/focused` for that. A screen that cannot (not a Mac, a Companion
    /// that does not know the job) refuses with `CannotImport` and nothing was clicked.
    async fn select_item(&self, _request: &ScreenSelect) -> Result<(), LinkError> {
        Err(LinkError::CannotImport(
            "Selecting a playlist row on screen is not possible from here.".into(),
        ))
    }
    /// Whether ProPresenter's "Unable to authorize ..." panel is open in its main window. Only reads.
    async fn authorize_panel(&self) -> Result<AuthorizePanel, LinkError> {
        Err(LinkError::CannotImport(NO_AUTHORIZE_PANEL.into()))
    }
    /// Looks again and presses the panel's one Retry button, and nothing else. `Ok(Retry)`: it was pressed. Any other answer: nothing was.
    async fn press_authorize_retry(&self) -> Result<AuthorizePanel, LinkError> {
        Err(LinkError::CannotImport(NO_AUTHORIZE_PANEL.into()))
    }
    /// [`Self::playlist_add`] that chooses Add to by TITLE (no key) and uses the arrow keys only as the fallback for a submenu with no
    /// readable titles, and only when `keys_allowed` (the caller saw a clear screen). A screen that does not know the difference
    /// does the old add (with keys) when keys are allowed and refuses otherwise, so nothing ever presses a key with something live.
    async fn playlist_add_titles(
        &self,
        request: &ScreenAdd,
        keys_allowed: bool,
    ) -> Result<Option<String>, LinkError> {
        if keys_allowed {
            self.playlist_add(request).await
        } else {
            Err(LinkError::CannotImport(NO_KEY_FREE_ADD.into()))
        }
    }
    /// Drags ONE playlist row before or after another row (mouse only, no key). `Ok(Some(why))`: the pointer let go somewhere else.
    async fn playlist_row_move(&self, _request: &ScreenMove) -> Result<Option<String>, LinkError> {
        Err(LinkError::CannotImport(NO_ROW_STEPS.into()))
    }
    /// Removes ONE playlist row through its right-click menu (AXPress on `deleteMenuAction:`; no key). The answer only says the entry
    /// was pressed: the caller reads the playlist back, and never repeats a delete whose result it does not know.
    async fn playlist_row_remove(&self, _request: &ScreenRow) -> Result<(), LinkError> {
        Err(LinkError::CannotImport(NO_ROW_STEPS.into()))
    }
    /// Chooses the arrangement of ONE playlist row through its right-click menu (Arrangement submenu, by title; no key).
    async fn playlist_row_arrangement(
        &self,
        _request: &ScreenRow,
        _arrangement: &str,
    ) -> Result<(), LinkError> {
        Err(LinkError::CannotImport(NO_ROW_STEPS.into()))
    }
    /// Whether this screen can move, remove and set the arrangement of playlist rows (the local Mac screen can; the Companion cannot).
    fn supports_row_steps(&self) -> bool {
        false
    }
    /// Seconds since the last keyboard or mouse input of the person at this computer (`HIDIdleTime`); `None` when that cannot be told.
    async fn idle_seconds(&self) -> Option<u64> {
        None
    }
    /// Where the mouse pointer is now; `None` when that cannot be told.
    async fn pointer(&self) -> Option<(i64, i64)> {
        None
    }
    /// Best effort selection of a library row.
    async fn select_library(&self, name: &str) -> SelectOutcome;
    /// Whether this computer's screen is locked; `None` when that cannot be told.
    async fn locked(&self) -> Option<bool> {
        None
    }
}

/// ProPresenter's "Unable to authorize the presentation ..." panel as the screen shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorizePanel {
    /// The sentence is not on screen.
    None,
    /// The panel with exactly one Retry and no Continue.
    Retry,
    /// There is a Continue, which can spend a MultiTracks credit: a real licence question, for a person.
    Licence,
    /// The sentence is there and the panel is not as expected: nothing in it may be pressed.
    Unclear,
}

/// Why the authorize panel cannot be seen from here.
pub const NO_AUTHORIZE_PANEL: &str =
    "ProPresenter's authorize message can only be read on the ProPresenter computer itself, with StagePilot running there.";

/// Why a song cannot be added by title from here (and the arrow keys are not allowed).
pub const NO_KEY_FREE_ADD: &str =
    "Adding a song to a playlist on screen without a key is not possible from here.";
/// Why a playlist row cannot be moved, removed or given an arrangement from here.
pub const NO_ROW_STEPS: &str = "Changing a playlist row on screen is only possible on the ProPresenter computer itself, with StagePilot running there.";

/// What the Mac App Store edition says when a song would have to be imported through ProPresenter's screen.
pub const NEEDS_COMPANION: &str = "Importing songs into ProPresenter needs the StagePilot Companion, a small separate app on this Mac. Install the Companion to use it.";

/// The screen of the Mac App Store edition: none. The sandbox gives no Accessibility access, so StagePilot cannot click in
/// ProPresenter; that part belongs to the StagePilot Companion (a separate, non-sandboxed app). Until it is there, every
/// screen step says so in plain words and nothing is changed in ProPresenter.
pub struct CompanionScreen;

#[async_trait]
impl Screen for CompanionScreen {
    async fn access(&self) -> (bool, Option<String>) {
        (false, Some(NEEDS_COMPANION.to_string()))
    }

    async fn import(
        &self,
        _multitracks_id: &str,
        _name: &str,
        _playlist: &str,
    ) -> Result<(), LinkError> {
        Err(LinkError::CannotImport(NEEDS_COMPANION.to_string()))
    }

    async fn select_library(&self, _name: &str) -> SelectOutcome {
        SelectOutcome {
            tried: false,
            detail: Some(NEEDS_COMPANION.to_string()),
        }
    }
}

/// The real screen of this computer.
pub struct MacScreen {
    dir: PathBuf,
    access: Mutex<Option<(Instant, bool, Option<String>)>>,
}

impl MacScreen {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            access: Mutex::new(None),
        }
    }

    /// Where the scripts are written for `osascript` to read: a folder only the current user can use.
    pub fn default_dir() -> PathBuf {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map_or_else(std::env::temp_dir, PathBuf::from);
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/StagePilot/propresenter-link")
        } else {
            home.join(".local/share/stagepilot/propresenter-link")
        }
    }

    fn script(&self, name: &str, text: &str) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let path = self.dir.join(name);
        if std::fs::read(&path).ok().as_deref() != Some(text.as_bytes()) {
            let temp = self.dir.join(format!("{name}.new"));
            std::fs::write(&temp, text)?;
            std::fs::rename(&temp, &path)?;
        }
        Ok(path)
    }

    /// Before a screen step: when macOS does not honour StagePilot's Accessibility entry the step cannot work, so macOS is asked for
    /// it once by itself (the first time in this run; the button asks whenever pressed) and the step says why it did not run.
    async fn step_allowed(&self) -> Result<(), String> {
        let Some(guard) = permissions::guard() else {
            return Ok(());
        };
        if guard.trusted() {
            return Ok(());
        }
        // The reset and the prompt are system calls that can take a moment: not on the async threads.
        let _ = tokio::task::spawn_blocking(|| {
            permissions::guard().and_then(|guard| guard.ask_for_screen_step())
        })
        .await;
        Err(NO_ACCESS.to_string())
    }

    /// Brings ProPresenter to the front (best effort: the screen scripts check it again before every click).
    async fn activate_propresenter(&self) {
        let run = tokio::process::Command::new(OSASCRIPT)
            // Also brings the window back when it was minimized (measured on the iMac: the window sat minimized, `activate` alone left
            // it there, and every click landed on the desktop).
            .args([
                "-e",
                "tell application \"ProPresenter\" to activate",
                "-e",
                "try",
                "-e",
                "tell application \"System Events\" to tell process \"ProPresenter\" to repeat with w in windows",
                "-e",
                "try",
                "-e",
                "set value of attribute \"AXMinimized\" of w to false",
                "-e",
                "end try",
                "-e",
                "end repeat",
                "-e",
                "end try",
            ])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let _ = tokio::time::timeout(Duration::from_secs(10), run).await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
    }

    /// The playlist script (adds the song, or with `move_only` only moves it) and, when it asks for one, the drag.
    async fn playlist_job(
        &self,
        request: &ScreenAdd,
        move_only: bool,
        way: AddWay,
    ) -> Result<Option<String>, LinkError> {
        if !cfg!(target_os = "macos") {
            return Err(LinkError::CannotImport(NOT_A_MAC.to_string()));
        }
        self.step_allowed().await.map_err(LinkError::CannotImport)?;
        // The script right-clicks, clicks and scrolls through these small programs, which sit beside it; it gets their folder.
        self.script("rclick.swift", RCLICK_SWIFT)
            .and_then(|_| self.script("click.swift", CLICK_SWIFT))
            .and_then(|_| self.script("scroll.swift", SCROLL_SWIFT))
            .and_then(|_| self.script("find_rows.swift", FIND_ROWS_SWIFT))
            .map_err(|_| LinkError::Io("The screen programs could not be prepared.".into()))?;
        let folder = format!("{}/", self.dir.display());
        let args = playlist_add_args_way(request, &folder, move_only, way);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        // ProPresenter must be the front app before anything is clicked.
        self.activate_propresenter().await;
        let line = self
            .run(
                "playlist_add.applescript",
                LOCAL_PLAYLIST_ADD,
                &args,
                PLAYLIST_ADD_TIMEOUT,
            )
            .await?;
        match parse_playlist_add_answer(&line)? {
            AddAnswer::Added(why) => Ok(why),
            AddAnswer::Drag(drag) => {
                self.drag_row(
                    drag,
                    "move the song",
                    "The song's row could not be dragged to its place.",
                )
                .await
            }
        }
    }

    /// Drags once with `drag.swift` (the mouse only): `Ok(None)` when the pointer let go where it was asked, `Ok(Some(why))` when it let
    /// go somewhere else. That the events were posted proves nothing about where the row ended up: only the playlist read back does.
    async fn drag_row(
        &self,
        drag: Drag,
        step: &str,
        failed_words: &str,
    ) -> Result<Option<String>, LinkError> {
        let script = self
            .script("drag.swift", DRAG_SWIFT)
            .map_err(|_| LinkError::Io("The drag program could not be prepared.".into()))?;
        let started = Instant::now();
        let run = tokio::process::Command::new("/usr/bin/xcrun")
            .arg("swift")
            .arg(script)
            .args(drag.args())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        match tokio::time::timeout(PLAYLIST_ADD_TIMEOUT, run).await {
            // A success exit only means the mouse events were posted: where the row ended up is the read-back's to say. The
            // program says where the pointer was when it let go; when that is not the place asked for, the job says so.
            Ok(Ok(output)) if output.status.success() => {
                let said = String::from_utf8_lossy(&output.stdout);
                let report = parse_drag_output(&said, drag.to);
                log_screen_step("drag.swift", &report.words(drag), started.elapsed());
                Ok(report.not_where_asked(drag))
            }
            Ok(Ok(output)) if output.status.code() == Some(NOT_TRUSTED_EXIT) => {
                log_screen_step(
                    "drag.swift",
                    "macOS does not trust StagePilot (exit 3)",
                    started.elapsed(),
                );
                Err(LinkError::CannotImport(NO_ACCESS.to_string()))
            }
            other => {
                let why = match &other {
                    Ok(Ok(output)) => format!("failed, exit {:?}", output.status.code()),
                    Ok(Err(_)) => "could not be started".to_string(),
                    Err(_) => "no answer in time (timeout)".to_string(),
                };
                log_screen_step("drag.swift", &why, started.elapsed());
                Err(LinkError::Screen {
                    step: step.into(),
                    message: failed_words.into(),
                })
            }
        }
    }

    /// Runs `playlist_row.applescript` with its nine arguments and reads its answer. Every run needs the front app and the mouse programs
    /// that sit beside the script.
    async fn row_job(&self, args: &[String; 9]) -> Result<RowAnswer, LinkError> {
        if !cfg!(target_os = "macos") {
            return Err(LinkError::CannotImport(NOT_A_MAC.to_string()));
        }
        self.step_allowed().await.map_err(LinkError::CannotImport)?;
        self.script("rclick.swift", RCLICK_SWIFT)
            .and_then(|_| self.script("click.swift", CLICK_SWIFT))
            .and_then(|_| self.script("scroll.swift", SCROLL_SWIFT))
            .and_then(|_| self.script("find_rows.swift", FIND_ROWS_SWIFT))
            .map_err(|_| LinkError::Io("The screen programs could not be prepared.".into()))?;
        let folder = format!("{}/", self.dir.display());
        let mut full: Vec<&str> = Vec::with_capacity(9);
        for (n, arg) in args.iter().enumerate() {
            full.push(if n == 5 {
                folder.as_str()
            } else {
                arg.as_str()
            });
        }
        // ProPresenter must be the front app before anything is clicked.
        self.activate_propresenter().await;
        let line = self
            .run(
                "playlist_row.applescript",
                PLAYLIST_ROW,
                &full,
                PLAYLIST_ADD_TIMEOUT,
            )
            .await?;
        parse_row_answer(&line)
    }

    /// A row step that must end with the menu entry pressed (`OK`): a drag answer there is a script that does not know its mode.
    async fn row_done(&self, args: &[String; 9]) -> Result<(), LinkError> {
        match self.row_job(args).await? {
            RowAnswer::Done => Ok(()),
            RowAnswer::Drag(_) => Err(LinkError::Screen {
                step: "answer".into(),
                message: "The screen script asked for a drag where a menu entry was to be pressed."
                    .into(),
            }),
        }
    }

    /// Runs `authorize_panel.swift`: what it saw, and whether it pressed Retry.
    async fn authorize_job(&self, mode: &str) -> Result<(AuthorizePanel, bool), LinkError> {
        if !cfg!(target_os = "macos") {
            return Err(LinkError::CannotImport(NOT_A_MAC.to_string()));
        }
        self.step_allowed().await.map_err(LinkError::CannotImport)?;
        let started = Instant::now();
        let script = self
            .script("authorize_panel.swift", AUTHORIZE_PANEL_SWIFT)
            .map_err(|_| LinkError::Io("The screen programs could not be prepared.".into()))?;
        let run = tokio::process::Command::new("/usr/bin/xcrun")
            .arg("swift")
            .arg(script)
            .arg(mode)
            .args(AUTHORIZE_NAMES)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = match tokio::time::timeout(AUTHORIZE_PANEL_TIMEOUT, run).await {
            Ok(Ok(output)) => output,
            Ok(Err(_)) => {
                return Err(LinkError::Io(
                    "The screen programs could not be started on this computer.".into(),
                ))
            }
            Err(_) => {
                return Err(LinkError::Timeout(
                    "ProPresenter did not answer on screen in time.".into(),
                ))
            }
        };
        let answer = String::from_utf8_lossy(&output.stdout).trim().to_string();
        log_screen_step(
            &format!("authorize_panel.swift {mode}"),
            &answer,
            started.elapsed(),
        );
        parse_authorize_answer(&answer)
    }

    /// The last line osascript printed.
    async fn run(
        &self,
        name: &str,
        text: &str,
        args: &[&str],
        limit: Duration,
    ) -> Result<String, LinkError> {
        let started = Instant::now();
        let path = self
            .script(name, text)
            .map_err(|_| LinkError::Io("The screen scripts could not be written.".into()))?;
        let child = tokio::process::Command::new(OSASCRIPT)
            .arg(&path)
            .args(args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = match tokio::time::timeout(limit, child).await {
            Err(_) => {
                log_screen_step(name, "no answer in time (timeout)", started.elapsed());
                // The add says how long it may take and that it was too slow; the other steps keep their words.
                return Err(LinkError::Timeout(if name == "playlist_add.applescript" {
                    cut_off_words()
                } else {
                    "ProPresenter did not answer on screen in time.".into()
                }));
            }
            Ok(Err(_)) => {
                log_screen_step(name, "could not be started", started.elapsed());
                return Err(LinkError::Io(
                    "The screen scripts could not be started on this computer.".into(),
                ));
            }
            Ok(Ok(output)) => output,
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let answer = if let Some(line) = stdout.lines().rev().find(|line| !line.trim().is_empty()) {
            line.trim().to_string()
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if ["assistive", "not allowed", "-25211", "-1719"]
                .iter()
                .any(|needle| stderr.contains(needle))
            {
                "ERR|accessibility|macOS refused the screen script.".to_string()
            } else {
                "ERR|run|The screen script stopped without an answer.".to_string()
            }
        };
        log_screen_step(name, &answer, started.elapsed());
        Ok(answer)
    }
}

#[async_trait]
impl Screen for MacScreen {
    async fn access(&self) -> (bool, Option<String>) {
        if !cfg!(target_os = "macos") {
            return (false, Some(NOT_A_MAC.to_string()));
        }
        // StagePilot's own answer first (inside the app): macOS does not honour the entry, so no script can work, and it is not
        // remembered below: the minute the person allows it, the next look says so.
        if permissions::guard().is_some_and(|guard| !guard.trusted()) {
            return (false, Some(NO_ACCESS.to_string()));
        }
        if let Some((at, ok, why)) = self
            .access
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            let keep = if ok {
                ACCESS_RECHECK
            } else {
                ACCESS_RECHECK_AFTER_NO
            };
            if at.elapsed() < keep {
                return (ok, why);
            }
        }
        let asked = self
            .run(
                "check_access.applescript",
                CHECK_ACCESS,
                &[],
                Duration::from_secs(10),
            )
            .await;
        let why = match &asked {
            Ok(line) => access_problem(line),
            Err(LinkError::Timeout(_)) => Some(ACCESS_ASKING.to_string()),
            Err(_) => Some(NO_ACCESS.to_string()),
        };
        let ok = why.is_none();
        // A check that got no answer (macOS may be asking the person) is not remembered as "not allowed": it is asked again.
        if !matches!(asked, Err(LinkError::Timeout(_))) {
            *self.access.lock().unwrap_or_else(|p| p.into_inner()) =
                Some((Instant::now(), ok, why.clone()));
        }
        (ok, why)
    }

    async fn import(
        &self,
        multitracks_id: &str,
        name: &str,
        playlist: &str,
    ) -> Result<(), LinkError> {
        self.import_request(&ImportRequest {
            multitracks_id: multitracks_id.to_string(),
            name: name.to_string(),
            playlist: Some(playlist.to_string()),
            title: None,
            lines_per_slide: None,
        })
        .await
    }

    async fn import_request(&self, request: &ImportRequest) -> Result<(), LinkError> {
        self.step_allowed().await.map_err(LinkError::CannotImport)?;
        let args = import_args(request);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        // ProPresenter's Search panel only appears while ProPresenter is the active app (rig, 2026-12-08: the panel did not open with
        // Finder in front). The add and the select steps bring it forward (BUILD-20, #449); the import did not, so it must too. The
        // script makes it the front app itself again and says so when it cannot.
        self.activate_propresenter().await;
        let line = self
            .run(
                "import_song.applescript",
                IMPORT_SONG,
                &args,
                IMPORT_TIMEOUT,
            )
            .await?;
        parse_import_answer(&line)
    }

    async fn playlist_add(&self, request: &ScreenAdd) -> Result<Option<String>, LinkError> {
        self.playlist_job(request, false, AddWay::Legacy).await
    }

    async fn playlist_move(&self, request: &ScreenAdd) -> Result<Option<String>, LinkError> {
        self.playlist_job(request, true, AddWay::Legacy).await
    }

    async fn playlist_add_titles(
        &self,
        request: &ScreenAdd,
        keys_allowed: bool,
    ) -> Result<Option<String>, LinkError> {
        match self.playlist_job(request, false, AddWay::Titles).await {
            // The Add to list has no readable titles: the arrow keys are the way, and only with a clear screen. The first run closed its
            // menu again and pressed nothing, so the song is not in the playlist yet.
            Err(LinkError::Screen { message, .. }) if is_no_titles(&message) => {
                if keys_allowed {
                    self.playlist_job(request, false, AddWay::Keys).await
                } else {
                    Err(LinkError::CannotImport(NO_TITLES_NEEDS_KEYS.into()))
                }
            }
            other => other,
        }
    }

    async fn playlist_row_move(&self, request: &ScreenMove) -> Result<Option<String>, LinkError> {
        let args = move_args(request);
        match self.row_job(&args).await? {
            RowAnswer::Drag(drag) => {
                self.drag_row(
                    drag,
                    "move the row",
                    "The row could not be dragged to its place.",
                )
                .await
            }
            RowAnswer::Done => Ok(Some(
                "The script pressed something instead of asking for a drag.".into(),
            )),
        }
    }

    async fn playlist_row_remove(&self, request: &ScreenRow) -> Result<(), LinkError> {
        let args = row_args("remove", request, "", "", "", "");
        self.row_done(&args).await
    }

    async fn playlist_row_arrangement(
        &self,
        request: &ScreenRow,
        arrangement: &str,
    ) -> Result<(), LinkError> {
        let args = row_args("arrange", request, arrangement, "", "", "");
        self.row_done(&args).await
    }

    fn supports_row_steps(&self) -> bool {
        true
    }

    async fn idle_seconds(&self) -> Option<u64> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let run = tokio::process::Command::new("/usr/sbin/ioreg")
            .args(["-c", "IOHIDSystem"])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(Duration::from_secs(5), run)
            .await
            .ok()?
            .ok()?;
        output
            .status
            .success()
            .then(|| idle_seconds_of(&String::from_utf8_lossy(&output.stdout)))
            .flatten()
    }

    async fn pointer(&self) -> Option<(i64, i64)> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let script = self.script("pointer.swift", POINTER_SWIFT).ok()?;
        let run = tokio::process::Command::new("/usr/bin/xcrun")
            .arg("swift")
            .arg(script)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(Duration::from_secs(60), run)
            .await
            .ok()?
            .ok()?;
        output
            .status
            .success()
            .then(|| parse_pointer(&String::from_utf8_lossy(&output.stdout)))
            .flatten()
    }

    async fn select_item(&self, request: &ScreenSelect) -> Result<(), LinkError> {
        if !cfg!(target_os = "macos") {
            return Err(LinkError::CannotImport(NOT_A_MAC.to_string()));
        }
        self.step_allowed().await.map_err(LinkError::CannotImport)?;
        // The script makes its click through click.swift and scrolls lists through scroll.swift, which sit beside it.
        self.script("click.swift", CLICK_SWIFT)
            .and_then(|_| self.script("scroll.swift", SCROLL_SWIFT))
            .and_then(|_| self.script("find_rows.swift", FIND_ROWS_SWIFT))
            .map_err(|_| LinkError::Io("The screen programs could not be prepared.".into()))?;
        let folder = format!("{}/", self.dir.display());
        let args = select_item_args(request, &folder);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        // ProPresenter must be the front app before anything is clicked.
        self.activate_propresenter().await;
        let line = self
            .run(
                "select_item.applescript",
                SELECT_ITEM,
                &args,
                SELECT_ITEM_TIMEOUT,
            )
            .await?;
        parse_select_answer(&line)
    }

    async fn authorize_panel(&self) -> Result<AuthorizePanel, LinkError> {
        match self.authorize_job("look").await? {
            (seen, false) => Ok(seen),
            (_, true) => Err(LinkError::Unreadable),
        }
    }

    async fn press_authorize_retry(&self) -> Result<AuthorizePanel, LinkError> {
        match self.authorize_job("press").await? {
            // `RETRY` is the answer of a look: nothing says that it was pressed.
            (AuthorizePanel::Retry, false) => Err(LinkError::Unreadable),
            (seen, _) => Ok(seen),
        }
    }

    async fn locked(&self) -> Option<bool> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let run = tokio::process::Command::new("/usr/sbin/ioreg")
            .args(["-n", "Root", "-d1"])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(Duration::from_secs(5), run)
            .await
            .ok()?
            .ok()?;
        output
            .status
            .success()
            .then(|| screen_is_locked(&String::from_utf8_lossy(&output.stdout)))
    }

    async fn select_library(&self, name: &str) -> SelectOutcome {
        let untried = |detail: &str| SelectOutcome {
            tried: false,
            detail: Some(detail.to_string()),
        };
        if let Err(why) = self.step_allowed().await {
            return untried(&why);
        }
        let (ok, why) = self.access().await;
        if !ok {
            return untried(&why.unwrap_or_default());
        }
        // The click lands on whatever is on top of the library row: ProPresenter must be the front app first (measured on the
        // iMac: with StagePilot's own window on top the click hit StagePilot and the library was never selected).
        self.activate_propresenter().await;
        let line = match self
            .run(
                "select_library.applescript",
                SELECT_LIBRARY,
                &[name],
                Duration::from_secs(30),
            )
            .await
        {
            Ok(line) => line,
            Err(error) => {
                return untried(&format!(
                    "The library row could not be looked for: {}",
                    error.words()
                ))
            }
        };
        let Some((x, y)) = parse_found(&line) else {
            return untried(&not_found_detail(&line));
        };
        let Ok(click) = self.script("click.swift", CLICK_SWIFT) else {
            return untried("The click could not be prepared.");
        };
        let started = Instant::now();
        let run = tokio::process::Command::new("/usr/bin/xcrun")
            .arg("swift")
            .arg(click)
            .arg(x.to_string())
            .arg(y.to_string())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        match tokio::time::timeout(Duration::from_secs(90), run).await {
            Ok(Ok(output)) if output.status.success() => {
                log_screen_step(
                    "click.swift",
                    &format!("clicked the library row at {x},{y}"),
                    started.elapsed(),
                );
                SelectOutcome {
                    tried: true,
                    detail: None,
                }
            }
            Ok(Ok(output)) => {
                log_screen_step(
                    "click.swift",
                    &format!("failed, exit {:?}", output.status.code()),
                    started.elapsed(),
                );
                untried(&click_detail(output.status.code()))
            }
            _ => {
                log_screen_step("click.swift", "could not be made", started.elapsed());
                untried("The click could not be made.")
            }
        }
    }
}

/// What `click.swift` and `drag.swift` exit with when macOS does not trust the app that runs them (`AXIsProcessTrusted` is false).
pub const NOT_TRUSTED_EXIT: i32 = 3;

/// Why the click could not be made, from the click program's exit code.
pub fn click_detail(code: Option<i32>) -> String {
    if code == Some(NOT_TRUSTED_EXIT) {
        NO_ACCESS.to_string()
    } else {
        "The click could not be made.".to_string()
    }
}

/// Why the library row was not found, from what `select_library.applescript` printed (`ERR|<step>|<why>`): the real reason, in
/// words, never only "not found".
pub fn not_found_detail(line: &str) -> String {
    match line.strip_prefix("ERR|") {
        Some(rest) => {
            let (step, message) = rest.split_once('|').unwrap_or((rest, ""));
            match step {
                "check" | "accessibility" => NO_ACCESS.to_string(),
                "automation" => NO_AUTOMATION.to_string(),
                _ => format!(
                    "The library row was not found on screen (step \"{}\": {}).",
                    step.chars().take(80).collect::<String>(),
                    message.trim().chars().take(300).collect::<String>()
                ),
            }
        }
        None => "The library row was not found on screen.".to_string(),
    }
}

/// What `check_access.applescript` printed, as the reason the screen cannot be driven (`None`: it can).
pub fn access_problem(line: &str) -> Option<String> {
    if line == "OK" || line.starts_with("OK|") {
        return None;
    }
    let step = line
        .strip_prefix("ERR|")
        .map(|rest| rest.split('|').next().unwrap_or_default());
    Some(
        match step {
            Some("automation") => NO_AUTOMATION,
            _ => NO_ACCESS,
        }
        .to_string(),
    )
}

/// The arguments of `import_song.applescript`: the number, the name, the playlist (empty for none), the song's title (empty:
/// not checked) and the Lines Per Slide (empty: left as ProPresenter has it).
pub fn import_args(request: &ImportRequest) -> Vec<String> {
    vec![
        request.multitracks_id.clone(),
        request.name.clone(),
        request.playlist.clone().unwrap_or_default(),
        request.title.clone().unwrap_or_default(),
        request
            .lines_per_slide
            .map(|n| n.to_string())
            .unwrap_or_default(),
    ]
}

/// The arguments of `playlist_add.applescript`: the library, the song's row, the playlist, its place among the playlists, how many
/// playlists there are, the item the song goes after (empty: it stays at the end), the folder of the screen programs (with a
/// trailing slash), how many libraries ProPresenter lists (the Add to list holds them before the playlists) and, for a song that is
/// already in the playlist, `move`: only its place is worked out.
pub fn playlist_add_args(request: &ScreenAdd, programs: &str, move_only: bool) -> Vec<String> {
    let mut args = vec![
        request.library.clone(),
        request.item.clone(),
        request.playlist.clone(),
        request.playlist_index.to_string(),
        request.playlists.to_string(),
        request.after.clone().unwrap_or_default(),
        programs.to_string(),
        request.libraries.to_string(),
    ];
    if move_only {
        args.push("move".to_string());
    }
    args
}

/// How `playlist_add.applescript` chooses the Add to entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddWay {
    /// No tenth argument: the arrow keys, as before (the Companion and old callers).
    Legacy,
    /// By the titles of the Add to list (no key).
    Titles,
    /// The arrow keys, because the Add to list has no readable titles and the screen is clear.
    Keys,
}

/// [`playlist_add_args`] with the way Add to is chosen: `Titles` and `Keys` add the ninth (`add` or `move`) and tenth argument.
pub fn playlist_add_args_way(
    request: &ScreenAdd,
    programs: &str,
    move_only: bool,
    way: AddWay,
) -> Vec<String> {
    let mut args = playlist_add_args(request, programs, move_only);
    let word = match way {
        AddWay::Legacy => return args,
        AddWay::Titles => "titles",
        AddWay::Keys => "keys",
    };
    if args.len() == 8 {
        args.push("add".to_string());
    }
    args.push(word.to_string());
    args
}

/// What the Add to step says when the Add to list has no readable titles (the script's `NO_TITLES`).
pub const NO_TITLES_WORDS: &str = "NO_TITLES";

/// Whether a script's words say the Add to list had no readable titles.
pub fn is_no_titles(message: &str) -> bool {
    message.starts_with(NO_TITLES_WORDS)
}

/// Why a song is not added when the Add to list has no readable titles and the arrow keys may not be used now.
pub const NO_TITLES_NEEDS_KEYS: &str = "ProPresenter's Add to list shows no titles StagePilot can read, so the only way left is the arrow keys, and they are only used while ProPresenter shows nothing on screen. Nothing was added.";

/// The nine arguments of `playlist_row.applescript` (the sixth, the folder of the screen programs, is filled in by the caller).
pub fn row_args(
    mode: &str,
    row: &ScreenRow,
    arrangement: &str,
    target: &str,
    target_name: &str,
    side: &str,
) -> [String; 9] {
    [
        mode.to_string(),
        row.playlist.clone(),
        row.position.to_string(),
        row.name.clone(),
        row.rows.join("\n"),
        String::new(),
        if mode == "move" {
            target.to_string()
        } else {
            arrangement.to_string()
        },
        target_name.to_string(),
        side.to_string(),
    ]
}

/// The arguments of a move.
pub fn move_args(request: &ScreenMove) -> [String; 9] {
    row_args(
        "move",
        &request.row,
        "",
        &request.target.to_string(),
        &request.target_name,
        match request.side {
            RowSide::Before => "before",
            RowSide::After => "after",
        },
    )
}

/// What `playlist_row.applescript` answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowAnswer {
    /// `OK`: the menu entry was pressed. Only the playlist read back says what happened.
    Done,
    /// `DRAG|x1|y1|x2|y2`: the row must be dragged now.
    Drag(Drag),
}

/// `OK`, `DRAG|x1|y1|x2|y2` or `ERR|<step>|<why>`.
pub fn parse_row_answer(line: &str) -> Result<RowAnswer, LinkError> {
    if line == "OK" {
        return Ok(RowAnswer::Done);
    }
    if line.starts_with("DRAG|") {
        return match parse_playlist_add_answer(line)? {
            AddAnswer::Drag(drag) => Ok(RowAnswer::Drag(drag)),
            AddAnswer::Added(_) => Err(LinkError::Screen {
                step: "answer".into(),
                message: "The screen script gave an answer that was not understood.".into(),
            }),
        };
    }
    // `ERR|slow|..`, the click programs' `not trusted` and every other ERR are read the way the playlist script's are.
    if line.starts_with("ERR|") {
        return match parse_playlist_add_answer(line) {
            Err(error) => Err(error),
            Ok(_) => Err(LinkError::Screen {
                step: "answer".into(),
                message: "The screen script gave an answer that was not understood.".into(),
            }),
        };
    }
    Err(LinkError::Screen {
        step: "answer".into(),
        message: "The screen script gave an answer that was not understood.".into(),
    })
}

/// Whether a row step's error says the two rows do not fit on the panel together (a long move is then made in shorter steps).
pub fn is_fit_error(error: &LinkError) -> bool {
    matches!(error, LinkError::Screen { message, .. } if message.starts_with("FIT:"))
}

/// The seconds since the last input from `ioreg -c IOHIDSystem`'s text (`"HIDIdleTime" = <nanoseconds>`): the smallest of the values,
/// `None` when there is none.
pub fn idle_seconds_of(ioreg: &str) -> Option<u64> {
    ioreg
        .lines()
        .filter_map(|line| {
            let (_, rest) = line.split_once("\"HIDIdleTime\"")?;
            let digits: String = rest
                .trim_start_matches([' ', '='])
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse::<u64>().ok()
        })
        .min()
        .map(|nanos| nanos / 1_000_000_000)
}

/// `pointer X Y` as two whole numbers.
pub fn parse_pointer(output: &str) -> Option<(i64, i64)> {
    output.lines().rev().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next()? == "pointer").then_some(())?;
        let x = words.next()?.parse::<f64>().ok()?;
        let y = words.next()?.parse::<f64>().ok()?;
        (x.is_finite() && y.is_finite() && words.next().is_none())
            .then_some((x.round() as i64, y.round() as i64))
    })
}

/// The arguments of `select_item.applescript`: the playlist, the song's row and the folder of the screen programs (with a trailing
/// slash).
pub fn select_item_args(request: &ScreenSelect, programs: &str) -> Vec<String> {
    vec![
        request.playlist.clone(),
        request.item.clone(),
        programs.to_string(),
    ]
}

/// `select_item.applescript`'s answer: `SELECTED|x|y` (the row was clicked once) or `ERR|<step>|<why>`. A refusal by macOS is
/// `CannotImport` (nothing was clicked, and it will not work on a second try either); any other `ERR` is a screen error.
pub fn parse_select_answer(line: &str) -> Result<(), LinkError> {
    if let Some(rest) = line.strip_prefix("SELECTED|") {
        let mut parts = rest.split('|');
        let point = (
            parts.next().and_then(|n| n.parse::<i64>().ok()),
            parts.next().and_then(|n| n.parse::<i64>().ok()),
        );
        if parts.next().is_none()
            && matches!(point, (Some(x), Some(y)) if (0..20_000).contains(&x) && (0..20_000).contains(&y))
        {
            return Ok(());
        }
    }
    // A click program that macOS does not trust prints `not trusted` and exits 3: the script's error carries those words.
    if line.starts_with("ERR|") && line.contains("not trusted") {
        return Err(LinkError::CannotImport(NO_ACCESS.to_string()));
    }
    parse_import_answer(line)?;
    Err(LinkError::Screen {
        step: "answer".into(),
        message: "The screen script gave an answer that was not understood.".into(),
    })
}

/// `authorize_panel.swift`'s answer: what it saw, and whether it pressed Retry. Anything else is an error, never "no panel".
pub fn parse_authorize_answer(line: &str) -> Result<(AuthorizePanel, bool), LinkError> {
    match line {
        "NONE" => Ok((AuthorizePanel::None, false)),
        "RETRY" => Ok((AuthorizePanel::Retry, false)),
        "PRESSED" => Ok((AuthorizePanel::Retry, true)),
        "LICENCE" => Ok((AuthorizePanel::Licence, false)),
        "UNCLEAR" => Ok((AuthorizePanel::Unclear, false)),
        other => Err(LinkError::Screen {
            step: "read the authorize message".into(),
            message: match other.strip_prefix("ERR|") {
                Some(why) => loggable(why),
                None => "The screen program stopped without an answer.".into(),
            },
        }),
    }
}

/// What `select_item.applescript` says when it finds no standard window named "ProPresenter" (BUILD-22A). The same words are the
/// script's own, so a change in one must show in the other (a test reads both).
pub const NO_MAIN_WINDOW: &str = "ProPresenter's main window was not found";

/// An extra, plain line for the note when the select step failed because the main window could not be found. It asks for nothing
/// the note does not already ask for.
pub fn main_window_words(error: &LinkError) -> Option<&'static str> {
    match error {
        LinkError::Screen { message, .. } if message.contains(NO_MAIN_WINDOW) => Some(
            "StagePilot could not find ProPresenter's main window among its windows, so it clicked nothing.",
        ),
        _ => None,
    }
}

/// The two points of the drag `playlist_add.applescript` asks for (`DRAG|x1|y1|x2|y2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drag {
    pub from: (i64, i64),
    pub to: (i64, i64),
}

impl Drag {
    /// The arguments of `drag.swift`.
    pub fn args(&self) -> [String; 4] {
        [
            self.from.0.to_string(),
            self.from.1.to_string(),
            self.to.0.to_string(),
            self.to.1.to_string(),
        ]
    }
}

/// What `playlist_add.applescript` answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddAnswer {
    /// The song is in the playlist and nothing is to be dragged; `Some` says why the script could not move it.
    Added(Option<String>),
    /// The song's row must now be dragged.
    Drag(Drag),
}

/// `playlist_add.applescript`'s answer: `ADDED` (the song is where it should be), `DRAG|x1|y1|x2|y2` (the song's row must now be
/// dragged from the first point to the second) or `ERR|<step>|<why>`.
pub fn parse_playlist_add_answer(line: &str) -> Result<AddAnswer, LinkError> {
    if line == "ADDED" {
        return Ok(AddAnswer::Added(None));
    }
    if let Some(why) = line.strip_prefix("ADDED|") {
        // The song is in the playlist; the script says why it could not move it. Kept, never dropped.
        let why: String = why.trim().chars().take(300).collect();
        return Ok(AddAnswer::Added((!why.is_empty()).then_some(why)));
    }
    if let Some(rest) = line.strip_prefix("DRAG|") {
        let numbers: Option<Vec<i64>> = rest.split('|').map(|n| n.parse().ok()).collect();
        if let Some([x1, y1, x2, y2]) = numbers.as_deref() {
            if [x1, y1, x2, y2].iter().all(|n| (0..20_000).contains(*n)) {
                return Ok(AddAnswer::Drag(Drag {
                    from: (*x1, *y1),
                    to: (*x2, *y2),
                }));
            }
        }
    }
    // The local script reached its work deadline. Keep the stage and describe cleanup as best effort.
    if let Some(reached) = line.strip_prefix("ERR|slow|") {
        return Err(LinkError::Screen {
            step: "slow".into(),
            message: slow_words(reached),
        });
    }
    // The scroll program that sits beside the script prints `not trusted` and exits 3 when macOS does not trust the app: nothing was done.
    if line.starts_with("ERR|") && line.contains("not trusted") {
        return Err(LinkError::CannotImport(NO_ACCESS.to_string()));
    }
    parse_import_answer(line)?;
    Err(LinkError::Screen {
        step: "answer".into(),
        message: "The screen script gave an answer that was not understood.".into(),
    })
}

/// `OK|<name>.pro` is success; `ERR|<step>|<why>` names the step that stopped.
pub fn parse_import_answer(line: &str) -> Result<(), LinkError> {
    if line.starts_with("OK|") || line == "OK" {
        return Ok(());
    }
    if let Some(rest) = line.strip_prefix("ERR|") {
        let (step, message) = rest.split_once('|').unwrap_or((rest, ""));
        if step == "check" || step == "accessibility" {
            return Err(LinkError::CannotImport(NO_ACCESS.to_string()));
        }
        if step == "automation" {
            return Err(LinkError::CannotImport(NO_AUTOMATION.to_string()));
        }
        return Err(LinkError::Screen {
            step: step.chars().take(80).collect(),
            message: message.chars().take(300).collect(),
        });
    }
    Err(LinkError::Screen {
        step: "answer".into(),
        message: "The screen script gave an answer that was not understood.".into(),
    })
}

/// Whether the text `ioreg -n Root -d1` printed says the login session's screen is locked (`"CGSSessionScreenIsLocked" = Yes`;
/// the key is only there while it is). Nothing else in that text is read.
pub fn screen_is_locked(ioreg: &str) -> bool {
    ioreg.lines().any(|line| {
        let line = line.replace(' ', "");
        line.contains("\"CGSSessionScreenIsLocked\"=Yes")
            || line.contains("\"CGSSessionScreenIsLocked\"=true")
    })
}

/// The name the backend log gives every screen step.
pub const SCREEN_STEP_LOG: &str = "presenter_link_screen_step";

/// An answer as it goes in the log: one line of at most 300 characters, control characters shown as `?`. The arguments of a step (a
/// song's name, a playlist) may be in an answer; nothing secret ever is (the helper's key is never an argument of a screen step).
pub fn loggable(answer: &str) -> String {
    let mut out: String = answer
        .chars()
        .take(300)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if answer.chars().count() > 300 {
        out.push_str("...");
    }
    out
}

/// Writes one screen step to the backend log at info level: the step (the script or program), what it answered and how long it took.
/// Every step of every screen job goes through here, so a failed run can be read afterwards (the 12/2 run left nothing).
pub fn log_screen_step(step: &str, answer: &str, elapsed: Duration) {
    let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    tracing::info!(
        step = %step,
        answer = %loggable(answer),
        elapsed_ms,
        "{}",
        SCREEN_STEP_LOG
    );
}

/// What `drag.swift` printed: where the pointer was when it let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DragReport {
    /// The place the row was dropped, as the program reported it (`None`: it did not say).
    pub dropped: Option<(i64, i64)>,
}

/// Pixels the pointer may differ from the asked-for point and still count as dropped there.
const DROP_SLACK: i64 = 4;

/// The `dropped X Y` the program ends its line with (`dragged X1 Y1 X2 Y2 dropped X Y`).
pub fn parse_drag_output(output: &str, _asked: (i64, i64)) -> DragReport {
    let dropped = output.lines().rev().find_map(|line| {
        let mut words = line.split_whitespace().skip_while(|w| *w != "dropped");
        words.next()?;
        let x = words.next()?.parse::<f64>().ok()?;
        let y = words.next()?.parse::<f64>().ok()?;
        (x.is_finite() && y.is_finite()).then_some((x.round() as i64, y.round() as i64))
    });
    DragReport { dropped }
}

impl DragReport {
    /// One line for the log: where the drag went and where it ended.
    pub fn words(&self, asked: Drag) -> String {
        match self.dropped {
            Some((x, y)) => format!(
                "dragged {},{} to {},{}; dropped at {x},{y}",
                asked.from.0, asked.from.1, asked.to.0, asked.to.1
            ),
            None => format!(
                "dragged {},{} to {},{}; the program did not say where it dropped",
                asked.from.0, asked.from.1, asked.to.0, asked.to.1
            ),
        }
    }

    /// `Some` (to be told in the job) when the pointer let go somewhere other than the place asked for: the drag cannot have worked.
    /// A drop where it was asked proves nothing either: only the playlist read back says where the song is.
    pub fn not_where_asked(&self, asked: Drag) -> Option<String> {
        let (x, y) = self.dropped?;
        let near = |a: i64, b: i64| (a - b).abs() <= DROP_SLACK;
        (!near(x, asked.to.0) || !near(y, asked.to.1)).then(|| {
            format!(
                "The drag let go at {x},{y}, not at {},{} where the song's row had to go.",
                asked.to.0, asked.to.1
            )
        })
    }
}

/// `FOUND|x|y` as two whole numbers.
pub fn parse_found(line: &str) -> Option<(i64, i64)> {
    let mut parts = line.split('|');
    (parts.next()? == "FOUND").then_some(())?;
    let x = parts.next()?.parse().ok()?;
    let y = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((x, y))
}

/// `true` when `dir` holds exactly the bundled text for a script (tests).
pub fn script_is_current(dir: &Path, name: &str, text: &str) -> bool {
    std::fs::read(dir.join(name)).ok().as_deref() == Some(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_app_store_edition_has_no_screen_and_says_why() {
        let screen = CompanionScreen;
        let (can, why) = screen.access().await;
        assert!(!can);
        assert!(why.unwrap().contains("Companion"));
        assert!(matches!(
            screen.import("1", "Song", "").await,
            Err(LinkError::CannotImport(_))
        ));
        assert!(!screen.select_library("Playback").await.tried);
        assert_eq!(screen.locked().await, None);
    }

    /// The script's contract (BUILD-20): a Search panel left open after a refusal blocks the next import, so EVERY error exit of
    /// `import_song.applescript` must run the cleanup first. The script has one handler for all of them, so this reads the script:
    /// the whole of `run` after the argument check is inside one `try`, the only `ERR|` answer is the handler's, and that handler
    /// closes the panel before it answers.
    #[test]
    fn every_error_exit_of_the_import_script_runs_the_cleanup() {
        let script = IMPORT_SONG;
        let run_at = script
            .find("on run argv")
            .expect("the script has a run handler");
        let run = &script[run_at..script.find("end run").expect("run ends")];
        // The try opens before anything can fail (the argument check is the first thing in it).
        let try_at = run.find("\ttry\n").expect("run has a try");
        let first_error = run.find("error \"").expect("run can stop with an error");
        assert!(try_at < first_error, "an error is raised outside the try");
        assert!(
            run[..try_at].lines().all(|l| l.trim().is_empty()
                || l.trim_start().starts_with("on run")
                || l.trim_start().starts_with("set ")),
            "something other than two variables comes before the try"
        );
        // One handler, at the end, answering ERR.
        assert_eq!(run.matches("\ton error msg").count(), 1);
        assert_eq!(
            run.matches("ERR|").count(),
            1,
            "an error answer outside the handler skips the cleanup"
        );
        let handler = &run[run.find("\ton error msg").unwrap()..];
        let close_at = handler
            .find("closeEverything(procName)")
            .expect("the handler closes the panel");
        let answer_at = handler
            .find("return \"ERR|")
            .expect("the handler answers ERR");
        assert!(
            close_at < answer_at,
            "the handler answers before it closes the panel"
        );
        // The handler has no way out before the cleanup: no return, no error above it.
        assert!(!handler[..close_at].contains("return "));
        assert!(!handler[..close_at].contains("error \""));
        // Nothing else in the script answers ERR (the helpers raise errors, they never answer).
        assert_eq!(script.matches("\"ERR|").count(), 1);
        // The cleanup is also what a success runs, before OK.
        assert!(run
            .find("my closeEverything(procName)\n\t\treturn \"OK|")
            .is_some());
    }

    /// BUILD-21B / BUILD-22D: the select script only selects. Every error exit goes through the one handler that answers ERR (it presses
    /// nothing), and nothing in it can show or trigger a song: one real mouse click through `click.swift` (after the row was scrolled
    /// into its list with `scroll.swift`), no key at all, no typing, no double click.
    #[test]
    fn the_select_script_has_one_error_exit_presses_no_key_and_can_only_select() {
        let script = SELECT_ITEM;
        let run_at = script
            .find("on run argv")
            .expect("the script has a run handler");
        let run = &script[run_at..script.find("end run").expect("run ends")];
        // The try opens before anything can fail; only variables come before it.
        let try_at = run.find("\ttry\n").expect("run has a try");
        let first_error = run.find("error \"").expect("run can stop with an error");
        assert!(try_at < first_error, "an error is raised outside the try");
        assert!(run[..try_at].lines().all(|l| l.trim().is_empty()
            || l.trim_start().starts_with("on run")
            || l.trim_start().starts_with("set ")));
        // One handler, the only ERR answer. It presses nothing: the Window menu is never closed by a key (BUILD-22D: no key without a
        // verified open menu, and the Window menu cannot be verified), so a failed step only says what stopped.
        assert_eq!(run.matches("\ton error msg").count(), 1);
        assert_eq!(script.matches("\"ERR|").count(), 1);
        let handler = &run[run.find("\ton error msg").unwrap()..];
        assert!(handler.contains("return \"ERR|\""));
        assert!(!handler.contains("key code"));
        // The script presses NO key at all: not Return, not Space, not even Escape.
        assert_eq!(script.matches("key code").count(), 0);
        let code: String = script
            .lines()
            .filter(|l| !l.trim_start().starts_with("--"))
            .collect::<Vec<_>>()
            .join("\n");
        for banned in [
            "key code 36",
            "key code 49",
            "key code 76",
            "keystroke",
            "key down",
            "AXPress",
            "AXOpen",
            "perform action",
            "click at",
            "click count",
            "double",
            "rclick",
            "drag.swift",
        ] {
            assert!(!code.contains(banned), "{banned}");
        }
        // The only programs it runs are the click and the mouse wheel, with the numbers it read off the screen, and find_rows (reads only).
        assert_eq!(script.matches("do shell script").count(), 3);
        assert!(script.contains("quoted form of (scriptDir & \"click.swift\")"));
        assert!(script.contains("quoted form of (scriptDir & \"scroll.swift\")"));
        // The row is clicked in one step of its own, after the check that ProPresenter is in front, and that is the last thing it does.
        let click = run
            .find("my clickAt(scriptDir, cx, cy)")
            .expect("the row is clicked");
        assert!(
            run[..click].rfind("my assertMainWindow(procName)").unwrap()
                > run
                    .find("set stepName to \"click the song's row\"")
                    .unwrap()
        );
        assert!(run[click..].contains("return \"SELECTED|\""));
        assert!(script.contains("exists sheet 1 of w"));
        assert!(script.contains("dialogRole is \"AXDialog\""));
        assert_eq!(run.matches("my clickAt(scriptDir, cx, cy)").count(), 1);
        assert!(
            run.find("my ensureMainWindow(procName)").unwrap()
                < run.find("my windowElements(procName)").unwrap()
        );
        assert!(script.contains("It touches only:"));
        // BUILD-22D: each of the two rows is scrolled fully into its own list and read again BEFORE it is clicked, and the click point
        // is checked to lie inside that list.
        let playlist_scroll = run
            .find("my bringIntoView(els, plIdx, plIdx, plf, scriptDir, procName)")
            .expect("the playlist's row is scrolled into view");
        let playlist_click = run
            .find("my clickAt(scriptDir, (item 1 of plPoint), (item 2 of plPoint))")
            .expect("the playlist's row is clicked");
        assert!(playlist_scroll < playlist_click);
        assert!(run[playlist_scroll..playlist_click]
            .contains("my nameMatches(my textOf(item plIdx of els), playlistName)"));
        assert!(run[playlist_scroll..playlist_click].contains("my pointInside("));
        let song_scroll = run
            .find("my bringIntoView(els, songIdx, songIdx, slf, scriptDir, procName)")
            .expect("the song's row is scrolled into view");
        assert!(playlist_click < song_scroll && song_scroll < click);
        assert!(run[song_scroll..click]
            .contains("my nameMatches(my textOf(item songIdx of els), itemName)"));
        assert!(run[song_scroll..click].contains("my pointInside("));
        assert!(run[song_scroll..click].contains("is not on screen"));
    }

    /// BUILD-22A (rig, ProPresenter 19.1): ProPresenter can keep a stray invisible window (no name, subrole AXUnknown) that System
    /// Events reports as the `front window`, so a check on the front window's name failed although the real main window was fine.
    /// No script may choose a window by being in front; the select script finds the standard window named "ProPresenter".
    #[test]
    fn no_screen_script_picks_the_main_window_by_being_the_front_window() {
        for (name, text) in [
            ("check_access", CHECK_ACCESS),
            ("import_song", IMPORT_SONG),
            ("select_library", SELECT_LIBRARY),
            ("playlist_add", LOCAL_PLAYLIST_ADD),
            ("select_item", SELECT_ITEM),
        ] {
            let code: String = text
                .lines()
                .map(|l| l.split("--").next().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n");
            for banned in ["front window", "window 1 of", "window 1\n", "window 1)"] {
                assert!(!code.contains(banned), "{name}: {banned}");
            }
        }
        let assert_main = SELECT_ITEM
            .find("on assertMainWindow")
            .expect("the main window check");
        let check = &SELECT_ITEM[assert_main..SELECT_ITEM.find("end assertMainWindow").unwrap()];
        assert!(check.contains(
            "exists (first window of process procName whose name is \"ProPresenter\" and subrole is \"AXStandardWindow\")"
        ));
        // The other guards stay: ProPresenter is the front app, and no window of it is a dialog or sheet.
        assert!(check.contains("my assertFront(procName)"));
        assert!(check.contains("my assertNoDialog(procName)"));
        // The words the Rust side recognises are the script's own.
        assert!(SELECT_ITEM.contains(NO_MAIN_WINDOW));
    }

    #[test]
    fn the_missing_main_window_gets_its_own_plain_line_and_nothing_else_does() {
        let answer = parse_select_answer(
            "ERR|open the main window|ProPresenter's main window was not found, so nothing was clicked.",
        )
        .unwrap_err();
        let words = main_window_words(&answer).expect("a line for the missing window");
        assert!(!words.contains('|') && words.len() < 120);
        for other in [
            "ERR|find the playlist|The playlist \"A\" is not exactly once on screen.",
            "ERR|select the playlist|Close the open dialog in ProPresenter before selecting a song.",
            "ERR|find ProPresenter|ProPresenter is not the front app, so nothing was clicked.",
        ] {
            assert_eq!(
                main_window_words(&parse_select_answer(other).unwrap_err()),
                None,
                "{other}"
            );
        }
        assert_eq!(main_window_words(&LinkError::NoAnswer), None);
    }

    #[test]
    fn the_select_script_gets_its_values_in_a_fixed_order_and_its_answers_are_read_by_their_first_word(
    ) {
        let ask = ScreenSelect {
            playlist: "Sunday".into(),
            item: "Song (1)".into(),
        };
        assert_eq!(
            select_item_args(&ask, "/Users/x/propresenter-link/"),
            ["Sunday", "Song (1)", "/Users/x/propresenter-link/"]
        );
        assert_eq!(parse_select_answer("SELECTED|120|340"), Ok(()));
        for bad in [
            "SELECTED",
            "SELECTED|1",
            "SELECTED|1|x",
            "SELECTED|1|2|3",
            "SELECTED|-1|2",
            "SELECTED|1|99999",
            "",
            "ADDED",
            "OK",
        ] {
            assert!(
                matches!(parse_select_answer(bad), Err(LinkError::Screen { .. })),
                "{bad:?}"
            );
        }
        let stopped = parse_select_answer("ERR|find the song's row|The song's row \"Song (1)\" is not in the playlist panel on screen.");
        assert_eq!(
            stopped,
            Err(LinkError::Screen {
                step: "find the song's row".into(),
                message: "The song's row \"Song (1)\" is not in the playlist panel on screen."
                    .into(),
            })
        );
        // macOS not trusting the click program is the same refusal as everywhere else.
        for refused in [
            "ERR|click the song's row|not trusted",
            "ERR|accessibility|macOS refused the screen script.",
        ] {
            assert_eq!(
                parse_select_answer(refused),
                Err(LinkError::CannotImport(NO_ACCESS.to_string())),
                "{refused}"
            );
        }
    }

    #[tokio::test]
    async fn a_screen_that_is_not_a_mac_or_not_the_companion_cannot_select_a_row() {
        let ask = ScreenSelect {
            playlist: "Sunday".into(),
            item: "Song (1)".into(),
        };
        // The App Store edition has no screen of its own: the default answers that nothing was clicked.
        assert!(matches!(
            CompanionScreen.select_item(&ask).await,
            Err(LinkError::CannotImport(_))
        ));
        if !cfg!(target_os = "macos") {
            let dir = tempfile::tempdir().unwrap();
            let screen = MacScreen::new(dir.path().to_path_buf());
            assert_eq!(
                screen.select_item(&ask).await,
                Err(LinkError::CannotImport(NOT_A_MAC.to_string()))
            );
        }
    }

    #[test]
    fn every_screen_step_is_written_to_the_log_with_its_answer_and_its_time() {
        let lines = crate::link::log_capture::capture(|| {
            log_screen_step(
                "playlist_add.applescript",
                "ADDED|The playlist \"Sunday\" was not found.",
                Duration::from_millis(1234),
            );
            log_screen_step(
                "drag.swift",
                "line one\nline\ttwo",
                Duration::from_millis(5),
            );
        });
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].level, "INFO");
        assert_eq!(lines[0].message, SCREEN_STEP_LOG);
        assert_eq!(lines[0].field("step"), Some("playlist_add.applescript"));
        assert_eq!(
            lines[0].field("answer"),
            Some("ADDED|The playlist \"Sunday\" was not found.")
        );
        assert_eq!(lines[0].field("elapsed_ms"), Some("1234"));
        // One line, no control characters.
        assert_eq!(lines[1].field("answer"), Some("line one?line?two"));
        assert_eq!(lines[1].field("elapsed_ms"), Some("5"));
        // A long answer is cut.
        let long = "x".repeat(500);
        assert_eq!(loggable(&long).len(), 303);
        assert!(loggable(&long).ends_with("..."));
    }

    #[test]
    fn the_drag_says_where_it_dropped_and_a_wrong_place_is_told() {
        let asked = Drag {
            from: (130, 841),
            to: (130, 781),
        };
        // Where it was asked: nothing to tell (only the playlist read back says where the song is).
        let there = parse_drag_output(
            "dragged 130.0 841.0 130.0 781.0 dropped 130 781\n",
            asked.to,
        );
        assert_eq!(there.dropped, Some((130, 781)));
        assert_eq!(there.not_where_asked(asked), None);
        assert_eq!(
            there.words(asked),
            "dragged 130,841 to 130,781; dropped at 130,781"
        );
        // A pixel or two off is still there.
        let near = parse_drag_output("dragged 1 2 3 4 dropped 132 779", asked.to);
        assert_eq!(near.not_where_asked(asked), None);
        // Elsewhere: said.
        let elsewhere =
            parse_drag_output("dragged 130.0 841.0 130.0 781.0 dropped 640 200", asked.to);
        assert_eq!(
            elsewhere.not_where_asked(asked).as_deref(),
            Some("The drag let go at 640,200, not at 130,781 where the song's row had to go.")
        );
        // An older program (or one that did not say) gives no place: the log says so, the job says nothing.
        let silent = parse_drag_output("dragged 130.0 841.0 130.0 781.0", asked.to);
        assert_eq!(silent.dropped, None);
        assert_eq!(silent.not_where_asked(asked), None);
        assert!(silent.words(asked).contains("did not say where it dropped"));
        // The program prints it.
        assert!(DRAG_SWIFT.contains("\"dropped\""));
        assert!(DRAG_SWIFT.contains("CGEvent(source: nil)?.location"));
    }

    #[test]
    fn answers_are_read_by_their_first_word() {
        assert!(parse_import_answer("OK|Song.pro").is_ok());
        assert_eq!(
            parse_import_answer("ERR|type the song number|The Search panel has no text field."),
            Err(LinkError::Screen {
                step: "type the song number".into(),
                message: "The Search panel has no text field.".into()
            })
        );
        assert_eq!(
            parse_import_answer("ERR|check|x"),
            Err(LinkError::CannotImport(NO_ACCESS.into()))
        );
        assert!(parse_import_answer("whatever").is_err());
        assert_eq!(parse_found("FOUND|120|340"), Some((120, 340)));
        for bad in ["FOUND|1", "FOUND|a|2", "ERR|x|y", "FOUND|1|2|3", ""] {
            assert_eq!(parse_found(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_bundled_scripts_say_what_they_touch() {
        // The import script presses only the controls it names, and says so in its header.
        assert!(IMPORT_SONG.contains("It touches only:"));
        for step in [
            "open the Search panel",
            "choose the MultiTracks source",
            "type the song number",
            "read the search result",
            "open the Import dialog",
            "fill in the Import dialog",
            "press Import",
            "close the Search panel",
        ] {
            assert!(IMPORT_SONG.contains(step), "{step}");
        }
        assert!(IMPORT_SONG.contains("not exactly one"));
        assert!(IMPORT_SONG.contains("button \"Cancel\" of dlg"));
        // Values come in as arguments only; no shell is built. The playlist script runs only the bundled mouse programs, with
        // numbers it read off the screen, and find_rows.swift, whose names are quoted (placesToLook).
        for text in [IMPORT_SONG, SELECT_LIBRARY, CHECK_ACCESS] {
            assert!(!text.contains("do shell script"));
        }
        assert_eq!(LOCAL_PLAYLIST_ADD.matches("do shell script").count(), 4);
        assert!(LOCAL_PLAYLIST_ADD.contains("quoted form of (scriptDir & \"rclick.swift\")"));
        assert!(LOCAL_PLAYLIST_ADD.contains("quoted form of (scriptDir & \"click.swift\")"));
        assert!(LOCAL_PLAYLIST_ADD.contains("quoted form of (scriptDir & \"scroll.swift\")"));
        assert_eq!(SELECT_ITEM.matches("do shell script").count(), 3);
    }

    /// The iMac run (macOS 15.7.9, ProPresenter 19.0.1, 2026-11-29): each thing that stopped the Search import there stays fixed.
    #[test]
    fn the_import_script_keeps_what_the_imac_run_needed() {
        // 1. `seconds` is an AppleScript constant: the wait's parameter has another name.
        assert!(IMPORT_SONG.contains("on waitForWindow(procName, wantedSubrole, waitSecs)"));
        assert!(!IMPORT_SONG.contains("seconds *"));
        // 2. the Search button toggles the panel: an open one is used, and any error closes it.
        assert!(IMPORT_SONG.contains("set alreadyOpen to"));
        assert!(IMPORT_SONG.contains("on closeEverything(procName)"));
        assert!(IMPORT_SONG.contains("my closeEverything(procName)"));
        // 3. no `value of attribute "AXTitle"`: direct accessors, and a field is named by the text to its left.
        assert!(!IMPORT_SONG.contains("attribute \"AXTitle\""));
        assert!(IMPORT_SONG.contains("on labelOf(e, els)"));
        // 4. MultiTracks is the last of three unnamed check boxes, confirmed on.
        assert!(IMPORT_SONG.contains("(count of cbIdx) is 3"));
        assert!(IMPORT_SONG.contains("item 3 of cbIdx"));
        // 5. Down then Return while the Search field still has the keyboard.
        assert!(IMPORT_SONG.contains("key code 125") && IMPORT_SONG.contains("key code 36"));
        // 6. the Library is SET to Songs.
        assert!(IMPORT_SONG.contains("whose name is \"Songs\""));
        // 7. the number is typed one digit at a time and the one row must show the song's title, else the last digit is typed again.
        assert!(IMPORT_SONG.contains("repeat with ch in (characters of songId)"));
        assert!(IMPORT_SONG.contains("expectTitle"));
        assert!(IMPORT_SONG.contains("Nothing was imported."));
        // Lines Per Slide: the slider is set to 1, 2 or 4 and read back before Import is pressed.
        assert!(
            IMPORT_SONG.contains("AXSlider") && IMPORT_SONG.contains("on setSlider(sl, wantN)")
        );
        assert!(IMPORT_SONG.contains("The lines per slide must be 1, 2 or 4."));
        // The arguments: number, name, playlist, title, lines.
        assert!(IMPORT_SONG.contains("(count of argv) > 5"));
    }

    #[test]
    fn the_playlist_script_only_compares_clicks_one_menu_entry_and_types_nothing() {
        for step in [
            "find the song's row",
            "open the row's menu",
            "choose Add to and the playlist",
            "find the song in the playlist",
        ] {
            assert!(LOCAL_PLAYLIST_ADD.contains(step), "{step}");
        }
        assert!(!LOCAL_PLAYLIST_ADD.contains("keystroke"));
        // The iMac run: no AXShowMenu (it opens nothing), no `menu 1`; a real right click, then Down, Right, Down x N, Return, and
        // Escape (to close a menu after an error). Every key is sent by `pressMenuKey` (BUILD-22D), only while ProPresenter is the front
        // app and a context menu is verified open.
        // AG-24: the by-title way presses an entry with AXPress (pressEntry) and reads the submenu (submenuOf); AXCancel closes a menu
        // (closeOpenMenu). They are the only places, each in its own handler, and none of them sends a key.
        let code = code_of(LOCAL_PLAYLIST_ADD);
        assert_eq!(code.matches("perform action").count(), 2);
        assert_eq!(code.matches("menu 1 of").count(), 1);
        for (head, name, action) in [
            (
                "pressEntry(theMenu, i)",
                "pressEntry",
                "perform action \"AXPress\"",
            ),
            (
                "closeOpenMenu(procName)",
                "closeOpenMenu",
                "perform action \"AXCancel\"",
            ),
        ] {
            assert!(handler(&code, head, name).contains(action), "{name}");
        }
        assert!(handler(&code, "submenuOf(theMenu, i)", "submenuOf").contains("menu 1 of"));
        assert_eq!(code_of(LOCAL_PLAYLIST_ADD).matches("key code").count(), 1);
        for key in [
            "my pressMenuKey(procName, 53)",
            "my pressMenuKey(procName, 125)",
            "my pressMenuKey(procName, 124)",
            "my pressMenuKey(procName, 36)",
        ] {
            assert!(LOCAL_PLAYLIST_ADD.contains(key), "{key}");
        }
        assert!(LOCAL_PLAYLIST_ADD.contains("repeat ((libraryCount - 1) + playlistIndex) times"));
        assert!(LOCAL_PLAYLIST_ADD.contains("(count of argv) is not 8"));
        assert!(LOCAL_PLAYLIST_ADD.contains("(count of argv) is not 10"));
        assert!(LOCAL_PLAYLIST_ADD.contains("on assertFront(procName)"));
        // The row text becomes `<name> - [ Playback ]` once ProPresenter has an id for the copy.
        assert!(LOCAL_PLAYLIST_ADD.contains("on nameMatches(shown, wanted)"));
        // The right click is the swift program's, from two numbers.
        assert!(RCLICK_SWIFT.contains("rightMouseDown") && RCLICK_SWIFT.contains("rightMouseUp"));
        assert!(
            LOCAL_PLAYLIST_ADD.contains("There are \" & (count of libraryRows) & \" rows named")
        );
        assert!(!LOCAL_PLAYLIST_ADD.contains("repeat with e in"));
        assert!(LOCAL_PLAYLIST_ADD.contains("set els to entire contents of"));
        // The drag is the swift program's, from two numbers.
        assert!(DRAG_SWIFT.contains("leftMouseDragged") && DRAG_SWIFT.contains("let steps = 25"));
    }

    /// The script's code lines: no comment lines and no trailing `--` comments.
    fn code_of(text: &str) -> String {
        text.lines()
            .map(|l| l.split("--").next().unwrap_or(""))
            .filter(|l| !l.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// BUILD-22D (rig, 2026-12-09): the right click landed below the library list (a list shows 15 of 24 rows), no menu opened, and the
    /// keys that followed started a slide and a video on the live outputs. The ONLY place that sends a key is `pressMenuKey`, which
    /// checks that a context menu is open (an AXMenu in the window) right before the key; there is no other `key code` in the script.
    #[test]
    fn the_playlist_script_sends_no_key_unless_a_context_menu_is_verified_open_right_before_it() {
        let code = code_of(LOCAL_PLAYLIST_ADD);
        let lines: Vec<&str> = code.lines().collect();
        let keys: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.contains("key code"))
            .map(|(n, _)| n)
            .collect();
        assert_eq!(keys.len(), 1, "{keys:?}");
        let key = keys[0];
        assert!(
            lines[key - 1].contains("if not (my menuIsOpen(procName)) then error"),
            "the line before the key: {}",
            lines[key - 1]
        );
        assert!(lines[key - 2].contains("my assertFront(procName)"));
        // The check is a look for an AXMenu element in the main window (BUILD-26A: it stops at the first one and remembers it), and any
        // trouble reading counts as no menu.
        let find = &LOCAL_PLAYLIST_ADD[LOCAL_PLAYLIST_ADD.find("on findMenu").unwrap()
            ..LOCAL_PLAYLIST_ADD.find("end findMenu").unwrap()];
        assert!(find.contains("entire contents of window \"ProPresenter\""));
        assert!(find.contains("(role of e) is \"AXMenu\""));
        assert!(
            find.contains("set my knownMenu to e") && find.trim_end().ends_with("return false")
        );
        assert!(find.contains("try") && find.contains("on findMenu(procName)"));
        // The remembered menu is asked at its own place; a menu that cannot be read, or says anything but AXMenu, is closed.
        let kept = &LOCAL_PLAYLIST_ADD[LOCAL_PLAYLIST_ADD.find("on rememberedMenuIsOpen").unwrap()
            ..LOCAL_PLAYLIST_ADD.find("end rememberedMenuIsOpen").unwrap()];
        assert!(kept.contains("(my knownMenu) is missing value then return false"));
        assert!(kept.contains("role of theMenu") && kept.contains("(theRole is \"AXMenu\")"));
        assert!(kept.contains("on error") && kept.contains("return false"));
        assert!(!kept.contains("entire contents"));
        // A remembered menu that is gone is looked for again, never taken as open.
        let any = &LOCAL_PLAYLIST_ADD[LOCAL_PLAYLIST_ADD.find("on menuIsOpen").unwrap()
            ..LOCAL_PLAYLIST_ADD.find("end menuIsOpen").unwrap()];
        assert!(
            any.find("my rememberedMenuIsOpen()").unwrap()
                < any.find("my findMenu(procName)").unwrap()
        );
        // A key is checked by that handler and by nothing cheaper.
        let key = &LOCAL_PLAYLIST_ADD[LOCAL_PLAYLIST_ADD.find("on pressMenuKey").unwrap()
            ..LOCAL_PLAYLIST_ADD.find("end pressMenuKey").unwrap()];
        assert!(
            key.find("my assertFront(procName)").unwrap()
                < key
                    .find("if not (my menuIsOpen(procName)) then error")
                    .unwrap()
        );
        assert!(
            key.find("if not (my menuIsOpen(procName)) then error")
                .unwrap()
                < key.find("key code theCode").unwrap()
        );
        // Every use of the key handler is in `run` after the check that the right click opened a menu, or in the Escape cleanup (which
        // counts the menus again before every Escape).
        let run_at = code.find("on run argv").unwrap();
        let run = &code[run_at..];
        let menu_check = run
            .find("if not (my menuIsOpen(procName)) then error \"The row's right-click menu did not open, so no key was pressed")
            .expect("run checks that the menu opened");
        let first_key = run.find("my pressMenuKey(").expect("run sends keys");
        assert!(menu_check < first_key);
        assert!(
            run[..menu_check].contains("do shell script")
                && run[..menu_check].contains("rclick.swift")
        );
        assert_eq!(run.matches("my pressMenuKey(").count(), 4);
        assert!(run.find("my pressMenuKey(procName, 36)").unwrap() > first_key);
        let close =
            &code[code.find("on closeMenus").unwrap()..code.find("end closeMenus").unwrap()];
        assert!(
            close
                .find("if not (my menuIsOpen(procName)) then return")
                .unwrap()
                < close.find("my pressMenuKey(procName, 53)").unwrap()
        );
        // The error handler closes a menu only when one may be open, and never blind.
        let handler = &run[run.rfind("\ton error msg").unwrap()..];
        assert!(handler.contains("if menuMayBeOpen then my closeOpenMenu(procName)"));
        assert!(!handler.contains("key code") && !handler.contains("pressMenuKey"));
        // No menu: the answer says what happened and that nothing was pressed or triggered.
        assert!(LOCAL_PLAYLIST_ADD.contains(
            "right-click menu did not open, so no key was pressed and nothing was triggered"
        ));
        assert!(LOCAL_PLAYLIST_ADD
            .contains("ProPresenter's right-click menu is not open, so no key was pressed."));
    }

    /// BUILD-26A (iMac, ProPresenter 19.0.1, 2026-12-12): one add ran past its 300 s. System Events answers about 64 ms per element of
    /// the window (598 elements: 38 s for one read of every role). The script read the whole window before EVERY key (`openMenuCount`:
    /// Down, Right, Down x N, Return) and four more times for rows (`rowsNamed`): 8 + N reads, 304 s and more, and the run was cut off
    /// with the right-click menu open. This pins the BUDGET, counted in the script's text, so a "check before every key" can never again
    /// mean "read the whole window before every key".
    #[test]
    fn a_run_of_the_playlist_script_reads_the_whole_window_at_most_twice_and_looks_for_the_menu_once(
    ) {
        // The numbers behind the bound (measured on the iMac, see the card): one full read, and what the old script needed.
        const FULL_READ_S: u64 = 38;
        const OLD_READS_AT_LEAST: u64 = 8;
        const { assert!(OLD_READS_AT_LEAST * FULL_READ_S > PLAYLIST_ADD_LIMIT_S) };
        // The new bound: 2 reads of every element's role (the rows, found in one pass each) and 1 look for the menu that stops at the
        // first AXMenu (place 170 of 598). Even if that look had to read everything, 3 reads are less than half of the self-stop.
        const MAX_FULL_READS_PER_RUN: u64 = 2;
        const MAX_MENU_LOOKS_PER_RUN: u64 = 1;
        const {
            assert!(
                (MAX_FULL_READS_PER_RUN + MAX_MENU_LOOKS_PER_RUN) * FULL_READ_S * 2
                    <= PLAYLIST_ADD_SELF_STOP_S
            )
        };

        let code = code_of(LOCAL_PLAYLIST_ADD);
        let run = &code[code.find("on run argv").unwrap()..];
        // The tree is read at 4 places in the text: the menu look, the first read, the move-only read (instead of the first one) and
        // the read after the playlist was selected. A run goes through the menu look and two of the three others, never more.
        assert_eq!(code.matches("entire contents of").count(), 4, "{code}");
        assert_eq!(run.matches("entire contents of").count(), 3);
        // Every row search is the one-pass `rowsNamedMany` (the old `rowsNamed` read the whole window again for each name); it has three
        // call sites in `run` (the first read, the move-only read, the read after the click), the move-only one only under `if moveOnly`.
        assert!(!code.contains("rowsNamed("));
        assert_eq!(run.matches("my rowsNamedMany(").count(), 3);
        let move_only_read = run
            .find("set plRows to item 1 of (my rowsNamedMany(els, {playlistName}))")
            .unwrap();
        assert!(
            run[..move_only_read].rfind("if moveOnly then").unwrap()
                > run
                    .find("set stepName to \"find the song in the playlist\"")
                    .unwrap()
        );
        // The names of one run are looked for together: the song and the playlist in the first read, the song and the item it goes
        // after in the last one.
        assert!(run.contains("my rowsNamedMany(els, {itemName, playlistName})"));
        assert!(
            run.contains("set wanted to {itemName}")
                && run.contains("set end of wanted to afterName")
        );
        assert!(run.contains("my rowsNamedMany(els, wanted)"));
        // The menu is looked for ONCE, after the right click; every key afterwards asks only the remembered menu (pressMenuKey ->
        // menuIsOpen -> rememberedMenuIsOpen), which reads the whole window only when that menu is gone.
        assert_eq!(run.matches("my menuIsOpen(").count(), 1);
        assert_eq!(
            code.matches("my findMenu(").count(),
            1,
            "findMenu is called by menuIsOpen only"
        );
        assert!(!run.contains("my findMenu("));
        // Nothing that reads the window is inside a loop of `run` (the keys' loop, the candidates' loop), and the key loop only presses.
        let key_loop = &run[run
            .find("repeat ((libraryCount - 1) + playlistIndex) times")
            .unwrap()..];
        let key_loop = &key_loop[..key_loop.find("end repeat").unwrap()];
        for scan in [
            "entire contents",
            "rowsNamedMany",
            "findMenu",
            "menuIsOpen(",
            "bringIntoView",
        ] {
            assert!(
                !key_loop.contains(scan),
                "the keys' loop reads the window: {scan}"
            );
        }
        assert!(key_loop.contains("my pressMenuKey(procName, 125)"));
        // The old name is gone: nothing counts the menus of the whole window any more.
        assert!(!code.contains("openMenuCount"));
        // The drag's candidates are asked for their frame again, one element each, not read again from the whole window.
        assert!(run.contains("set cf to my frameOf(item candIdx of els)"));
    }

    /// BUILD-26A: the guard before Return (and before every other key) is still there: the key is sent by one handler that checks that
    /// ProPresenter is in front and a menu is open at that moment; Return is that handler's call, after the time check; and a run that
    /// has no time left stops BEFORE Return with the menu closed again, never with a key sent blind.
    #[test]
    fn the_guard_before_return_is_still_there_and_the_script_stops_itself_before_the_limit() {
        let code = code_of(LOCAL_PLAYLIST_ADD);
        let run = &code[code.find("on run argv").unwrap()..];
        assert_eq!(run.matches("key code").count(), 0);
        let ret = run.find("my pressMenuKey(procName, 36)").unwrap();
        let before = &run[..ret];
        assert!(
            before.trim_end().ends_with("my checkTime()")
                || before
                    .trim_end()
                    .lines()
                    .rev()
                    .take(2)
                    .any(|l| l.trim() == "my checkTime()"),
            "the time is checked right before Return"
        );
        // Return is pressed once, after every other key, and only inside the add (never in the move-only run).
        assert_eq!(run.matches("my pressMenuKey(procName, 36)").count(), 1);
        assert!(run.find("my pressMenuKey(procName, 125)").unwrap() < ret);
        assert!(run.find("my pressMenuKey(procName, 124)").unwrap() < ret);
        assert!(run[..ret].rfind("if not moveOnly then").is_some());
        // The self-stop: the script's `slowAfter` is the Rust constant, and it is below the limit StagePilot waits.
        assert!(
            LOCAL_PLAYLIST_ADD
                .contains(&format!("property slowAfter : {PLAYLIST_ADD_SELF_STOP_S}")),
            "slowAfter must equal PLAYLIST_ADD_SELF_STOP_S"
        );
        const { assert!(PLAYLIST_ADD_SELF_STOP_S < PLAYLIST_ADD_LIMIT_S) };
        const { assert!(PLAYLIST_ADD_LIMIT_S - PLAYLIST_ADD_SELF_STOP_S >= 30) }; // time to close a menu
        let check = handler(&code, "checkTime()", "checkTime");
        assert!(check.contains("((current date) - (my startedAt)) > (my slowAfter)"));
        assert!(check.contains("error \"SLOW|\" & (my reached)"));
        // It is called before the right click, in the keys' loop, before Return, in every scroll turn and every 20 elements of a read.
        assert!(run.find("my checkTime()").unwrap() < run.find("rclick.swift").unwrap());
        let key_loop = &run[run
            .find("repeat ((libraryCount - 1) + playlistIndex) times")
            .unwrap()..];
        assert!(key_loop[..key_loop.find("end repeat").unwrap()].contains("my checkTime()"));
        assert!(handler(&code, "bringIntoView(", "bringIntoView").contains("my checkTime()"));
        let many = handler(&code, "rowsNamedMany(", "rowsNamedMany");
        assert!(many.contains("if idx mod 20 is 0 then my checkTime()"));
        // ... and never inside a `try` that would swallow it (the check comes before the element's own `try`).
        assert!(many.find("my checkTime()").unwrap() < many.find("\t\t\ttry").unwrap());
        // The answer says it is slow and where, after the menu was closed; a song already seen in the playlist is still ADDED.
        let on_error = &run[run.rfind("\ton error msg").unwrap()..];
        assert!(
            on_error
                .find("if menuMayBeOpen then my closeOpenMenu(procName)")
                .unwrap()
                < on_error
                    .find("return \"ERR|slow|\" & (text 6 thru -1 of msg)")
                    .unwrap()
        );
        assert!(run.contains(
            "if msg starts with \"SLOW|\" and (moveOnly or verified) then return \"ADDED|"
        ));
        // The script's own words about where it was never carry a name from the screen.
        for line in code.lines().filter(|l| l.contains("set my reached to")) {
            assert!(
                !line.contains("itemName")
                    && !line.contains("playlistName")
                    && !line.contains("afterName"),
                "{line}"
            );
        }
    }

    /// BUILD-26A: the slow answer is told in one set of words everywhere: the limit, when the script stopped itself, and where it was;
    /// a cut-off run says it was cut off. None of it is taken for a locked screen or a missing permission.
    #[test]
    fn a_slow_add_says_how_long_it_may_take_and_where_it_was() {
        let said =
            parse_playlist_add_answer("ERR|slow|the Add to list (menu level 2), Down key 3 of 5")
                .unwrap_err();
        let words = said.words();
        assert!(words.starts_with(SLOW_WORDS), "{words}");
        assert!(
            words.contains("300 seconds") && words.contains("240 seconds"),
            "{words}"
        );
        assert!(
            words.contains("Down key 3 of 5") && words.contains("menu level 2"),
            "{words}"
        );
        assert!(
            !words.contains("did not answer") && !words.contains("The import stopped"),
            "{words}"
        );
        assert!(is_slow(&said));
        assert_eq!(said.code(), "screen");
        let cut = LinkError::Timeout(cut_off_words());
        assert!(
            is_slow(&cut) && cut.words().contains("300 seconds"),
            "{}",
            cut.words()
        );
        assert!(cut.words().contains("Esc"), "{}", cut.words());
        // Not slow: any other refusal, and the old words of the other steps.
        assert!(!is_slow(&LinkError::Timeout(
            "ProPresenter did not answer on screen in time.".into()
        )));
        assert!(!is_slow(&LinkError::Screen {
            step: "x".into(),
            message: "y".into()
        }));
        // An answer with no place still reads, and control characters never reach the job's text.
        assert!(slow_words("").contains("while working"));
        assert!(!slow_words("a\u{7}b\nc").contains(['\u{7}', '\n']));
    }

    /// BUILD-22D: the row is scrolled fully into its list with the mouse wheel (bounded), read again, and the click point checked to be
    /// inside the list BEFORE the right click; a list that cannot show it stops the script with nothing pressed.
    #[test]
    fn the_playlist_script_scrolls_the_row_into_its_list_before_it_right_clicks_it() {
        let code = code_of(LOCAL_PLAYLIST_ADD);
        let run = &code[code.find("on run argv").unwrap()..];
        let list = run.find("my listFrameOf(els, rowIdx)").unwrap();
        let scroll = run
            .find("my bringIntoView(els, rowIdx, rowIdx, lf, scriptDir, procName)")
            .unwrap();
        let same_row = run
            .find("my nameMatches(my textOf(item rowIdx of els), itemName)")
            .unwrap();
        let read_again = run.find("my frameOf(item rowIdx of els)").unwrap();
        let inside = run.find("my pointInside(rx, ry, lf)").unwrap();
        let right_click = run.find("rclick.swift").unwrap();
        assert!(list < scroll && scroll < same_row && same_row < read_again);
        assert!(read_again < inside && inside < right_click);
        assert!(run[scroll..right_click].contains("was not on screen"));
        assert!(run[inside..right_click].contains("so it was not clicked and nothing was pressed"));
        // The scroll is the wheel (a real event), bounded, and re-reads the row's place after every turn.
        let body =
            &code[code.find("on bringIntoView").unwrap()..code.find("end bringIntoView").unwrap()];
        assert!(body.contains("repeat with attempt from 0 to 20"));
        assert!(body.contains("scroll.swift"));
        assert!(body.contains("my frameOf(item idxTop of els)"));
        assert!(body.contains("if attempt is 20 then return false"));
        assert!(body.trim_end().ends_with("return false"));
        // The list is the scroll area that holds the row (found by walking up from it), never guessed from a position.
        let list_of =
            &code[code.find("on listFrameOf").unwrap()..code.find("end listFrameOf").unwrap()];
        assert!(list_of.contains("value of attribute \"AXParent\""));
        assert!(list_of.contains("\"AXScrollArea\""));
        // The playlist's row in the sidebar and the new row in a long playlist are scrolled in the same way, and the move says why not.
        assert!(run.contains("my bringIntoView(els, plIdx, plIdx, plf, scriptDir, procName)"));
        assert!(run.contains("my bringIntoView(els, songIdx, songIdx, slf, scriptDir, procName)"));
        assert!(run.contains("my bringIntoView(els, afterIdx, songIdx, slf, scriptDir, procName)"));
        let sidebar_scroll = run.find("my bringIntoView(els, plIdx, plIdx").unwrap();
        let sidebar_click = run
            .find("quoted form of (scriptDir & \"click.swift\")")
            .unwrap();
        assert!(sidebar_scroll < sidebar_click);
        // The scroll program only scrolls: a real wheel event, 1 to 30 lines, no click and no key.
        assert!(SCROLL_SWIFT.contains("scrollWheelEvent2Source"));
        assert!(SCROLL_SWIFT.contains("lines >= -30, lines <= 30"));
        let swift = code_of_swift(SCROLL_SWIFT);
        for banned in [
            "leftMouseDown",
            "rightMouseDown",
            "keyboardEventSource",
            "keyDown",
        ] {
            assert!(!swift.contains(banned), "{banned}");
        }
    }

    fn code_of_swift(text: &str) -> String {
        text.lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// BUILD-22D: `ADDED` means the song's row was found in the playlist panel. When it was not, or the playlist could not be looked at,
    /// the answer is an ERR that says the song was not added and nothing was triggered, never an `ADDED|...` that is not true.
    #[test]
    fn the_playlist_script_answers_added_only_when_the_songs_row_is_in_the_playlist_panel() {
        let code = code_of(LOCAL_PLAYLIST_ADD);
        let run = &code[code.find("on run argv").unwrap()..];
        let verified = run
            .find("set verified to true")
            .expect("the check is there");
        let not_found = run
            .find("The song's row is not in the playlist on screen, so the song was not added; nothing was triggered.")
            .expect("the not-added answer");
        assert!(not_found < verified);
        // Every ADDED answer comes after the row was seen in the playlist panel, except the one of a move-only run (the song is already
        // in the playlist then and the answer says nothing was moved).
        for (at, _) in run.match_indices("return \"ADDED") {
            let line_start = run[..at].rfind('\n').map_or(0, |n| n + 1);
            assert!(
                at > verified || run[line_start..at].contains("if moveOnly then"),
                "an ADDED answer before the row was found: {}",
                &run[line_start..at + 60]
            );
        }
        // A failed step before that is an error (the handler re-raises unless the song was verified or only a move was asked).
        assert!(run.contains("if moveOnly or verified then return \"ADDED|"));
        assert!(run.contains("error msg\n\t\tend try"));
    }

    /// BUILD-22D: "Holy Forever" is a prefix of "Holy Forever (1)". A row counts only when its text is the name itself or the name followed
    /// by ProPresenter's ` - [ library ]` suffix; never when the name merely starts or contains it. More than one such row is refused.
    #[test]
    fn a_song_name_that_is_the_start_of_another_is_never_taken_for_it() {
        for (name, text) in [
            ("playlist_add", LOCAL_PLAYLIST_ADD),
            ("select_item", SELECT_ITEM),
        ] {
            let code = code_of(text);
            let body =
                &code[code.find("on nameMatches").unwrap()..code.find("end nameMatches").unwrap()];
            assert!(body.contains("my sameText(shown, wanted)"), "{name}");
            assert!(
                body.contains("shown starts with (wanted & \" - [ \")"),
                "{name}"
            );
            assert!(!body.contains("contains"), "{name}");
            assert!(!body.contains("shown starts with wanted"), "{name}");
            assert!(!body.contains("ignoring case"), "{name}");
            let same = &code[code.find("on sameText").unwrap()..code.find("end sameText").unwrap()];
            assert!(same.contains("considering case"), "{name}");
        }
        assert!(LOCAL_PLAYLIST_ADD.contains("is not exactly once in the sidebar"));
        assert!(LOCAL_PLAYLIST_ADD.contains("(count of libraryRows) is not 1"));
    }

    #[test]
    fn the_answers_of_the_playlist_script_are_read_by_their_first_word() {
        assert_eq!(
            parse_playlist_add_answer("ADDED"),
            Ok(AddAnswer::Added(None))
        );
        // The reason the song was not moved is kept, not dropped.
        assert_eq!(
            parse_playlist_add_answer("ADDED|It was not moved."),
            Ok(AddAnswer::Added(Some("It was not moved.".into())))
        );
        assert_eq!(
            parse_playlist_add_answer("ADDED|"),
            Ok(AddAnswer::Added(None))
        );
        assert_eq!(
            parse_playlist_add_answer("DRAG|130|841|130|781"),
            Ok(AddAnswer::Drag(Drag {
                from: (130, 841),
                to: (130, 781)
            }))
        );
        assert_eq!(
            Drag {
                from: (1, 2),
                to: (3, 4)
            }
            .args(),
            ["1", "2", "3", "4"].map(String::from)
        );
        for bad in [
            "DRAG|1|2|3",
            "DRAG|a|2|3|4",
            "DRAG|-1|2|3|4",
            "DRAG|1|2|3|99999",
            "OK|x.pro",
            "whatever",
            "",
        ] {
            assert!(parse_playlist_add_answer(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse_playlist_add_answer("ERR|choose the playlist|The Add to list has 3 entries."),
            Err(LinkError::Screen {
                step: "choose the playlist".into(),
                message: "The Add to list has 3 entries.".into()
            })
        );
    }

    /// BUILD-16 (the iMac, macOS 15.7.9): the first update to a Developer ID build leaves StagePilot listed in Accessibility with its
    /// switch on, but macOS ("Failed to match existing code requirement") does not honour it. The check must ask for something only
    /// Accessibility allows, and say what to press.
    #[test]
    fn a_grant_macos_no_longer_honours_is_told_in_words_with_the_buttons_to_press() {
        assert_eq!(access_problem("OK|212"), None);
        assert_eq!(access_problem("OK"), None);
        for line in [
            "ERR|accessibility|osascript is not allowed assistive access. (-25211)",
            "ERR|check|something else",
            "whatever",
            "",
        ] {
            assert_eq!(access_problem(line).as_deref(), Some(NO_ACCESS), "{line:?}");
        }
        assert_eq!(
            access_problem(
                "ERR|automation|Not authorized to send Apple events to System Events. (-1743)"
            )
            .as_deref(),
            Some(NO_AUTOMATION)
        );
        for words in [NO_ACCESS, NO_AUTOMATION, ACCESS_ASKING] {
            assert!(!words.contains('\n'));
        }
        // BUILD-18: StagePilot asks macOS itself, so the words point at the button and the prompt, not at System Settings by hand.
        assert!(NO_ACCESS.starts_with("macOS does not trust StagePilot for Accessibility"));
        assert!(NO_ACCESS.contains("Press Ask macOS to allow it"));
        assert!(NO_ACCESS
            .contains("answer the macOS prompt, then switch StagePilot on in the pane that opens"));
        assert!(!NO_ACCESS.contains("minus button"));
        assert_eq!(
            ACCESSIBILITY_SETTINGS_URL,
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        );
        // The same words come out of every screen answer that says "not allowed".
        for step in ["check", "accessibility"] {
            assert_eq!(
                parse_import_answer(&format!("ERR|{step}|x")),
                Err(LinkError::CannotImport(NO_ACCESS.into()))
            );
        }
        assert_eq!(
            parse_import_answer("ERR|automation|x"),
            Err(LinkError::CannotImport(NO_AUTOMATION.into()))
        );
        // The check script asks for something that needs Accessibility, and names which of the two failed.
        assert!(CHECK_ACCESS.contains("menu bar item 1 of menu bar 1"));
        assert!(
            CHECK_ACCESS.contains("ERR|accessibility|") && CHECK_ACCESS.contains("ERR|automation|")
        );
        assert!(CHECK_ACCESS.contains("-25211") && CHECK_ACCESS.contains("-1743"));
        // The click and the drag programs refuse to run when macOS does not trust the app, and say so with their own exit code.
        for program in [CLICK_SWIFT, DRAG_SWIFT, SCROLL_SWIFT, FIND_ROWS_SWIFT] {
            assert!(program.contains("AXIsProcessTrusted()"));
            assert!(program.contains(&format!("exit({NOT_TRUSTED_EXIT})")));
        }
        assert_eq!(click_detail(Some(NOT_TRUSTED_EXIT)), NO_ACCESS);
        assert_eq!(click_detail(Some(1)), "The click could not be made.");
        assert_eq!(click_detail(None), "The click could not be made.");
    }

    #[test]
    fn the_real_reason_the_row_was_not_found_is_kept() {
        assert_eq!(not_found_detail("ERR|accessibility|x"), NO_ACCESS);
        assert_eq!(not_found_detail("ERR|check|x"), NO_ACCESS);
        assert_eq!(not_found_detail("ERR|automation|x"), NO_AUTOMATION);
        let said = not_found_detail(
            "ERR|open the main window|ProPresenter's main window is closed and the Window menu could not open it.",
        );
        assert!(
            said.contains("open the main window") && said.contains("Window menu"),
            "{said}"
        );
        assert_eq!(
            not_found_detail("ERR|find the library row|The library Playback is not in ProPresenter's list."),
            "The library row was not found on screen (step \"find the library row\": The library Playback is not in ProPresenter's list.)."
        );
        assert_eq!(
            not_found_detail("what"),
            "The library row was not found on screen."
        );
    }

    /// BUILD-16: ProPresenter's main window can be closed with only an AXDialog left (after a relaunch); the screen steps reopen it
    /// with Window > ProPresenter before they look for a row.
    #[test]
    fn the_screen_steps_reopen_a_closed_main_window_first() {
        for (name, text) in [
            ("select_library", SELECT_LIBRARY),
            ("import_song", IMPORT_SONG),
            ("playlist_add", LOCAL_PLAYLIST_ADD),
            ("playlist_row", PLAYLIST_ROW),
        ] {
            assert!(text.contains("on ensureMainWindow(procName)"), "{name}");
            assert!(
                text.contains("click menu item \"ProPresenter\" of menu \"Window\" of menu bar 1"),
                "{name}"
            );
            assert!(
                text.contains("set stepName to \"open the main window\""),
                "{name}"
            );
            assert!(text.contains("my ensureMainWindow("), "{name}");
            // The call comes before the first time the script reads the window's elements.
            let run_at = text.find("on run argv").unwrap();
            let call = text.find("my ensureMainWindow(").unwrap();
            assert!(call > run_at, "{name}");
            let first_read = run_at + text[run_at..].find("entire contents of").unwrap();
            assert!(call < first_read, "{name}");
        }
    }

    /// The text of one handler of a script, from `on <head>` to `end <name>`.
    fn handler<'a>(text: &'a str, head: &str, name: &str) -> &'a str {
        let start = text
            .find(&format!("on {head}"))
            .unwrap_or_else(|| panic!("no handler {head}"));
        let end = text[start..]
            .find(&format!("end {name}"))
            .unwrap_or_else(|| panic!("handler {name} does not end"));
        &text[start..start + end]
    }

    /// BUILD-22C (rig, 2026-12-08): ProPresenter's Search panel only appears while ProPresenter is the ACTIVE app, and the old
    /// `ensureMainWindow` returned at once when the window existed, so a click with Finder in front "succeeded" and no panel came.
    /// Every script that clicks or types makes ProPresenter the front process and waits for it (also when the window exists) before
    /// its first click, keystroke or click program, and says so in one clear error when it cannot.
    #[test]
    fn every_screen_script_makes_propresenter_the_front_app_before_its_first_click() {
        for (name, text) in [
            ("import_song", IMPORT_SONG),
            ("select_library", SELECT_LIBRARY),
            ("playlist_add", LOCAL_PLAYLIST_ADD),
            ("playlist_row", PLAYLIST_ROW),
            ("select_item", SELECT_ITEM),
        ] {
            let bring = handler(text, "bringToFront(procName)", "bringToFront");
            assert!(
                bring.contains("set frontmost of process procName to true"),
                "{name}"
            );
            assert!(
                bring.contains("frontmost of process procName)"),
                "{name}: it must read the front state"
            );
            assert!(
                bring.contains("delay 0.25") && bring.contains("repeat"),
                "{name}: it must wait for it"
            );
            assert!(
                bring.contains("error \"ProPresenter could not be brought to the front.\""),
                "{name}"
            );
            // Also when the main window already exists: the first thing the handler does, before it looks for the window.
            let ensure = handler(text, "ensureMainWindow(procName)", "ensureMainWindow");
            let front = ensure
                .find("my bringToFront(procName)")
                .unwrap_or_else(|| panic!("{name}"));
            assert!(front < ensure.find("exists window").unwrap(), "{name}");
            assert!(front < ensure.find("click").unwrap(), "{name}");
            // In `run`, nothing is clicked, typed or run before that.
            let run = &text[text.find("on run argv").unwrap()..text.find("end run").unwrap()];
            let mut fronted = false;
            for line in run.lines() {
                let line = line.trim();
                if line.starts_with("my ensureMainWindow(") || line.starts_with("my bringToFront(")
                {
                    fronted = true;
                }
                let acts = [
                    "click ",
                    "keystroke",
                    "key code",
                    "my clickAt(",
                    "do shell script",
                    "my openSearchPanel(",
                    "my closeMenus(",
                ]
                .iter()
                .any(|word| line.starts_with(word));
                assert!(
                    !acts || fronted,
                    "{name}: `{line}` comes before ProPresenter is made the front app"
                );
            }
            assert!(fronted, "{name}");
        }
    }

    /// BUILD-22C: the Search button TOGGLES the panel, so the step presses it once, and when no panel appeared it reads the front
    /// state and counts the floating windows before it presses once more; a failed attempt leaves no panel open.
    #[test]
    fn the_search_step_does_not_press_the_toggle_blindly_and_says_when_propresenter_was_not_in_front(
    ) {
        let script = IMPORT_SONG;
        let press = handler(script, "pressSearch(procName)", "pressSearch");
        assert!(
            press.find("my bringToFront(procName)").unwrap()
                < press.find("click button \"Search\"").unwrap(),
            "ProPresenter is made the front app right before the button is pressed"
        );
        let open = handler(script, "openSearchPanel(procName)", "openSearchPanel");
        assert_eq!(
            open.matches("my pressSearch(procName)").count(),
            2,
            "one press, and at most one more"
        );
        let second = open.rfind("my pressSearch(procName)").unwrap();
        let front = open
            .find("my isFrontApp(procName)")
            .expect("the front state is read again");
        let count = open
            .find("my countWindows(procName, \"AXFloatingWindow\")")
            .expect("the floating windows are counted");
        assert!(
            front < second && count < second,
            "the second press comes after both checks"
        );
        assert!(
            open.contains("is 0 then"),
            "the second press is only made when there is no floating window"
        );
        assert!(open.contains(
            "error \"The Search panel did not open because ProPresenter was not in front.\""
        ));
        assert!(
            open.contains("error \"The Search panel did not open.\""),
            "the generic words stay for the other case"
        );
        // `run` goes through it and never presses the Search button itself.
        let run = &script[script.find("on run argv").unwrap()..script.find("end run").unwrap()];
        assert!(run.contains("my openSearchPanel(procName)"));
        assert!(!run.contains("button \"Search\""));
        // A panel left open is closed only when one exists, with ProPresenter in front again (best effort).
        let close = handler(script, "closeEverything(procName)", "closeEverything");
        let exists = close
            .find("if fw is missing value then return true")
            .unwrap();
        assert!(exists < close.find("click button \"Search\"").unwrap());
        assert!(close.find("my bringToFront(procName)").unwrap() > exists);
    }

    /// BUILD-22C: the import step must bring ProPresenter forward itself, like the add (#449) and the select step do. The import was
    /// the one job that did not, so the Search panel stayed away when another app was in front. The jobs run osascript, so this reads
    /// the source: in each job's function the call comes before the script is run.
    #[test]
    fn every_screen_job_brings_propresenter_forward_before_its_script_runs() {
        let source = include_str!("screen.rs");
        let production = &source[..source.find("\nmod tests {").unwrap()];
        for script in [
            "import_song",
            "select_item",
            "playlist_add",
            "select_library",
        ] {
            let call = format!("\"{script}.applescript\",");
            let at = production
                .find(&call)
                .unwrap_or_else(|| panic!("{script} is never run"));
            let function = production[..at].rfind("    async fn ").unwrap();
            assert!(
                production[function..at].contains("self.activate_propresenter().await"),
                "{script}: ProPresenter is not brought forward before its script runs"
            );
        }
    }

    #[test]
    fn the_scripts_get_their_values_as_arguments_in_a_fixed_order() {
        let import = import_args(&ImportRequest {
            multitracks_id: "28708".into(),
            name: "I Thank God (MultiTracks)".into(),
            playlist: None,
            title: Some("I Thank God".into()),
            lines_per_slide: Some(4),
        });
        assert_eq!(
            import,
            ["28708", "I Thank God (MultiTracks)", "", "I Thank God", "4"]
        );
        let bare = import_args(&ImportRequest {
            multitracks_id: "1".into(),
            name: "A".into(),
            playlist: Some("Sunday".into()),
            title: None,
            lines_per_slide: None,
        });
        assert_eq!(bare, ["1", "A", "Sunday", "", ""]);
        let add = ScreenAdd {
            library: "Playback".into(),
            item: "Song (1)".into(),
            playlist: "Sunday".into(),
            playlist_index: 2,
            playlists: 5,
            libraries: 3,
            after: None,
        };
        let folder = "/Users/x/Library/Application Support/StagePilot/propresenter-link/";
        let moving = playlist_add_args(&add, folder, true);
        assert_eq!(moving.len(), 9);
        assert_eq!(moving[8], "move");
        let add = playlist_add_args(&add, folder, false);
        assert_eq!(
            add,
            [
                "Playback",
                "Song (1)",
                "Sunday",
                "2",
                "5",
                "",
                "/Users/x/Library/Application Support/StagePilot/propresenter-link/",
                "3"
            ]
        );
    }

    /// AG-42: Continue in the authorize panel can spend a MultiTracks credit. The program has one press, on the element it read as the one
    /// Retry, after it looked for a Continue in the whole window, and no other way to act.
    #[test]
    fn the_authorize_program_can_only_press_the_one_retry_and_nothing_when_there_is_a_continue() {
        let code = code_of_swift(AUTHORIZE_PANEL_SWIFT);
        assert_eq!(code.matches("AXUIElementPerformAction(").count(), 1);
        assert!(code.contains("AXUIElementPerformAction(button, kAXPressAction as CFString)"));
        for other in [
            "CGEvent",
            "AXUIElementSetAttributeValue",
            "AXUIElementPostKeyboardEvent",
            "Process(",
            "activate(",
        ] {
            assert!(!code.contains(other), "{other}");
        }
        let licence = code.find("return .licence").unwrap();
        assert!(licence < code.find(".retry(button) : .unclear").unwrap());
        let last_look = code.find("guard isRetry(button)").unwrap();
        assert!(last_look < code.find("AXUIElementPerformAction(").unwrap());
        // The names are StagePilot's, in one place.
        assert_eq!(AUTHORIZE_NAMES[2..], ["Retry", "Continue"]);
        for name in [
            AUTHORIZE_NAMES[1],
            "\"Retry\"",
            "\"Continue\"",
            "MultiTracks.com",
        ] {
            assert!(!code.contains(name), "{name}");
        }
    }

    #[test]
    fn the_authorize_answers_are_read_whole_and_an_unknown_one_is_never_no_panel() {
        use AuthorizePanel::{Licence, None as Nothing, Retry, Unclear};
        for (line, want) in [
            ("NONE", (Nothing, false)),
            ("RETRY", (Retry, false)),
            ("PRESSED", (Retry, true)),
            ("LICENCE", (Licence, false)),
            ("UNCLEAR", (Unclear, false)),
        ] {
            assert_eq!(parse_authorize_answer(line), Ok(want));
        }
        for line in [
            "",
            "not trusted",
            "ERR|the main window is not open once",
            "NONE|x",
        ] {
            assert!(parse_authorize_answer(line).is_err(), "{line}");
        }
    }

    /// Where macOS has them, the real compilers read the bundled scripts: `osacompile` for the AppleScripts, `swiftc -parse` for the
    /// Swift programs. A computer without them (any other CI job) skips this.
    #[test]
    #[cfg(target_os = "macos")]
    fn the_bundled_scripts_compile_with_the_macos_tools() {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in [
            ("check_access.applescript", CHECK_ACCESS),
            ("import_song.applescript", IMPORT_SONG),
            ("select_library.applescript", SELECT_LIBRARY),
            ("playlist_add.applescript", LOCAL_PLAYLIST_ADD),
            ("playlist_row.applescript", PLAYLIST_ROW),
            ("select_item.applescript", SELECT_ITEM),
        ] {
            let source = dir.path().join(name);
            std::fs::write(&source, text).unwrap();
            let out = std::process::Command::new("/usr/bin/osacompile")
                .arg("-o")
                .arg(dir.path().join(format!("{name}.scpt")))
                .arg(&source)
                .output()
                .expect("osacompile starts");
            assert!(
                out.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        for (name, text) in [
            ("click.swift", CLICK_SWIFT),
            ("drag.swift", DRAG_SWIFT),
            ("pointer.swift", POINTER_SWIFT),
            ("rclick.swift", RCLICK_SWIFT),
            ("scroll.swift", SCROLL_SWIFT),
            ("find_rows.swift", FIND_ROWS_SWIFT),
            ("authorize_panel.swift", AUTHORIZE_PANEL_SWIFT),
        ] {
            // The one that presses a button is type checked too: nothing else runs it before the real computer.
            let check = if name == "authorize_panel.swift" {
                "-typecheck"
            } else {
                "-parse"
            };
            let source = dir.path().join(name);
            std::fs::write(&source, text).unwrap();
            let Ok(out) = std::process::Command::new("/usr/bin/xcrun")
                .args(["swiftc", check])
                .arg(&source)
                .output()
            else {
                continue;
            };
            // No Swift compiler on this computer: nothing to check.
            if String::from_utf8_lossy(&out.stderr).contains("unable to find utility") {
                continue;
            }
            assert!(
                out.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// The rig run (ProPresenter 19.1 on the iMac): the library names are text fields, and looping over `entire contents`
    /// itself fails with "Can't make item N ... into type specifier". The scripts read the list once and take it item by item.
    #[test]
    fn the_scripts_read_the_screen_as_a_list_and_accept_text_fields() {
        assert!(SELECT_LIBRARY.contains("AXStaticText") && SELECT_LIBRARY.contains("AXTextField"));
        for (name, text) in [
            ("select_library", SELECT_LIBRARY),
            ("import_song", IMPORT_SONG),
            ("playlist_add", LOCAL_PLAYLIST_ADD),
            ("playlist_row", PLAYLIST_ROW),
        ] {
            assert!(
                !text.contains("repeat with e in"),
                "{name}: loops over references"
            );
            assert!(text.contains("set els to entire contents of"), "{name}");
            assert!(text.contains("set e to item idx of els"), "{name}");
        }
    }

    /// BUILD-23B: System Events does not answer one property for a whole list of element references (measured on the rig:
    /// `role of els` and `value of subList` fail every time with "Can't get class role of {...}"), so a list-wide question is dead code
    /// that only looks like a speed-up. The scripts ask per element, as in 2.46.3; this pins that nothing asks for a whole list again.
    #[test]
    fn the_scripts_never_ask_system_events_for_a_property_of_a_whole_list() {
        // The names the scripts give to lists of element references.
        let lists = [
            "els", "refs", "menuEls", "subList", "bulk", "cands", "elements", "items", "kids",
        ];
        for (name, text) in [
            ("playlist_add", LOCAL_PLAYLIST_ADD),
            ("playlist_row", PLAYLIST_ROW),
            ("select_item", SELECT_ITEM),
        ] {
            for helper in ["on rolesOf", "on textsOf", "set bulk"] {
                assert!(
                    !text.contains(helper),
                    "{name}: `{helper}` is the list-wide attempt that never works"
                );
            }
            for (n, line) in text.lines().enumerate() {
                let code = line.split("--").next().unwrap_or("");
                for property in ["role", "value", "position", "size", "name"] {
                    for list in lists {
                        let question = format!("{property} of {list}");
                        let found = code.match_indices(&question).any(|(at, _)| {
                            // `value of els` is a list question, `value of elsewhere` is not.
                            let rest = &code[at + question.len()..];
                            !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                                && !code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
                        });
                        assert!(
                            !found,
                            "{name} line {}: `{question}` asks for a property of a whole list",
                            n + 1
                        );
                    }
                }
            }
            // The per-element questions the row search and the menu count rely on are still there.
            assert!(
                text.contains("role of e"),
                "{name}: asks the role per element"
            );
        }
        let count = &LOCAL_PLAYLIST_ADD[LOCAL_PLAYLIST_ADD.find("on findMenu").unwrap()
            ..LOCAL_PLAYLIST_ADD.find("end findMenu").unwrap()];
        assert!(count.contains("(role of e) is \"AXMenu\""));
    }

    /// Rig, 2026-12-25: with the library of 272 songs open one look at the window took more than 150 s, so putting a song back gave up
    /// after 240 s. find_rows.swift reads the window in about 3 s and says where to look; what it says is never trusted: the count must
    /// be the script's own, each element is read and compared again, and without an answer every element is looked at as before.
    #[test]
    fn the_scripts_are_told_where_to_look_and_still_check_every_row_themselves() {
        for (name, text) in [
            ("playlist_add", LOCAL_PLAYLIST_ADD),
            ("playlist_row", PLAYLIST_ROW),
            ("select_item", SELECT_ITEM),
        ] {
            let code = code_of(text);
            let look = handler(&code, "placesToLook(", "placesToLook");
            assert!(look.contains("quoted form of ((my programFolder) & \"find_rows.swift\")"));
            assert!(
                look.contains("quoted form of ((contents of nm) as text)"),
                "{name}"
            );
            assert!(look.contains("((item 1 of parts) as integer) is (count of els)"));
            assert!(look.trim_end().ends_with("return places"), "{name}");
            assert!(look.contains("repeat with n from 1 to (count of els)"));
            assert_eq!(
                code.matches("repeat with idx from 1 to").count(),
                0,
                "{name}"
            );
            assert!(code.contains("set my programFolder to scriptDir"), "{name}");
        }
        for text in [LOCAL_PLAYLIST_ADD, PLAYLIST_ROW] {
            let code = code_of(text);
            let rows = handler(&code, "rowsNamedMany(", "rowsNamedMany");
            assert!(rows.contains("my placesToLook(els, \"rows\", wanted)"));
            assert!(rows.contains("if my nameMatches(shown, item k of wanted) then"));
            let menu = handler(&code, "findMenu(", "findMenu");
            assert!(menu.contains("my placesToLook(menuEls, \"menu\", {})"));
            assert!(menu.contains("if (role of e) is \"AXMenu\" then"));
        }
        let code = code_of(SELECT_ITEM);
        let rows = handler(&code, "rowsNamed(", "rowsNamed");
        assert!(rows.contains("if my nameMatches(my textOf(e), wanted) then"));
        // The program only reads.
        let swift = code_of_swift(FIND_ROWS_SWIFT);
        for banned in [
            "CGEvent",
            "AXUIElementPerformAction",
            "AXUIElementSetAttributeValue",
            "Process(",
            "activate(",
        ] {
            assert!(!swift.contains(banned), "{banned}");
        }
    }

    /// AG-24, fact 11 and 12: a playlist row is moved, removed or given an arrangement with the mouse and AXPress only. No key is ever
    /// sent for it, not even an Escape to close a menu (something may be live), the menu entry is
    /// chosen by its identifier or by its title inside a named submenu, and the rows on screen must be the playlist's rows in order.
    #[test]
    fn the_row_script_uses_no_key_and_chooses_menu_entries_by_identifier_or_title() {
        let code = code_of(PLAYLIST_ROW);
        assert!(!code.contains("keystroke"));
        assert!(!code.contains("key code") && !code.contains("pressMenuKey"));
        // The by-title add runs with something live too: keys are switched off for that run, in the one handler that sends them.
        let add = code_of(LOCAL_PLAYLIST_ADD);
        assert!(
            handler(&add, "pressMenuKey(procName, theCode)", "pressMenuKey")
                .contains("if (my keysAllowed) is not true then error")
        );
        let titles = &add[add.find("(item 10 of argv) is \"titles\"").unwrap()..];
        assert!(titles[..titles.find("else if").unwrap()].contains("set my keysAllowed to false"));
        let run = &code[code.find("on run argv").unwrap()..];
        // The only presses are AXPress on one entry and AXCancel on the menu.
        assert_eq!(code.matches("perform action").count(), 2);
        assert!(handler(&code, "pressEntry(theMenu, i)", "pressEntry")
            .contains("perform action \"AXPress\""));
        assert!(handler(&code, "closeOpenMenu(procName)", "closeOpenMenu")
            .contains("perform action \"AXCancel\""));
        // Entries are chosen by identifier or by title, never by counting (no `menu item N`, no number given to a press).
        assert!(run.contains(
            "my findEntry(theMenu, \"deleteMenuAction:\", \"\", 1, \"deleteMenuAction:\", true)"
        ));
        assert!(
            run.contains("my findEntry(theMenu, \"\", \"Arrangement\", 1, \"Arrangement\", true)")
        );
        assert!(run.contains("my findEntry(subMenu, \"\", extra1, 1,"));
        assert!(
            !code.contains("menu item (")
                && !code.contains("menu item k")
                && !code.contains("menu item i")
        );
        let find = handler(&code, "findEntry(", "findEntry");
        assert!(find.contains("(count of hits) is 0 then error"));
        assert!(find.contains("(count of hits) is not 1 then error"));
        assert!(find.contains("is disabled, so nothing was pressed"));
        // Pressing comes after the entry was found and the time was checked, and says that the row may be gone.
        let find_delete = run
            .find("my findEntry(theMenu, \"deleteMenuAction:\"")
            .unwrap();
        let press_delete = run.find("my pressEntry(theMenu, entryAt)").unwrap();
        assert!(find_delete < press_delete);
        assert!(run.contains("set stepName to \"press Delete (the row may be gone)\""));
        assert!(run.contains("set stepName to \"press the arrangement (it may be set)\""));
        // The rows on screen are checked against the playlist's rows BEFORE the right click, and the row is told by its place and name.
        let check = run
            .find("my sameRows(sortedRows, uniqueNames, expected)")
            .unwrap();
        let right_click = run.find("rclick.swift").unwrap();
        assert!(check < right_click);
        assert!(run.contains("are not the playlist's rows in order"));
        assert!(run.contains("so nothing was done."));
        assert!(run.contains("(count of goodRows) is not 1"));
        // A missing menu stops with nothing pressed; a menu that is still open is closed by AXCancel, never blindly.
        assert!(run.contains("if not (my menuIsOpen(procName)) then error \"The row's right-click menu did not open, so nothing was pressed.\""));
        let on_error = &run[run.rfind("\ton error msg").unwrap()..];
        assert!(on_error.contains("if menuMayBeOpen then my closeOpenMenu(procName)"));
        assert!(!on_error.contains("pressMenuKey") && !on_error.contains("key code"));
        // The drag is the swift program's, from two numbers; a drop is on the line between two rows.
        assert!(run.contains("return \"DRAG|\" & fromX"));
        assert!(run.contains("FIT:"));
        // The script stops itself before StagePilot's limit.
        assert!(PLAYLIST_ROW.contains(&format!("property slowAfter : {PLAYLIST_ADD_SELF_STOP_S}")));
        // Mouse programs only, with numbers read off the screen: click, rclick and scroll (drag.swift is run by StagePilot), and the
        // program that only reads (placesToLook).
        assert_eq!(PLAYLIST_ROW.matches("do shell script").count(), 4);
        for program in ["rclick.swift", "click.swift", "scroll.swift"] {
            assert!(PLAYLIST_ROW.contains(&format!("quoted form of (scriptDir & \"{program}\")")));
        }
        // 240 s is the script's own limit; one run reads the window twice (the playlist's row, then the panel) and looks for the menu once.
        assert_eq!(run.matches("entire contents of").count(), 2);
        assert_eq!(code.matches("my findMenu(").count(), 1);
    }

    /// AG-24, fact 6: Add to is chosen by title, only after the entry titled PLAYLIST, and a submenu with no readable title never has an
    /// entry pressed; the arrow keys are the fallback that only the caller (with a clear screen) asks for.
    #[test]
    fn the_add_script_chooses_the_playlist_by_title_after_the_playlist_heading() {
        let code = code_of(LOCAL_PLAYLIST_ADD);
        let titles = handler(&code, "addToByTitle(theMenu, playlistName)", "addToByTitle");
        let heading = titles.find("\"PLAYLIST\"").unwrap();
        let pick = titles.find("headAt + 1").unwrap();
        assert!(
            heading < pick,
            "the playlist is looked for after the heading"
        );
        assert!(titles.contains("if readable is 0 then return \"no titles\""));
        assert!(
            titles.find("if readable is 0").unwrap()
                < titles.find("my pressEntry(subMenu, pickAt)").unwrap()
        );
        assert!(!titles.contains("pressMenuKey") && !titles.contains("key code"));
        let run = &code[code.find("on run argv").unwrap()..];
        assert!(run.contains("if useKeys then"));
        assert!(run.contains("set pressed to my addToByTitle(my knownMenu, playlistName)"));
        assert!(run.contains("error \"NO_TITLES:"));
        // Every key of the add is in the useKeys branch; the titles' branch comes after it and has none.
        let keys_branch = run.find("if useKeys then").unwrap();
        let titles_branch = run.find("my addToByTitle(").unwrap();
        for key in ["pressMenuKey(procName, 125)", "pressMenuKey(procName, 36)"] {
            assert!(run.find(key).unwrap() > keys_branch && run.find(key).unwrap() < titles_branch);
        }
        assert!(LOCAL_PLAYLIST_ADD.contains("(item 10 of argv) is \"titles\""));
        assert!(LOCAL_PLAYLIST_ADD.contains("The way to choose Add to is titles or keys."));
    }

    #[test]
    fn the_add_arguments_say_how_add_to_is_chosen() {
        let add = ScreenAdd {
            library: "Playback".into(),
            item: "Song (1)".into(),
            playlist: "Sunday".into(),
            playlist_index: 2,
            playlists: 5,
            libraries: 3,
            after: Some("Song".into()),
        };
        let folder = "/x/";
        // Without a way: exactly the old eight arguments (and `move` for a move).
        assert_eq!(
            playlist_add_args_way(&add, folder, false, AddWay::Legacy).len(),
            8
        );
        assert_eq!(
            playlist_add_args_way(&add, folder, true, AddWay::Legacy).len(),
            9
        );
        let by_title = playlist_add_args_way(&add, folder, false, AddWay::Titles);
        assert_eq!(by_title.len(), 10);
        assert_eq!(
            (by_title[8].as_str(), by_title[9].as_str()),
            ("add", "titles")
        );
        let keys = playlist_add_args_way(&add, folder, false, AddWay::Keys);
        assert_eq!(keys[9], "keys");
        let moving = playlist_add_args_way(&add, folder, true, AddWay::Titles);
        assert_eq!((moving[8].as_str(), moving[9].as_str()), ("move", "titles"));
        assert!(is_no_titles(
            "NO_TITLES: the Add to list has no readable titles"
        ));
        assert!(!is_no_titles("The playlist is not in the Add to list."));
    }

    #[test]
    fn the_row_arguments_and_answers_are_read_by_their_first_word() {
        let row = ScreenRow {
            playlist: "Sunday".into(),
            position: 2,
            name: "Who Else".into(),
            rows: vec!["A".into(), "B".into(), "Who Else".into()],
        };
        let remove = row_args("remove", &row, "", "", "", "");
        assert_eq!(remove[0], "remove");
        assert_eq!(remove[2], "2");
        assert_eq!(remove[3], "Who Else");
        assert_eq!(remove[4], "A\nB\nWho Else");
        assert_eq!(remove.len(), 9);
        let arrange = row_args("arrange", &row, "Full", "", "", "");
        assert_eq!(arrange[6], "Full");
        let moving = move_args(&ScreenMove {
            row: row.clone(),
            target: 0,
            target_name: "A".into(),
            side: RowSide::Before,
        });
        assert_eq!(
            [&moving[0], &moving[6], &moving[7], &moving[8]],
            ["move", "0", "A", "before"]
        );
        assert_eq!(parse_row_answer("OK"), Ok(RowAnswer::Done));
        assert_eq!(
            parse_row_answer("DRAG|130|841|130|781"),
            Ok(RowAnswer::Drag(Drag {
                from: (130, 841),
                to: (130, 781)
            }))
        );
        assert_eq!(
            parse_row_answer("ERR|check the rows on screen|The rows of the playlist on screen are not the playlist's rows in order, so nothing was done."),
            Err(LinkError::Screen {
                step: "check the rows on screen".into(),
                message: "The rows of the playlist on screen are not the playlist's rows in order, so nothing was done.".into()
            })
        );
        let fit = parse_row_answer(
            "ERR|work out the drag|FIT: the row and the row it goes next to do not fit.",
        )
        .unwrap_err();
        assert!(is_fit_error(&fit));
        assert!(matches!(
            parse_row_answer("ERR|slow|pressing the delete entry (the row may be gone)"),
            Err(LinkError::Screen { step, .. }) if step == "slow"
        ));
        for bad in ["", "ADDED", "DRAG|1|2|3", "DONE", "OK|x"] {
            assert!(parse_row_answer(bad).is_err(), "{bad:?}");
        }
        // The request is checked before it is sent: a name that is not at its place is refused.
        assert!(row.check().is_ok());
        let mut wrong = row.clone();
        wrong.name = "B".into();
        assert!(wrong.check().is_err());
        let mut far = row.clone();
        far.position = 9;
        assert!(far.check().is_err());
        let mut broken = row;
        broken.rows[0] = "A\nB".into();
        assert!(broken.check().is_err());
    }

    /// AG-24 item 2: the idle time and the pointer are read from the system, the way the lock is.
    #[test]
    fn the_idle_time_and_the_pointer_are_read_from_what_the_system_prints() {
        let io =
            "    | |   \"HIDIdleTime\" = 61000000000\n    | |   \"HIDIdleTime\" = 1500000000\n";
        // The person may use more than one input device: the most recent input counts.
        assert_eq!(idle_seconds_of(io), Some(1));
        assert_eq!(idle_seconds_of("\"HIDIdleTime\" = 125000000000"), Some(125));
        assert_eq!(idle_seconds_of(""), None);
        assert_eq!(idle_seconds_of("\"HIDIdleTime\" = nothing"), None);
        assert_eq!(parse_pointer("pointer 130 841"), Some((130, 841)));
        assert_eq!(parse_pointer("pointer 1.6 -1"), Some((2, -1)));
        assert_eq!(parse_pointer("pointer 1"), None);
        assert_eq!(parse_pointer("pointer a b"), None);
        assert_eq!(parse_pointer(""), None);
        // The program only reads the position.
        let swift = code_of_swift(POINTER_SWIFT);
        assert!(swift.contains("CGEvent(source: nil)?.location"));
        for banned in ["post(", "leftMouse", "rightMouse", "keyboardEventSource"] {
            assert!(!swift.contains(banned), "{banned}");
        }
    }

    #[tokio::test]
    async fn a_computer_that_is_not_a_mac_cannot_import() {
        if cfg!(target_os = "macos") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let screen = MacScreen::new(dir.path().join("scripts"));
        assert_eq!(screen.access().await, (false, Some(NOT_A_MAC.to_string())));
        let outcome = screen.select_library("Playback").await;
        assert!(!outcome.tried);
    }

    #[test]
    fn a_script_is_written_once_and_only_rewritten_when_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let screen = MacScreen::new(dir.path().join("scripts"));
        let path = screen.script("a.applescript", "one").unwrap();
        assert!(script_is_current(
            &dir.path().join("scripts"),
            "a.applescript",
            "one"
        ));
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        screen.script("a.applescript", "one").unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            before
        );
        screen.script("a.applescript", "two").unwrap();
        assert!(script_is_current(
            &dir.path().join("scripts"),
            "a.applescript",
            "two"
        ));
    }
}

#[cfg(test)]
mod lock_tests {
    use super::screen_is_locked;

    #[test]
    fn a_locked_session_says_so_in_the_console_users_and_an_unlocked_one_says_nothing() {
        let locked = "  | |   \"IOConsoleUsers\" = ({\"kCGSSessionUserNameKey\"=\"jpl\",\"CGSSessionScreenIsLocked\"=Yes,\"kCGSSessionOnConsoleKey\"=Yes})";
        assert!(screen_is_locked(locked));
        assert!(screen_is_locked("\"CGSSessionScreenIsLocked\" = Yes"));
        let open = "  | |   \"IOConsoleUsers\" = ({\"kCGSSessionUserNameKey\"=\"jpl\",\"kCGSSessionOnConsoleKey\"=Yes})";
        assert!(!screen_is_locked(open));
        assert!(!screen_is_locked(""));
    }
}
