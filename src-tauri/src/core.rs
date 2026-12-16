//! The backend's logic, callable without Tauri. The commands in lib.rs are thin wrappers.

use crate::export::{self, run_export};
use crate::preview::Cancel;
use crate::project::{self, previews_dir};
use crate::{edit, store};
use crate::queue::{Host, PreviewManager};
use crate::tools::Tools;
use crate::types::{Clip, ExportResult, ImportResult, OpenProject, Project, ProjectChangedEvent};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

struct Open {
    dir: PathBuf,
    project: Project,
}

pub struct Core {
    open: Mutex<Option<Open>>,
    previews: PreviewManager,
    host: Arc<dyn Host>,
    shut: std::sync::atomic::AtomicBool,
    /// The running export's cancel handle, if any. Lock order: `open`, then `export`.
    export: Mutex<Option<Arc<Cancel>>>,
}

/// Clears the export slot when the export ends, however it ends.
struct ExportSlot<'a>(&'a Mutex<Option<Arc<Cancel>>>);

impl Drop for ExportSlot<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

const NO_PROJECT: &str = "No project is open.";

impl Core {
    pub fn new(host: Arc<dyn Host>) -> Core {
        Core {
            open: Mutex::new(None),
            previews: PreviewManager::new(host.clone()),
            host,
            shut: std::sync::atomic::AtomicBool::new(false),
            export: Mutex::new(None),
        }
    }

