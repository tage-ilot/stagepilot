//! The screen side of the ProPresenter Link: ProPresenter's own Search and library list, driven with macOS Accessibility.
//!
//! The scripts are bundled files (`assets/gui/`): one AppleScript per job and one small Swift click program. Values (a song
//! number, a name, a playlist) are only ever passed as arguments to `osascript`, never built into a script or a command line.
//! What was chosen: the click program is run by the Swift interpreter (`xcrun swift click.swift X Y`), so there is no compiled
//! file to keep, sign or trust; it is only needed by `select_library`, which is best effort anyway.
//!
//! Nothing here could be proven without a Mac running ProPresenter: the control names are those seen on ProPresenter 19.0.1
//! (see `docs/propresenter.md`).

use super::{ImportRequest, LinkError, ScreenAdd, SelectOutcome};
use async_trait::async_trait;
use stagepilot_core::macos_permissions::{Asked, Assistant, Why, STEP_WAITING_WORDS};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const CHECK_ACCESS: &str = include_str!("../../assets/gui/check_access.applescript");
pub const IMPORT_SONG: &str = include_str!("../../assets/gui/import_song.applescript");
pub const SELECT_LIBRARY: &str = include_str!("../../assets/gui/select_library.applescript");
pub const CLICK_SWIFT: &str = include_str!("../../assets/gui/click.swift");
pub const PLAYLIST_ADD: &str = include_str!("../../assets/gui/playlist_add.applescript");
pub const DRAG_SWIFT: &str = include_str!("../../assets/gui/drag.swift");

/// Why a song cannot be imported on a computer that is not a Mac.
pub const NOT_A_MAC: &str = "Importing a song needs a Mac; this computer is not one.";
/// Why not, when macOS does not honour StagePilot's Accessibility grant. The first update to a Developer ID build leaves the old
/// self-signed grant in the list with its switch on, but macOS no longer matches it to the app ("Failed to match existing code
/// requirement"): it has to be removed and added again once.
pub const NO_ACCESS: &str = "macOS stopped trusting StagePilot (this happens after an update, even while its switch looks on). Open Privacy & Security > Accessibility, select StagePilot, press the minus button, then the plus button and add StagePilot again, and switch it on.";
/// The same, in the desktop app, which can ask macOS itself: no steps by hand, the card has the button.
pub const NO_ACCESS_ASK: &str = "macOS stopped trusting StagePilot's Accessibility permission (this happens after an update, even while its switch looks on). Press Ask macOS to allow it.";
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
const PLAYLIST_ADD_TIMEOUT: Duration = Duration::from_secs(90);

/// What the screen can do. The product uses [`MacScreen`]; tests use a stand-in.
#[async_trait]
pub trait Screen: Send + Sync {
    /// Whether the screen can be driven, and if not why, in plain words.
    async fn access(&self) -> (bool, Option<String>);
    /// [`Self::access`] for a step that is about to use the screen. When macOS does not trust StagePilot, StagePilot asks macOS
    /// itself (once; see `stagepilot_core::macos_permissions`) and the reason says that the prompt is up.
    async fn access_for_step(&self) -> (bool, Option<String>) {
        self.access().await
    }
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
    async fn playlist_add(&self, _request: &ScreenAdd) -> Result<(), LinkError> {
        Err(LinkError::CannotImport(
            "Adding a song to a playlist on screen is not possible from here.".into(),
        ))
    }
    /// Best effort selection of a library row.
    async fn select_library(&self, name: &str) -> SelectOutcome;
    /// Whether this computer's screen is locked; `None` when that cannot be told.
    async fn locked(&self) -> Option<bool> {
        None
    }
}

/// The real screen of this computer.
pub struct MacScreen {
    dir: PathBuf,
    access: Mutex<Option<(Instant, bool, Option<String>)>>,
    /// Raises the macOS permission prompt itself; `None` where StagePilot cannot (headless, not the desktop app).
    assistant: Option<Arc<Assistant>>,
}

