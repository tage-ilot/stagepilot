//! Narrow native operations used only by a confirmed setup transaction.

use std::process::Output;
use std::time::Duration;
use tokio::process::Command;

async fn command(program: &str, args: &[&str], seconds: u64) -> Option<Output> {
    tokio::time::timeout(
        Duration::from_secs(seconds),
        Command::new(program).args(args).kill_on_drop(true).output(),
    )
    .await
    .ok()?
    .ok()
}

pub async fn unlocked() -> bool {
    const LOCK: &str = r#"ObjC.import('CoreGraphics'); const s = ObjC.deepUnwrap($.CGSessionCopyCurrentDictionary()); if (s && s.kCGSSessionOnConsoleKey === true && s.kCGSSessionLoginDoneKey === true && !s.CGSSessionScreenIsLocked) 'unlocked'; else 'locked';"#;
    command("/usr/bin/osascript", &["-l", "JavaScript", "-e", LOCK], 3)
        .await
        .is_some_and(|o| o.status.success() && o.stdout == b"unlocked\n")
}

pub async fn running() -> Result<bool, &'static str> {
    match command(
        "/usr/bin/pgrep",
        &["-xU", &effective_uid().await?, "ProPresenter"],
        2,
    )
    .await
    .and_then(|o| o.status.code())
    {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err("StagePilot could not check whether ProPresenter is running."),
    }
}

async fn effective_uid() -> Result<String, &'static str> {
    command("/usr/bin/id", &["-u"], 2)
        .await
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .ok_or("StagePilot could not check the current Mac user.")
}

pub async fn start() -> Result<(), &'static str> {
    command("/usr/bin/open", &["-a", "ProPresenter"], 5)
        .await
        .filter(|o| o.status.success())
        .map(|_| ())
        .ok_or("ProPresenter did not start.")
}

pub async fn quit() -> Result<(), &'static str> {
    if !unlocked().await {
        return Err("Unlock the Mac before changing Gliding lyrics setup.");
    }
    // There is no Return/Escape shortcut, no ordinal button, and no Save/Don't Save
    // action. Inspect all visible modal text and click ONLY the exact ordinary quit prompt.
    const QUIT: &str = r#"
    if application "ProPresenter" is not running then return "closed"
    ignoring application responses
        tell application "ProPresenter" to quit
    end ignoring
    repeat 50 times
        tell application "System Events"
            if not (exists application process "ProPresenter") then return "closed"
            tell application process "ProPresenter"
                set containers to every window
                repeat with w in windows
                    set containers to containers & (every sheet of w)
                end repeat
                repeat with d in containers
                    if exists button "Save and Quit" of d then return "unsaved"
                    if exists button "OK" of d then
                        set labels to value of every static text of d
                        if labels contains "Are you sure you want to quit ProPresenter?" then
                            click button "OK" of d
                            return "confirmed"
                        end if
                    end if
                end repeat
            end tell
        end tell
        delay 0.1
    end repeat
    return "unconfirmed"
    "#;
    let result = command("/usr/bin/osascript", &["-e", QUIT], 9).await;
    match result.filter(|o| o.status.success()).as_ref().map(|o| o.stdout.as_slice()) {
        Some(b"closed\n") => return Ok(()),
        Some(b"unsaved\n") => return Err("Save your edits in ProPresenter and try again. StagePilot did not save anything."),
        Some(b"confirmed\n") => (),
        _ => return Err("ProPresenter did not confirm Quit. Check the window and StagePilot’s Accessibility and Automation permissions, then try again."),
    }
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < until {
        if !running().await? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(125)).await;
    }
    Err("ProPresenter has not closed. No configuration files were written.")
}
