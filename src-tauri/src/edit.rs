//! Project edits shared by the app and the command line. No Tauri.

use crate::tools::{probe_file, Tools};
use crate::types::{FailedImport, Project, Video};
use std::collections::HashSet;
use std::path::Path;

/// Probe files that are not yet in the project (`known` holds the paths already there and grows).
/// Takes no lock; the duplicate check is repeated under the lock by `add_videos`.
pub fn probe_new(tools: &Tools, paths: &[String], known: &mut HashSet<String>) -> (Vec<Video>, Vec<FailedImport>) {
    let mut added = Vec::new();
    let mut failed = Vec::new();
    for raw in paths {
        let path = match Path::new(raw).canonicalize() {
            Ok(p) => p,
            Err(e) => {
                failed.push(FailedImport { path: raw.clone(), message: format!("Cannot read this file: {e}") });
                continue;
            }
        };
        let key = path.to_string_lossy().into_owned();
        if known.contains(&key) || known.contains(raw) {
            continue; // already in the project
        }
        if !path.is_file() {
            failed.push(FailedImport { path: raw.clone(), message: "This is not a file.".into() });
            continue;
        }
        match probe_file(tools, &path) {
            Ok(probe) => {
                known.insert(key);
                added.push(probe.video);
            }
            Err(m) => failed.push(FailedImport { path: raw.clone(), message: m }),
        }
    }
    (added, failed)
}

/// Add probed videos, skipping any path another writer added meanwhile. Returns those added.
pub fn add_videos(p: &mut Project, probed: &[Video]) -> Vec<Video> {
    let mut added = Vec::new();
    for v in probed {
        if p.videos.iter().any(|e| e.path == v.path) {
            continue;
        }
        p.videos.push(v.clone());
        added.push(v.clone());
    }
    added
}

pub fn remove_video(p: &mut Project, video_id: &str) -> Result<(), String> {
    let Some(v) = p.videos.iter().find(|v| v.id == video_id) else {
        return Err("That video is not in the project.".into());
    };
    let used = p.clips.iter().filter(|c| c.video_id == video_id).count();
    if used > 0 {
        return Err(format!(
            "{} is used by {used} clip{}. Delete {} first.",
            v.file_name,
            if used == 1 { "" } else { "s" },
            if used == 1 { "it" } else { "them" }
        ));
    }
    p.videos.retain(|v| v.id != video_id);
    Ok(())
}

/// A video named by id or by unique file name.
pub fn find_video<'a>(p: &'a Project, key: &str) -> Result<&'a Video, String> {
    if let Some(v) = p.videos.iter().find(|v| v.id == key) {
        return Ok(v);
    }
    let by_name: Vec<&Video> = p.videos.iter().filter(|v| v.file_name == key).collect();
    match by_name.as_slice() {
        [v] => Ok(v),
        [] => {
            let names: Vec<&str> = p.videos.iter().map(|v| v.file_name.as_str()).collect();
            Err(format!("No video \"{key}\" in the project. Videos: {}.", if names.is_empty() { "none".into() } else { names.join(", ") }))
        }
        many => Err(format!("\"{key}\" matches {} videos; use the video id instead.", many.len())),
    }
}
