pub mod cli;
mod core;
mod edit;
mod export;
mod frames;
mod handoff;
mod hdr;
mod preview;
mod project;
mod queue;
mod timing;
mod store;
mod tools;
mod types;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod export_tests;
#[cfg(test)]
mod agent_tests;

use crate::core::Core;
use crate::queue::Host;
use crate::types::{Clip, ExportProgress, ExportResult, ImportResult, OpenProject, Project, ProjectChangedEvent, StatusEvent};
use std::path::Path;
use std::sync::Arc;
use tauri::{Emitter, Manager, RunEvent, State};

struct TauriHost {
    app: tauri::AppHandle,
}

impl Host for TauriHost {
    fn status(&self, event: &StatusEvent) {
        let _ = self.app.emit("video-status", event);
    }
    fn allow_previews(&self, dir: &Path) {
        // Only this project's previews. Tauri cannot revoke an allowed directory (forbidding
        // it would block reopening the same project), so earlier projects stay readable until quit.
        let _ = self.app.asset_protocol_scope().allow_directory(dir, true);
    }
    fn project_changed(&self, event: &ProjectChangedEvent) {
        let _ = self.app.emit("project-changed", event);
    }
    fn export_progress(&self, event: &ExportProgress) {
        let _ = self.app.emit("export-progress", event);
    }
}

type Shared<'a> = State<'a, Arc<Core>>;

/// Run blocking work off the main thread.
async fn blocking<T: Send + 'static>(
    core: &Shared<'_>,
    f: impl FnOnce(&Core) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let core = Arc::clone(core.inner());
    tauri::async_runtime::spawn_blocking(move || f(&core))
        .await
        .map_err(|e| format!("Background task failed: {e}"))?
}

#[tauri::command]
async fn create_project(core: Shared<'_>, parent_dir: String, name: String) -> Result<OpenProject, String> {
    blocking(&core, move |c| c.create_project(&parent_dir, &name)).await
}

#[tauri::command]
async fn open_project(core: Shared<'_>, dir: String) -> Result<OpenProject, String> {
    blocking(&core, move |c| c.open_project(&dir)).await
}

#[tauri::command]
async fn import_videos(core: Shared<'_>, paths: Vec<String>) -> Result<ImportResult, String> {
    blocking(&core, move |c| c.import_videos(&paths)).await
}

#[tauri::command]
async fn remove_video(core: Shared<'_>, video_id: String) -> Result<Project, String> {
    blocking(&core, move |c| c.remove_video(&video_id)).await
}

#[tauri::command]
async fn change_clips(core: Shared<'_>, upserts: Vec<Clip>, deletes: Vec<String>) -> Result<Project, String> {
    blocking(&core, move |c| c.change_clips(upserts, deletes)).await
}

#[tauri::command]
async fn save_details(core: Shared<'_>, name: String, brief: String) -> Result<Project, String> {
    blocking(&core, move |c| c.save_details(&name, &brief)).await
}

#[tauri::command]
async fn export_handoff(core: Shared<'_>) -> Result<ExportResult, String> {
    blocking(&core, |c| c.export_handoff()).await
}

#[tauri::command]
fn cancel_export(core: Shared<'_>) {
    core.cancel_export();
}

#[tauri::command]
async fn reveal_handoff(core: Shared<'_>) -> Result<(), String> {
    blocking(&core, |c| {
        let path = c.handoff_path()?;
        let status = export::reveal_command(&path)
            .status()
            .map_err(|e| format!("Could not open Finder: {e}"))?;
        if status.success() { Ok(()) } else { Err(format!("Finder could not show {}.", path.display())) }
    })
    .await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let host = Arc::new(TauriHost { app: app.handle().clone() });
            let core = Arc::new(Core::new(host));
            app.manage(core.clone());
            // Notice changes made by the agent tool: once a second, until the app quits.
            std::thread::Builder::new()
                .name("project-watcher".into())
                .spawn(move || {
                    while !core.is_shut_down() {
                        std::thread::sleep(std::time::Duration::from_secs(1));
                        core.check_disk();
                    }
                })
                .ok();
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            create_project,
            open_project,
            import_videos,
            remove_video,
            change_clips,
            save_details,
            export_handoff,
            cancel_export,
            reveal_handoff
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|handle, event| {
        if let RunEvent::Exit = event
            && let Some(core) = handle.try_state::<Arc<Core>>()
        {
            core.shutdown();
        }
    });
}
