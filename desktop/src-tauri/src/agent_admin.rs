//! Memory-only credential for the packaged dashboard's agent administration calls.
use stagepilot_server::embedded::{new_agent_admin_credential, AgentAdminSecret};
use tauri::{plugin::TauriPlugin, Runtime, State, Webview};

use crate::{BackendState, BackendSupervisor};

// Deliberately not Debug or Serialize. Only the narrowly scoped IPC response is serializable.
pub(super) struct Credential(String);

impl Credential {
    pub(super) fn new() -> std::io::Result<Self> {
        new_agent_admin_credential().map(Self)
    }

    pub(super) fn verifier(&self) -> AgentAdminSecret {
        AgentAdminSecret::parse(&self.0).expect("invalid generated credential")
    }
}

#[derive(serde::Serialize)]
struct Reply {
    secret: String,
    port: u16,
}

#[tauri::command]
fn agent_admin_credential<R: Runtime>(
    webview: Webview<R>,
    credential: State<'_, Credential>,
    supervisor: State<'_, BackendSupervisor>,
) -> Option<Reply> {
    // The plugin ACL separately restricts the caller origin to the local app.
    let status = supervisor.snapshot();
    (webview.label() == "main" && status.managed && status.state == BackendState::Ready).then(
        || Reply {
            secret: credential.inner().0.clone(),
            port: status.port,
        },
    )
}

pub(super) fn plugin<R: Runtime>() -> TauriPlugin<R> {
    tauri::plugin::Builder::new("agent-admin")
        .invoke_handler(tauri::generate_handler![agent_admin_credential])
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn credential_command_is_only_permitted_in_the_local_main_window() {
        for source in [
            include_str!("../capabilities/default.json"),
            include_str!("../capabilities-mas/default.json"),
        ] {
            let capability: Value = serde_json::from_str(source).unwrap();
            assert_eq!(capability["windows"], json!(["main"]));
            assert!(capability.get("remote").is_none());
            assert_ne!(capability.get("local"), Some(&json!(false)));
            assert!(capability["permissions"]
                .as_array()
                .unwrap()
                .contains(&json!("agent-admin:allow-agent-admin-credential")));
        }
    }

    #[test]
    fn launch_credential_is_fresh_and_not_persisted_by_creation() {
        let before_env = std::env::var("STAGEPILOT_AGENT_ADMIN_SECRET");
        let path = crate::settings_path();
        let before_settings = std::fs::read(&path).ok();
        let credential = Credential::new().unwrap();
        let other = Credential::new().unwrap();
        assert!(credential.verifier().matches(credential.0.as_bytes()));
        assert!(!credential.verifier().matches(other.0.as_bytes()));
        assert!(std::env::var("STAGEPILOT_AGENT_ADMIN_SECRET") == before_env);
        assert!(before_env.as_deref() != Ok(credential.0.as_str()));
        let after_settings = std::fs::read(path).ok();
        assert!(before_settings == after_settings);
        assert!(!after_settings
            .as_deref()
            .unwrap_or_default()
            .windows(credential.0.len())
            .any(|part| part == credential.0.as_bytes()));
    }
}
