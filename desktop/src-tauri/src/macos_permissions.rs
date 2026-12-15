//! The macOS side of StagePilot's permission prompts (BUILD-18).
//!
//! macOS shows its Accessibility prompt only to the process that asks, so the call is made here, in StagePilot's own process: a
//! child such as `osascript` or `xcrun swift` never shows it (measured on the iMac). The rules (rate limit, reset of the stale entry,
//! waiting for the person) are `stagepilot_core::permissions`; this file only answers its [`SystemPermissions`] questions with the
//! real system calls.

use std::ffi::c_void;
use std::process::{Command, Stdio};
use std::sync::Arc;

use stagepilot_core::permissions::{self, SystemPermissions};

type CFTypeRef = *const c_void;
type CFDictionaryRef = *const c_void;
/// `Boolean` of the Carbon headers: an unsigned char.
type Boolean = u8;

/// Opaque: only its address is passed to `CFDictionaryCreate`.
#[repr(C)]
struct CFCallBacks {
    _opaque: [u8; 0],
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CFTypeRef;
    fn AXIsProcessTrusted() -> Boolean;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> Boolean;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: CFCallBacks;
    static kCFTypeDictionaryValueCallBacks: CFCallBacks;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const CFCallBacks,
        value_callbacks: *const CFCallBacks,
    ) -> CFDictionaryRef;
    fn CFRelease(object: CFTypeRef);
}

const ACCESSIBILITY_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

struct Mac;

impl SystemPermissions for Mac {
    fn accessibility_trusted(&self) -> bool {
        // SAFETY: a plain query of the calling process; no arguments.
        unsafe { AXIsProcessTrusted() != 0 }
    }

    fn raise_accessibility_prompt(&self) -> bool {
        // SAFETY: the dictionary is built from two CoreFoundation constants with the standard callbacks, handed to the call, then
        // released; the call keeps no reference to it.
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let options = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
                std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
            );
            if options.is_null() {
                return AXIsProcessTrusted() != 0;
            }
            let trusted = AXIsProcessTrustedWithOptions(options) != 0;
            CFRelease(options);
            trusted
        }
    }

    fn reset(&self, service: &str) -> bool {
        let Some(args) = permissions::reset_args(service) else {
            return false;
        };
        Command::new(permissions::TCCUTIL)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn open_accessibility_pane(&self) -> bool {
        Command::new("/usr/bin/open")
            .arg(ACCESSIBILITY_PANE)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
}

/// Lets the server side ask macOS from this process. Called once at start.
pub fn install() {
    permissions::install(Arc::new(Mac));
}
