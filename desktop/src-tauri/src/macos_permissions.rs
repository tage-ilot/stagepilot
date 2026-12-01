//! The macOS side of asking for StagePilot's permissions (see `stagepilot_core::macos_permissions` for the rules).
//!
//! The Accessibility prompt is raised by calling `AXIsProcessTrustedWithOptions({kAXTrustedCheckOptionPrompt: true})` from THIS
//! process: a child process (osascript, `xcrun swift`) is not the app macOS shows the prompt for, so it never appears. The two small
//! framework calls are declared here instead of adding a crate for them.

// The names are Apple's (`kAXTrustedCheckOptionPrompt`, ...).
#![allow(non_upper_case_globals)]

use stagepilot_core::macos_permissions::{
    PermissionApi, Prompt, BUNDLE_ID, SERVICE_ACCESSIBILITY, SERVICE_MICROPHONE,
};
use std::ffi::c_void;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TCCUTIL: &str = "/usr/bin/tccutil";
const OPEN: &str = "/usr/bin/open";
const ACCESSIBILITY_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
/// `tccutil` is quick; a hung one must not hold a screen step or the Check button.
const TCCUTIL_LIMIT: Duration = Duration::from_secs(10);

type CfRef = *const c_void;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CfRef;
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CfRef) -> u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: CfRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFDictionaryCreate(
        allocator: CfRef,
        keys: *const CfRef,
        values: *const CfRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CfRef;
    fn CFRelease(value: CfRef);
}

/// The real thing: this process's own Accessibility check and prompt, `tccutil` for this app's own bundle id only.
pub struct MacPermissions;

/// `tccutil` only ever gets the services StagePilot uses and its own bundle id.
fn reset_arguments(service: &str) -> Option<[&'static str; 3]> {
    match service {
        SERVICE_ACCESSIBILITY => Some(["reset", SERVICE_ACCESSIBILITY, BUNDLE_ID]),
        SERVICE_MICROPHONE => Some(["reset", SERVICE_MICROPHONE, BUNDLE_ID]),
        _ => None,
    }
}

fn run_quickly(program: &str, args: &[&str]) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let until = Instant::now() + TCCUTIL_LIMIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

impl PermissionApi for MacPermissions {
    fn accessibility_trusted(&self) -> bool {
        // SAFETY: a plain query with no arguments.
        unsafe { AXIsProcessTrusted() != 0 }
    }

    fn raise_accessibility_prompt(&self) -> Prompt {
        // SAFETY: the dictionary is made with the standard CoreFoundation callbacks from one constant key and the constant `true`, it is
        // only read by the call below, and it is released once. The constants live as long as the process.
        let trusted = unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let options = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            );
            if options.is_null() {
                return Prompt::Unavailable;
            }
            let trusted = AXIsProcessTrustedWithOptions(options) != 0;
            CFRelease(options);
            trusted
        };
        if trusted {
            Prompt::Trusted
        } else {
            Prompt::Raised
        }
    }

    fn reset(&self, service: &str) -> bool {
        reset_arguments(service).is_some_and(|args| run_quickly(TCCUTIL, &args))
    }

    fn open_accessibility_pane(&self) -> bool {
        run_quickly(OPEN, &[ACCESSIBILITY_PANE])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_stagepilots_own_entries_are_ever_reset() {
        assert_eq!(
            reset_arguments("Accessibility"),
            Some(["reset", "Accessibility", "org.stagepilot.desktop"])
        );
        assert_eq!(
            reset_arguments("Microphone"),
            Some(["reset", "Microphone", "org.stagepilot.desktop"])
        );
        for other in [
            "All",
            "Camera",
            "ScreenCapture",
            "",
            "Accessibility org.other",
        ] {
            assert_eq!(reset_arguments(other), None, "{other:?}");
        }
    }
}
