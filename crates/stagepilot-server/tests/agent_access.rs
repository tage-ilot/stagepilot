//! Agent Access with only in-process routers, demo Services and loopback vendor fakes.

use axum::{
    body::Body,
    extract::{ConnectInfo, Request},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use stagepilot_agent::{
    registry::MAX_OUTPUT_BYTES,
    store::now,
    throttle::{BAD_PER_ADDRESS, CALLS_PER_MINUTE},
    tokens::random_secret,
};
use stagepilot_core::{
    auth::{csrf_token, hash_dashboard_pin, RemoteStore},
    config::{
        ConnectionMethod, IntegrationModes, LightingMethod, MidiSource, ServiceSource, TimerOutput,
    },
    settings::{
        MemoryCredentialStore, MemorySettingsStore, PersistentSettings, RuntimeSettings,
        SettingsService,
    },
    state::{ErrorSummary, EventSummary, Song},
};
use stagepilot_pco::{
    oauth::{OAuthTokenStore, OAuthTokens},
    runtime::PcoOptions,
};
use stagepilot_server::{
    app::COOKIE_NAME, build_app, AppOptions, OutputBackends, RemoteAccess, RemoteIngress, Runtime,
};
use std::{collections::BTreeMap, net::SocketAddr, sync::Arc, time::Duration};
use tower::ServiceExt;

mod support;

const TOOLS: &str = "/api/v1/agent/tools";
const WHOAMI: &str = "/api/v1/agent/whoami";
const TOKENS: &str = "/api/v1/agent-admin/tokens";
const AUDIT: &str = "/api/v1/agent-admin/audit";
const DESKTOP: &str = "x-stagepilot-agent-admin";
const LOCAL: &str = "127.0.0.1:50000";
const LAN: &str = "192.0.2.10:50000";
const DESKTOP_ORIGIN: (&str, &str) = ("origin", "http://tauri.localhost");

struct Reply {
    status: u16,
    headers: HeaderMap,
    raw: String,
}
impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.raw).expect("expected JSON response")
    }
}

