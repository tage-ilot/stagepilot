//! The Companion's engine: the server of [`stagepilot_companion`] plus a small line protocol for the app's window.
//!
//! The app bundle's main program (`macos/Shell.swift`, the window, the launch-at-login choice and the real macOS Accessibility
//! prompt) starts this program as its child, so macOS credits the Companion app with whatever this program's scripts control.
//! They talk in lines of JSON, one per line:
//!
//! * engine -> window: `{"event":"ready","port":N,"version":"..","paired":bool}`, `{"event":"key","code":"<port>-<key>"}`
//!   (the pairing code, said ONCE, never saved in the clear and never printed again), `{"event":"paired"}` (StagePilot used the
//!   key), `{"event":"access","ok":bool,"why":".."}`, `{"event":"error","message":".."}`.
//! * window -> engine: `{"cmd":"new_key"}`, `{"cmd":"check_access"}`, `{"cmd":"forget_key"}`, `{"cmd":"quit"}`.
//!
//! The engine ends when its input closes (the window is gone) unless it was started with `--keep-running`.

use serde_json::{json, Value};
use stagepilot_companion::{bind, serve, Companion, VERSION};
use stagepilot_core::credential_guard::GuardedCredentialStore;
use stagepilot_core::settings::{CredentialStore, KeyringCredentialStore};
use stagepilot_propresenter::link::companion::pairing_code;
use stagepilot_propresenter::link::screen::MacScreen;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};

/// The keychain service of the Companion's own items (not StagePilot's).
const KEYCHAIN_SERVICE: &str = "org.stagepilot.companion";

fn data_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(std::env::temp_dir, PathBuf::from);
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/StagePilot Companion")
    } else {
        home.join(".local/share/stagepilot-companion")
    }
}

fn say(value: &Value) {
    println!("{value}");
}

/// The port that was used last time, so a pairing made once keeps working after a restart.
fn saved_port(dir: &std::path::Path) -> Option<u16> {
    std::fs::read_to_string(dir.join("port"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

#[tokio::main]
async fn main() {
    // Before anything touches the keychain: the Companion's items are its own.
    std::env::set_var("STAGEPILOT_KEYRING_SERVICE", KEYCHAIN_SERVICE);
    let keep_running = std::env::args().any(|a| a == "--keep-running");
    if std::env::args().any(|a| a == "--version") {
        println!("{VERSION}");
        return;
    }
    let dir = data_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        say(&json!({ "event": "error", "message": "The Companion's folder could not be made." }));
        std::process::exit(1);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let keys: Arc<dyn CredentialStore> = Arc::new(GuardedCredentialStore::new(Arc::new(
        KeyringCredentialStore::new("pairing-key"),
    )));
    let screen = Arc::new(MacScreen::new(dir.join("scripts")));
    let companion = Arc::new(Companion::new(screen, keys));

    let (listener, port) = match bind(saved_port(&dir)).await {
        Ok(bound) => bound,
        Err(_) => {
            say(
                &json!({ "event": "error", "message": "The Companion could not open its local port." }),
            );
            std::process::exit(1);
        }
    };
    let _ = std::fs::write(dir.join("port"), port.to_string());
    let mut server = tokio::spawn(serve(listener, companion.clone()));

    // The first run shows a key at once; a later run shows none (the person has it, or asks for a new one).
    let mut fresh = false;
    if !companion.has_key() {
        match companion.make_key() {
            Ok(key) => {
                fresh = true;
                say(&json!({ "event": "key", "code": pairing_code(port, &key) }));
            }
            Err(message) => say(&json!({ "event": "error", "message": message })),
        }
    }
    say(
        &json!({ "event": "ready", "port": port, "version": VERSION, "paired": companion.has_key() && !fresh }),
    );

    let watcher = {
        let companion = companion.clone();
        tokio::spawn(async move {
            let mut told = false;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                let seen = companion.paired_seen();
                if seen && !told {
                    say(&json!({ "event": "paired" }));
                }
                told = seen;
            }
        })
    };

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let interrupted = tokio::signal::ctrl_c();
    tokio::pin!(interrupted);
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Ok(Some(line)) = line else {
                    if keep_running {
                        let _ = (&mut server).await;
                    }
                    break;
                };
                let command = serde_json::from_str::<Value>(&line).ok()
                    .and_then(|v| v.get("cmd").and_then(Value::as_str).map(str::to_string));
                match command.as_deref() {
                    Some("new_key") => match companion.make_key() {
                        Ok(key) => say(&json!({ "event": "key", "code": pairing_code(port, &key) })),
                        Err(message) => say(&json!({ "event": "error", "message": message })),
                    },
                    Some("forget_key") => match companion.remove_key() {
                        Ok(()) => say(&json!({ "event": "ready", "port": port, "version": VERSION, "paired": false })),
                        Err(message) => say(&json!({ "event": "error", "message": message })),
                    },
                    Some("check_access") => {
                        let access = companion.access().await;
                        say(&json!({ "event": "access", "ok": access.ok, "why": access.why }));
                    }
                    Some("quit") => break,
                    _ => {}
                }
            }
            ended = &mut interrupted => {
                let _ = ended;
                break;
            }
        }
    }
    watcher.abort();
    server.abort();
}