impl MacScreen {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            access: Mutex::new(None),
            assistant: stagepilot_core::macos_permissions::shared(),
        }
    }

    /// Uses `assistant` (tests; the product takes the one the desktop shell installed).
    #[must_use]
    pub fn with_assistant(mut self, assistant: Option<Arc<Assistant>>) -> Self {
        self.assistant = assistant;
        self
    }

    /// The screen step found macOS not trusting StagePilot: asks macOS, once, and says so. `None` when this build cannot ask, or
    /// when it did not need to (the permission is there, so the step's failure had another cause).
    async fn ask_for_step(&self) -> Option<String> {
        let assistant = self.assistant.clone()?;
        let asking = assistant.clone();
        let asked = tokio::task::spawn_blocking(move || asking.ask(Why::Step))
            .await
            .ok()?;
        // Whether it was asked now, a minute ago or earlier on its own, the person is told where it stands.
        (!matches!(asked, Asked::Allowed | Asked::Failed)).then(|| STEP_WAITING_WORDS.to_string())
    }

    /// A step that ran found out on the way that macOS does not trust StagePilot: the same ask, and the same words.
    async fn asked_after(&self, error: LinkError) -> LinkError {
        match &error {
            LinkError::CannotImport(words) if words == NO_ACCESS => match self.ask_for_step().await
            {
                Some(asked) => LinkError::CannotImport(asked),
                None => error,
            },
            _ => error,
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

    /// The last line osascript printed.
    async fn run(
        &self,
        name: &str,
        text: &str,
        args: &[&str],
        limit: Duration,
    ) -> Result<String, LinkError> {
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
                return Err(LinkError::Timeout(
                    "ProPresenter did not answer on screen in time.".into(),
                ))
            }
            Ok(Err(_)) => {
                return Err(LinkError::Io(
                    "The screen scripts could not be started on this computer.".into(),
                ))
            }
            Ok(Ok(output)) => output,
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Some(line) = stdout.lines().rev().find(|line| !line.trim().is_empty()) {
            return Ok(line.trim().to_string());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if ["assistive", "not allowed", "-25211", "-1719"]
            .iter()
            .any(|needle| stderr.contains(needle))
        {
            return Ok("ERR|accessibility|macOS refused the screen script.".to_string());
        }
        Ok("ERR|run|The screen script stopped without an answer.".to_string())
    }
}

#[async_trait]
impl Screen for MacScreen {
    async fn access(&self) -> (bool, Option<String>) {
        if !cfg!(target_os = "macos") {
            return (false, Some(NOT_A_MAC.to_string()));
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
        // The desktop app asks macOS itself, so it does not send the person to System Settings.
        let why = why.map(|words| {
            if words == NO_ACCESS && self.assistant.is_some() {
                NO_ACCESS_ASK.to_string()
            } else {
                words
            }
        });
        let ok = why.is_none();
        // A check that got no answer (macOS may be asking the person) is not remembered as "not allowed": it is asked again.
        if !matches!(asked, Err(LinkError::Timeout(_))) {
            *self.access.lock().unwrap_or_else(|p| p.into_inner()) =
                Some((Instant::now(), ok, why.clone()));
        }
        (ok, why)
    }

    async fn access_for_step(&self) -> (bool, Option<String>) {
        let (ok, why) = self.access().await;
        if !ok && is_no_access(why.as_deref()) {
            if let Some(asked) = self.ask_for_step().await {
                return (false, Some(asked));
            }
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
        let args = import_args(request);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let line = self
            .run(
                "import_song.applescript",
                IMPORT_SONG,
                &args,
                IMPORT_TIMEOUT,
            )
            .await?;
        match parse_import_answer(&line) {
            Err(error) => Err(self.asked_after(error).await),
            ok => ok,
        }
    }

    async fn playlist_add(&self, request: &ScreenAdd) -> Result<(), LinkError> {
        if !cfg!(target_os = "macos") {
            return Err(LinkError::CannotImport(NOT_A_MAC.to_string()));
        }
        let args = playlist_add_args(request);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let line = self
            .run(
                "playlist_add.applescript",
                PLAYLIST_ADD,
                &args,
                PLAYLIST_ADD_TIMEOUT,
            )
            .await?;
        let answer = match parse_playlist_add_answer(&line) {
            Ok(answer) => answer,
            Err(error) => return Err(self.asked_after(error).await),
        };
        match answer {
            None => Ok(()),
            Some(drag) => {
                let script = self
                    .script("drag.swift", DRAG_SWIFT)
                    .map_err(|_| LinkError::Io("The drag program could not be prepared.".into()))?;
                let run = tokio::process::Command::new("/usr/bin/xcrun")
                    .arg("swift")
                    .arg(script)
                    .args(drag.args())
                    .stdin(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .output();
                match tokio::time::timeout(PLAYLIST_ADD_TIMEOUT, run).await {
                    Ok(Ok(output)) if output.status.success() => Ok(()),
                    Ok(Ok(output)) if output.status.code() == Some(NOT_TRUSTED_EXIT) => Err(self
                        .asked_after(LinkError::CannotImport(NO_ACCESS.to_string()))
                        .await),
                    _ => Err(LinkError::Screen {
                        step: "move the song".into(),
                        message: "The song's row could not be dragged to its place.".into(),
                    }),
                }
            }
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
        let (ok, why) = self.access_for_step().await;
        if !ok {
            return untried(&why.unwrap_or_default());
        }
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
            let detail = not_found_detail(&line);
            if is_no_access(Some(&detail)) {
                if let Some(asked) = self.ask_for_step().await {
                    return untried(&asked);
                }
            }
            return untried(&detail);
        };
        let Ok(click) = self.script("click.swift", CLICK_SWIFT) else {
            return untried("The click could not be prepared.");
        };
        let run = tokio::process::Command::new("/usr/bin/xcrun")
            .arg("swift")
            .arg(click)
            .arg(x.to_string())
            .arg(y.to_string())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        match tokio::time::timeout(Duration::from_secs(90), run).await {
            Ok(Ok(output)) if output.status.success() => SelectOutcome {
                tried: true,
                detail: None,
            },
            Ok(Ok(output)) => {
                let detail = click_detail(output.status.code());
                if is_no_access(Some(&detail)) {
                    if let Some(asked) = self.ask_for_step().await {
                        return untried(&asked);
                    }
                }
                untried(&detail)
            }
            _ => untried("The click could not be made."),
        }
    }
}

/// The reason is the one for "macOS does not trust StagePilot" (and not, say, Automation or "not a Mac").
fn is_no_access(why: Option<&str>) -> bool {
    matches!(why, Some(NO_ACCESS | NO_ACCESS_ASK))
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
/// playlists there are, and the item the song goes after (empty: it stays at the end).
pub fn playlist_add_args(request: &ScreenAdd) -> Vec<String> {
    vec![
        request.library.clone(),
        request.item.clone(),
        request.playlist.clone(),
        request.playlist_index.to_string(),
        request.playlists.to_string(),
        request.after.clone().unwrap_or_default(),
    ]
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

/// `playlist_add.applescript`'s answer: `ADDED` (the song is where it should be), `DRAG|x1|y1|x2|y2` (the song's row must now be
/// dragged from the first point to the second) or `ERR|<step>|<why>`.
pub fn parse_playlist_add_answer(line: &str) -> Result<Option<Drag>, LinkError> {
    if line == "ADDED" || line.starts_with("ADDED|") {
        return Ok(None);
    }
    if let Some(rest) = line.strip_prefix("DRAG|") {
        let numbers: Option<Vec<i64>> = rest.split('|').map(|n| n.parse().ok()).collect();
        if let Some([x1, y1, x2, y2]) = numbers.as_deref() {
            if [x1, y1, x2, y2].iter().all(|n| (0..20_000).contains(*n)) {
                return Ok(Some(Drag {
                    from: (*x1, *y1),
                    to: (*x2, *y2),
                }));
            }
        }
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
        // Values come in as arguments only; no shell is built.
        for text in [IMPORT_SONG, SELECT_LIBRARY, CHECK_ACCESS, PLAYLIST_ADD] {
            assert!(!text.contains("do shell script"));
        }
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
            "choose Add to",
            "choose the playlist",
            "find the song in the playlist",
        ] {
            assert!(PLAYLIST_ADD.contains(step), "{step}");
        }
        assert!(!PLAYLIST_ADD.contains("do shell script"));
        assert!(!PLAYLIST_ADD.contains("keystroke"));
        // The only key it sends is Escape (to close the menu it opened), and only while ProPresenter is the front app.
        assert_eq!(PLAYLIST_ADD.matches("key code").count(), 1);
        assert!(PLAYLIST_ADD.contains("key code 53"));
        assert!(PLAYLIST_ADD.contains("on assertFront(procName)"));
        // The unnamed entries are chosen by place, and only when the list is exactly as long as there are playlists.
        assert!(PLAYLIST_ADD.contains("subSize is not playlistCount"));
        assert!(PLAYLIST_ADD.contains("There are \" & (count of libraryRows) & \" rows named"));
        assert!(!PLAYLIST_ADD.contains("repeat with e in"));
        assert!(PLAYLIST_ADD.contains("set els to entire contents of"));
        // The drag is the swift program's, from two numbers.
        assert!(DRAG_SWIFT.contains("leftMouseDragged") && DRAG_SWIFT.contains("let steps = 25"));
    }

    #[test]
    fn the_answers_of_the_playlist_script_are_read_by_their_first_word() {
        assert_eq!(parse_playlist_add_answer("ADDED"), Ok(None));
        assert_eq!(
            parse_playlist_add_answer("ADDED|It was not moved."),
            Ok(None)
        );
        assert_eq!(
            parse_playlist_add_answer("DRAG|130|841|130|781"),
            Ok(Some(Drag {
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
        assert!(NO_ACCESS.starts_with("macOS stopped trusting StagePilot"));
        assert!(NO_ACCESS.contains(
            "Open Privacy & Security > Accessibility, select StagePilot, press the minus button, then the plus button and add StagePilot again, and switch it on."
        ));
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
        for program in [CLICK_SWIFT, DRAG_SWIFT] {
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
            ("playlist_add", PLAYLIST_ADD),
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
            let call = text.find("my ensureMainWindow(").unwrap();
            let first_read = text
                .find("set els to entire contents of window")
                .or_else(|| text.find("set els to entire contents of w\n"))
                .unwrap();
            assert!(call < first_read, "{name}");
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
        let add = playlist_add_args(&ScreenAdd {
            library: "Playback".into(),
            item: "Song (1)".into(),
            playlist: "Sunday".into(),
            playlist_index: 2,
            playlists: 5,
            after: None,
        });
        assert_eq!(add, ["Playback", "Song (1)", "Sunday", "2", "5", ""]);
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
            ("playlist_add.applescript", PLAYLIST_ADD),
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
        for (name, text) in [("click.swift", CLICK_SWIFT), ("drag.swift", DRAG_SWIFT)] {
            let source = dir.path().join(name);
            std::fs::write(&source, text).unwrap();
            let Ok(out) = std::process::Command::new("/usr/bin/xcrun")
                .args(["swiftc", "-parse"])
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
            ("playlist_add", PLAYLIST_ADD),
        ] {
            assert!(
                !text.contains("repeat with e in"),
                "{name}: loops over references"
            );
            assert!(text.contains("set els to entire contents of"), "{name}");
            assert!(text.contains("set e to item idx of els"), "{name}");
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

#[cfg(test)]
mod ask_tests {
    use super::*;
    use stagepilot_core::macos_permissions::{PermissionApi, Prompt};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A stand-in for macOS: whether it trusts StagePilot, and what it was asked.
    #[derive(Default)]
    struct FakeMac {
        trusted: AtomicBool,
        calls: Mutex<Vec<String>>,
    }

    impl PermissionApi for FakeMac {
        fn accessibility_trusted(&self) -> bool {
            self.trusted.load(Ordering::SeqCst)
        }
        fn raise_accessibility_prompt(&self) -> Prompt {
            self.calls.lock().unwrap().push("prompt".into());
            Prompt::Raised
        }
        fn reset(&self, service: &str) -> bool {
            self.calls.lock().unwrap().push(format!("reset {service}"));
            true
        }
        fn open_accessibility_pane(&self) -> bool {
            self.calls.lock().unwrap().push("pane".into());
            true
        }
    }

    fn screen(mac: &Arc<FakeMac>) -> MacScreen {
        MacScreen::new(PathBuf::from("/nonexistent"))
            .with_assistant(Some(Arc::new(Assistant::new(mac.clone()))))
    }

    fn calls(mac: &FakeMac) -> Vec<String> {
        mac.calls.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn a_step_that_finds_macos_not_trusting_stagepilot_resets_the_entry_and_raises_the_prompt_once(
    ) {
        let mac = Arc::new(FakeMac::default());
        let screen = screen(&mac);
        let first = screen
            .asked_after(LinkError::CannotImport(NO_ACCESS.to_string()))
            .await;
        assert_eq!(
            first,
            LinkError::CannotImport(STEP_WAITING_WORDS.to_string())
        );
        assert_eq!(calls(&mac), ["reset Accessibility", "prompt"]);
        // The next failing step says the same and does not ask again by itself.
        let second = screen
            .asked_after(LinkError::CannotImport(NO_ACCESS.to_string()))
            .await;
        assert_eq!(
            second,
            LinkError::CannotImport(STEP_WAITING_WORDS.to_string())
        );
        assert_eq!(calls(&mac).len(), 2);
        assert_eq!(
            screen.ask_for_step().await.as_deref(),
            Some(STEP_WAITING_WORDS)
        );
        assert_eq!(calls(&mac).len(), 2);
    }

    #[tokio::test]
    async fn nothing_is_reset_when_macos_already_trusts_stagepilot_or_the_failure_was_something_else(
    ) {
        let mac = Arc::new(FakeMac::default());
        mac.trusted.store(true, Ordering::SeqCst);
        let screen = screen(&mac);
        // The check passes: the failure had another cause, and its words stay.
        let error = LinkError::CannotImport(NO_ACCESS.to_string());
        assert_eq!(screen.asked_after(error.clone()).await, error);
        // Not about the permission at all.
        let other = LinkError::CannotImport(NO_AUTOMATION.to_string());
        assert_eq!(screen.asked_after(other.clone()).await, other);
        let slow = LinkError::Timeout("slow".into());
        assert_eq!(screen.asked_after(slow.clone()).await, slow);
        assert!(calls(&mac).is_empty(), "{:?}", calls(&mac));
    }

    #[tokio::test]
    async fn without_a_way_to_ask_macos_the_words_and_buttons_stay_as_they_were() {
        let screen = MacScreen::new(PathBuf::from("/nonexistent")).with_assistant(None);
        let error = LinkError::CannotImport(NO_ACCESS.to_string());
        assert_eq!(screen.asked_after(error.clone()).await, error);
        assert_eq!(screen.ask_for_step().await, None);
        // On a computer that is not a Mac nothing is asked either (on a Mac the real check would run here).
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            screen.access_for_step().await,
            (false, Some(NOT_A_MAC.to_string()))
        );
    }

    #[test]
    fn only_the_accessibility_reason_counts_as_a_missing_permission() {
        assert!(is_no_access(Some(NO_ACCESS)));
        assert!(is_no_access(Some(NO_ACCESS_ASK)));
        assert!(
            NO_ACCESS_ASK.contains("Accessibility"),
            "the card finds it by that word"
        );
        assert!(!is_no_access(Some(NO_AUTOMATION)));
        assert!(!is_no_access(Some(ACCESS_ASKING)));
        assert!(!is_no_access(None));
    }
}