async fn send(
    app: &Router,
    method: &str,
    path: &str,
    body: Option<Value>,
    peer: &str,
    fields: &[(&str, &str)],
) -> Reply {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .extension(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    for (key, val) in fields {
        req = req.header(*key, *val);
    }
    let req = if let Some(body) = body {
        req.header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
    } else {
        req.body(Body::empty())
    }
    .unwrap();
    let (parts, body) = app.clone().oneshot(req).await.unwrap().into_parts();
    Reply {
        status: parts.status.as_u16(),
        headers: parts.headers,
        raw: String::from_utf8(body.collect().await.unwrap().to_bytes().to_vec()).unwrap(),
    }
}

fn app(rt: &Arc<Runtime>) -> Router {
    build_app(rt.clone(), AppOptions { web_root: None })
}
fn cookie(rt: &Runtime) -> String {
    format!("{COOKIE_NAME}={}", rt.sessions.create())
}
fn demo() -> Arc<Runtime> {
    Runtime::new(
        Arc::new(SettingsService::ephemeral(RuntimeSettings::demo())),
        true,
    )
}

async fn mint(app: &Router, session: &str, name: &str) -> (i64, String) {
    let reply = send(
        app,
        "POST",
        TOKENS,
        Some(json!({"name":name, "scope":"read"})),
        LOCAL,
        &[("cookie", session)],
    )
    .await;
    assert_eq!(reply.status, 201);
    assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");
    assert!(!reply.headers.contains_key(header::SET_COOKIE));
    let created = reply.json();
    (
        created["id"].as_i64().unwrap(),
        format!("Bearer {}", created["secret"].as_str().unwrap()),
    )
}

async fn call(app: &Router, bearer: &str, name: &str) -> Reply {
    send(
        app,
        "POST",
        &format!("{TOOLS}/{name}"),
        Some(json!({"arguments":{}})),
        LOCAL,
        &[("authorization", bearer)],
    )
    .await
}

#[tokio::test]
async fn bearer_and_human_cookies_never_substitute_for_each_other() {
    let rt = demo();
    let app = app(&rt);
    let login = send(
        &app,
        "POST",
        "/api/v1/dashboard-auth/login",
        Some(json!({"pin":"1234"})),
        LOCAL,
        &[],
    )
    .await;
    assert_eq!(login.status, 200);
    let cookie = login.headers[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let (id, bearer) = mint(&app, cookie, "Operator's agent").await;
    let auth = ("authorization", bearer.as_str());
    for (method, path) in [
        ("GET", TOKENS),
        ("POST", TOKENS),
        ("GET", AUDIT),
        ("DELETE", &format!("{TOKENS}/{id}")),
        ("GET", "/api/v1/state"),
        ("GET", "/api/v1/health/live"),
        ("POST", "/api/v1/actions/start_next"),
        ("GET", "/ws"),
    ] {
        let response = send(
            &app,
            method,
            path,
            None,
            LOCAL,
            &[auth, ("cookie", cookie), DESKTOP_ORIGIN],
        )
        .await;
        assert_eq!(response.status, 401, "{method} {path}");
        assert!(response.json()["detail"].is_string());
    }
    for auth in [
        [
            ("authorization", "Basic example"),
            ("authorization", "bEaReR"),
        ],
        [auth, auth],
    ] {
        let response = send(
            &app,
            "GET",
            TOKENS,
            None,
            LOCAL,
            &[auth[0], auth[1], ("cookie", cookie)],
        )
        .await;
        assert_eq!(response.status, 401);
    }
    let joined = format!("Basic example, {bearer}");
    assert_eq!(
        send(
            &app,
            "GET",
            TOKENS,
            None,
            LOCAL,
            &[("cookie", cookie), ("authorization", &joined)]
        )
        .await
        .status,
        401,
    );
    assert_eq!(
        send(&app, "GET", TOOLS, None, LOCAL, &[("cookie", cookie)])
            .await
            .status,
        401
    );
    assert_eq!(
        send(&app, "GET", TOKENS, None, LOCAL, &[DESKTOP_ORIGIN])
            .await
            .status,
        401
    );
    assert_eq!(
        send(&app, "GET", "/api/v1/state", None, LOCAL, &[DESKTOP_ORIGIN])
            .await
            .status,
        200,
        "the existing desktop exemption still works outside Agent Access"
    );
    let reply = send(&app, "GET", WHOAMI, None, LAN, &[auth]).await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.json(),
        json!({"name":"Operator's agent", "scopes":["read"]})
    );
    assert_eq!(reply.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(!reply.headers.contains_key(header::SET_COOKIE));
    assert_eq!(
        send(
            &app,
            "POST",
            &format!("{TOOLS}/get_overview"),
            Some(json!({"arguments":{}})),
            LAN,
            &[
                auth,
                ("origin", "http://untrusted.invalid"),
                ("host", "stagepilot.test")
            ]
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send(
            &app,
            "POST",
            TOKENS,
            Some(json!({"name":"wrong origin","scope":"read"})),
            LAN,
            &[
                ("cookie", cookie),
                ("origin", "http://untrusted.invalid"),
                ("host", "stagepilot.test")
            ]
        )
        .await
        .status,
        403
    );
    assert_eq!(
        send(
            &app,
            "DELETE",
            &format!("{TOKENS}/{id}"),
            None,
            LOCAL,
            &[("cookie", cookie)]
        )
        .await
        .status,
        204
    );
    assert_eq!(
        send(&app, "GET", WHOAMI, None, LAN, &[auth]).await.status,
        401
    );
}

#[tokio::test]
async fn desktop_secret_is_only_a_loopback_credential_when_pin_is_off() {
    let secret = random_secret().unwrap();
    let settings = Arc::new(SettingsService::new(
        Box::new(MemorySettingsStore::new(Some(PersistentSettings {
            web_dashboard_pin_enabled: false,
            ..Default::default()
        }))),
        Box::new(MemoryCredentialStore::default()),
        BTreeMap::from([("STAGEPILOT_AGENT_ADMIN_SECRET".into(), secret.clone())]),
    ));
    settings.load();
    let rt = Runtime::new(settings.clone(), false);
    let app = app(&rt);
    let cookie = cookie(&rt);
    let correct = (DESKTOP, secret.as_str());
    for (peer, auth) in [
        (LOCAL, vec![DESKTOP_ORIGIN]),
        (LOCAL, vec![("cookie", cookie.as_str())]),
        (LOCAL, vec![(DESKTOP, "wrong")]),
        (
            LAN,
            vec![correct, DESKTOP_ORIGIN, ("x-forwarded-for", "127.0.0.1")],
        ),
        (LOCAL, vec![correct, correct]),
    ] {
        assert_eq!(
            send(&app, "GET", TOKENS, None, peer, &auth).await.status,
            401
        );
    }
    assert_eq!(
        send(&app, "GET", TOKENS, None, LOCAL, &[correct])
            .await
            .status,
        200
    );
    assert_eq!(
        send(
            &app,
            "GET",
            TOKENS,
            None,
            LOCAL,
            &[correct, ("authorization", "Bearer invalid")]
        )
        .await
        .status,
        401
    );
    settings.update_dashboard_access(true, None).unwrap();
    assert_eq!(
        send(&app, "GET", TOKENS, None, LOCAL, &[correct])
            .await
            .status,
        401
    );
    let stale = rt.sessions.create_with_ttl(Duration::ZERO);
    assert_eq!(
        send(
            &app,
            "GET",
            TOKENS,
            None,
            LOCAL,
            &[("cookie", &format!("{COOKIE_NAME}={stale}"))]
        )
        .await
        .status,
        401
    );
}

#[tokio::test]
async fn remote_ingress_itself_denies_agent_namespace_and_mcp_even_for_an_operator() {
    let dir = tempfile::tempdir().unwrap();
    let store = RemoteStore::new(dir.path().join("identity.db"));
    store
        .bootstrap("operator@example.test", "fixture-only-remote-password")
        .unwrap();
    let token = store
        .login(
            "operator@example.test",
            "fixture-only-remote-password",
            None,
        )
        .unwrap();
    let csrf = csrf_token(&token);
    let cookie = format!("{}={token}", stagepilot_server::remote_types::COOKIE_NAME);
    let origin = "https://remote.stagepilot.test";
    // A permissive inner app proves the ingress itself, not an auth guard farther inside it.
    let app = RemoteIngress::new(RemoteAccess::new(store), origin)
        .unwrap()
        .wrap(Router::new().fallback(|| async { StatusCode::NO_CONTENT }));
    let auth = [
        ("origin", origin),
        ("cookie", cookie.as_str()),
        ("x-csrf-token", csrf.as_str()),
    ];
    assert_eq!(
        send(&app, "GET", "/api/v1/state", None, LOCAL, &auth)
            .await
            .status,
        204
    );
    for (method, path) in [
        ("GET", TOOLS),
        ("POST", "/api/v1/agent/tools/get_overview"),
        ("GET", TOKENS),
        ("GET", AUDIT),
        ("POST", "/mcp"),
    ] {
        assert_eq!(
            send(&app, method, path, None, LOCAL, &auth).await.status,
            404,
            "{path}"
        );
    }
}

#[tokio::test]
async fn bad_bearer_throttle_and_per_token_budgets_are_independent() {
    let rt = demo();
    let app = app(&rt);
    let session = cookie(&rt);
    let (_, a) = mint(&app, &session, "A").await;
    let (_, b) = mint(&app, &session, "B").await;
    let invalid = format!("Bearer spa_{}", random_secret().unwrap());
    for _ in 0..BAD_PER_ADDRESS {
        assert_eq!(
            send(
                &app,
                "GET",
                WHOAMI,
                None,
                LOCAL,
                &[("authorization", &invalid)]
            )
            .await
            .status,
            401
        );
    }
    let limited = send(&app, "GET", WHOAMI, None, LOCAL, &[("authorization", &a)]).await;
    assert_eq!(limited.status, 429);
    assert!(limited.headers.contains_key(header::RETRY_AFTER));
    for _ in 0..CALLS_PER_MINUTE {
        assert_eq!(
            send(&app, "GET", WHOAMI, None, LAN, &[("authorization", &a)])
                .await
                .status,
            200
        );
    }
    assert_eq!(
        send(&app, "GET", WHOAMI, None, LAN, &[("authorization", &a)])
            .await
            .status,
        429
    );
    assert_eq!(
        send(&app, "GET", WHOAMI, None, LAN, &[("authorization", &b)])
            .await
            .status,
        200
    );
}

#[tokio::test]
async fn audit_and_error_shapes_never_echo_secrets_or_arguments() {
    let capture = support::Capture::start();
    let rt = demo();
    let app = app(&rt);
    let session = cookie(&rt);
    let (id, bearer) = mint(&app, &session, "Read test").await;
    let secret = bearer.strip_prefix("Bearer ").unwrap();
    let test_arg = "CANARY_ARGUMENT_UNSAFE_TO_ECHO";
    let path = format!("{TOOLS}/get_recent_events");
    let ok = call(&app, &bearer, "%67et_recent_events").await;
    assert_eq!(ok.status, 200);
    for (path, value, status) in [
        (path.as_str(), json!({"arguments":{"cookie":test_arg}}), 400),
        (
            path.as_str(),
            json!({"arguments": {"long": "X".repeat(8192)}}),
            413,
        ),
        (&format!("{TOOLS}/{secret}"), json!({"arguments":{}}), 404),
    ] {
        let reply = send(
            &app,
            "POST",
            path,
            Some(value),
            LOCAL,
            &[("authorization", &bearer)],
        )
        .await;
        assert_eq!(reply.status, status);
        assert!(reply.json()["detail"].is_string());
        assert!(!reply.raw.contains(secret) && !reply.raw.contains(test_arg));
    }
    // A user who accidentally labels a credential with an existing bearer does not publish it.
    let _ = mint(&app, &session, secret).await;
    let tokens = send(&app, "GET", TOKENS, None, LOCAL, &[("cookie", &session)]).await;
    assert_eq!(tokens.status, 200);
    assert!(
        !tokens.raw.contains(secret)
            && !tokens.raw.contains("secret")
            && !tokens.raw.contains("hash")
    );
    let audit = send(
        &app,
        "GET",
        &format!("{AUDIT}?limit=5000"),
        None,
        LOCAL,
        &[("cookie", &session)],
    )
    .await;
    assert_eq!(audit.status, 200);
    assert!(!audit.raw.contains(secret) && !audit.raw.contains(test_arg));
    let audit = audit.json();
    assert_eq!(audit.as_array().unwrap().len(), 4);
    assert_eq!(audit[0]["tool"], "unknown_tool");
    assert_eq!(audit[0]["status"], 404);
    assert_eq!(audit[0]["ok"], false);
    assert_eq!(audit[3]["tool"], "get_recent_events");
    assert_eq!(audit[3]["token_id"], id);
    assert_eq!(audit[3]["bytes"], ok.raw.len());
    assert_eq!(audit[3]["ok"], true);
    for level in [
        tracing::Level::ERROR,
        tracing::Level::WARN,
        tracing::Level::INFO,
        tracing::Level::DEBUG,
        tracing::Level::TRACE,
    ] {
        assert!(capture
            .at(level)
            .iter()
            .all(|line| !line.contains(secret) && !line.contains(test_arg)));
    }
}

#[tokio::test]
async fn an_unfinished_request_body_expires_with_a_json_error() {
    let rt = demo();
    let app = app(&rt);
    let (_, bearer) = mint(&app, &cookie(&rt), "Deadline").await;
    let stalled = Body::from_stream(futures_util::stream::pending::<
        Result<axum::body::Bytes, std::io::Error>,
    >());
    let request = Request::post(format!("{TOOLS}/get_overview"))
        .header(header::AUTHORIZATION, bearer)
        .header(header::CONTENT_TYPE, "application/json")
        .body(stalled)
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(8), app.oneshot(request))
        .await
        .expect("server body deadline did not fire")
        .unwrap();
    assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
}

const READS: [&str; 13] = [
    "list_capabilities",
    "get_overview",
    "get_service_plan",
    "list_planning_center_service_types_and_plans",
    "get_playback_status",
    "get_playback_library_plan",
    "get_propresenter_status",
    "list_propresenter_playlists",
    "get_auto_presenter_status",
    "get_lights_status",
    "get_midi_status",
    "get_settings_summary",
    "get_recent_events",
];

async fn read_every_tool(
    app: &Router,
    bearer: &str,
    forbidden: &[&str],
) -> BTreeMap<String, Value> {
    let reply = send(app, "GET", TOOLS, None, LOCAL, &[("authorization", bearer)]).await;
    assert_eq!(reply.status, 200);
    let specs = reply.json();
    assert_eq!(specs.as_array().unwrap().len(), READS.len());
    let mut output = BTreeMap::new();
    for spec in specs.as_array().unwrap() {
        let name = spec["name"].as_str().unwrap();
        assert!(READS.contains(&name));
        assert_eq!(spec["risk"], "read");
        assert_eq!(spec["input_schema"]["type"], "object");
        let out = call(app, bearer, name).await;
        assert_eq!(out.status, 200, "{name}");
        assert!(out.raw.len() <= MAX_OUTPUT_BYTES);
        assert!(!out.headers.contains_key(header::SET_COOKIE));
        assert!(
            forbidden.iter().all(|secret| !out.raw.contains(secret)),
            "credential appeared in {name}"
        );
        assert!(output.insert(name.to_string(), out.json()).is_none());
    }
    output
}

#[tokio::test]
async fn fresh_connections_report_not_configured_and_demo_serves_plan_data() {
    let settings = PersistentSettings {
        integration_modes: IntegrationModes {
            service_source: ServiceSource::PlanningCenter,
            midi_source: MidiSource::Simulated,
            timer_output: TimerOutput::Simulated,
        },
        ..Default::default()
    };
    let fresh = Runtime::with_backends(
        Arc::new(SettingsService::ephemeral_persistent(settings)),
        true,
        OutputBackends::fake_midi(),
    );
    let router = app(&fresh);
    let (_, bearer) = mint(&router, &cookie(&fresh), "Fresh").await;
    let reads = read_every_tool(&router, &bearer, &[]).await;
    for name in &READS[2..11] {
        assert_eq!(reads[*name]["configured"], false, "{name}");
        assert!(
            reads[*name]["reason"]
                .as_str()
                .unwrap()
                .starts_with("Not set up:"),
            "{name}"
        );
    }
    let rt = demo();
    rt.start().await;
    let router = app(&rt);
    let (_, bearer) = mint(&router, &cookie(&rt), "Demo").await;
    let reads = read_every_tool(&router, &bearer, &[]).await;
    assert_eq!(reads["get_overview"]["health"], "healthy");
    assert_eq!(reads["get_overview"]["header_verdict"], "check_system");
    assert_eq!(
        reads["get_service_plan"]["songs"][0]["title"],
        "Battle Belongs"
    );
    assert_eq!(
        reads["get_service_plan"]["songs"][0]["duration_seconds"],
        281
    );
    assert_eq!(
        reads["list_planning_center_service_types_and_plans"]["source"],
        "demo"
    );
    assert!(
        reads["list_planning_center_service_types_and_plans"]["plans"]
            .as_array()
            .unwrap()
            .len()
            > 1
    );
    assert_eq!(reads["get_settings_summary"]["service_source"], "demo");
    assert!(!reads["get_recent_events"]["events"]
        .as_array()
        .unwrap()
        .is_empty());
    rt.store.mutate(|state| {
        let songs = &mut state.plan.as_mut().unwrap().songs;
        songs[0].title = "🙂".repeat(500);
        songs.extend((0..80).map(|_| Song::new("id", "extra", Some(10), 1)));
    });
    let limited = call(&router, &bearer, "get_service_plan").await.json();
    assert_eq!(limited["truncated"], true);
    assert_eq!(limited["songs"].as_array().unwrap().len(), 64);
    let first = limited["songs"][0]["title"].as_str().unwrap();
    assert!(first.len() <= 384 && !first.is_empty());
    rt.stop().await;
}

#[tokio::test]
async fn every_read_projection_excludes_the_credential_canaries_in_configured_demo() {
    const ACCESS: &str = "CANARY_PCO_OAUTH_ACCESS";
    const REFRESH: &str = "CANARY_PCO_OAUTH_REFRESH";
    const PASSWORD: &str = "CANARY_REMOTE_PASSWORD";
    let helper = random_secret().unwrap();
    let hash = hash_dashboard_pin("fixture-12345");
    let d = tempfile::tempdir().unwrap();
    let remote = RemoteStore::new(d.path().join("remote.sqlite"));
    remote.bootstrap("operator@example.test", PASSWORD).unwrap();
    let oauth = Arc::new(MemoryCredentialStore::default());
    OAuthTokenStore::new(oauth.clone())
        .save(&OAuthTokens {
            access_token: ACCESS.into(),
            refresh_token: REFRESH.into(),
            expires_at: (now() + 86400) as f64,
            scope: "services".into(),
            needs_reconnect: false,
        })
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixtures = Router::new().route("/v1/timers",get(|| async { Json(json!([{ "id":{"uuid":"fixture-timer","name":"StagePilot","index":0},"allows_overrun":false,"countdown":{"duration":180} }])) }))
        .route("/v1/looks",get(|| async { Json(json!([])) }))
        .route("/v1/timers/current",get(|| async { Json(json!([])) }))
        .route("/v1/look/current",get(|| async { Json(json!({})) }))
        .route("/v1/playlists",get(|| async { Json(json!([{"id":{"uuid":"fixture-playlist","name":"Sunday Set"}, "unused":ACCESS}])) }))
        .route("/v1/playlist/{id}",get(|| async { Json(json!({"items":[{"type":"header","id":{"name":"Worship"}}]})) }))
        .route("/health",get(|| async { Json(json!({"ok":true,"version":stagepilot_playback::helper_assets::BUNDLED_HELPER_VERSION,"database":"ok", "detail":ACCESS,"songs":1,"setlists":1})) }))
        .route("/setlists/{date}",get(|axum::extract::Path(date):axum::extract::Path<String>| async move { Json(json!({"setlist_id":1,"title":"Fixture library set","performance_date":date,
            "items":[{"setlist_song_id":11,"content_id":42,"order":1,"title":"Battle Belongs","length_s":281.0}]})) }))
        .fallback(|| async { (StatusCode::NOT_FOUND, Json(json!({"private_error":REFRESH}))).into_response() });
    let fixture_task = tokio::spawn(async move { axum::serve(listener, fixtures).await.unwrap() });
    let mut saved = PersistentSettings {
        web_dashboard_pin_hash: Some(hash.clone()),
        ..Default::default()
    };
    saved.integration_modes = IntegrationModes {
        service_source: ServiceSource::Demo,
        midi_source: MidiSource::Real,
        timer_output: TimerOutput::Propresenter,
    };
    saved.midi.enabled = true;
    saved.midi.input_name = Some("StagePilot Test In".into());
    saved.planning_center.connection_method = ConnectionMethod::Oauth;
    saved.playback_library.address = format!("http://{address}");
    saved.playback_library.enabled = Some(true);
    saved.propresenter.enabled = true;
    saved.propresenter.host = "127.0.0.1".into();
    saved.propresenter.port = address.port();
    saved.propresenter.presenter_follow.enabled = true;
    saved.lights.enabled = true;
    saved.lights.method = LightingMethod::Midi;
    saved.lights.output_name = Some("StagePilot Test Out".into());
    let pco = PcoOptions {
        memory_tokens: true,
        oauth_credentials: Some(oauth),
        api_base: Some(format!("http://{address}").parse().unwrap()),
        control_plane_origin: Some(format!("http://{address}")),
        ..Default::default()
    };
    let rt = Runtime::with_all(
        Arc::new(SettingsService::ephemeral_persistent(saved)),
        true,
        Default::default(),
        pco,
        OutputBackends::fake_midi(),
    );
    rt.playback_library.set_key_for_test(&helper);
    rt.set_remote_access(Some(RemoteAccess::new(remote)));
    rt.start().await;
    let router = app(&rt);
    let dashboard_cookie = cookie(&rt);
    let cookie_value = dashboard_cookie.split_once('=').unwrap().1;
    let (_, bearer) = mint(&router, &dashboard_cookie, "Configured demo").await;
    rt.store.mutate(|state| {
        let plan = state.plan.as_mut().unwrap();
        plan.songs[0].description = Some(format!(
            "{ACCESS} {REFRESH} {helper} {hash} {PASSWORD} {cookie_value}"
        ));
        plan.songs[0].title = format!("Bearer {ACCESS}");
        state.timer.last_error = Some(helper.clone());
        state.service_load.message = Some(hash.clone());
        state.recent_errors.push(ErrorSummary {
            timestamp: chrono::Utc::now(),
            component: "dashboard".into(),
            message: PASSWORD.into(),
            event_id: None,
        });
        state.recent_events.push(EventSummary {
            id: uuid::Uuid::new_v4(),
            timestamp: chrono::Utc::now(),
            event_type: "fixture.event".into(),
            source: cookie_value.into(),
        });
    });
    let reads = read_every_tool(
        &router,
        &bearer,
        &[ACCESS, REFRESH, &helper, &hash, PASSWORD, cookie_value],
    )
    .await;
    assert_eq!(
        reads["get_service_plan"]["songs"][0]["title"],
        "Bearer [REDACTED]"
    );
    assert_eq!(
        reads["get_settings_summary"]["planning_center_sign_in"]["configured"],
        true
    );
    for name in [
        "get_midi_status",
        "get_lights_status",
        "get_auto_presenter_status",
        "get_propresenter_status",
        "list_propresenter_playlists",
        "get_playback_library_plan",
    ] {
        assert_eq!(reads[name]["configured"], true, "{name}");
    }
    assert_eq!(
        reads["list_propresenter_playlists"]["playlists"][0]["headers"][0],
        "Worship"
    );
    assert_eq!(
        reads["get_playback_library_plan"]["setlist"]["title"],
        "Fixture library set"
    );
    assert_eq!(
        reads["get_midi_status"]["selected_input"],
        "StagePilot Test In"
    );
    rt.stop().await;
    fixture_task.abort();
}

#[tokio::test]
async fn configured_playback_reads_status_without_discovery_or_transport_actions() {
    let mut saved = PersistentSettings::default();
    saved.integration_modes.midi_source = MidiSource::PlaybackApi;
    saved.playback_api.host = Some("127.0.0.1".into());
    saved.playback_api.auto_scan = false;
    let rt = Runtime::with_backends(
        Arc::new(SettingsService::ephemeral_persistent(saved)),
        true,
        OutputBackends::fake_midi(),
    );
    // Do not start Playback. This reads the real idle status, without dialing even loopback.
    let app = app(&rt);
    let (_, bearer) = mint(&app, &cookie(&rt), "Playback").await;
    let response = call(&app, &bearer, "get_playback_status").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.json()["configured"], true);
    assert_eq!(response.json()["connected"], false);
    assert_eq!(response.json()["active_source"], "none");
}
