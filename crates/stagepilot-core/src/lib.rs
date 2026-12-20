//! StagePilot core: models, settings, state service, event bus, plugin supervisor and auth.
//!
//! No HTTP here (that is `stagepilot-server`). Everything is a port of the Python backend and keeps
//! its JSON names, defaults and messages; see `docs/archive/rust-migration/phase2.md`.

pub mod alerts;
pub mod api;
pub mod auth;
pub mod bus;
pub mod config;
pub mod credential_guard;
pub mod distribution;
pub mod events;
pub mod helper_resources;
pub mod helper_update;
pub mod import_direct;
pub mod keychain_vault;
pub mod logging;
pub mod permissions;
pub mod plugin;
pub mod redact;
pub mod service_pin;
pub mod settings;
pub mod settings_errors;
pub mod settings_file;
pub mod state;
pub mod state_service;
pub mod store;
