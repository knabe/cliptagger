//! The preview queue: one ffmpeg at a time, one worker thread, status kept here.
//!
//! Every status change updates the map and emits the event while holding the state lock, and
//! `activate` returns the map under the same lock. So the statuses returned by `open_project`
//! and the events that follow are one consistent, ordered history.

use crate::preview::{build_preview, BuildError, Cancel};
use crate::tools::{probe_file, Tools};
use crate::types::{StatusEvent, Video, VideoStatus};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

/// What the manager needs from the outside world (Tauri in the app, a collector in tests).
pub trait Host: Send + Sync {
    fn status(&self, event: &StatusEvent);
    /// Called with a project's `cache/previews` directory so the webview may read it.
    fn allow_previews(&self, dir: &Path);
    fn export_progress(&self, event: &crate::types::ExportProgress);
    fn project_changed(&self, event: &crate::types::ProjectChangedEvent);
}

struct Running {
    video_id: String,
    cancel: Arc<Cancel>,
}

#[derive(Default)]
struct State {
    project_id: String,
    previews_dir: PathBuf,
    generation: u64,
    queue: VecDeque<Video>,
    running: Option<Running>,
    statuses: HashMap<String, VideoStatus>,
    shutdown: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    host: Arc<dyn Host>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set_status(&self, st: &mut State, video_id: &str, status: VideoStatus) {
        st.statuses.insert(video_id.to_owned(), status.clone());
        self.host.status(&StatusEvent {
            project_id: st.project_id.clone(),
            video_id: video_id.to_owned(),
            status,
        });
    }
}

