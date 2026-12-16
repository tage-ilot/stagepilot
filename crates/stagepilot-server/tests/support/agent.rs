//! HTTP helpers for the vendor-fake proposal tests.
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use stagepilot_server::{app::COOKIE_NAME, Runtime};
use std::{net::SocketAddr, time::Duration};
use tower::ServiceExt;

pub const ADMIN: &str = "/api/v1/agent-admin";
pub const TOOLS: &str = "/api/v1/agent/tools";

pub async fn request(
    app: &Router,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    bearer: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let (status, _, body) = request_with_headers(app, method, path, cookie, bearer, body).await;
    (status, body)
}

/// The same request, with the answer's headers too.
pub async fn request_with_headers(
    app: &Router,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    bearer: Option<&str>,
    body: Value,
) -> (StatusCode, header::HeaderMap, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(cookie) = cookie {
        req = req.header(header::COOKIE, cookie);
    }
    if let Some(bearer) = bearer {
        req = req.header(header::AUTHORIZATION, bearer);
    }
    let mut req = req
        .body(if body.is_null() {
            Body::empty()
        } else {
            Body::from(body.to_string())
        })
        .unwrap();
    req.extensions_mut().insert(ConnectInfo(
        "127.0.0.1:50000".parse::<SocketAddr>().unwrap(),
    ));
    let (parts, body) = app.clone().oneshot(req).await.unwrap().into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    (
        parts.status,
        parts.headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// A person switches "Allow MCP actions" on or off (the dashboard session's PUT).
pub async fn allow(app: &Router, cookie: &str, on: bool) {
    let (code, result) = request(
        app,
        "PUT",
        &format!("{ADMIN}/mcp-actions"),
        Some(cookie),
        None,
        json!({"enabled": on}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{result}");
}

/// Mint an access with the person's dashboard session. It also switches "Allow MCP actions" ON: the tests that
/// use this module are about what an AI's request does while the switch is on.
pub async fn token(app: &Router, rt: &Runtime, scope: &str) -> (String, String) {
    // Dashboard PIN is on. Mint with the same human cookie the login handler issues.
    let cookie = format!("{COOKIE_NAME}={}", rt.sessions.create());
    allow(app, &cookie, true).await;
    let (code, result) = request(
        app,
        "POST",
        &format!("{ADMIN}/tokens"),
        Some(&cookie),
        None,
        json!({"scope": scope, "name": "Fake service operator"}),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{result}");
    (
        cookie,
        format!("Bearer {}", result["secret"].as_str().unwrap()),
    )
}

pub async fn tool(app: &Router, bearer: &str, name: &str, args: Value) -> (StatusCode, Value) {
    request(
        app,
        "POST",
        &format!("{TOOLS}/{name}"),
        None,
        Some(bearer),
        json!({"arguments": args}),
    )
    .await
}

pub async fn propose(app: &Router, bearer: &str, step: &str, args: Value) -> (StatusCode, Value) {
    tool(
        app,
        bearer,
        "propose_setup",
        json!({"title":"Sunday", "reason":"Set up the service", "steps":[{
            "tool": step, "why":"Use the service’s song order", "args":args
        }]}),
    )
    .await
}

/// What used to be the person's Approve. A request the switch approved is already on its way: nobody approves it,
/// so this only returns its id (and checks that it says so).
pub async fn approve(app: &Router, cookie: &str, made: &Value) -> String {
    let id = made["proposal_id"].as_str().unwrap();
    if made["ran_automatically"] == true {
        assert_eq!(made["status"], "approved", "{made}");
        return id.into();
    }
    let (code, response) = request(
        app,
        "POST",
        &format!("{ADMIN}/proposals/{id}/approve"),
        Some(cookie),
        None,
        json!({"digest": made["digest"]}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{response}");
    id.into()
}

pub async fn finish(app: &Router, cookie: &str, id: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let (code, view) = request(
                app,
                "GET",
                &format!("{ADMIN}/proposals/{id}"),
                Some(cookie),
                None,
                Value::Null,
            )
            .await;
            assert_eq!(code, StatusCode::OK, "{view}");
            if !matches!(view["status"].as_str(), Some("approved" | "running")) {
                return view;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("proposal remained in progress")
}

/// A request that WAITS for the person, the way every request did before "Allow MCP actions" (a test hook: no tool
/// or route makes one any more; `stagepilot_server::waiting_request_for_test`). Only a request that waits holds
/// still between asking and running, which the "the world changed in between" tests need.
#[allow(dead_code)] // not every test crate sharing this file waits for a person
pub async fn waiting(
    app: &Router,
    rt: &std::sync::Arc<Runtime>,
    cookie: &str,
    step: &str,
    args: Value,
) -> Value {
    let (code, tokens) = request(
        app,
        "GET",
        &format!("{ADMIN}/tokens"),
        Some(cookie),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{tokens}");
    let id = tokens[0]["id"].as_i64().unwrap();
    let args = json!({"title":"Sunday", "reason":"Set up the service", "steps":[{"tool": step, "why":"Use the service’s song order", "args": args}]});
    stagepilot_server::waiting_request_for_test(rt, id, args.as_object().unwrap().clone())
        .await
        .unwrap_or_else(|why| panic!("{why}"))
}

/// A request with its own headers and a body of any kind (raw bytes, a stream): the upload route.
#[allow(dead_code)]
pub async fn request_raw(
    app: &Router,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    headers: &[(&str, &str)],
    body: Body,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(bearer) = bearer {
        req = req.header(header::AUTHORIZATION, bearer);
    }
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut req = req.body(body).unwrap();
    req.extensions_mut().insert(ConnectInfo(
        "127.0.0.1:50000".parse::<SocketAddr>().unwrap(),
    ));
    let (parts, body) = app.clone().oneshot(req).await.unwrap().into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    (
        parts.status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}
