//! StagePilot HTTP/WebSocket server: the `/api/v1/*` routes for health, state, settings,
//! dashboard auth, actions, every integration and the `/ws` state stream, plus static dashboard
//! serving. Every route is backed by the real service (`tests/no_stub_routes.rs` keeps it so).

pub use stagepilot_core::logging;
pub use stagepilot_core::settings::APP_VERSION;

mod agent_connections;
mod agent_habits;
mod agent_helper_links;
mod agent_lengths;
mod agent_lights;
mod agent_order;
mod agent_parity;
mod agent_pco_notes;
mod agent_pco_order;
mod agent_pco_titles;
mod agent_playlist;
mod agent_proposals;
mod agent_readiness;
mod agent_reads;
pub use agent_reads::{
    agent_read_cache_len_for_test, clear_agent_read_cache_for_test, seed_agent_read_cache_for_test,
};
pub use agent_uploads::Limits as UploadLimits;
mod agent_routes;
mod agent_routines;
mod agent_setup;
mod agent_tools;
mod agent_uploads;
mod agent_versevision;
mod agent_versevision_into;
mod agent_versevision_media;
pub mod app;
mod connection_status;
pub mod demo;
pub mod diagnostics;
pub mod embedded;
mod gliding_lyrics;
mod gliding_lyrics_routes;
pub mod helper_install;
pub mod helper_links;
pub mod helper_update;
pub mod host_check;
pub mod launch;
mod live_mode;
mod lyric_lines;
mod mcp_route;
mod oauth_routes;
pub mod outputs;
pub mod pco_order;
pub mod pco_routes;
mod pco_titles;
pub mod playback_helper_install;
pub mod playback_key_watch;
pub mod playback_library;
pub mod playback_order;
pub mod playback_pairs;
pub mod playback_routes;
pub mod propresenter_add_songs;
pub mod propresenter_follow;
pub mod propresenter_helper_install;
pub mod propresenter_link;
pub mod propresenter_scan;
pub mod propresenter_template;
pub mod remote_fakes;
pub mod remote_feature;
pub mod remote_ingress;
pub mod remote_routes;
pub mod remote_types;
pub mod routes_outputs;
pub mod runtime;
pub mod security;
mod song_timeline;
pub mod startup_activation;
pub mod static_files;
pub mod validation;
pub mod versevision_addon;

#[doc(hidden)]
pub use agent_connections::{classified_connection_routes_for_test, connection_copies_for_test};
pub use agent_lights::classified_routes_for_test;
pub use agent_proposals::{
    propose_description_for_test, setup_steps_for_test, waiting_request_for_test,
};
pub use app::{build_app, default_web_root, AppOptions};
pub use outputs::OutputBackends;
pub use remote_feature::RemoteFeature;
pub use remote_ingress::RemoteIngress;
pub use remote_types::{
    ActiveEnrollment, DiagnosticsBootstrap, ManagerError, RemoteAccess, RemoteContext,
    RemoteManager, RemoteWiring,
};
pub use runtime::Runtime;
