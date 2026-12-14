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
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

pub async fn token(app: &Router, rt: &Runtime, scope: &str) -> (String, String) {
    // Dashboard PIN is on. Mint with the same human cookie the login handler issues.
    let cookie = format!("{COOKIE_NAME}={}", rt.sessions.create());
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

pub async fn approve(app: &Router, cookie: &str, made: &Value) -> String {
    let id = made["proposal_id"].as_str().unwrap();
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
