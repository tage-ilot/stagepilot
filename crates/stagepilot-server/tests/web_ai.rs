//! Web AI apps (claude.ai, ChatGPT) over Remote Access: the OAuth 2.1 doors, the remote `/mcp` and the
//! phone approval guard, against the REAL remote listener (real HTTP on a loopback port, the ingress in front
//! of the real app, an on-disk agent database). No tunnel, no internet: fakes only.

use axum::Router;
use serde_json::{json, Value};
use stagepilot_agent::{
    oauth::{self, CodeGrant},
    store::{now, Store},
    tokens::Scope,
};
use stagepilot_core::{
    auth::{csrf_token, RemoteRole, RemoteStore},
    settings::{
        MemoryCredentialStore, MemorySettingsStore, PersistentSettings, RuntimeSettings,
        SettingsFileError, SettingsService, SettingsStore,
    },
};
use stagepilot_remote::server::{remote_listener, require_https, RemoteListener};
use stagepilot_server::{
    build_app, remote_fakes::FakeManager, remote_types::COOKIE_NAME as REMOTE_COOKIE, AppOptions,
    RemoteAccess, RemoteIngress, Runtime,
};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[allow(dead_code)]
#[path = "support/agent.rs"]
mod lan;
mod support;
use lan::request as lan_request;

const ORIGIN: &str = "https://remote.stagepilot.test";
const ADMIN: &str = "/api/v1/agent-admin";
const PASSWORD: &str = "a-test-password-only";
const VIEWER_PASSWORD: &str = "another-test-password";
const LOOPBACK_APP: &str = "http://127.0.0.1:41234/callback";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

/// A settings store with a path (so the agent database is a real file the test can also open) and no disk writes.
struct PathStore(MemorySettingsStore, PathBuf);
impl SettingsStore for PathStore {
    fn load(&self) -> Result<Option<PersistentSettings>, SettingsFileError> {
        self.0.load()
    }
    fn save(&self, settings: &PersistentSettings) -> Result<(), SettingsFileError> {
        self.0.save(settings)
    }
    fn path(&self) -> Option<PathBuf> {
        Some(self.1.clone())
    }
}

struct Session {
    cookie: String,
    csrf: String,
}

struct Answer {
    status: u16,
    headers: reqwest::header::HeaderMap,
    text: String,
}
impl Answer {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }
    fn header(&self, name: &str) -> String {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }
}

enum Body {
    None,
    Json(Value),
    Form(String),
}

struct Env {
    rt: Arc<Runtime>,
    lan: Router,
    access: Arc<RemoteAccess>,
    manager: Arc<FakeManager>,
    live: RemoteListener,
    http: reqwest::Client,
    db: Store,
    pin: String,
    operator: Session,
    viewer: Session,
    _dir: tempfile::TempDir,
}

fn session(store: &RemoteStore, email: &str, password: &str) -> Session {
    let token = store.login(email, password, None).unwrap();
    Session {
        cookie: format!("{REMOTE_COOKIE}={token}"),
        csrf: csrf_token(&token),
    }
}

impl Env {
    async fn new() -> Self {
        Self::with_secret(None).await
    }

    async fn with_secret(desktop: Option<&str>) -> Self {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let persistent = PersistentSettings {
            integration_modes: RuntimeSettings::demo().integration_modes,
            ..PersistentSettings::default()
        };
        let mut environ = BTreeMap::new();
        if let Some(secret) = desktop {
            environ.insert(
                "STAGEPILOT_AGENT_ADMIN_SECRET".to_string(),
                secret.to_string(),
            );
        }
        let service = Arc::new(SettingsService::new(
            Box::new(PathStore(
                MemorySettingsStore::new(Some(persistent)),
                path.clone(),
            )),
            Box::new(MemoryCredentialStore::default()),
            environ,
        ));
        service.load();
        let rt = Runtime::new(service, true);
        rt.start().await;
        let store = RemoteStore::new(dir.path().join("identity.db"));
        store.bootstrap("operator@example.test", PASSWORD).unwrap();
        store
            .create_user(
                "viewer@example.test",
                VIEWER_PASSWORD,
                RemoteRole::Viewer,
                false,
            )
            .unwrap();
        let operator = session(&store, "operator@example.test", PASSWORD);
        let viewer = session(&store, "viewer@example.test", VIEWER_PASSWORD);
        let access = RemoteAccess::new(store);
        let manager = Arc::new(FakeManager::default());
        *manager.status.lock().unwrap() = json!({
            "available": true, "enabled": true, "state": "connected",
            "url": ORIGIN, "message": null, "temporary_url": false
        });
        rt.set_remote_access(Some(access.clone()));
        rt.set_remote_manager(Some(manager.clone()));
        let app = build_app(rt.clone(), AppOptions { web_root: None });
        let live = remote_listener(
            require_https(
                RemoteIngress::new(access.clone(), ORIGIN)
                    .unwrap()
                    .wrap(app.clone()),
            ),
            0,
        )
        .await
        .expect("loopback port");
        let db = Store::open(Some(&dir.path().join("agent.sqlite"))).unwrap();
        let pin = format!(
            "{}={}",
            stagepilot_server::app::COOKIE_NAME,
            rt.sessions.create()
        );
        Self {
            rt,
            lan: app,
            access,
            manager,
            live,
            http: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            db,
            pin,
            operator,
            viewer,
            _dir: dir,
        }
    }

    async fn on() -> Self {
        let env = Self::new().await;
        let (code, body) = env
            .lan("PUT", "/oauth/switch", json!({"enabled": true}))
            .await;
        assert_eq!(code, 200, "{body}");
        assert!(env.access.web_ai_on());
        env
    }

    /// A request on the LAN side as the person (dashboard PIN session).
    async fn lan(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let path = if path.starts_with("/api") {
            path.to_string()
        } else {
            format!("{ADMIN}{path}")
        };
        let (code, body) = lan_request(&self.lan, method, &path, Some(&self.pin), None, body).await;
        (code.as_u16(), body)
    }

    async fn lan_bearer(
        &self,
        method: &str,
        path: &str,
        bearer: &str,
        body: Value,
    ) -> (u16, Value) {
        let (code, body) = lan_request(&self.lan, method, path, None, Some(bearer), body).await;
        (code.as_u16(), body)
    }

    async fn call(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Body) -> Answer {
        let url = format!("http://{}{path}", self.live.addr);
        let mut builder = self
            .http
            .request(method.parse().unwrap(), url)
            // The tunnel terminates TLS and says so.
            .header("x-forwarded-proto", "https");
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        builder = match body {
            Body::None => builder,
            Body::Json(value) => builder
                .header("content-type", "application/json")
                .body(value.to_string()),
            Body::Form(text) => builder
                .header("content-type", "application/x-www-form-urlencoded")
                .body(text),
        };
        let response = builder.send().await.expect("the listener answers");
        Answer {
            status: response.status().as_u16(),
            headers: response.headers().clone(),
            text: response.text().await.unwrap_or_default(),
        }
    }

    /// As the signed-in remote person: cookie, same-origin Origin and the CSRF token.
    async fn operator(&self, method: &str, path: &str, body: Body) -> Answer {
        self.as_session(&self.operator, method, path, body).await
    }

    async fn as_session(&self, who: &Session, method: &str, path: &str, body: Body) -> Answer {
        self.call(
            method,
            path,
            &[
                ("origin", ORIGIN),
                ("cookie", who.cookie.as_str()),
                ("x-csrf-token", who.csrf.as_str()),
            ],
            body,
        )
        .await
    }

