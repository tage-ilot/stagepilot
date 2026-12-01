//! The parts of the Mac App Store edition that live in the desktop shell (`--no-default-features --features mas`, see
//! docs/mac-app-store.md): the system's open dialogs for the two things the sandbox only allows the person to hand over, ProPresenter's
//! folder and the settings of the direct-download StagePilot, and the install of the bookmark calls.
//!
//! Nothing here is compiled into the direct-download edition.

use serde::Serialize;
use stagepilot_core::import_direct::{self, ImportReport};
use tauri_plugin_dialog::DialogExt;

use super::{restart_backend_around, settings_path, BackendSupervisor};

/// Installs the system's bookmark calls for the ProPresenter Link. Before the engine starts.
pub fn install_folder_scope() {
    #[cfg(target_os = "macos")]
    {
        use std::sync::Arc;
        let _ = stagepilot_propresenter::link::folder_scope::install(Arc::new(
            super::mas_bookmark::MacScope::default(),
        ));
    }
}

/// The folder the person chose and the bookmark that lets the sandbox open it again.
#[derive(Debug, Serialize)]
pub struct ChosenFolder {
    path: String,
    bookmark: String,
}

/// The open dialog for ProPresenter's folder. `None`: the person closed the dialog. The window saves the answer with
/// `PUT /api/v1/propresenter-link/folder`.
#[tauri::command]
pub async fn mas_choose_propresenter_folder(
    app: tauri::AppHandle,
) -> Result<Option<ChosenFolder>, String> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Choose the ProPresenter folder")
            .blocking_pick_folder()
    })
    .await
    .map_err(|_| "The folder dialog stopped.".to_string())?;
    let Some(picked) = picked else {
        return Ok(None);
    };
    let path = picked
        .into_path()
        .map_err(|_| "That is not a folder StagePilot can use.".to_string())?;
    #[cfg(target_os = "macos")]
    let bookmark = super::mas_bookmark::make(&path)?;
    #[cfg(not(target_os = "macos"))]
    let bookmark = String::new();
    Ok(Some(ChosenFolder {
        path: path.display().to_string(),
        bookmark,
    }))
}

/// What the window shows after an import.
#[derive(Debug, Serialize)]
pub struct Imported {
    copied: Vec<String>,
    /// Where what was here before was put aside, when something was.
    backup: Option<String>,
}

impl From<ImportReport> for Imported {
    fn from(report: ImportReport) -> Self {
        Self {
            copied: report.copied,
            backup: report.backup.map(|dir| dir.display().to_string()),
        }
    }
}

/// The person pressed *Import settings from the direct-download StagePilot*: an open dialog (a folder, or `settings.json` itself when
/// `file` is true), and only what they chose is read. The engine is stopped while the files are copied and started again.
/// `None`: the person closed the dialog.
#[tauri::command]
pub async fn mas_import_direct_settings(
    app: tauri::AppHandle,
    supervisor: tauri::State<'_, BackendSupervisor>,
    file: bool,
) -> Result<Option<Imported>, String> {
    let dialog_app = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let dialog = dialog_app
            .dialog()
            .file()
            .set_title("Choose the settings of the direct-download StagePilot");
        if file {
            dialog
                .add_filter("StagePilot settings", &["json"])
                .blocking_pick_file()
        } else {
            dialog.blocking_pick_folder()
        }
    })
    .await
    .map_err(|_| "The dialog stopped.".to_string())?;
    let Some(picked) = picked else {
        return Ok(None);
    };
    let chosen = picked
        .into_path()
        .map_err(|_| "That is not something StagePilot can read.".to_string())?;
    let destination = settings_path();
    let (_, report) = restart_backend_around(&app, supervisor.inner(), move || {
        import_direct::import(&chosen, &destination).map_err(|error| error.words())
    })
    .await?;
    Ok(Some(report.into()))
}
