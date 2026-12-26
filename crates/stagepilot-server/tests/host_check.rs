//! The name in the address: over real HTTP, the main listener answers only to names that cannot come from public DNS, and every
//! way StagePilot is really opened still works.

use serde_json::json;
use stagepilot_core::auth::RemoteStore;
use stagepilot_core::settings::{RuntimeSettings, SettingsService};
use stagepilot_server::{build_app, AppOptions, RemoteAccess, RemoteIngress, Runtime};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Live {
    address: SocketAddr,
    app: axum::Router,
    _web: tempfile::TempDir,
}

async fn serve(app: axum::Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    address
}

async fn live() -> Live {
    let web = tempfile::tempdir().unwrap();
    std::fs::write(web.path().join("index.html"), "<p>dashboard</p>").unwrap();
    let runtime = Runtime::new(
        Arc::new(SettingsService::ephemeral(RuntimeSettings::demo())),
        false,
    );
    runtime.start().await;
    let app = build_app(
        runtime,
        AppOptions {
            web_root: Some(web.path().to_path_buf()),
        },
    );
    Live {
        address: serve(app.clone()).await,
        app,
        _web: web,
    }
}

/// One raw request (so the test decides every `Host` line) and the whole answer.
async fn raw(address: SocketAddr, start: &str, headers: &[&str]) -> String {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let mut text = format!("{start}\r\n");
    for header in headers {
        text.push_str(header);
        text.push_str("\r\n");
    }
    text.push_str("connection: close\r\ncontent-length: 0\r\n\r\n");
    stream.write_all(text.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
    String::from_utf8_lossy(&answer).into_owned()
}

/// A WebSocket handshake: the status line is enough (an open socket never ends).
async fn handshake(address: SocketAddr, host: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let text = format!(
        "GET /ws HTTP/1.1\r\nhost: {host}\r\nconnection: Upgrade\r\nupgrade: websocket\r\n\
         sec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    );
    stream.write_all(text.as_bytes()).await.unwrap();
    let mut answer = [0u8; 12];
    stream.read_exact(&mut answer).await.unwrap();
    String::from_utf8_lossy(&answer).into_owned()
}

fn own_name() -> String {
    hostname::get().unwrap().to_string_lossy().into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_public_name_is_refused_everywhere_before_any_handler() {
    let live = live().await;
    for host in ["attacker.example", "attacker.example:8765", "8.8.8.8"] {
        for start in [
            "GET / HTTP/1.1",
            "GET /assets/app.js HTTP/1.1",
            "GET /api/v1/health HTTP/1.1",
            "GET /api/v1/state HTTP/1.1",
            "GET /api/v1/settings HTTP/1.1",
            "POST /api/v1/dashboard-auth/login HTTP/1.1",
            "POST /api/v1/actions/stop_timer HTTP/1.1",
            "OPTIONS /api/v1/settings HTTP/1.1",
            "GET /mcp HTTP/1.1",
            "GET /versevision/ HTTP/1.1",
            "GET /lightkey-helper/x/install.sh HTTP/1.1",
            "GET /nothing-here HTTP/1.1",
        ] {
            let answer = raw(live.address, start, &[&format!("host: {host}")]).await;
            assert!(
                answer.starts_with("HTTP/1.1 403"),
                "{host} {start}: {answer}"
            );
            assert!(
                answer.contains("StagePilot does not answer to this name."),
                "{host} {start}: {answer}"
            );
            assert!(answer.contains("x-content-type-options: nosniff"));
        }
        assert_eq!(
            handshake(live.address, host).await,
            "HTTP/1.1 403",
            "{host}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_names_or_a_second_name_in_the_request_line_are_refused() {
    let live = live().await;
    let health = "GET /api/v1/health/live HTTP/1.1";
    for headers in [
        vec!["host: localhost", "host: attacker.example"],
        vec!["host: attacker.example", "host: localhost"],
        vec!["host: "],
    ] {
        let answer = raw(live.address, health, &headers).await;
        assert!(answer.starts_with("HTTP/1.1 403"), "{headers:?}: {answer}");
    }
    let absolute = "GET http://attacker.example/api/v1/health/live HTTP/1.1";
    let answer = raw(live.address, absolute, &["host: localhost"]).await;
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_way_stagepilot_is_opened_still_works() {
    let live = live().await;
    let own = own_name();
    let bonjour = format!("{}.local", own.split('.').next().unwrap());
    let port = live.address.port();
    for host in [
        // The desktop window, its own health check, a browser on this computer, the contract and dev scripts.
        "127.0.0.1".to_string(),
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        "tauri.localhost".into(),
        // Another device, a helper calling back, an AI app on the network: by address or by name.
        "192.168.1.20:8765".into(),
        "10.0.0.5:8765".into(),
        "[fe80::1]:8765".into(),
        "stage-mac:8765".into(),
        own,
        format!("{bonjour}:8765"),
    ] {
        let line = format!("host: {host}");
        for (start, status) in [
            ("GET / HTTP/1.1", "200"),
            ("GET /api/v1/health HTTP/1.1", "200"),
            ("GET /api/v1/state HTTP/1.1", "200"),
            ("GET /mcp HTTP/1.1", "401"),
            ("GET /lightkey-helper/x/install.sh HTTP/1.1", "404"),
        ] {
            let answer = raw(live.address, start, &[&line]).await;
            assert!(
                answer.starts_with(&format!("HTTP/1.1 {status}")),
                "{host} {start}: {answer}"
            );
        }
        assert_eq!(
            handshake(live.address, &host).await,
            "HTTP/1.1 101",
            "{host}"
        );
    }
    // The desktop window calls the loopback address from its own origin.
    let answer = raw(
        live.address,
        "POST /api/v1/actions/stop_timer HTTP/1.1",
        &["host: 127.0.0.1:8765", "origin: tauri://localhost"],
    )
    .await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    // A probe that names nothing.
    let answer = raw(live.address, "GET /api/v1/health/live HTTP/1.0", &[]).await;
    assert!(answer.starts_with("HTTP/1.0 200"), "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_remote_listener_keeps_its_own_rules() {
    let live = live().await;
    let dir = tempfile::tempdir().unwrap();
    let access = RemoteAccess::new(RemoteStore::new(dir.path().join("identity.db")));
    let origin = "https://remote.stagepilot.test";
    let ingress = RemoteIngress::new(access, origin).unwrap();
    let address = serve(ingress.wrap(live.app.clone())).await;
    let host = "host: remote.stagepilot.test";
    let answer = raw(address, "GET /api/v1/access HTTP/1.1", &[host]).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains(&json!("remote").to_string()), "{answer}");
    let answer = raw(address, "GET /api/v1/state HTTP/1.1", &[host]).await;
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
}