    /// A raw HTTP/1.1 request line, so paths reach the server exactly as written (no client normalisation).
    async fn raw(&self, method: &str, path: &str, extra: &str) -> (u16, String) {
        let mut stream = tokio::net::TcpStream::connect(self.live.addr)
            .await
            .unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: x\r\nx-forwarded-proto: https\r\nConnection: close\r\ncontent-length: 0\r\n{extra}\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out).await;
        let text = String::from_utf8_lossy(&out).to_string();
        let status = text
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        (status, text)
    }

    // ---- the OAuth steps ----

    async fn register(&self, uris: &[&str]) -> Answer {
        self.call(
            "POST",
            "/oauth/register",
            &[],
            Body::Json(json!({
                "client_name": "Test app", "redirect_uris": uris,
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"]
            })),
        )
        .await
    }

    async fn client(&self) -> String {
        let made = self.register(&[LOOPBACK_APP]).await;
        assert_eq!(made.status, 201, "{}", made.text);
        made.json()["client_id"].as_str().unwrap().to_string()
    }

    fn query(client: &str, pairs: &[(&str, &str)]) -> String {
        let mut q = url::form_urlencoded::Serializer::new(String::new());
        q.append_pair("response_type", "code")
            .append_pair("client_id", client)
            .append_pair("redirect_uri", LOOPBACK_APP)
            .append_pair("code_challenge", CHALLENGE)
            .append_pair("code_challenge_method", "S256");
        for (key, value) in pairs {
            q.append_pair(key, value);
        }
        q.finish()
    }

    async fn authorize(&self, query: &str) -> Answer {
        self.call("GET", &format!("/oauth/authorize?{query}"), &[], Body::None)
            .await
    }

    /// Authorize, and return the id of the request waiting for the person.
    async fn ask(&self, client: &str, pairs: &[(&str, &str)]) -> String {
        let answer = self.authorize(&Self::query(client, pairs)).await;
        assert_eq!(answer.status, 302, "{}", answer.text);
        answer
            .header("location")
            .strip_prefix("/?connect=")
            .expect("the consent address")
            .to_string()
    }

    async fn decide(&self, id: &str, body: Value) -> Answer {
        self.operator(
            "POST",
            &format!("{ADMIN}/oauth/requests/{id}/decision"),
            Body::Json(body),
        )
        .await
    }

    async fn code(&self, client: &str, pairs: &[(&str, &str)], scope: &str) -> String {
        let id = self.ask(client, pairs).await;
        let decided = self
            .decide(&id, json!({"allow": true, "scope": scope}))
            .await;
        assert_eq!(decided.status, 200, "{}", decided.text);
        let redirect = decided.json()["redirect"].as_str().unwrap().to_string();
        let parsed = url::Url::parse(&redirect).unwrap();
        parsed
            .query_pairs()
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.to_string())
            .expect("a code")
    }

    async fn token(&self, pairs: &[(&str, &str)]) -> Answer {
        let body = {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            for (key, value) in pairs {
                form.append_pair(key, value);
            }
            form.finish()
        };
        self.call("POST", "/oauth/token", &[], Body::Form(body))
            .await
    }

    async fn exchange(&self, client: &str, code: &str) -> Answer {
        self.token(&[
            ("grant_type", "authorization_code"),
            ("client_id", client),
            ("code", code),
            ("redirect_uri", LOOPBACK_APP),
            ("code_verifier", VERIFIER),
            ("resource", &format!("{ORIGIN}/mcp")),
        ])
        .await
    }

    async fn refresh(&self, client: &str, refresh: &str) -> Answer {
        self.token(&[
            ("grant_type", "refresh_token"),
            ("client_id", client),
            ("refresh_token", refresh),
        ])
        .await
    }

    /// The whole flow: a connected app with the scope the person chose.
    async fn connect(&self, scope: &str) -> Connection {
        let client = self.client().await;
        let code = self.code(&client, &[], scope).await;
        let issued = self.exchange(&client, &code).await;
        assert_eq!(issued.status, 200, "{}", issued.text);
        let body = issued.json();
        Connection {
            client,
            access: body["access_token"].as_str().unwrap().to_string(),
            refresh: body["refresh_token"].as_str().unwrap().to_string(),
        }
    }

    async fn mcp(&self, bearer: Option<&str>, method: &str, params: Value) -> Answer {
        let auth = bearer.map(|b| format!("Bearer {b}"));
        let mut headers = vec![("accept", "application/json, text/event-stream")];
        if let Some(auth) = &auth {
            headers.push(("authorization", auth.as_str()));
        }
        self.call(
            "POST",
            "/mcp",
            &headers,
            Body::Json(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})),
        )
        .await
    }

    async fn tool_names(&self, bearer: &str) -> Vec<String> {
        let list = self.mcp(Some(bearer), "tools/list", json!({})).await;
        assert_eq!(list.status, 200, "{}", list.text);
        list.json()["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }
}

struct Connection {
    client: String,
    access: String,
    refresh: String,
}

fn bearer_challenge(origin: &str, error: bool) -> String {
    let pointer = format!("resource_metadata=\"{origin}/.well-known/oauth-protected-resource\"");
    if error {
        format!("Bearer error=\"invalid_token\", {pointer}")
    } else {
        format!("Bearer {pointer}")
    }
}

// ---- 1. the switch --------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn switch_off_every_new_door_answers_exactly_as_before_and_the_doors_are_not_lan_routes() {
    let env = Env::new().await;
    assert!(!env.access.web_ai_on(), "default off");
    // Before this change: `/mcp` was a 404 at the ingress; every other path wanted a remote session first, and
    // with one the application had no such route (404). The same, to the byte, now.
    let anonymous: [(&str, &str, u16); 7] = [
        ("POST", "/mcp", 403),
        ("GET", "/mcp", 404),
        ("GET", "/.well-known/oauth-protected-resource", 401),
        ("GET", "/.well-known/oauth-authorization-server", 401),
        ("POST", "/oauth/register", 403),
        ("POST", "/oauth/token", 403),
        ("GET", "/oauth/authorize", 401),
    ];
    for (method, path, expected) in anonymous {
        let answer = env.call(method, path, &[], Body::None).await;
        assert_eq!(answer.status, expected, "{method} {path}: {}", answer.text);
        assert!(answer.headers.get("www-authenticate").is_none(), "{path}");
        assert_eq!(answer.header("cache-control"), "no-store", "{path}");
    }
    // With the right Origin, no session: `/mcp` is a 404 at the ingress and the rest want a session.
    let with_origin = env
        .call("POST", "/mcp", &[("origin", ORIGIN)], Body::None)
        .await;
    assert_eq!(
        (with_origin.status, with_origin.json()),
        (404, json!({"detail": "Not Found"}))
    );
    for path in ["/oauth/register", "/oauth/token"] {
        assert_eq!(
            env.call("POST", path, &[("origin", ORIGIN)], Body::None)
                .await
                .status,
            401,
            "{path}"
        );
    }
    for (method, path) in [
        ("POST", "/oauth/register"),
        ("POST", "/oauth/token"),
        ("GET", "/oauth/authorize"),
        ("GET", "/.well-known/oauth-authorization-server"),
        ("GET", "/.well-known/oauth-protected-resource"),
        ("POST", "/mcp"),
    ] {
        let answer = env.operator(method, path, Body::None).await;
        assert_eq!(
            answer.status, 404,
            "{method} {path} for a signed-in Operator"
        );
        assert_eq!(answer.json(), json!({"detail": "Not Found"}));
    }
    // The admin side is a 404 remotely, Operator or not, as today.
    for path in [
        "/proposals",
        "/tokens",
        "/oauth/requests/00000000000000000000000000000000",
    ] {
        let answer = env
            .operator("GET", &format!("{ADMIN}{path}"), Body::None)
            .await;
        assert_eq!(answer.status, 404, "{path}");
    }
    // On the LAN listener these are not routes (even with the switch on): same answers as before this change.
    let on = Env::on().await;
    for (method, path) in [
        ("GET", "/.well-known/oauth-authorization-server"),
        ("GET", "/.well-known/oauth-protected-resource"),
        ("POST", "/oauth/token"),
        ("POST", "/oauth/register"),
        ("GET", "/oauth/authorize"),
    ] {
        let (code, _) = lan_request(&on.lan, method, path, Some(&on.pin), None, Value::Null).await;
        assert_eq!(code.as_u16(), 404, "LAN {method} {path}");
    }
    let (code, _) = lan_request(&on.lan, "POST", "/mcp", None, None, json!({})).await;
    assert_eq!(code.as_u16(), 401, "the LAN /mcp still wants a bearer");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_switch_turns_on_only_with_remote_access_on_and_only_from_the_lan_side() {
    let env = Env::new().await;
    // Remote Access off: refused.
    env.manager.status.lock().unwrap()["enabled"] = json!(false);
    let (code, body) = env
        .lan("PUT", "/oauth/switch", json!({"enabled": true}))
        .await;
    assert_eq!(code, 409, "{body}");
    assert!(!env.access.web_ai_on());
    assert_eq!(
        env.call("POST", "/mcp", &[("origin", ORIGIN)], Body::None)
            .await
            .status,
        404
    );
    // Remote Access on: allowed, and remembered.
    env.manager.status.lock().unwrap()["enabled"] = json!(true);
    let (code, _) = env
        .lan("PUT", "/oauth/switch", json!({"enabled": true}))
        .await;
    assert_eq!(code, 200);
    assert!(env.access.web_ai_on() && env.db.web_ai().unwrap());
    // Remembered across a restart: a new Remote Access wiring starts with the saved switch.
    let restarted = RemoteAccess::new(RemoteStore::new(env._dir.path().join("restart.db")));
    env.rt.set_remote_access(Some(restarted.clone()));
    assert!(restarted.web_ai_on(), "saved on, so on after a restart");
    env.rt.set_remote_access(Some(env.access.clone()));
    assert_eq!(
        env.call("POST", "/mcp", &[("origin", ORIGIN)], Body::None)
            .await
            .status,
        401
    );
    // Not from the phone, not with an agent bearer, not with a viewer.
    for who in [&env.operator, &env.viewer] {
        let answer = env
            .as_session(
                who,
                "PUT",
                &format!("{ADMIN}/oauth/switch"),
                Body::Json(json!({"enabled": false})),
            )
            .await;
        assert!(matches!(answer.status, 403 | 404), "{}", answer.status);
    }
    assert!(env.access.web_ai_on());
    let conn = env.connect("read").await;
    let (code, _) = env
        .lan_bearer(
            "PUT",
            &format!("{ADMIN}/oauth/switch"),
            &format!("Bearer {}", conn.access),
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(code, 401);
    assert!(env.access.web_ai_on());
    // Without a Remote Access setup at all.
    let bare = Runtime::new(
        Arc::new(SettingsService::ephemeral(RuntimeSettings::demo())),
        true,
    );
    let app = build_app(bare.clone(), AppOptions { web_root: None });
    let cookie = format!(
        "{}={}",
        stagepilot_server::app::COOKIE_NAME,
        bare.sessions.create()
    );
    let (code, _) = lan_request(
        &app,
        "PUT",
        &format!("{ADMIN}/oauth/switch"),
        Some(&cookie),
        None,
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(code.as_u16(), 409);
    // Off at once, any time.
    let (code, _) = env
        .lan("PUT", "/oauth/switch", json!({"enabled": false}))
        .await;
    assert_eq!(code, 200);
    assert!(!env.access.web_ai_on() && !env.db.web_ai().unwrap());
    assert_eq!(
        env.call("POST", "/mcp", &[("origin", ORIGIN)], Body::None)
            .await
            .status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_remote_access_off_closes_the_doors_and_keeps_the_connections_listed_but_unusable()
{
    let env = Env::on().await;
    let conn = env.connect("propose").await;
    assert_eq!(
        env.mcp(Some(&conn.access), "tools/list", json!({}))
            .await
            .status,
        200
    );
    // Remote Access goes off (the person's own button; the route wants the remote header).
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri("/api/v1/remote-access/disable")
        .header("cookie", &env.pin)
        .header("x-stagepilot-remote", "1")
        .extension(axum::extract::ConnectInfo(
            "127.0.0.1:50000".parse::<std::net::SocketAddr>().unwrap(),
        ))
        .body(axum::body::Body::empty())
        .unwrap();
    request
        .headers_mut()
        .insert("content-length", "0".parse().unwrap());
    let response = tower::ServiceExt::oneshot(env.lan.clone(), request)
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert!(
        !env.access.web_ai_on(),
        "Remote Access off closes the doors"
    );
    assert!(
        !env.db.web_ai().unwrap(),
        "and they stay closed until a person opens them"
    );
    let auth = format!("Bearer {}", conn.access);
    let closed = env
        .call(
            "POST",
            "/mcp",
            &[("origin", ORIGIN), ("authorization", auth.as_str())],
            Body::Json(json!({"jsonrpc":"2.0","id":1,"method":"ping"})),
        )
        .await;
    assert_eq!(closed.status, 404);
    // Still listed (with the app's name), not revoked, but not usable even on the LAN.
    let (_, listed) = env.lan("GET", "/tokens", Value::Null).await;
    let row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["source"] == "oauth")
        .expect("the connection is still listed");
    assert!(
        row["revoked_at"].is_null() && row["remote_ok"] == true && row["client_name"] == "Test app"
    );
    let (code, _) = env
        .lan_bearer(
            "POST",
            "/mcp",
            &format!("Bearer {}", conn.access),
            json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
        )
        .await;
    assert_eq!(code, 401, "unusable while web AI apps are switched off");
    // Back on: the same connection works again, nobody had to reconnect.
    let (code, _) = env
        .lan("PUT", "/oauth/switch", json!({"enabled": true}))
        .await;
    assert_eq!(code, 200);
    assert_eq!(
        env.mcp(Some(&conn.access), "tools/list", json!({}))
            .await
            .status,
        200
    );
}

// ---- 2. the boundary ------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn only_the_exact_doors_open_variants_and_other_agent_paths_stay_closed() {
    let env = Env::on().await;
    let cookie = format!("cookie: {}\r\n", env.operator.cookie);
    for path in [
        "//mcp",
        "/mcp/",
        "/MCP",
        "/oauth/token/",
        "/oauth/%74oken",
        "/OAuth/token",
        "/oauth/register/",
        "/oauth//authorize",
        "/oauth/authorize/",
        "/.well-known/../api/v1/state",
        "/.well-known/oauth-protected-resource/",
        "/.well-known/oauth-protected-resource/mcp/",
        "/.well-known/oauth-protected-resource/other",
        "/.well-known/oauth-authorization-server/",
        "/.well-known/openid-configuration",
        "/api/v1/agent/tools",
        "/api/v1/agent/whoami",
        "/api/v1/agent/tools/get_overview",
    ] {
        for (method, extra) in [
            ("GET", String::new()),
            ("POST", format!("origin: {ORIGIN}\r\n")),
            ("GET", cookie.clone()),
        ] {
            let (status, text) = env.raw(method, path, &extra).await;
            let body = text.split("\r\n\r\n").nth(1).unwrap_or_default();
            // Never one of the doors' answers (JSON-RPC, OAuth metadata, OAuth errors): refused or not found.
            assert!(
                [401, 403, 404, 405].contains(&status)
                    || (status == 200 && body.to_ascii_lowercase().contains("<!doctype")),
                "{method} {path} -> {status}: {body}"
            );
            assert!(
                !body.contains("authorization_endpoint")
                    && !body.contains("jsonrpc")
                    && !body.contains("invalid_grant")
                    && !body.contains("resource_metadata"),
                "{method} {path} reached a door: {body}"
            );
        }
    }
    // Wrong methods on the real doors: answered at the ingress, nothing ran.
    for (method, path, allow) in [
        ("GET", "/oauth/token", "POST"),
        ("PUT", "/oauth/token", "POST"),
        ("GET", "/oauth/register", "POST"),
        ("POST", "/oauth/authorize", "GET"),
        ("POST", "/.well-known/oauth-authorization-server", "GET"),
        ("DELETE", "/.well-known/oauth-protected-resource", "GET"),
        ("HEAD", "/.well-known/oauth-protected-resource", "GET"),
        ("DELETE", "/mcp", "POST"),
        ("PUT", "/mcp", "POST"),
        ("OPTIONS", "/mcp", "POST"),
    ] {
        let answer = env
            .call(method, path, &[("origin", ORIGIN)], Body::None)
            .await;
        assert_eq!(answer.status, 405, "{method} {path}");
        assert_eq!(answer.header("allow"), allow, "{method} {path}");
    }
    // GET /mcp reaches the guard, which wants a bearer, and with one answers 405 as the LAN route does.
    assert_eq!(env.call("GET", "/mcp", &[], Body::None).await.status, 401);
    let conn = env.connect("read").await;
    let auth = format!("Bearer {}", conn.access);
    let got = env
        .call(
            "GET",
            "/mcp",
            &[("authorization", auth.as_str())],
            Body::None,
        )
        .await;
    assert_eq!((got.status, got.header("allow").as_str()), (405, "POST"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_doors_never_take_the_remote_session_cookie_as_a_credential() {
    let env = Env::on().await;
    // A signed-in Operator's browser (cookie, CSRF and the right Origin) gains nothing at the doors.
    let answer = env
        .operator(
            "POST",
            "/mcp",
            Body::Json(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})),
        )
        .await;
    assert_eq!(answer.status, 401);
    assert_eq!(
        answer.header("www-authenticate"),
        bearer_challenge(ORIGIN, false)
    );
    let answer = env
        .operator(
            "POST",
            "/oauth/token",
            Body::Form("grant_type=authorization_code".into()),
        )
        .await;
    assert_eq!(answer.status, 400, "{}", answer.text);
    assert_eq!(answer.json()["error"], "invalid_request");
    // The authorization request is created the same with or without the cookie, and the cookie does not decide it.
    let client = env.client().await;
    let with = env
        .call(
            "GET",
            &format!("/oauth/authorize?{}", Env::query(&client, &[])),
            &[("cookie", env.operator.cookie.as_str())],
            Body::None,
        )
        .await;
    assert_eq!(with.status, 302);
    let id = with
        .header("location")
        .strip_prefix("/?connect=")
        .unwrap()
        .to_string();
    assert!(
        env.db.oauth_request(&id, now()).unwrap().is_some(),
        "waiting, not decided"
    );
    // Reading the request needs the session; with none it is refused.
    let none = env
        .call(
            "GET",
            &format!("{ADMIN}/oauth/requests/{id}"),
            &[],
            Body::None,
        )
        .await;
    assert_eq!(none.status, 401);
    let seen = env
        .operator("GET", &format!("{ADMIN}/oauth/requests/{id}"), Body::None)
        .await;
    assert_eq!(seen.status, 200, "{}", seen.text);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_operator_reaches_only_the_fixed_phone_paths_never_a_viewer_never_an_agent_bearer()
{
    let env = Env::on().await;
    let conn = env.connect("propose").await;
    let any_id = "0".repeat(32);
    // Allowed for an Operator.
    for (method, path, body) in [
        ("GET", "/proposals".to_string(), Body::None),
        ("GET", "/proposals/summary".to_string(), Body::None),
        ("GET", "/tokens".to_string(), Body::None),
        (
            "POST",
            "/pause".to_string(),
            Body::Json(json!({"paused": false})),
        ),
        ("GET", format!("/proposals/{any_id}"), Body::None),
        (
            "POST",
            format!("/proposals/{any_id}/approve"),
            Body::Json(json!({"digest": "x"})),
        ),
        (
            "POST",
            format!("/proposals/{any_id}/reject"),
            Body::Json(json!({})),
        ),
    ] {
        let answer = env.operator(method, &format!("{ADMIN}{path}"), body).await;
        assert!(
            matches!(answer.status, 200 | 404 | 409),
            "{method} {path}: {} {}",
            answer.status,
            answer.text
        );
        if path.ends_with("/proposals")
            || path.ends_with("/tokens")
            || path.ends_with("/summary")
            || path.ends_with("/pause")
        {
            assert_eq!(answer.status, 200, "{path}: {}", answer.text);
        }
    }
    // Everything else in the namespace is a 404, whoever is signed in.
    for (method, path) in [
        ("POST", "/tokens"),
        ("GET", "/audit"),
        ("GET", "/habits"),
        ("DELETE", "/habits"),
        ("PUT", "/habits/learning"),
        ("GET", "/preferences"),
        ("GET", "/routines"),
        ("POST", "/routines"),
        ("PUT", "/routines/global"),
        ("PATCH", "/routines/00000000000000000000000000000000"),
        ("PUT", "/routines/00000000000000000000000000000000/auto-run"),
        ("GET", "/bridge.mjs"),
        ("GET", "/oauth"),
        ("PUT", "/oauth/switch"),
        ("PUT", "/oauth/redirect-allow"),
        ("DELETE", "/proposals/00000000000000000000000000000000"),
        ("GET", "/proposals/not-a-hex-id"),
        ("GET", "/proposals/summary/x"),
        ("GET", "/tokens/1"),
        ("POST", "/tokens/1/revoke"),
        ("POST", "/revoke-all"),
        ("DELETE", "/tokens/1/x"),
        ("DELETE", "/tokens/abc"),
        ("GET", "/oauth/requests/short"),
        (
            "GET",
            "/oauth/requests/00000000000000000000000000000000/decision",
        ),
    ] {
        let answer = env
            .operator(method, &format!("{ADMIN}{path}"), Body::Json(json!({})))
            .await;
        assert_eq!(answer.status, 404, "{method} {path}: {}", answer.text);
    }
    // A viewer is refused on every phone path, reads included.
    for (method, path) in [
        ("GET", "/proposals"),
        ("GET", "/tokens"),
        ("POST", "/pause"),
        ("GET", "/proposals/summary"),
    ] {
        let answer = env
            .as_session(
                &env.viewer,
                method,
                &format!("{ADMIN}{path}"),
                Body::Json(json!({"paused": true})),
            )
            .await;
        assert_eq!(answer.status, 403, "viewer {method} {path}");
    }
    assert!(
        !env.lan("GET", "/proposals/summary", Value::Null).await.1["paused"]
            .as_bool()
            .unwrap_or(false)
    );
    // The mutations still need the CSRF token and the same Origin.
    for headers in [
        vec![("cookie", env.operator.cookie.as_str()), ("origin", ORIGIN)],
        vec![
            ("cookie", env.operator.cookie.as_str()),
            ("x-csrf-token", env.operator.csrf.as_str()),
        ],
        vec![
            ("cookie", env.operator.cookie.as_str()),
            ("origin", "https://evil.test"),
            ("x-csrf-token", env.operator.csrf.as_str()),
        ],
    ] {
        let answer = env
            .call(
                "POST",
                &format!("{ADMIN}/pause"),
                &headers,
                Body::Json(json!({"paused": true})),
            )
            .await;
        assert_eq!(answer.status, 403);
    }
    // An agent bearer (a connected app's own) is refused on these paths even beside a valid Operator session.
    let auth = format!("Bearer {}", conn.access);
    for (method, path) in [
        ("GET", "/proposals"),
        ("POST", "/pause"),
        ("GET", "/tokens"),
    ] {
        let answer = env
            .call(
                method,
                &format!("{ADMIN}{path}"),
                &[
                    ("cookie", env.operator.cookie.as_str()),
                    ("origin", ORIGIN),
                    ("x-csrf-token", env.operator.csrf.as_str()),
                    ("authorization", auth.as_str()),
                ],
                Body::Json(json!({"paused": true})),
            )
            .await;
        assert_eq!(answer.status, 401, "{method} {path}");
    }
    // With the switch off it is the old 404 even for the Operator.
    env.lan("PUT", "/oauth/switch", json!({"enabled": false}))
        .await;
    assert_eq!(
        env.operator("GET", &format!("{ADMIN}/proposals"), Body::None)
            .await
            .status,
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_operator_can_approve_from_the_phone_and_cut_an_app_off() {
    let env = Env::on().await;
    let conn = env.connect("propose").await;
    // While the switch is off (its default) the app's request makes nothing: a plain answer, not an error.
    let off = env
        .mcp(
            Some(&conn.access),
            "tools/call",
            json!({"name": "propose_setup", "arguments": {
                "title": "Sunday", "reason": "Reload the plan",
                "steps": [{"tool": "reload_service_plan", "args": {}, "why": "Pick up the latest order."}]
            }}),
        )
        .await;
    assert_eq!(off.status, 200, "{}", off.text);
    let off = off.json()["result"].clone();
    assert_eq!(off["isError"], false, "{off}");
    assert_eq!(off["structuredContent"]["started"], false);
    // A request that WAITS for a person (the old path: a test hook, no tool or route makes one now) is what the
    // phone's Operator can still approve, and a Viewer and the app itself never can.
    let oauth_token = env
        .lan("GET", "/tokens", Value::Null)
        .await
        .1
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["source"] == "oauth")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let args = json!({
        "title": "Sunday", "reason": "Reload the plan",
        "steps": [{"tool": "reload_service_plan", "args": {}, "why": "Pick up the latest order."}]
    });
    let proposal = stagepilot_server::waiting_request_for_test(
        &env.rt,
        oauth_token,
        args.as_object().unwrap().clone(),
    )
    .await
    .unwrap();
    let id = proposal["proposal_id"].as_str().unwrap().to_string();
    // The app cannot approve; a Viewer cannot; the Operator on the phone can.
    let digest = proposal["digest"].clone();
    let approve = |who: &'static str| {
        let (env, id, digest) = (&env, id.clone(), digest.clone());
        async move {
            let who = if who == "viewer" {
                &env.viewer
            } else {
                &env.operator
            };
            env.as_session(
                who,
                "POST",
                &format!("{ADMIN}/proposals/{id}/approve"),
                Body::Json(json!({"digest": digest})),
            )
            .await
        }
    };
    assert_eq!(approve("viewer").await.status, 403);
    let auth = format!("Bearer {}", conn.access);
    let by_app = env
        .call(
            "POST",
            &format!("{ADMIN}/proposals/{id}/approve"),
            &[
                ("authorization", auth.as_str()),
                ("origin", ORIGIN),
                ("cookie", env.operator.cookie.as_str()),
                ("x-csrf-token", env.operator.csrf.as_str()),
            ],
            Body::Json(json!({"digest": proposal["digest"]})),
        )
        .await;
    assert_eq!(by_app.status, 401);
    assert_eq!(approve("operator").await.status, 200);
    let finished = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let view = env
                .operator("GET", &format!("{ADMIN}/proposals/{id}"), Body::None)
                .await
                .json();
            if !matches!(view["status"].as_str(), Some("approved" | "running")) {
                return view;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(finished["status"], "done", "{finished}");
    // Cut the app off from the phone: its next call is refused.
    let listed = env
        .operator("GET", &format!("{ADMIN}/tokens"), Body::None)
        .await
        .json();
    let row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["source"] == "oauth")
        .unwrap()
        .clone();
    assert!(
        !row.to_string().contains("spa_")
            && row.get("secret").is_none()
            && row.get("hash").is_none()
    );
    let cut = env
        .operator(
            "DELETE",
            &format!("{ADMIN}/tokens/{}", row["id"]),
            Body::None,
        )
        .await;
    assert_eq!(cut.status, 204);
    assert_eq!(
        env.mcp(Some(&conn.access), "tools/list", json!({}))
            .await
            .status,
        401
    );
    assert_eq!(
        env.refresh(&conn.client, &conn.refresh).await.json()["error"],
        "invalid_grant"
    );
}

// ---- 3. discovery and the whole flow ------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn metadata_is_static_from_the_configured_origin_and_the_flow_works_end_to_end() {
    let env = Env::on().await;
    // Host and forwarding headers never reach the documents.
    let hostile = [
        ("host", "evil.test"),
        ("x-forwarded-host", "evil.test"),
        ("forwarded", "host=evil.test"),
    ];
    let resource = env
        .call(
            "GET",
            "/.well-known/oauth-protected-resource",
            &hostile,
            Body::None,
        )
        .await;
    assert_eq!(resource.status, 200);
    assert_eq!(
        resource.json(),
        json!({
            "resource": format!("{ORIGIN}/mcp"), "authorization_servers": [ORIGIN],
            "scopes_supported": ["read", "propose"], "bearer_methods_supported": ["header"]
        })
    );
    let suffix = env
        .call(
            "GET",
            "/.well-known/oauth-protected-resource/mcp",
            &[],
            Body::None,
        )
        .await;
    assert_eq!(suffix.json(), resource.json());
    let server = env
        .call(
            "GET",
            "/.well-known/oauth-authorization-server",
            &hostile,
            Body::None,
        )
        .await;
    assert_eq!(
        server.json(),
        json!({
            "issuer": ORIGIN,
            "authorization_endpoint": format!("{ORIGIN}/oauth/authorize"),
            "token_endpoint": format!("{ORIGIN}/oauth/token"),
            "registration_endpoint": format!("{ORIGIN}/oauth/register"),
            "scopes_supported": ["read", "propose"], "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "authorization_response_iss_parameter_supported": true
        })
    );
    // The challenge, then the flow.
    let challenge = env.mcp(None, "tools/list", json!({})).await;
    assert_eq!(challenge.status, 401);
    assert_eq!(
        challenge.header("www-authenticate"),
        bearer_challenge(ORIGIN, false)
    );
    let client = env.client().await;
    let id = env
        .ask(
            &client,
            &[
                ("state", "s t&a=te%"),
                ("resource", &format!("{ORIGIN}/mcp")),
                ("scope", "read propose"),
            ],
        )
        .await;
    let view = env
        .operator("GET", &format!("{ADMIN}/oauth/requests/{id}"), Body::None)
        .await
        .json();
    assert_eq!(view["client_name"], "Test app");
    assert_eq!(view["redirect_host"], "127.0.0.1");
    assert_eq!(
        (
            view["known_app"].clone(),
            view["unfamiliar"].clone(),
            view["scope_requested"].clone()
        ),
        (Value::Null, json!(true), json!("propose"))
    );
    let decided = env
        .decide(&id, json!({"allow": true, "scope": "read"}))
        .await;
    let redirect = url::Url::parse(decided.json()["redirect"].as_str().unwrap()).unwrap();
    let pairs: BTreeMap<String, String> = redirect
        .query_pairs()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    assert_eq!(pairs["state"], "s t&a=te%", "state is echoed untouched");
    assert_eq!(pairs["iss"], ORIGIN);
    assert_eq!(
        format!(
            "{}://{}:{}{}",
            redirect.scheme(),
            redirect.host_str().unwrap(),
            redirect.port().unwrap(),
            redirect.path()
        ),
        LOOPBACK_APP
    );
    let issued = env.exchange(&client, &pairs["code"]).await;
    assert_eq!(issued.status, 200, "{}", issued.text);
    assert_eq!(issued.header("cache-control"), "no-store");
    assert_eq!(issued.header("pragma"), "no-cache");
    let body = issued.json();
    assert_eq!(
        (
            body["token_type"].clone(),
            body["expires_in"].clone(),
            body["scope"].clone()
        ),
        (json!("Bearer"), json!(3600), json!("read"))
    );
    let access = body["access_token"].as_str().unwrap();
    assert!(access.starts_with("spa_") && access.len() == 47);
    // The connection is a normal agent token: read scope only, and the read tools work.
    let names = env.tool_names(access).await;
    assert!(
        names.contains(&"get_overview".to_string())
            && !names.contains(&"propose_setup".to_string()),
        "{names:?}"
    );
    let overview = env
        .mcp(
            Some(access),
            "tools/call",
            json!({"name": "get_overview", "arguments": {}}),
        )
        .await;
    assert_eq!(
        overview.json()["result"]["isError"],
        false,
        "{}",
        overview.text
    );
    // The same thing the LAN answers.
    let lan_names = {
        let (_, v) = env
            .lan_bearer(
                "POST",
                "/mcp",
                &format!("Bearer {access}"),
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            )
            .await;
        v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(lan_names, names);
    // The list the person sees.
    let (_, listed) = env.lan("GET", "/tokens", Value::Null).await;
    let row = &listed.as_array().unwrap()[0];
    assert_eq!(
        (
            row["source"].clone(),
            row["remote_ok"].clone(),
            row["client_name"].clone()
        ),
        (json!("oauth"), json!(true), json!("Test app"))
    );
    assert!(row["expires_at"].as_i64().unwrap() <= now() + 3600);
}

// ---- 4. registration --------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn registration_refuses_bad_redirects_confidential_clients_and_big_bodies_and_stores_names_inert(
) {
    let env = Env::on().await;
    for bad in [
        "http://claude.ai/api/mcp/auth_callback",
        "https://evil.test/api/mcp/auth_callback",
        "https://claude.ai.evil.com/api/mcp/auth_callback",
        "https://claude.ai/api/mcp/auth_callback/../x",
        "https://user:pw@claude.ai/api/mcp/auth_callback",
        "https://claude.ai/api/mcp/auth_callback#frag",
        "https://claude.ai/api/mcp/auth_callback?x=1",
        "http://localhost.evil.com/callback",
        "javascript:alert(1)",
    ] {
        let answer = env.register(&[bad]).await;
        assert_eq!(
            (answer.status, answer.json()["error"].clone()),
            (400, json!("invalid_redirect_uri")),
            "{bad}"
        );
    }
    let answer = env
        .register(&["https://claude.ai/api/mcp/auth_callback"; 7])
        .await;
    assert_eq!(
        answer.json()["error"],
        "invalid_redirect_uri",
        "seven redirects"
    );
    // (The door allows ten tries a minute, bad ones included: the rest runs on a fresh instance.)
    // Agent harnesses, with the addresses each one really registered in a live test.
    let env = Env::on().await;
    for (app, uris) in [
        ("Claude Code", &["http://localhost:62461/callback"][..]),
        ("Codex", &["http://127.0.0.1:37153/callback"]),
        ("OpenCode", &["http://127.0.0.1:19876/mcp/oauth/callback"]),
        ("Hermes", &["http://127.0.0.1:27890/callback"]),
        ("OpenClaw", &["http://127.0.0.1:8989/oauth/callback"]),
        (
            "Antigravity",
            &["https://antigravity.google/oauth-callback"],
        ),
        (
            "Cursor",
            &[
                "https://www.cursor.com/agents/mcp/oauth/callback",
                "http://localhost:8787/callback",
            ],
        ),
    ] {
        let made = env.register(uris).await;
        assert_eq!(made.status, 201, "{app}: {}", made.text);
        assert_eq!(made.json()["redirect_uris"], json!(uris), "{app}");
    }
    // One address that is not allowed beside one that is (VS Code): only the allowed one is kept, and only it works.
    let mixed = env
        .register(&["https://vscode.dev/redirect", "http://127.0.0.1:33418/"])
        .await;
    assert_eq!(mixed.status, 201, "{}", mixed.text);
    assert_eq!(
        mixed.json()["redirect_uris"],
        json!(["http://127.0.0.1:33418/"])
    );
    let client = mixed.json()["client_id"].as_str().unwrap().to_string();
    let refused = env
        .authorize(&Env::query(&client, &[]).replace(
            &url::form_urlencoded::byte_serialize(LOOPBACK_APP.as_bytes()).collect::<String>(),
            "https%3A%2F%2Fvscode.dev%2Fredirect",
        ))
        .await;
    assert_eq!(refused.status, 400, "the dropped address is never used");
    // Gemini registers six Google relay addresses for one app: all accepted, and the page names it.
    let env = Env::on().await;
    let google: Vec<String> = ["oauth-redirect", "oauth-redirect-sandbox", "oauth-redirect-test"]
        .iter()
        .flat_map(|host| {
            ["r", "a"].map(|kind| {
                format!("https://{host}.googleusercontent.com/{kind}/user_bound_custom-mcp-eb981b65bf6db3a42d519743")
            })
        })
        .collect();
    let refs: Vec<&str> = google.iter().map(String::as_str).collect();
    let answer = env.register(&refs).await;
    assert_eq!(answer.status, 201, "{}", answer.text);
    let env = Env::on().await;
    let answer = env
        .call("POST", "/oauth/register", &[], Body::Json(json!({"redirect_uris": [LOOPBACK_APP], "token_endpoint_auth_method": "client_secret_basic"})))
        .await;
    assert_eq!(
        (answer.status, answer.json()["error"].clone()),
        (400, json!("invalid_client_metadata"))
    );
    let big = env
        .call(
            "POST",
            "/oauth/register",
            &[],
            Body::Json(json!({"redirect_uris": [LOOPBACK_APP], "client_name": "x".repeat(5000)})),
        )
        .await;
    assert_eq!(big.status, 413);
    let form = env
        .call(
            "POST",
            "/oauth/register",
            &[],
            Body::Form("redirect_uris=x".into()),
        )
        .await;
    assert_eq!(form.status, 400);
    // The known apps and a loopback address register; a hostile name is stored inert and capped.
    let hostile = format!("\u{7}<img src=x onerror=alert(1)>{}", "x".repeat(300));
    let made = env
        .call(
            "POST",
            "/oauth/register",
            &[],
            Body::Json(json!({
                "client_name": hostile, "redirect_uris": [
                    "https://claude.ai/api/mcp/auth_callback",
                    "https://chatgpt.com/connector_platform_oauth_redirect",
                    "https://chatgpt.com/connector/oauth/abc_123-X",
                ]
            })),
        )
        .await;
    assert_eq!(made.status, 201, "{}", made.text);
    let body = made.json();
    assert!(body.get("client_secret").is_none());
    assert!(body["client_name"].as_str().unwrap().chars().count() <= 80);
    assert!(!body["client_name"].as_str().unwrap().contains('\u{7}'));
    assert_eq!(body["token_endpoint_auth_method"], "none");
    // A person can add one exact https address; nothing wider.
    let (code, _) = env
        .lan(
            "PUT",
            "/oauth/redirect-allow",
            json!({"uris": ["https://app.example.com/oauth/cb"]}),
        )
        .await;
    assert_eq!(code, 200);
    assert_eq!(
        env.register(&["https://app.example.com/oauth/cb"])
            .await
            .status,
        201
    );
    for bad in [
        json!(["http://app.example.com/cb"]),
        json!(["https://*.example.com/cb"]),
        json!(["https://a.example.com/cb?x=1"]),
        json!(["https://u@a.example.com/cb"]),
        json!(["https://a.example.com/cb#f"]),
        json!((0..6)
            .map(|n| format!("https://a{n}.example.com/cb"))
            .collect::<Vec<_>>()),
    ] {
        let (code, _) = env
            .lan("PUT", "/oauth/redirect-allow", json!({"uris": bad}))
            .await;
        assert_eq!(code, 422, "{bad}");
    }
}

/// The web version of an app StagePilot does not know: refused with words a person can act on, connected once a person
/// added its exact address, refused again once it is removed.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_web_app_is_told_where_its_address_is_added_and_connects_only_while_it_is_listed(
) {
    const WEB_APP: &str = "https://app.example.com/mcp/oauth/callback";
    const REFUSED: &str = "This app's return address is not allowed. A person can add it in the StagePilot dashboard on the computer or local network: StagePilot configuration > Model context protocol access > Webpage AI Plugin > Other app addresses.";
    let env = Env::on().await;
    let refused = |answer: Answer| {
        assert_eq!(answer.status, 400, "{}", answer.text);
        assert_eq!(
            answer.json(),
            json!({"error": "invalid_redirect_uri", "error_description": REFUSED})
        );
    };
    refused(env.register(&[WEB_APP]).await);
    // Nothing the app sent comes back, whatever it sent.
    refused(
        env.register(&["https://evil.example.com/<b>spa_canary</b>\u{7}"])
            .await,
    );

    let (code, saved) = env
        .lan("PUT", "/oauth/redirect-allow", json!({"uris": [WEB_APP]}))
        .await;
    assert_eq!((code, saved), (200, json!({"redirect_allow": [WEB_APP]})));
    let (_, summary) = env.lan("GET", "/oauth", Value::Null).await;
    assert_eq!(summary["redirect_allow"], json!([WEB_APP]));
    // Exactly that address: not a neighbour of it.
    refused(
        env.register(&["https://app.example.com/mcp/oauth/callback2"])
            .await,
    );
    let made = env.register(&[WEB_APP]).await;
    assert_eq!(made.status, 201, "{}", made.text);
    assert_eq!(made.json()["redirect_uris"], json!([WEB_APP]));
    let client = made.json()["client_id"].as_str().unwrap().to_string();

    let encoded =
        |uri: &str| -> String { url::form_urlencoded::byte_serialize(uri.as_bytes()).collect() };
    let query = Env::query(&client, &[]).replace(&encoded(LOOPBACK_APP), &encoded(WEB_APP));
    let asked = env.authorize(&query).await;
    assert_eq!(asked.status, 302, "{}", asked.text);
    let id = asked
        .header("location")
        .strip_prefix("/?connect=")
        .expect("the consent address")
        .to_string();
    // The Allow screen does not vouch for it: no known name, and the host in plain view.
    let view = env
        .operator("GET", &format!("{ADMIN}/oauth/requests/{id}"), Body::None)
        .await
        .json();
    assert_eq!(
        (
            view["known_app"].clone(),
            view["unfamiliar"].clone(),
            view["redirect_host"].clone()
        ),
        (Value::Null, json!(true), json!("app.example.com"))
    );
    let decided = env
        .decide(&id, json!({"allow": true, "scope": "read"}))
        .await;
    assert_eq!(decided.status, 200, "{}", decided.text);
    let back = decided.json()["redirect"].as_str().unwrap().to_string();
    assert!(back.starts_with(&format!("{WEB_APP}?")), "{back}");
    let (_, pairs) = query_of(&back);
    let issued = env
        .token(&[
            ("grant_type", "authorization_code"),
            ("client_id", &client),
            ("code", &pairs["code"]),
            ("redirect_uri", WEB_APP),
            ("code_verifier", VERIFIER),
            ("resource", &format!("{ORIGIN}/mcp")),
        ])
        .await;
    assert_eq!(issued.status, 200, "{}", issued.text);
    let issued = issued.json();
    let names = env
        .tool_names(issued["access_token"].as_str().unwrap())
        .await;
    assert!(names.contains(&"get_overview".to_string()), "{names:?}");

    let (code, saved) = env
        .lan("PUT", "/oauth/redirect-allow", json!({"uris": []}))
        .await;
    assert_eq!((code, saved), (200, json!({"redirect_allow": []})));
    refused(env.register(&[WEB_APP]).await);
    // The app that registered before cannot start another sign-in either, and is not sent anywhere.
    let again = env.authorize(&query).await;
    assert_eq!(
        (again.status, again.header("location")),
        (400, String::new())
    );
    // The connection a person already allowed is not cut by this (the dashboard says so): Revoke MCP Access does that.
    let renewed = env
        .refresh(&client, issued["refresh_token"].as_str().unwrap())
        .await;
    assert_eq!(renewed.status, 200, "{}", renewed.text);
}

#[tokio::test(flavor = "multi_thread")]
async fn registration_is_throttled_and_the_table_is_bounded_and_purged() {
    let env = Env::on().await;
    for n in 0..10 {
        assert_eq!(env.register(&[LOOPBACK_APP]).await.status, 201, "{n}");
    }
    let eleventh = env.register(&[LOOPBACK_APP]).await;
    assert_eq!(eleventh.status, 429, "10 per minute");
    assert_eq!(eleventh.json()["error"], "temporarily_unavailable");
    assert_eq!(eleventh.header("retry-after"), "60");
    // The table: fifty; then the oldest app nobody approved gives way; one with a grant is never evicted.
    let env = Env::on().await;
    let granted = env.connect("read").await;
    let t = now();
    let fillers: Vec<String> = (0..49)
        .map(|_| {
            env.db
                .oauth_register("filler", &[LOOPBACK_APP.to_string()], t)
                .unwrap()
                .client_id
        })
        .collect();
    let added = env.register(&[LOOPBACK_APP]).await;
    assert_eq!(added.status, 201, "the 51st: {}", added.text);
    let known = |id: &str| env.db.oauth_client(id).unwrap().is_some();
    assert!(!known(&fillers[0]) && known(&fillers[1]) && known(&fillers[48]));
    assert!(known(added.json()["client_id"].as_str().unwrap()));
    assert_eq!(env.db.oauth_summary(t).unwrap().clients, 50);
    // Make room by age: fillers created more than a day ago are never-used and go.
    let env2 = Env::on().await;
    let granted2 = env2.connect("read").await;
    for _ in 0..49 {
        env2.db
            .oauth_register("filler", &[LOOPBACK_APP.to_string()], t - 2 * 86_400)
            .unwrap();
    }
    assert_eq!(
        env2.register(&[LOOPBACK_APP]).await.status,
        201,
        "purged, then registered"
    );
    assert!(
        env2.db.oauth_client(&granted2.client).unwrap().is_some(),
        "a client with a grant stays"
    );
    assert!(env.db.oauth_client(&granted.client).unwrap().is_some());
}

// ---- 5. authorize -----------------------------------------------------------------------------------------

fn query_of(location: &str) -> (String, BTreeMap<String, String>) {
    let parsed = url::Url::parse(location).unwrap();
    (
        format!(
            "{}://{}:{}{}",
            parsed.scheme(),
            parsed.host_str().unwrap_or(""),
            parsed.port().unwrap_or(0),
            parsed.path()
        ),
        parsed
            .query_pairs()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn authorize_never_redirects_for_an_unknown_client_or_a_redirect_that_is_not_registered() {
    let env = Env::on().await;
    let client = env.client().await;
    let base = |c: &str, redirect: &str| {
        let mut q = url::form_urlencoded::Serializer::new(String::new());
        q.append_pair("response_type", "code")
            .append_pair("client_id", c)
            .append_pair("redirect_uri", redirect)
            .append_pair("code_challenge", CHALLENGE)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", "x");
        q.finish()
    };
    for query in [
        base(&"0".repeat(32), LOOPBACK_APP),
        base("not-a-client", LOOPBACK_APP),
        base(&client, "http://127.0.0.1:41234/other"),
        base(&client, "http://localhost:41234/callback"),
        base(&client, "https://evil.test/callback"),
        base(&client, "http://127.0.0.1:41234/callback/"),
        base(&client, ""),
        format!(
            "{}&redirect_uri=https%3A%2F%2Fevil.test%2Fx",
            base(&client, LOOPBACK_APP)
        ),
        format!(
            "{}&client_id={}",
            base(&client, LOOPBACK_APP),
            "0".repeat(32)
        ),
        "response_type=code".to_string(),
        String::new(),
    ] {
        let answer = env.authorize(&query).await;
        assert_eq!(answer.status, 400, "{query}: {}", answer.text);
        // A registration StagePilot no longer has says what to do about it; any other bad request stays the plain page.
        if !query.contains(&client)
            && (query.contains(&"0".repeat(32)) || query.contains("not-a-client"))
        {
            assert!(answer.text.contains("add it again"), "{}", answer.text);
        }
        assert!(
            answer.headers.get("location").is_none(),
            "no redirect: {query}"
        );
        assert!(answer.header("content-type").starts_with("text/html"));
        assert!(
            !answer.text.contains(&client) && !answer.text.contains("evil"),
            "nothing is echoed"
        );
    }
    // A loopback client may use another port.
    let moved = env
        .authorize(&Env::query(&client, &[]).replace("41234", "55555"))
        .await;
    assert_eq!(moved.status, 302);
    // The oversize query is refused before anything runs.
    let long = env
        .authorize(&format!(
            "{}&pad={}",
            Env::query(&client, &[]),
            "a".repeat(5000)
        ))
        .await;
    assert_eq!(long.status, 414);
}

#[tokio::test(flavor = "multi_thread")]
async fn authorize_errors_after_a_valid_redirect_go_back_with_state_and_iss_and_pkce_is_s256_only()
{
    let env = Env::on().await;
    let client = env.client().await;
    let cases: Vec<(&str, String, &str)> = vec![
        ("plain", Env::query(&client, &[("code_challenge_method", "plain")]).replace("code_challenge_method=S256&", ""), "invalid_request"),
        ("missing challenge", format!("response_type=code&client_id={client}&redirect_uri={}&code_challenge_method=S256&state=zz", url::form_urlencoded::byte_serialize(LOOPBACK_APP.as_bytes()).collect::<String>()), "invalid_request"),
        ("bad challenge", Env::query(&client, &[]).replace(CHALLENGE, "short"), "invalid_request"),
        ("no method", Env::query(&client, &[]).replace("&code_challenge_method=S256", ""), "invalid_request"),
        ("wrong resource", Env::query(&client, &[("resource", "https://other.test/mcp")]), "invalid_target"),
        ("unknown scope", Env::query(&client, &[("scope", "read admin")]), "invalid_scope"),
        ("bad response type", Env::query(&client, &[]).replace("response_type=code", "response_type=token"), "unsupported_response_type"),
    ];
    for (what, query, error) in cases {
        let query = if query.contains("state=") {
            query
        } else {
            format!("{query}&state=keep-me")
        };
        let answer = env.authorize(&query).await;
        assert_eq!(answer.status, 302, "{what}: {}", answer.text);
        let (to, pairs) = query_of(&answer.header("location"));
        assert_eq!(to, LOOPBACK_APP, "{what}");
        assert_eq!(pairs["error"], error, "{what}");
        assert_eq!(pairs["iss"], ORIGIN, "{what}: iss on an error redirect");
        assert!(
            pairs["state"] == "keep-me" || pairs["state"] == "zz",
            "{what}: state echoed"
        );
    }
    // Gemini sends a 1,155-character state: a good request with it waits for a person, and an error comes back with it in full.
    let gemini = "G".repeat(1155);
    let waits = env
        .authorize(&Env::query(&client, &[("state", &gemini)]))
        .await;
    assert_eq!(waits.status, 302);
    assert!(waits.header("location").starts_with("/?connect="));
    let answer = env
        .authorize(&Env::query(
            &client,
            &[("state", &gemini), ("scope", "bogus")],
        ))
        .await;
    let (_, pairs) = query_of(&answer.header("location"));
    assert_eq!(pairs["error"], "invalid_scope");
    assert_eq!(pairs["state"], gemini, "a long state is echoed in full");
    // A state that is too long is refused (and not echoed).
    let answer = env
        .authorize(&Env::query(&client, &[("state", &"s".repeat(2100))]))
        .await;
    let (_, pairs) = query_of(&answer.header("location"));
    assert_eq!(pairs["error"], "invalid_request");
    assert!(!pairs.contains_key("state"));
    // A good request waits for a person; nothing is issued by asking.
    let ok = env
        .authorize(&Env::query(&client, &[("state", "abc"), ("scope", "read")]))
        .await;
    assert_eq!(ok.status, 302);
    assert!(ok.header("location").starts_with("/?connect="));
    assert_eq!(env.db.oauth_summary(now()).unwrap().grants, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn decisions_are_once_bounded_by_scope_by_time_by_count_and_never_by_a_viewer() {
    let env = Env::on().await;
    let client = env.client().await;
    // A request for `read` cannot be turned into `propose`.
    let id = env.ask(&client, &[("scope", "read")]).await;
    let up = env
        .decide(&id, json!({"allow": true, "scope": "propose"}))
        .await;
    assert_eq!(up.status, 400, "{}", up.text);
    // A viewer cannot read or decide it; no session cannot read it.
    for (method, path, body) in [
        ("GET", format!("{ADMIN}/oauth/requests/{id}"), Body::None),
        (
            "POST",
            format!("{ADMIN}/oauth/requests/{id}/decision"),
            Body::Json(json!({"allow": true})),
        ),
    ] {
        assert_eq!(
            env.as_session(&env.viewer, method, &path, body)
                .await
                .status,
            403
        );
    }
    assert_eq!(
        env.call(
            "POST",
            &format!("{ADMIN}/oauth/requests/{id}/decision"),
            &[("origin", ORIGIN)],
            Body::Json(json!({"allow": true}))
        )
        .await
        .status,
        401
    );
    // A deny answers `access_denied` with state and iss; deciding twice is refused.
    let denied = env.decide(&id, json!({"allow": false})).await;
    let (_, pairs) = query_of(denied.json()["redirect"].as_str().unwrap());
    assert_eq!(
        (pairs["error"].as_str(), pairs["iss"].as_str()),
        ("access_denied", ORIGIN)
    );
    assert_eq!(env.decide(&id, json!({"allow": true})).await.status, 409);
    assert_eq!(
        env.operator("GET", &format!("{ADMIN}/oauth/requests/{id}"), Body::None)
            .await
            .status,
        404
    );
    // An unknown id, an id with the wrong shape, an unknown field.
    assert_eq!(
        env.decide(&"0".repeat(32), json!({"allow": true}))
            .await
            .status,
        404
    );
    let id2 = env.ask(&client, &[]).await;
    assert_eq!(
        env.decide(&id2, json!({"allow": true, "extra": 1}))
            .await
            .status,
        400
    );
    // Ten may wait; the eleventh is told to try later (through its own redirect); a lapsed one makes room.
    let env = Env::on().await;
    let mut seen = Vec::new();
    for _ in 0..10 {
        // One waiting question for each app, so ten places need ten apps.
        let app = env
            .db
            .oauth_register("App", &[LOOPBACK_APP.to_string()], now())
            .unwrap()
            .client_id;
        seen.push(env.ask(&app, &[]).await);
    }
    let client = env
        .db
        .oauth_register("App", &[LOOPBACK_APP.to_string()], now())
        .unwrap()
        .client_id;
    let eleventh = env.authorize(&Env::query(&client, &[("state", "q")])).await;
    let (_, pairs) = query_of(&eleventh.header("location"));
    assert_eq!(
        (pairs["error"].as_str(), pairs["state"].as_str()),
        ("temporarily_unavailable", "q")
    );
    // Requests last ten minutes: one made ten minutes ago is gone.
    let env = Env::on().await;
    let c = env
        .db
        .oauth_register("Old", &[LOOPBACK_APP.to_string()], now() - 700)
        .unwrap();
    let pk = env.db.oauth_client(&c.client_id).unwrap().unwrap().pk;
    let old = env
        .db
        .oauth_start(
            pk,
            LOOPBACK_APP,
            CHALLENGE,
            None,
            Scope::Read,
            None,
            ORIGIN,
            now() - 700,
        )
        .unwrap();
    assert_eq!(
        env.decide(&old, json!({"allow": true})).await.status,
        410,
        "a lapsed request cannot be decided"
    );
    let gone = env
        .db
        .oauth_start(
            pk,
            LOOPBACK_APP,
            CHALLENGE,
            None,
            Scope::Read,
            None,
            ORIGIN,
            now() - 590,
        )
        .unwrap();
    assert_eq!(
        env.decide(&gone, json!({"allow": true})).await.status,
        200,
        "still within ten minutes"
    );
}

// ---- 6. token ------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_token_door_wants_the_right_verifier_redirect_client_and_a_form() {
    let env = Env::on().await;
    let client = env.client().await;
    let wrong_verifier = "a".repeat(43);
    let grant = |code: &str, extra: (&str, &str)| {
        let mut pairs = vec![
            ("grant_type", "authorization_code"),
            ("client_id", client.as_str()),
            ("code", code),
            ("redirect_uri", LOOPBACK_APP),
            ("code_verifier", VERIFIER),
        ];
        pairs.retain(|(k, _)| *k != extra.0);
        pairs.push(extra);
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<Vec<_>>()
    };
    let other = env.client().await;
    for (what, extra) in [
        ("verifier", ("code_verifier", wrong_verifier.as_str())),
        (
            "redirect",
            ("redirect_uri", "http://127.0.0.1:41234/elsewhere"),
        ),
        ("client", ("client_id", other.as_str())),
        ("resource", ("resource", "https://other.test/mcp")),
    ] {
        let code = env.code(&client, &[], "read").await;
        let pairs = grant(&code, extra);
        let answer = env
            .token(
                &pairs
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect::<Vec<_>>(),
            )
            .await;
        assert_eq!(answer.status, 400, "{what}: {}", answer.text);
        assert_eq!(
            answer.json()["error"],
            if what == "resource" {
                "invalid_target"
            } else {
                "invalid_grant"
            },
            "{what}"
        );
        // The code is spent by the wrong try (but not by an early refusal like a wrong resource).
        if what != "resource" {
            assert_eq!(
                env.exchange(&client, &code).await.json()["error"],
                "invalid_grant",
                "{what}: burned"
            );
        }
    }
    // Wrong shapes: JSON, no content type, missing parts, unknown grant type, duplicate parameters.
    let json_body = env
        .call(
            "POST",
            "/oauth/token",
            &[],
            Body::Json(json!({"grant_type": "authorization_code"})),
        )
        .await;
    assert_eq!(
        (json_body.status, json_body.json()["error"].clone()),
        (400, json!("invalid_request"))
    );
    let none = env.call("POST", "/oauth/token", &[], Body::None).await;
    assert_eq!(none.json()["error"], "invalid_request");
    let missing = env
        .token(&[("grant_type", "authorization_code"), ("client_id", &client)])
        .await;
    assert_eq!(missing.json()["error"], "invalid_request");
    let unknown = env.token(&[("grant_type", "password")]).await;
    assert_eq!(unknown.json()["error"], "unsupported_grant_type");
    let dup = env
        .call(
            "POST",
            "/oauth/token",
            &[],
            Body::Form(format!(
                "grant_type=refresh_token&client_id={client}&client_id={client}&refresh_token=x"
            )),
        )
        .await;
    assert_eq!(dup.json()["error"], "invalid_request");
    let unknown_client = env
        .token(&[
            ("grant_type", "refresh_token"),
            ("client_id", &"0".repeat(32)),
            ("refresh_token", "x"),
        ])
        .await;
    assert_eq!(
        (
            unknown_client.status,
            unknown_client.json()["error"].clone()
        ),
        (401, json!("invalid_client"))
    );
    let big = env
        .call(
            "POST",
            "/oauth/token",
            &[],
            Body::Form(format!("grant_type=x&pad={}", "a".repeat(9000))),
        )
        .await;
    assert_eq!(big.status, 413);
    // Every refusal is RFC-shaped and not cached.
    for answer in [&json_body, &none, &missing, &unknown, &unknown_client] {
        assert_eq!(answer.header("cache-control"), "no-store");
        assert_eq!(answer.header("pragma"), "no-cache");
        let body = answer.json();
        assert!(body["error"].is_string() && body["error_description"].is_string());
        assert_eq!(
            body.as_object().unwrap().len(),
            2,
            "no other fields: nothing is echoed"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_works_once_and_using_it_again_ends_the_connection_it_made() {
    let env = Env::on().await;
    let client = env.client().await;
    let code = env.code(&client, &[], "propose").await;
    let first = env.exchange(&client, &code).await;
    assert_eq!(first.status, 200);
    let access = first.json()["access_token"].as_str().unwrap().to_string();
    assert_eq!(
        env.mcp(Some(&access), "tools/list", json!({})).await.status,
        200
    );
    let second = env.exchange(&client, &code).await;
    assert_eq!(
        (second.status, second.json()["error"].clone()),
        (400, json!("invalid_grant"))
    );
    assert_eq!(
        env.mcp(Some(&access), "tools/list", json!({})).await.status,
        401,
        "the connection it produced is gone"
    );
    assert_eq!(
        env.refresh(&client, first.json()["refresh_token"].as_str().unwrap())
            .await
            .json()["error"],
        "invalid_grant"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_simultaneous_requests_with_one_code_get_exactly_one_connection() {
    let env = Arc::new(Env::on().await);
    let client = env.client().await;
    for _ in 0..2 {
        let code = env.code(&client, &[], "read").await;
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                let (env, client, code) = (env.clone(), client.clone(), code.clone());
                tokio::spawn(async move { env.exchange(&client, &code).await.status })
            })
            .collect();
        let mut wins = 0;
        for task in tasks {
            if task.await.unwrap() == 200 {
                wins += 1;
            }
        }
        assert_eq!(wins, 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_tokens_rotate_and_a_reused_one_ends_the_whole_family() {
    let env = Env::on().await;
    let conn = env.connect("propose").await;
    let second = env.refresh(&conn.client, &conn.refresh).await;
    assert_eq!(second.status, 200, "{}", second.text);
    let body = second.json();
    let (access2, refresh2) = (
        body["access_token"].as_str().unwrap().to_string(),
        body["refresh_token"].as_str().unwrap().to_string(),
    );
    assert_ne!(refresh2, conn.refresh);
    assert_eq!(
        env.mcp(Some(&conn.access), "tools/list", json!({}))
            .await
            .status,
        401,
        "the old access token died"
    );
    assert_eq!(
        env.mcp(Some(&access2), "tools/list", json!({}))
            .await
            .status,
        200
    );
    let third = env.refresh(&conn.client, &refresh2).await.json();
    let (access3, refresh3) = (
        third["access_token"].as_str().unwrap().to_string(),
        third["refresh_token"].as_str().unwrap().to_string(),
    );
    // An old refresh token comes back: the family is revoked.
    let replay = env.refresh(&conn.client, &conn.refresh).await;
    assert_eq!(
        (replay.status, replay.json()["error"].clone()),
        (400, json!("invalid_grant"))
    );
    assert_eq!(
        env.mcp(Some(&access3), "tools/list", json!({}))
            .await
            .status,
        401
    );
    assert_eq!(
        env.refresh(&conn.client, &refresh3).await.json()["error"],
        "invalid_grant"
    );
    // Another client's refresh token is not honoured.
    let one = env.connect("read").await;
    let two = env.connect("read").await;
    assert_eq!(
        env.refresh(&two.client, &one.refresh).await.json()["error"],
        "invalid_grant"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn expiry_codes_after_a_minute_access_after_an_hour_refresh_after_thirty_days() {
    let env = Env::on().await;
    let t = now();
    // A code made 90 seconds ago.
    let made = env
        .db
        .oauth_register("Late", &[LOOPBACK_APP.to_string()], t - 100)
        .unwrap();
    let client = env.db.oauth_client(&made.client_id).unwrap().unwrap();
    let id = env
        .db
        .oauth_start(
            client.pk,
            LOOPBACK_APP,
            CHALLENGE,
            None,
            Scope::Read,
            None,
            ORIGIN,
            t - 100,
        )
        .unwrap();
    let code = env
        .db
        .oauth_decide(&id, true, None, "u", t - 90)
        .unwrap()
        .code
        .unwrap();
    assert_eq!(
        env.exchange(&made.client_id, &code).await.json()["error"],
        "invalid_grant",
        "a code lives 60 seconds"
    );
    // An access token issued two hours ago, a refresh token issued 31 days ago.
    for (age, expect_refresh) in [(2 * 3600, true), (31 * 86400, false)] {
        let id = env
            .db
            .oauth_start(
                client.pk,
                LOOPBACK_APP,
                CHALLENGE,
                None,
                Scope::Propose,
                None,
                ORIGIN,
                t - age,
            )
            .unwrap();
        let code = env
            .db
            .oauth_decide(&id, true, None, "u", t - age)
            .unwrap()
            .code
            .unwrap();
        let issued = env
            .db
            .oauth_exchange(
                &CodeGrant {
                    code: &code,
                    client_id: &made.client_id,
                    redirect_uri: LOOPBACK_APP,
                    verifier: VERIFIER,
                    resource: None,
                },
                t - age,
            )
            .unwrap();
        assert_eq!(
            env.mcp(Some(&issued.access_token), "tools/list", json!({}))
                .await
                .status,
            401,
            "an access token lasts one hour"
        );
        let refreshed = env.refresh(&made.client_id, &issued.refresh_token).await;
        assert_eq!(
            refreshed.status == 200,
            expect_refresh,
            "{age}: {}",
            refreshed.text
        );
        if expect_refresh {
            let body = refreshed.json();
            assert_eq!(
                env.mcp(
                    Some(body["access_token"].as_str().unwrap()),
                    "tools/list",
                    json!({})
                )
                .await
                .status,
                200
            );
        }
    }
}

/// A token request as the tunnel client sends it: the caller's address in `CF-Connecting-IP`.
async fn token_from(env: &Env, address: Option<&str>, pairs: &[(&str, &str)]) -> Answer {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        form.append_pair(key, value);
    }
    let headers: Vec<(&str, &str)> = address
        .map(|a| ("cf-connecting-ip", a))
        .into_iter()
        .collect();
    env.call("POST", "/oauth/token", &headers, Body::Form(form.finish()))
        .await
}

fn refresh_pairs<'a>(client: &'a str, refresh: &'a str) -> [(&'a str, &'a str); 3] {
    [
        ("grant_type", "refresh_token"),
        ("client_id", client),
        ("refresh_token", refresh),
    ]
}

fn failures_written(env: &Env) -> usize {
    env.db
        .audit(now(), 500)
        .unwrap()
        .iter()
        .filter(|row| row.tool == "oauth_token" && row.status == 400)
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_attempts_write_only_so_much_and_never_lock_out_a_caller_with_a_valid_token() {
    let env = Env::on().await;
    let client = env.client().await;
    let bad = "A".repeat(43);
    // Far more failures than the old failure budget (10 a minute), from many sources and from one.
    for n in 0..30 {
        let from = format!("198.51.100.{}", 100 + n);
        let answer = token_from(&env, Some(&from), &refresh_pairs(&client, &bad)).await;
        assert_eq!(
            (answer.status, answer.json()["error"].clone()),
            (400, json!("invalid_grant")),
            "failure {n} is answered like the first"
        );
    }
    for n in 0..50 {
        let answer = token_from(&env, Some("198.51.100.1"), &refresh_pairs(&client, &bad)).await;
        // The flooding source runs out of ITS share (429) but is never answered with anything about others.
        assert!(
            matches!(answer.status, 400 | 429),
            "request {n}: {}",
            answer.status
        );
    }
    assert_eq!(
        failures_written(&env),
        10,
        "the failure budget limits what is written, not who is answered"
    );
    // Valid callers: from another source key, from the shared bucket (no header), and a good code.
    let one = env.connect("propose").await;
    let two = env.connect("read").await;
    let ok = token_from(
        &env,
        Some("198.51.100.2"),
        &refresh_pairs(&one.client, &one.refresh),
    )
    .await;
    assert_eq!(ok.status, 200, "{}", ok.text);
    let ok = token_from(&env, None, &refresh_pairs(&two.client, &two.refresh)).await;
    assert_eq!(ok.status, 200, "{}", ok.text);
    let client = env.client().await;
    let code = env.code(&client, &[], "read").await;
    assert_eq!(env.exchange(&client, &code).await.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_noisy_source_runs_out_of_its_own_share_and_the_shared_bucket_is_its_own() {
    let env = Env::on().await;
    let conn = env.connect("propose").await;
    let bad = "A".repeat(43);
    let mut statuses = Vec::new();
    for _ in 0..25 {
        statuses.push(
            token_from(
                &env,
                Some("198.51.100.1"),
                &refresh_pairs(&conn.client, &bad),
            )
            .await
            .status,
        );
    }
    assert_eq!(statuses.iter().filter(|s| **s == 400).count(), 20);
    assert_eq!(statuses.iter().filter(|s| **s == 429).count(), 5);
    // The same source, even with a valid token, waits for its next minute: that is its own share.
    let held = token_from(
        &env,
        Some("198.51.100.1"),
        &refresh_pairs(&conn.client, &conn.refresh),
    )
    .await;
    assert_eq!(held.status, 429);
    // A malformed or absent address is the shared bucket, which that source did not touch.
    for odd in ["", "not-an-address", "1.2.3.4, 5.6.7.8"] {
        let answer = token_from(&env, Some(odd), &refresh_pairs(&conn.client, &bad)).await;
        assert_eq!(answer.status, 400, "{odd:?} goes to the shared bucket");
    }
    let ok = token_from(
        &env,
        Some("198.51.100.2"),
        &refresh_pairs(&conn.client, &conn.refresh),
    )
    .await;
    assert_eq!(ok.status, 200, "{}", ok.text);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_app_cannot_hold_the_waiting_places_and_its_new_question_replaces_the_old() {
    let env = Env::on().await;
    let app = env.client().await;
    let first = env.ask(&app, &[]).await;
    let second = env.ask(&app, &[]).await;
    assert_ne!(first, second);
    let (gone, _) = env
        .lan("GET", &format!("/oauth/requests/{first}"), Value::Null)
        .await;
    assert_eq!(gone, 404, "the old question is gone");
    let late = env
        .decide(&first, json!({"allow": true, "scope": "read"}))
        .await;
    assert_eq!(late.status, 404);
    let (seen, view) = env
        .lan("GET", &format!("/oauth/requests/{second}"), Value::Null)
        .await;
    assert_eq!(seen, 200, "{view}");
    for _ in 0..25 {
        env.ask(&app, &[]).await;
    }
    let other = env.client().await;
    env.ask(&other, &[]).await;
    let (_, summary) = env.lan("GET", "/oauth", Value::Null).await;
    assert_eq!(
        summary["pending_requests"], 2,
        "one waiting question for each app"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_token_sent_again_right_after_a_lost_answer_keeps_the_connection_but_not_after_the_new_one_was_used(
) {
    let env = Env::on().await;
    let conn = env.connect("propose").await;
    let second = env.refresh(&conn.client, &conn.refresh).await.json();
    let (access2, refresh2) = (
        second["access_token"].as_str().unwrap().to_string(),
        second["refresh_token"].as_str().unwrap().to_string(),
    );
    // The app never saw that answer and asks again with the old token.
    let retry = env.refresh(&conn.client, &conn.refresh).await;
    assert_eq!(
        (retry.status, retry.json()["error"].clone()),
        (400, json!("invalid_grant"))
    );
    assert_eq!(
        env.mcp(Some(&access2), "tools/list", json!({}))
            .await
            .status,
        200,
        "the connection was not ended"
    );
    // The new refresh token is used. Now the old one coming back means a copy: the connection ends.
    let third = env.refresh(&conn.client, &refresh2).await;
    assert_eq!(third.status, 200, "{}", third.text);
    let access3 = third.json()["access_token"].as_str().unwrap().to_string();
    let replay = env.refresh(&conn.client, &conn.refresh).await;
    assert_eq!(replay.status, 400);
    assert_eq!(
        env.mcp(Some(&access3), "tools/list", json!({}))
            .await
            .status,
        401,
        "ended"
    );
}

// ---- 7. /mcp over the remote door ----------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_remote_mcp_challenge_is_exact_and_identical_for_missing_bad_expired_and_revoked_tokens(
) {
    let env = Env::on().await;
    let conn = env.connect("propose").await;
    // expired
    let t = now();
    let made = env
        .db
        .oauth_register("Old", &[LOOPBACK_APP.to_string()], t - 8000)
        .unwrap();
    let client = env.db.oauth_client(&made.client_id).unwrap().unwrap();
    let id = env
        .db
        .oauth_start(
            client.pk,
            LOOPBACK_APP,
            CHALLENGE,
            None,
            Scope::Read,
            None,
            ORIGIN,
            t - 8000,
        )
        .unwrap();
    let code = env
        .db
        .oauth_decide(&id, true, None, "u", t - 8000)
        .unwrap()
        .code
        .unwrap();
    let expired = env
        .db
        .oauth_exchange(
            &CodeGrant {
                code: &code,
                client_id: &made.client_id,
                redirect_uri: LOOPBACK_APP,
                verifier: VERIFIER,
                resource: None,
            },
            t - 8000,
        )
        .unwrap()
        .access_token;
    // revoked
    let revoked = env.connect("read").await;
    let (_, listed) = env.lan("GET", "/tokens", Value::Null).await;
    let revoked_id = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["client_name"] == "Test app" && row["scopes"] == json!(["read"]))
        .unwrap()["id"]
        .clone();
    let (code, _) = env
        .lan("DELETE", &format!("/tokens/{revoked_id}"), Value::Null)
        .await;
    assert_eq!(code, 204);
    let bad = format!("spa_{}", "A".repeat(43));
    let mut bodies = Vec::new();
    // No bearer at all: the pointer only.
    let none = env.mcp(None, "tools/list", json!({})).await;
    assert_eq!(none.status, 401);
    assert_eq!(
        none.header("www-authenticate"),
        bearer_challenge(ORIGIN, false)
    );
    bodies.push(none.text.clone());
    for (what, token) in [
        ("unknown", bad.as_str()),
        ("expired", expired.as_str()),
        ("revoked", revoked.access.as_str()),
        ("malformed", "nonsense"),
    ] {
        let answer = env.mcp(Some(token), "tools/list", json!({})).await;
        assert_eq!(answer.status, 401, "{what}");
        assert_eq!(
            answer.header("www-authenticate"),
            bearer_challenge(ORIGIN, true),
            "{what}"
        );
        bodies.push(answer.text.clone());
    }
    assert!(
        bodies.windows(2).all(|pair| pair[0] == pair[1]),
        "identical bodies, no oracle: {bodies:?}"
    );
    // A good one still works.
    assert_eq!(
        env.mcp(Some(&conn.access), "tools/list", json!({}))
            .await
            .status,
        200
    );
}

/// An `/mcp` call the way the tunnel delivers it: the TCP peer is the local tunnel client, the real caller is in
/// `CF-Connecting-IP`.
async fn mcp_from(env: &Env, from: Option<&str>, bearer: &str) -> Answer {
    let auth = format!("Bearer {bearer}");
    let mut headers = vec![
        ("accept", "application/json, text/event-stream"),
        ("authorization", auth.as_str()),
    ];
    if let Some(from) = from {
        headers.push(("cf-connecting-ip", from));
    }
    env.call(
        "POST",
        "/mcp",
        &headers,
        Body::Json(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}})),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_sending_wrong_tokens_can_never_lock_a_valid_remote_client_out() {
    let env = Env::on().await;
    let conn = env.connect("propose").await;
    let bad = format!("spa_{}", "A".repeat(43));
    // A stranger on the internet sends far more wrong tokens than every failure budget allows.
    let mut stranger = Vec::new();
    for _ in 0..150 {
        stranger.push(mcp_from(&env, Some("198.51.100.9"), &bad).await.status);
    }
    assert_eq!(
        stranger[0], 401,
        "the first wrong tokens are plainly refused"
    );
    assert_eq!(
        *stranger.last().unwrap(),
        429,
        "the stranger is slowed down"
    );
    // The real client, from another address, from the stranger's own address, and with no address header at
    // all, is answered every time.
    for from in [Some("203.0.113.5"), Some("198.51.100.9"), None] {
        let answer = mcp_from(&env, from, &conn.access).await;
        assert_eq!(
            answer.status, 200,
            "valid client from {from:?}: {}",
            answer.text
        );
    }
    // And a second stranger is judged on their own, not on the first one's record.
    assert_eq!(
        mcp_from(&env, Some("198.51.100.77"), &bad).await.status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_made_by_a_person_works_remotely_only_when_they_ticked_the_box_and_always_on_the_lan(
) {
    let env = Env::on().await;
    let make = |remote_ok: Option<bool>| {
        let mut body = json!({"name": "Mine", "scope": "read"});
        if let Some(flag) = remote_ok {
            body["remote_ok"] = json!(flag);
        }
        body
    };
    let (_, plain) = env.lan("POST", "/tokens", make(None)).await;
    let (_, ticked) = env.lan("POST", "/tokens", make(Some(true))).await;
    assert_eq!(
        (plain["remote_ok"].clone(), ticked["remote_ok"].clone()),
        (json!(false), json!(true))
    );
    let (plain, ticked) = (
        plain["secret"].as_str().unwrap().to_string(),
        ticked["secret"].as_str().unwrap().to_string(),
    );
    let refused = env.mcp(Some(&plain), "tools/list", json!({})).await;
    assert_eq!(refused.status, 401);
    assert_eq!(
        refused.header("www-authenticate"),
        bearer_challenge(ORIGIN, true),
        "looks like any bad token"
    );
    assert_eq!(
        env.mcp(Some(&ticked), "tools/list", json!({})).await.status,
        200
    );
    let (code, _) = env
        .lan_bearer(
            "POST",
            "/mcp",
            &format!("Bearer {plain}"),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        )
        .await;
    assert_eq!(code, 200, "fine on the LAN");
    // Existing tokens are not remote: the column default is false.
    assert!(!env
        .db
        .list(now())
        .unwrap()
        .iter()
        .any(|t| t.source == "manual" && t.remote_ok && t.name != "Mine"));
}

#[tokio::test(flavor = "multi_thread")]
async fn paused_and_scope_filtering_match_the_lan_and_nothing_secret_is_ever_in_an_answer_or_a_log()
{
    let capture = support::Capture::start();
    let desktop = stagepilot_agent::tokens::random_secret().unwrap();
    let env = Env::with_secret(Some(&desktop)).await;
    let (code, _) = env
        .lan("PUT", "/oauth/switch", json!({"enabled": true}))
        .await;
    assert_eq!(code, 200);
    let read = env.connect("read").await;
    let propose = env.connect("propose").await;
    let mut seen: Vec<String> = Vec::new();
    // Scope filtering: a read connection lists no propose tool and cannot call one.
    let read_tools = env.tool_names(&read.access).await;
    let propose_tools = env.tool_names(&propose.access).await;
    assert!(
        propose_tools.iter().any(|t| t == "propose_setup")
            && !read_tools.iter().any(|t| t == "propose_setup")
    );
    let denied = env
        .mcp(
            Some(&read.access),
            "tools/call",
            json!({"name": "propose_setup", "arguments": {}}),
        )
        .await;
    assert_eq!(denied.json()["result"]["isError"], true);
    // Paused: the same answer through the remote door as on the LAN.
    let (code, _) = env.lan("POST", "/pause", json!({"paused": true})).await;
    assert_eq!(code, 200);
    let step = json!({"name": "propose_setup", "arguments": {"title": "t", "reason": "r", "steps": [{"tool": "reload_service_plan", "args": {}, "why": "w"}]}});
    let remote = env
        .mcp(Some(&propose.access), "tools/call", step.clone())
        .await;
    let (_, lan) = env
        .lan_bearer(
            "POST",
            "/mcp",
            &format!("Bearer {}", propose.access),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params": step}),
        )
        .await;
    assert_eq!(remote.json()["result"]["isError"], lan["result"]["isError"]);
    assert_eq!(
        remote.json()["result"]["content"][0]["text"]
            .as_str()
            .map(|t| t.contains("paused")),
        lan["result"]["content"][0]["text"]
            .as_str()
            .map(|t| t.contains("paused"))
    );
    // Collect everything a web app can see.
    for answer in [
        env.call(
            "GET",
            "/.well-known/oauth-protected-resource",
            &[],
            Body::None,
        )
        .await,
        env.call(
            "GET",
            "/.well-known/oauth-authorization-server",
            &[],
            Body::None,
        )
        .await,
        env.mcp(None, "tools/list", json!({})).await,
        env.mcp(Some("nonsense"), "tools/list", json!({})).await,
        env.mcp(
            Some(&propose.access),
            "tools/call",
            json!({"name": "get_overview", "arguments": {}}),
        )
        .await,
        env.mcp(
            Some(&propose.access),
            "tools/call",
            json!({"name": "list_capabilities", "arguments": {}}),
        )
        .await,
        env.mcp(
            Some(&propose.access),
            "resources/read",
            json!({"uri": "stagepilot://overview"}),
        )
        .await,
        env.exchange(&propose.client, "bad").await,
        env.register(&["https://evil.test/x"]).await,
        env.authorize("client_id=zzz").await,
    ] {
        seen.push(format!("{:?}{}", answer.headers, answer.text));
    }
    let overview = env
        .mcp(
            Some(&propose.access),
            "tools/call",
            json!({"name": "list_capabilities", "arguments": {}}),
        )
        .await;
    assert_eq!(
        overview.json()["result"]["structuredContent"]["remote"],
        true,
        "list_capabilities says remote: true"
    );
    let (_, audit) = env.lan("GET", "/audit?limit=100", Value::Null).await;
    seen.push(audit.to_string());
    let (_, listed) = env.lan("GET", "/tokens", Value::Null).await;
    seen.push(listed.to_string());
    let canaries = [
        desktop.as_str(),
        env.pin.split('=').nth(1).unwrap(),
        env.operator.cookie.split('=').nth(1).unwrap(),
        env.viewer.cookie.split('=').nth(1).unwrap(),
        read.refresh.as_str(),
        propose.refresh.as_str(),
    ];
    for text in &seen {
        for canary in canaries {
            assert!(!text.contains(canary), "a secret reached a response");
        }
        // No access token other than the one in the token response itself.
        assert!(
            !text.contains(&read.access) && !text.contains(&propose.access),
            "an access token was echoed"
        );
    }
    // The logs: not one access or refresh token, code or cookie.
    for line in capture.everything() {
        for secret in [
            read.access.as_str(),
            propose.access.as_str(),
            read.refresh.as_str(),
            propose.refresh.as_str(),
            desktop.as_str(),
        ] {
            assert!(!line.contains(secret), "a secret was logged: {line}");
        }
    }
    // At rest: the database holds only hashes.
    let bytes = std::fs::read(env._dir.path().join("agent.sqlite")).unwrap();
    for secret in [
        read.access.as_str(),
        propose.access.as_str(),
        read.refresh.as_str(),
        propose.refresh.as_str(),
    ] {
        assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
    }
    let _ = oauth::MAX_CLIENTS;
}

// ---- the guard on its own (defence in depth: no ingress in front) ----------------------------------------

/// A revoke-all request with any body at all (to prove a body that holds anything but remote_ok is refused).
async fn ask_raw(env: &Env, body: Value) -> (u16, axum::http::HeaderMap, Value) {
    let (code, headers, body) = lan::request_with_headers(
        &env.lan,
        "POST",
        &format!("{ADMIN}/revoke-all"),
        Some(&env.pin),
        None,
        body,
    )
    .await;
    (code.as_u16(), headers, body)
}

#[tokio::test(flavor = "multi_thread")]
async fn revoke_all_ends_every_bearer_and_refresh_token_and_makes_exactly_one_new_access_and_only_a_person_on_the_lan_can_ask(
) {
    let logs = support::Capture::start();
    let env = Env::on().await;
    let ask = |remote_ok: Option<bool>| {
        let env = &env;
        async move {
            let body = remote_ok.map_or(json!({}), |ok| json!({"remote_ok": ok}));
            lan::request_with_headers(
                &env.lan,
                "POST",
                &format!("{ADMIN}/revoke-all"),
                Some(&env.pin),
                None,
                body,
            )
            .await
        }
    };
    let active = |env: &Env| -> Vec<_> {
        env.db
            .list(now())
            .unwrap()
            .into_iter()
            .filter(|t| t.revoked_at.is_none())
            .collect()
    };
    // The person's other switches, to prove the rotation leaves them as they were.
    assert_eq!(
        env.lan("PUT", "/mcp-actions", json!({"enabled": true}))
            .await
            .0,
        200
    );
    assert_eq!(
        env.lan("PUT", "/routines/global", json!({"enabled": false}))
            .await
            .0,
        200
    );
    assert_eq!(
        env.lan("PUT", "/habits/learning", json!({"enabled": false}))
            .await
            .0,
        200
    );
    assert_eq!(
        env.lan("POST", "/pause", json!({"paused": true})).await.0,
        200
    );

    // Nothing connected: zero ended, and ONE new access, shown once, never cached.
    let (code, headers, first) = ask(None).await;
    assert_eq!(code, 200, "{first}");
    assert_eq!(first["revoked"], 0);
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    let first_secret = first["secret"].as_str().unwrap().to_string();
    assert!(first_secret.starts_with("spa_"));
    let mine = active(&env);
    assert_eq!(mine.len(), 1, "exactly one new access");
    assert_eq!(mine[0].id, first["id"].as_i64().unwrap());
    assert!(mine[0].name.starts_with("MCP access "), "{}", mine[0].name);
    assert_eq!(
        mine[0].scopes,
        &[
            stagepilot_agent::tokens::Scope::Read,
            stagepilot_agent::tokens::Scope::Propose
        ]
    );
    assert!(!mine[0].remote_ok, "remote_ok is only what was sent");
    let lifetime = mine[0].expires_at.unwrap() - mine[0].created_at;
    assert_eq!(lifetime, 90 * 86_400);
    // It works with the propose scope, on the LAN and over MCP.
    let (code, tools) = env
        .lan_bearer(
            "GET",
            "/api/v1/agent/tools",
            &format!("Bearer {first_secret}"),
            Value::Null,
        )
        .await;
    assert_eq!(code, 200);
    assert!(tools.to_string().contains("propose_setup"));

    // One made by hand (works from the internet too), two web connections.
    let (code, made) = env
        .lan(
            "POST",
            "/tokens",
            json!({"name": "Mine", "scope": "propose", "remote_ok": true}),
        )
        .await;
    assert_eq!(code, 201, "{made}");
    let manual = made["secret"].as_str().unwrap().to_string();
    let one = env.connect("propose").await;
    let two = env.connect("read").await;
    let rotated = env.refresh(&two.client, &two.refresh).await;
    assert_eq!(rotated.status, 200, "{}", rotated.text);
    let two_access = rotated.json()["access_token"].as_str().unwrap().to_string();
    let two_refresh = rotated.json()["refresh_token"]
        .as_str()
        .unwrap()
        .to_string();
    let bearers = [&first_secret, &manual, &one.access, &two_access];
    // All of them work before, on the LAN and through Remote Access.
    for (n, bearer) in bearers.into_iter().enumerate() {
        let (code, _) = env
            .lan_bearer(
                "GET",
                "/api/v1/agent/tools",
                &format!("Bearer {bearer}"),
                Value::Null,
            )
            .await;
        assert_eq!(code, 200, "valid before {n}");
        if bearer != &first_secret {
            assert_eq!(
                env.mcp(Some(bearer), "tools/list", json!({})).await.status,
                200
            );
        }
    }
    // An agent bearer cannot ask, whatever its scope; neither can nobody, a phone Operator or a Viewer.
    // (Each refused bearer counts against a small per-address budget, so only two are tried over HTTP.)
    for bearer in [&first_secret, &one.access] {
        let (code, _) = env
            .lan_bearer(
                "POST",
                &format!("{ADMIN}/revoke-all"),
                &format!("Bearer {bearer}"),
                json!({}),
            )
            .await;
        assert_eq!(code, 401, "an agent can never rotate its own access");
    }
    let (anonymous, _) = lan_request(
        &env.lan,
        "POST",
        &format!("{ADMIN}/revoke-all"),
        None,
        None,
        json!({}),
    )
    .await;
    assert_eq!(anonymous.as_u16(), 401);
    for who in [&env.operator, &env.viewer] {
        let answer = env
            .as_session(
                who,
                "POST",
                &format!("{ADMIN}/revoke-all"),
                Body::Json(json!({})),
            )
            .await;
        assert_eq!(answer.status, 404, "never through Remote Access");
        assert!(!answer.text.contains("secret"));
    }
    assert_eq!(
        env.mcp(Some(&manual), "tools/list", json!({})).await.status,
        200,
        "nothing was revoked by the refusals"
    );
    assert_eq!(active(&env).len(), 4, "and no access was made by a refusal");
    // A body that holds anything but remote_ok is refused and changes nothing.
    for bad in [
        json!({"everything": true}),
        json!({"remote_ok": "yes"}),
        json!([]),
    ] {
        let (code, _, _) = ask_raw(&env, bad).await;
        assert_eq!(code, 400);
    }
    assert_eq!(active(&env).len(), 4);

    // The person asks, with the internet allowed: four accesses end and ONE new one begins, in the same answer.
    let (code, headers, rotated_all) = ask(Some(true)).await;
    assert_eq!(code, 200, "{rotated_all}");
    assert_eq!(rotated_all["revoked"], 4);
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    let fresh = rotated_all["secret"].as_str().unwrap().to_string();
    assert!(!bearers.contains(&&fresh));
    // Every old one is refused on the LAN, over MCP and through Remote Access; every refresh token is dead.
    let (code, _) = env
        .lan_bearer(
            "GET",
            "/api/v1/agent/tools",
            &format!("Bearer {first_secret}"),
            Value::Null,
        )
        .await;
    assert_eq!(code, 401, "revoked on the LAN");
    // (Each refused bearer counts against a small per-address budget, so only one goes over Remote Access here.)
    assert_eq!(
        env.mcp(Some(&two_access), "tools/list", json!({}))
            .await
            .status,
        401,
        "revoked through Remote Access"
    );
    for bearer in bearers {
        assert!(env.db.verify(bearer, now()).unwrap().is_none());
    }
    for (client, refresh) in [
        (&one.client, &one.refresh),
        (&two.client, &two.refresh),
        (&two.client, &two_refresh),
    ] {
        let answer = env.refresh(client, refresh).await;
        assert_eq!(
            (answer.status, answer.json()["error"].clone()),
            (400, json!("invalid_grant"))
        );
    }
    // The new one works with the propose scope on the LAN and, because remote_ok was sent, through Remote Access.
    let (code, tools) = env
        .lan_bearer(
            "GET",
            "/api/v1/agent/tools",
            &format!("Bearer {fresh}"),
            Value::Null,
        )
        .await;
    assert_eq!(code, 200);
    assert!(tools.to_string().contains("propose_setup"));
    assert_eq!(
        env.mcp(Some(&fresh), "tools/list", json!({})).await.status,
        200
    );
    let now_active = active(&env);
    assert_eq!(now_active.len(), 1, "exactly one new access, no more");
    assert!(now_active[0].remote_ok);
    // Everything else is listed as ended, and the person's switches are as they left them.
    let (_, listed) = env.lan("GET", "/tokens", Value::Null).await;
    assert_eq!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["revoked_at"].is_null())
            .count(),
        1
    );
    assert_eq!(
        env.lan("GET", "/mcp-actions", Value::Null).await.1,
        json!({"enabled": true})
    );
    assert_eq!(
        env.lan("GET", "/routines", Value::Null).await.1["global"],
        json!(false)
    );
    assert_eq!(
        env.lan("GET", "/habits", Value::Null).await.1["learning"],
        json!(false)
    );
    let (_, summary) = env.lan("GET", "/proposals/summary", Value::Null).await;
    assert_eq!(summary["paused"], json!(true));
    // The fresh access, without remote_ok, would NOT reach through Remote Access: a second asking without it.
    let (code, _, again) = ask(Some(false)).await;
    assert_eq!(code, 200);
    assert_eq!(again["revoked"], 1);
    let local_only = again["secret"].as_str().unwrap().to_string();
    assert!(env.db.verify(&fresh, now()).unwrap().is_none());
    assert_eq!(
        env.mcp(Some(&local_only), "tools/list", json!({}))
            .await
            .status,
        401,
        "not remote_ok: refused through Remote Access"
    );
    let (code, _) = env
        .lan_bearer(
            "GET",
            "/api/v1/agent/tools",
            &format!("Bearer {local_only}"),
            Value::Null,
        )
        .await;
    assert_eq!(code, 200, "but fine on the LAN");
    // One audit row for each time the person asked (the three that worked), and no secret anywhere.
    let (_, audit) = env.lan("GET", "/audit", Value::Null).await;
    assert_eq!(
        audit
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["tool"] == "revoke_all")
            .count(),
        3
    );
    let everything = [
        audit.to_string(),
        listed.to_string(),
        summary.to_string(),
        env.rt.agent_journal_dump_for_test(),
        logs.everything().join("\n"),
        env.lan("GET", "/routines", Value::Null).await.1.to_string(),
    ]
    .join("\n");
    for secret in [
        &first_secret,
        &fresh,
        &local_only,
        &manual,
        &one.access,
        &one.refresh,
        &two_access,
        &two_refresh,
    ] {
        assert!(!everything.contains(secret.as_str()), "a secret leaked");
    }
    // An unredeemed yes given before the cut-off cannot make a connection afterwards.
    let client = env.client().await;
    let waiting = env.code(&client, &[], "read").await;
    let (code, _, gone) = ask(None).await;
    assert_eq!(code, 200);
    assert_eq!(gone["revoked"], 1);
    let late = env.exchange(&client, &waiting).await;
    assert_eq!(
        (late.status, late.json()["error"].clone()),
        (400, json!("invalid_grant"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_guard_itself_refuses_a_viewer_a_bearer_and_every_other_path_without_the_ingress() {
    use axum::{body::Body, extract::ConnectInfo, http::Request};
    use stagepilot_core::auth::RemoteSession;
    use stagepilot_server::RemoteContext;
    let env = Env::on().await;
    let conn = env.connect("read").await;
    let off = RemoteAccess::new(RemoteStore::new(env._dir.path().join("off.db")));
    let context = |access: &Arc<RemoteAccess>, role: Option<RemoteRole>| RemoteContext {
        access: access.clone(),
        token: None,
        session: role.map(|role| RemoteSession {
            user_id: "u1".into(),
            email: "x@example.test".into(),
            role,
            expires_at: 0.0,
        }),
    };
    let send =
        |ctx: RemoteContext, method: &'static str, path: &'static str, bearer: Option<String>| {
            let app = env.lan.clone();
            async move {
                let mut request = Request::builder()
                    .method(method)
                    .uri(path)
                    .header("content-type", "application/json")
                    .extension(ConnectInfo(
                        "127.0.0.1:50000".parse::<std::net::SocketAddr>().unwrap(),
                    ))
                    .extension(ctx);
                if let Some(bearer) = bearer {
                    request = request.header("authorization", format!("Bearer {bearer}"));
                }
                let body = if method == "POST" {
                    r#"{"paused": false}"#
                } else {
                    ""
                };
                tower::ServiceExt::oneshot(app, request.body(Body::from(body)).unwrap())
                    .await
                    .unwrap()
                    .status()
                    .as_u16()
            }
        };
    let ops = Some(RemoteRole::Operator);
    let on = env.access.clone();
    assert_eq!(
        send(
            context(&on, ops),
            "GET",
            "/api/v1/agent-admin/proposals",
            None
        )
        .await,
        200
    );
    assert_eq!(
        send(context(&on, ops), "POST", "/api/v1/agent-admin/pause", None).await,
        200
    );
    // A Viewer, nobody, the switch off, another path, an agent bearer, the agent namespace, `/mcp` without the door.
    assert_eq!(
        send(
            context(&on, Some(RemoteRole::Viewer)),
            "GET",
            "/api/v1/agent-admin/proposals",
            None
        )
        .await,
        404
    );
    assert_eq!(
        send(
            context(&on, None),
            "GET",
            "/api/v1/agent-admin/proposals",
            None
        )
        .await,
        404
    );
    assert_eq!(
        send(
            context(&off, ops),
            "GET",
            "/api/v1/agent-admin/proposals",
            None
        )
        .await,
        404
    );
    for (method, path) in [
        ("POST", "/api/v1/agent-admin/tokens"),
        ("POST", "/api/v1/agent-admin/revoke-all"),
        ("GET", "/api/v1/agent-admin/audit"),
        ("GET", "/api/v1/agent-admin/routines"),
        ("PUT", "/api/v1/agent-admin/oauth/switch"),
        ("GET", "/api/v1/agent-admin/bridge.mjs"),
    ] {
        assert_eq!(
            send(context(&on, ops), method, path, None).await,
            404,
            "{method} {path}"
        );
    }
    assert_eq!(
        send(
            context(&on, ops),
            "GET",
            "/api/v1/agent-admin/proposals",
            Some(conn.access.clone())
        )
        .await,
        401
    );
    assert_eq!(
        send(
            context(&on, ops),
            "GET",
            "/api/v1/agent/tools",
            Some(conn.access.clone())
        )
        .await,
        404
    );
    assert_eq!(
        send(context(&on, ops), "POST", "/mcp", Some(conn.access.clone())).await,
        404,
        "not admitted as a door"
    );
    // The doors themselves are absent without the mark.
    assert_eq!(
        send(context(&on, ops), "POST", "/oauth/token", None).await,
        404
    );
    assert_eq!(
        send(context(&on, ops), "POST", "/oauth/register", None).await,
        404
    );
}