pub struct PreviewManager {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

pub fn preview_path(dir: &Path, video_id: &str) -> PathBuf {
    dir.join(format!("{video_id}.mp4"))
}

fn partial_path(dir: &Path, video_id: &str) -> PathBuf {
    dir.join(format!("{video_id}.partial"))
}

fn remove_partials(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "partial") {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

pub fn preview_is_current(preview: &Path, source: &Path) -> bool {
    let (Ok(pm), Ok(sm)) = (preview.metadata(), source.metadata()) else {
        return false;
    };
    if pm.len() == 0 {
        return false;
    }
    match (pm.modified(), sm.modified()) {
        (Ok(p), Ok(s)) => p >= s,
        _ => true,
    }
}

impl PreviewManager {
    pub fn new(host: Arc<dyn Host>) -> PreviewManager {
        let shared = Arc::new(Shared { state: Mutex::new(State::default()), wake: Condvar::new(), host });
        let s2 = shared.clone();
        let handle = std::thread::Builder::new()
            .name("preview-worker".into())
            .spawn(move || worker_loop(s2))
            .ok();
        PreviewManager { shared, worker: Mutex::new(handle) }
    }

    /// Switch to a project: kill the running build, drop the queue, clean `.partial` files,
    /// open the asset scope, and queue what is missing. Returns the initial statuses
    /// (no events are emitted for them).
    pub fn activate(&self, project_id: &str, dir: &Path, videos: &[Video]) -> HashMap<String, VideoStatus> {
        let _ = std::fs::create_dir_all(dir);
        let mut st = self.shared.lock();
        st.generation += 1;
        if let Some(r) = &st.running {
            r.cancel.cancel();
        }
        st.queue.clear();
        st.statuses.clear();
        st.project_id = project_id.to_owned();
        st.previews_dir = dir.to_path_buf();
        remove_partials(dir);
        self.shared.host.allow_previews(dir);
        for v in videos {
            let src = Path::new(&v.path);
            let status = if !src.exists() {
                VideoStatus::Missing
            } else {
                let p = preview_path(dir, &v.id);
                if preview_is_current(&p, src) {
                    VideoStatus::Ready { preview_path: p.to_string_lossy().into_owned() }
                } else {
                    st.queue.push_back(v.clone());
                    VideoStatus::Queued
                }
            };
            st.statuses.insert(v.id.clone(), status);
        }
        let out = st.statuses.clone();
        drop(st);
        self.shared.wake.notify_all();
        out
    }

    /// A video that appeared in the project file: give it a status like `activate` does, and
    /// queue its preview if it needs one. Does nothing for a video already known.
    pub fn adopt(&self, project_id: &str, video: &Video) {
        let mut st = self.shared.lock();
        if st.project_id != project_id || st.statuses.contains_key(&video.id) {
            return;
        }
        let src = Path::new(&video.path);
        if !src.exists() {
            self.shared.set_status(&mut st, &video.id, VideoStatus::Missing);
            return;
        }
        let p = preview_path(&st.previews_dir, &video.id);
        if preview_is_current(&p, src) {
            let status = VideoStatus::Ready { preview_path: p.to_string_lossy().into_owned() };
            self.shared.set_status(&mut st, &video.id, status);
            return;
        }
        st.queue.push_back(video.clone());
        self.shared.set_status(&mut st, &video.id, VideoStatus::Queued);
        drop(st);
        self.shared.wake.notify_all();
    }

    /// Forget a video: dequeue it, kill its build, delete its preview (and nothing else).
    pub fn remove(&self, video_id: &str) {
        let mut st = self.shared.lock();
        st.queue.retain(|v| v.id != video_id);
        if let Some(r) = &st.running
            && r.video_id == video_id
        {
            r.cancel.cancel();
        }
        st.statuses.remove(video_id);
        let dir = st.previews_dir.clone();
        drop(st);
        let _ = std::fs::remove_file(preview_path(&dir, video_id));
        let _ = std::fs::remove_file(partial_path(&dir, video_id));
    }

    #[cfg(test)]
    pub fn statuses(&self) -> HashMap<String, VideoStatus> {
        self.shared.lock().statuses.clone()
    }

    /// Kill any ffmpeg and stop the worker. Safe to call more than once.
    pub fn shutdown(&self) {
        {
            let mut st = self.shared.lock();
            st.shutdown = true;
            st.generation += 1;
            st.queue.clear();
            if let Some(r) = &st.running {
                r.cancel.cancel();
            }
        }
        self.shared.wake.notify_all();
        let handle = self.worker.lock().ok().and_then(|mut g| g.take());
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

impl Drop for PreviewManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(shared: Arc<Shared>) {
    loop {
        let (video, project_id, dir, generation, cancel) = {
            let mut st = shared.lock();
            loop {
                if st.shutdown {
                    return;
                }
                if let Some(v) = st.queue.pop_front() {
                    let cancel = Arc::new(Cancel::default());
                    st.running = Some(Running { video_id: v.id.clone(), cancel: cancel.clone() });
                    shared.set_status(&mut st, &v.id, VideoStatus::Building { progress: 0.0 });
                    break (v, st.project_id.clone(), st.previews_dir.clone(), st.generation, cancel);
                }
                st = shared.wake.wait(st).unwrap_or_else(|p| p.into_inner());
            }
        };
        run_job(&shared, &video, &project_id, &dir, generation, &cancel);
        shared.lock().running = None;
    }
}

enum Outcome {
    Built,
    Missing,
    Failed(String),
    Cancelled,
}

fn run_job(shared: &Shared, video: &Video, project_id: &str, dir: &Path, generation: u64, cancel: &Arc<Cancel>) {
    let src = Path::new(&video.path);
    let partial = partial_path(dir, &video.id);
    let final_path = preview_path(dir, &video.id);

    let outcome = if !src.exists() {
        Outcome::Missing
    } else {
        match Tools::locate().and_then(|tools| {
            let probe = probe_file(&tools, src)?;
            Ok((tools, probe))
        }) {
            Err(m) => Outcome::Failed(m),
            Ok((tools, probe)) => {
                let _ = std::fs::create_dir_all(dir);
                let _ = std::fs::remove_file(&partial);
                let mut on_progress = |p: f64| {
                    let mut st = shared.lock();
                    if st.generation == generation && !cancel.is_cancelled() && st.project_id == project_id {
                        shared.set_status(&mut st, &video.id, VideoStatus::Building { progress: p });
                    }
                };
                let cache = dir.parent().unwrap_or(dir); // previews live in <project>/cache/previews
                match build_preview(&tools, &probe, src, cache, &partial, cancel, &mut on_progress) {
                    Ok(()) => Outcome::Built,
                    Err(BuildError::Cancelled) => Outcome::Cancelled,
                    Err(BuildError::Hung) => Outcome::Failed("ffmpeg stopped responding.".to_owned()),
                    Err(BuildError::Failed(m)) => Outcome::Failed(m),
                }
            }
        }
    };

    // Decide and rename under the lock, so remove_video / project switch cannot interleave.
    let mut st = shared.lock();
    let stale = cancel.is_cancelled() || st.generation != generation;
    if stale {
        let _ = std::fs::remove_file(&partial);
        return;
    }
    let status = match outcome {
        Outcome::Built => match std::fs::rename(&partial, &final_path) {
            Ok(()) => VideoStatus::Ready { preview_path: final_path.to_string_lossy().into_owned() },
            Err(e) => {
                let _ = std::fs::remove_file(&partial);
                VideoStatus::Error { message: format!("Could not save the preview: {e}") }
            }
        },
        Outcome::Missing => VideoStatus::Missing,
        Outcome::Failed(m) => {
            let _ = std::fs::remove_file(&partial);
            VideoStatus::Error { message: m }
        }
        Outcome::Cancelled => {
            let _ = std::fs::remove_file(&partial);
            return;
        }
    };
    shared.set_status(&mut st, &video.id, status);
}
