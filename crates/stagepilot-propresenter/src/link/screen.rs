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
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const CHECK_ACCESS: &str = include_str!("../../assets/gui/check_access.applescript");
pub const IMPORT_SONG: &str = include_str!("../../assets/gui/import_song.applescript");
pub const SELECT_LIBRARY: &str = include_str!("../../assets/gui/select_library.applescript");
pub const CLICK_SWIFT: &str = include_str!("../../assets/gui/click.swift");
pub const PLAYLIST_ADD: &str = include_str!("../../assets/gui/playlist_add.applescript");
pub const DRAG_SWIFT: &str = include_str!("../../assets/gui/drag.swift");
pub const RCLICK_SWIFT: &str = include_str!("../../assets/gui/rclick.swift");

/// Why a song cannot be imported on a computer that is not a Mac.
pub const NOT_A_MAC: &str = "Importing a song needs a Mac; this computer is not one.";
/// Why not, when macOS has not allowed StagePilot to control other programs.
pub const NO_ACCESS: &str =
    "Allow StagePilot in System Settings > Privacy & Security > Accessibility, then try again.";

const OSASCRIPT: &str = "/usr/bin/osascript";
const ACCESS_RECHECK: Duration = Duration::from_secs(30);
/// The import types the number one digit at a time and may read the result again (up to 3 times 4 s), so it needs more than a few seconds.
const IMPORT_TIMEOUT: Duration = Duration::from_secs(150);
const PLAYLIST_ADD_TIMEOUT: Duration = Duration::from_secs(120);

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

    /// Brings ProPresenter to the front (best effort: the screen scripts check it again before every click).
    async fn activate_propresenter(&self) {
        let run = tokio::process::Command::new(OSASCRIPT)
            .args(["-e", "tell application \"ProPresenter\" to activate"])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let _ = tokio::time::timeout(Duration::from_secs(10), run).await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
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
            return Ok(format!("ERR|check|{NO_ACCESS}"));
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
            if at.elapsed() < ACCESS_RECHECK {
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
        let ok = asked.as_ref().is_ok_and(|line| line.starts_with("OK"));
        let why = (!ok).then(|| NO_ACCESS.to_string());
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
        parse_import_answer(&line)
    }

    async fn playlist_add(&self, request: &ScreenAdd) -> Result<(), LinkError> {
        if !cfg!(target_os = "macos") {
            return Err(LinkError::CannotImport(NOT_A_MAC.to_string()));
        }
        // The script right-clicks and clicks through these two small programs, which sit beside it; it gets their folder.
        self.script("rclick.swift", RCLICK_SWIFT)
            .and_then(|_| self.script("click.swift", CLICK_SWIFT))
            .map_err(|_| LinkError::Io("The screen programs could not be prepared.".into()))?;
        let folder = format!("{}/", self.dir.display());
        let args = playlist_add_args(request, &folder);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        // ProPresenter must be the front app before anything is clicked.
        self.activate_propresenter().await;
        let line = self
            .run(
                "playlist_add.applescript",
                PLAYLIST_ADD,
                &args,
                PLAYLIST_ADD_TIMEOUT,
            )
            .await?;
        match parse_playlist_add_answer(&line)? {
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
        let (ok, why) = self.access().await;
        if !ok {
            return untried(&why.unwrap_or_default());
        }
        let Ok(line) = self
            .run(
                "select_library.applescript",
                SELECT_LIBRARY,
                &[name],
                Duration::from_secs(30),
            )
            .await
        else {
            return untried("The library row could not be looked for.");
        };
        let Some((x, y)) = parse_found(&line) else {
            return untried("The library row was not found on screen.");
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
            _ => untried("The click could not be made."),
        }
    }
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
/// trailing slash) and how many libraries ProPresenter lists (the Add to list holds them before the playlists).
pub fn playlist_add_args(request: &ScreenAdd, programs: &str) -> Vec<String> {
    vec![
        request.library.clone(),
        request.item.clone(),
        request.playlist.clone(),
        request.playlist_index.to_string(),
        request.playlists.to_string(),
        request.after.clone().unwrap_or_default(),
        programs.to_string(),
        request.libraries.to_string(),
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
        if step == "check" {
            return Err(LinkError::CannotImport(NO_ACCESS.to_string()));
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
        // Values come in as arguments only; no shell is built. The playlist script runs only the two bundled click programs, with
        // numbers it read off the screen, and nothing else.
        for text in [IMPORT_SONG, SELECT_LIBRARY, CHECK_ACCESS] {
            assert!(!text.contains("do shell script"));
        }
        assert_eq!(PLAYLIST_ADD.matches("do shell script").count(), 2);
        assert!(PLAYLIST_ADD.contains("quoted form of (scriptDir & \"rclick.swift\")"));
        assert!(PLAYLIST_ADD.contains("quoted form of (scriptDir & \"click.swift\")"));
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
            assert!(PLAYLIST_ADD.contains(step), "{step}");
        }
        assert!(!PLAYLIST_ADD.contains("keystroke"));
        // The iMac run: no AXShowMenu (it opens nothing), no `menu 1`; a real right click, then Down, Right, Down x N, Return, and
        // Escape (to close a menu after an error). Every key is sent only while ProPresenter is the front app.
        assert!(!PLAYLIST_ADD.contains("perform action") && !PLAYLIST_ADD.contains("menu 1 of"));
        assert_eq!(PLAYLIST_ADD.matches("key code").count(), 5);
        for key in ["key code 53", "key code 125", "key code 124", "key code 36"] {
            assert!(PLAYLIST_ADD.contains(key), "{key}");
        }
        assert!(PLAYLIST_ADD.contains("repeat ((libraryCount - 1) + playlistIndex) times"));
        assert!(PLAYLIST_ADD.contains("(count of argv) is not 8"));
        assert!(PLAYLIST_ADD.contains("on assertFront(procName)"));
        // The row text becomes `<name> - [ Playback ]` once ProPresenter has an id for the copy.
        assert!(PLAYLIST_ADD.contains("on nameMatches(shown, wanted)"));
        // The right click is the swift program's, from two numbers.
        assert!(RCLICK_SWIFT.contains("rightMouseDown") && RCLICK_SWIFT.contains("rightMouseUp"));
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
        let add = playlist_add_args(
            &add,
            "/Users/x/Library/Application Support/StagePilot/propresenter-link/",
        );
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
        for (name, text) in [
            ("click.swift", CLICK_SWIFT),
            ("drag.swift", DRAG_SWIFT),
            ("rclick.swift", RCLICK_SWIFT),
        ] {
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
