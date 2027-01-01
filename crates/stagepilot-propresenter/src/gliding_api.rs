//! A narrow local ProPresenter API surface for the gliding layout and setup rollback.
use crate::link::api::{parse_gliding_id, ApiError, HttpApi};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use stagepilot_core::config::ProPresenterSettings;
use std::time::Duration;
use tokio::time::timeout;

pub const MAX_SCREENS: usize = 16;
pub const NO_STAGE: &str = "ProPresenter did not report its stage screens.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Screen {
    pub id: String,
    pub name: String,
    pub layout: String,
}

impl HttpApi {
    pub fn gliding_local(settings: &ProPresenterSettings) -> Result<Self, &'static str> {
        if !crate::gliding_setup::loopback(&settings.host) {
            return Err("Connect StagePilot to ProPresenter on this Mac to use Stage Screen Animated Movement.");
        }
        let mut local = settings.clone();
        if local.host.eq_ignore_ascii_case("localhost") {
            // Keep the feed and all helper return URLs on loopback without DNS.
            local.host = "127.0.0.1".into();
        }
        Ok(Self::new(&local))
    }
    pub async fn gliding_screens(&self) -> Result<Vec<Screen>, &'static str> {
        let value = timeout(Duration::from_millis(450), self.get("/v1/stage/layout_map"))
            .await
            .map_err(|_| NO_STAGE)?
            .map_err(|_| NO_STAGE)?;
        let rows = value
            .as_array()
            .filter(|a| a.len() <= MAX_SCREENS)
            .ok_or(NO_STAGE)?;
        rows.iter()
            .map(|row| {
                let screen = row.get("screen").ok_or(NO_STAGE)?;
                Ok(Screen {
                    id: parse_gliding_id(screen).ok_or(NO_STAGE)?,
                    name: screen
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("Stage screen")
                        .chars()
                        .take(120)
                        .collect(),
                    layout: row
                        .get("layout")
                        .and_then(parse_gliding_id)
                        .unwrap_or_default(),
                })
            })
            .collect()
    }

    /// Waits on one of ProPresenter's live status streams and rings `wake` for everything it sends.
    /// What it says is not read: the feed then asks for the whole state. Runs until it is aborted.
    pub(crate) async fn gliding_follow(&self, path: &str, wake: &tokio::sync::Notify) {
        // A stream is silent while nothing changes, so the ordinary read limit does not fit.
        let Ok(http) = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .read_timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
        else {
            return;
        };
        let url = self.gliding_url(&format!("{path}?chunked=true"));
        loop {
            if let Ok(mut r) = http.get(&url).send().await {
                while let Ok(Some(_)) = r.chunk().await {
                    wake.notify_one();
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    pub async fn gliding_layouts(&self) -> Result<Vec<String>, ApiError> {
        let value = self.get("/v1/stage/layouts").await?;
        let rows = value.as_array().ok_or(ApiError::Unreadable)?;
        Ok(rows
            .iter()
            .filter_map(|row| row.get("id").and_then(parse_gliding_id))
            .collect())
    }

    pub async fn gliding_set_layout(&self, screen: &str, layout: &str) -> bool {
        let Ok(path) = gliding_path(screen, layout) else {
            return false;
        };
        matches!(
            timeout(Duration::from_millis(900), self.gliding_empty_get(&path)).await,
            Ok(Ok(()))
        )
    }

    pub fn gliding_return_url(&self, screen: &str, layout: &str) -> Result<String, ApiError> {
        Ok(self.gliding_url(&gliding_path(screen, layout)?))
    }

    pub async fn gliding_timers(&self) -> Result<Vec<Value>, ApiError> {
        let value = self.get("/v1/timers").await?;
        value
            .as_array()
            .filter(|a| a.len() <= 128)
            .cloned()
            .ok_or(ApiError::Unreadable)
    }

    pub async fn gliding_restore_timer(&self, id: &str, before: &Value) -> Result<(), ApiError> {
        let path = format!(
            "/v1/timer/{}/reset",
            uuid::Uuid::parse_str(id).map_err(|_| ApiError::Unreadable)?
        );
        let mut body = serde_json::Map::new();
        // Only definition fields, never live timer state or arbitrary response data.
        for key in [
            "id",
            "allows_overrun",
            "countdown",
            "count_down_to_time",
            "elapsed",
        ] {
            if let Some(v) = before.get(key) {
                body.insert(key.to_owned(), v.clone());
            }
        }
        self.gliding_put(&path, &Value::Object(body)).await
    }
}

fn gliding_path(screen: &str, layout: &str) -> Result<String, ApiError> {
    let id = |id: &str| uuid::Uuid::parse_str(id).map_err(|_| ApiError::Unreadable);
    Ok(format!(
        "/v1/stage/screen/{}/layout/{}",
        id(screen)?,
        id(layout)?
    ))
}
