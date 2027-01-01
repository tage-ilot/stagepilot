//! Gliding lyrics belongs to a signed-in person, never to Agent Access or Remote.
use crate::{
    agent_routes::human_via,
    gliding_lyrics::Change,
    runtime::Runtime,
    validation::{http_error, ok, Json},
};
use axum::{
    body::to_bytes,
    extract::{Request, State},
    routing::{get, post},
    Router,
};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::json;
use std::sync::Arc;

type Rt = Arc<Runtime>;

pub(crate) fn routes() -> Router<Rt> {
    Router::new()
        .route(
            "/api/v1/propresenter/gliding-lyrics",
            get(view).put(options),
        )
        .route("/api/v1/propresenter/gliding-lyrics/setup", post(configure))
}

async fn view(State(rt): State<Rt>, req: Request) -> Json {
    if human_via(&rt, &req).is_none() {
        return forbidden();
    }
    status(&rt).await
}

async fn status(rt: &Runtime) -> Json {
    ok(json!(
        rt.gliding_lyrics
            .view(&rt.settings_service.effective_propresenter_settings())
            .await
    ))
}

fn forbidden() -> Json {
    http_error(
        403,
        "Open Stage Screen Animated Movement in StagePilot on this computer, or sign in with the dashboard PIN.",
    )
}
fn invalid() -> Json {
    http_error(
        400,
        "Check the Stage Screen Animated Movement options and try again.",
    )
}

async fn parse<T: DeserializeOwned>(req: Request) -> Option<T> {
    let body = to_bytes(req.into_body(), 4096).await.ok()?;
    serde_json::from_slice(&body).ok()
}

async fn options(State(rt): State<Rt>, req: Request) -> Json {
    if human_via(&rt, &req).is_none() {
        return forbidden();
    }
    let Some(settings) = parse::<Change>(req).await else {
        return invalid();
    };
    tokio::spawn(async move {
        let _gate = rt.reconcile.lock().await;
        let pp = rt.settings_service.effective_propresenter_settings();
        match rt.gliding_lyrics.options(&pp, settings).await {
            Ok(()) => status(&rt).await,
            Err(e) => http_error(409, e),
        }
    })
    .await
    .unwrap_or_else(|_| {
        http_error(
            500,
            "Stage Screen Animated Movement settings stopped unexpectedly.",
        )
    })
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Setup {
    Install {
        confirmed: bool,
        layouts: Vec<String>,
    },
    Remove {
        confirmed: bool,
    },
}

async fn configure(State(rt): State<Rt>, req: Request) -> Json {
    if human_via(&rt, &req).is_none() {
        return forbidden();
    }
    let layouts = match parse::<Setup>(req).await {
        Some(Setup::Install {
            confirmed: true,
            layouts,
        }) if !layouts.is_empty() => layouts,
        Some(Setup::Remove { confirmed: true }) => vec![],
        _ => return invalid(),
    };
    tokio::spawn(async move {
        let _gate = rt.reconcile.lock().await;
        if rt.store.snapshot().timer.song_runs()
            || rt
                .playback
                .moment()
                .is_some_and(|m| m.playing && m.age_s <= 10.)
        {
            return http_error(
                409,
                "Stop playback and the song timer before restarting ProPresenter.",
            );
        }
        let pp = rt.settings_service.effective_propresenter_settings();
        match rt.gliding_lyrics.configure(&pp, layouts).await {
            Ok(()) => status(&rt).await,
            Err(e) => http_error(409, e),
        }
    })
    .await
    .unwrap_or_else(|_| {
        http_error(
            500,
            "Stage Screen Animated Movement setup stopped unexpectedly.",
        )
    })
}