    fn export_slot(&self) -> MutexGuard<'_, Option<Arc<Cancel>>> {
        self.export.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Stop the running export, if there is one. It fails with "Export cancelled." and cleans up.
    pub fn cancel_export(&self) {
        if let Some(c) = self.export_slot().as_ref() {
            c.cancel();
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Open>> {
        self.open.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn is_shut_down(&self) -> bool {
        self.shut.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn shutdown(&self) {
        self.shut.store(true, std::sync::atomic::Ordering::SeqCst);
        self.cancel_export();
        self.previews.shutdown();
        // Give a cancelled export a moment to remove its temp folder.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while self.export_slot().is_some() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[cfg(test)]
    pub fn preview_statuses(&self) -> std::collections::HashMap<String, crate::types::VideoStatus> {
        self.previews.statuses()
    }

    fn activate(&self, slot: &mut Option<Open>, dir: PathBuf, project: Project) -> OpenProject {
        self.cancel_export();
        let statuses = self.previews.activate(&project.id, &previews_dir(&dir), &project.videos);
        let out = OpenProject {
            dir: dir.to_string_lossy().into_owned(),
            project: project.clone(),
            statuses,
        };
        *slot = Some(Open { dir, project });
        out
    }

    pub fn create_project(&self, parent_dir: &str, name: &str) -> Result<OpenProject, String> {
        let name = project::validate_project_name(name)?;
        let parent = Path::new(parent_dir)
            .canonicalize()
            .map_err(|e| format!("The folder {parent_dir} cannot be used: {e}"))?;
        if !parent.is_dir() {
            return Err(format!("{parent_dir} is not a folder."));
        }
        let dir = parent.join(&name);
        std::fs::create_dir(&dir).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!("A folder named \"{name}\" already exists in {}. Choose another name.", parent.display())
            } else {
                format!("Could not create {}: {e}", dir.display())
            }
        })?;
        let created = (|| {
            std::fs::create_dir_all(previews_dir(&dir)).map_err(|e| format!("Could not create the project folders: {e}"))?;
            let p = project::new_project(&name);
            project::save(&dir, &p)?;
            Ok::<Project, String>(p)
        })();
        let p = match created {
            Ok(p) => p,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let mut g = self.lock();
        Ok(self.activate(&mut g, dir, p))
    }

    pub fn open_project(&self, dir: &str) -> Result<OpenProject, String> {
        let dir = Path::new(dir)
            .canonicalize()
            .map_err(|e| format!("The folder {dir} cannot be opened: {e}"))?;
        let p = project::load(&dir)?;
        let mut g = self.lock();
        Ok(self.activate(&mut g, dir, p))
    }

    /// Take in a project that is newer than the one this app knew: give new videos a status and
    /// a preview, drop removed ones. The caller says whether to tell the UI.
    fn absorb(&self, o: &mut Open, new: &Project, announce: bool) {
        for v in &new.videos {
            if !o.project.videos.iter().any(|e| e.id == v.id) {
                self.previews.adopt(&new.id, v);
            }
        }
        for v in &o.project.videos {
            if !new.videos.iter().any(|e| e.id == v.id) {
                self.previews.remove(&v.id);
            }
        }
        if announce {
            self.host.project_changed(&ProjectChangedEvent { project_id: new.id.clone(), project: new.clone() });
        }
        o.project = new.clone();
    }

    /// The single path for every change the app makes. The open-project lock is held across it, so
    /// a project switch can never interleave and a save can never land in another project.
    fn mutate_open<T>(
        &self,
        expect_id: Option<&str>,
        f: impl FnOnce(&mut Project) -> Result<T, String>,
    ) -> Result<(Project, T), String> {
        let mut g = self.lock();
        let o = g.as_mut().ok_or(NO_PROJECT)?;
        if let Some(id) = expect_id
            && id != o.project.id
        {
            return Err("The project was changed meanwhile; nothing was saved.".into());
        }
        let m = store::mutate(&o.dir, Some(&o.project.id), f)?;
        // Someone else saved since we last looked: the UI gets the whole project too, because
        // the reply to this call may not carry everything (imports, removals).
        let outside = m.before_revision > o.project.revision;
        self.absorb(o, &m.project, outside);
        Ok((m.project, m.value))
    }

    /// Look at the open project's file once. Called every second by the app. A missing,
    /// unreadable or different project file is ignored: the open project stays as it is.
    pub fn check_disk(&self) {
        let mut g = self.lock();
        let Some(o) = g.as_mut() else { return };
        let Ok(p) = project::load(&o.dir) else { return };
        if p.id == o.project.id && p.revision > o.project.revision {
            self.absorb(o, &p, true);
        }
    }

    pub fn import_videos(&self, paths: &[String]) -> Result<ImportResult, String> {
        let (project_id, mut known) = {
            let g = self.lock();
            let o = g.as_ref().ok_or(NO_PROJECT)?;
            (o.project.id.clone(), o.project.videos.iter().map(|v| v.path.clone()).collect::<HashSet<_>>())
        };
        // Probing takes no lock.
        let tools = Tools::locate()?;
        let (probed, failed) = edit::probe_new(&tools, paths, &mut known);
        if probed.is_empty() {
            return Ok(ImportResult { added: probed, failed });
        }
        let (_, added) = self
            .mutate_open(Some(&project_id), |p| Ok(edit::add_videos(p, &probed)))
            .map_err(|e| format!("Nothing was added: {e}"))?;
        Ok(ImportResult { added, failed })
    }

    pub fn remove_video(&self, video_id: &str) -> Result<Project, String> {
        self.mutate_open(None, |p| edit::remove_video(p, video_id)).map(|(p, _)| p)
    }

    /// The person's changes: only the clips they touched, so other writers' clips are untouched.
    pub fn change_clips(&self, upserts: Vec<Clip>, deletes: Vec<String>) -> Result<Project, String> {
        self.mutate_open(None, |p| store::apply_clip_changes(p, &upserts, &deletes)).map(|(p, _)| p)
    }

    /// Replace the whole clip list (tests and tools that hold the full list).
    #[cfg(test)]
    pub fn save_clips(&self, clips: Vec<Clip>) -> Result<Project, String> {
        let mut ids: Vec<&str> = clips.iter().map(|c| c.id.as_str()).collect();
        ids.sort_unstable();
        if ids.windows(2).any(|w| w[0] == w[1]) {
            return Err("A clip id is used twice.".into());
        }
        let existing: Vec<String> = self.lock().as_ref().ok_or(NO_PROJECT)?.project.clips.iter().map(|c| c.id.clone()).collect();
        let deletes = existing.into_iter().filter(|id| !clips.iter().any(|c| &c.id == id)).collect();
        self.change_clips(clips, deletes)
    }

    pub fn save_details(&self, name: &str, brief: &str) -> Result<Project, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("The project needs a name.".into());
        }
        self.mutate_open(None, |p| {
            p.name = name.to_owned();
            p.brief = brief.to_owned();
            Ok(())
        })
        .map(|(p, _)| p)
    }

    /// Export from a snapshot of the saved project. No lock is held while ffmpeg runs.
    pub fn export_handoff(&self) -> Result<ExportResult, String> {
        let (dir, project_id, cancel) = {
            let g = self.lock();
            let o = g.as_ref().ok_or(NO_PROJECT)?;
            let mut slot = self.export_slot();
            if slot.is_some() {
                return Err("An export is already running.".into());
            }
            let cancel = Arc::new(Cancel::default());
            *slot = Some(cancel.clone());
            (o.dir.clone(), o.project.id.clone(), cancel)
        };
        let _guard = ExportSlot(&self.export);
        // The project as last saved by anyone, the agent tool included.
        let project = project::load(&dir)?;
        if project.id != project_id {
            return Err("The project folder now holds a different project. Nothing was exported.".into());
        }
        let tools = Tools::locate()?;
        let host = self.host.clone();
        run_export(&tools, &dir, &project, &cancel, &move |e| host.export_progress(&e))
    }

    /// The open project's handoff folder, if it has been exported.
    pub fn handoff_path(&self) -> Result<PathBuf, String> {
        let g = self.lock();
        let o = g.as_ref().ok_or(NO_PROJECT)?;
        let p = export::handoff_dir(&o.dir);
        if p.is_dir() { Ok(p) } else { Err("Nothing has been exported yet.".into()) }
    }
}
