//! project.json: loading, atomic saving, validation. No Tauri, no ffmpeg.

use crate::types::{Clip, Project, Video, PROJECT_VERSION};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const PROJECT_FILE: &str = "project.json";

pub fn project_file(dir: &Path) -> PathBuf {
    dir.join(PROJECT_FILE)
}

pub fn previews_dir(dir: &Path) -> PathBuf {
    dir.join("cache").join("previews")
}

/// Read a project. Corrupt files and unknown versions are refused; the file is never touched.
pub fn load(dir: &Path) -> Result<Project, String> {
    let file = project_file(dir);
    let text = std::fs::read_to_string(&file).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("{} is not a ClipTagger project (no project.json).", dir.display())
        } else {
            format!("Could not read {}: {e}", file.display())
        }
    })?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("{} is corrupt and was left untouched: {e}", file.display()))?;
    match value.get("version").and_then(|v| v.as_u64()) {
        Some(v) if v == PROJECT_VERSION as u64 => {}
        Some(v) => {
            return Err(format!(
                "{} was made by a newer or unknown version of ClipTagger (project version {v}, this app reads version {PROJECT_VERSION}). It was left untouched.",
                file.display()
            ));
        }
        None => {
            return Err(format!("{} has no version and was left untouched.", file.display()));
        }
    }
    serde_json::from_value(value)
        .map_err(|e| format!("{} is corrupt and was left untouched: {e}", file.display()))
}

/// Write to a temp file in the same folder, flush to disk, then rename over project.json.
pub fn save(dir: &Path, project: &Project) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(project).map_err(|e| format!("Could not encode project: {e}"))?;
    let tmp = dir.join(format!("{PROJECT_FILE}.{}.tmp", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
        std::fs::rename(&tmp, project_file(dir))?;
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Could not save project: {e}")
    })
}

pub fn validate_project_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("The project needs a name.".into());
    }
    if n == "." || n == ".." || n.contains(['/', '\\', '\0', ':']) || n.starts_with('.') {
        return Err("The project name cannot be used as a folder name (no slashes or colons, and it cannot start with a dot).".into());
    }
    Ok(n.to_owned())
}

pub fn new_project(name: &str) -> Project {
    Project {
        version: PROJECT_VERSION,
        id: uuid::Uuid::new_v4().to_string(),
        name: name.to_owned(),
        brief: String::new(),
        revision: 0,
        videos: Vec::new(),
        clips: Vec::new(),
    }
}

/// Make `<parent>/<name>` with an empty project in it. A folder that exists is refused.
pub fn create(parent: &Path, name: &str, brief: &str) -> Result<(PathBuf, Project), String> {
    let name = validate_project_name(name)?;
    let shown = parent.display();
    let parent = parent.canonicalize().map_err(|e| format!("The folder {shown} cannot be used: {e}"))?;
    if !parent.is_dir() {
        return Err(format!("{shown} is not a folder."));
    }
    let dir = parent.join(&name);
    std::fs::create_dir(&dir).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!("A folder named \"{name}\" already exists in {}. Choose another name.", parent.display())
        } else {
            format!("Could not create {}: {e}", dir.display())
        }
    })?;
    let mut p = new_project(&name);
    p.brief = brief.to_owned();
    let filled = std::fs::create_dir_all(previews_dir(&dir))
        .map_err(|e| format!("Could not create the project folders: {e}"))
        .and_then(|()| save(&dir, &p));
    if let Err(e) = filled {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    Ok((dir, p))
}

/// `0 <= start < end <= duration`, known video, unique non-empty ids, finite numbers.
pub fn validate_clips(clips: &[Clip], videos: &[Video]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for (i, c) in clips.iter().enumerate() {
        let n = i + 1;
        if c.id.is_empty() || !seen.insert(c.id.as_str()) {
            return Err(format!("Clip {n}: its id is empty or used twice."));
        }
        let Some(v) = videos.iter().find(|v| v.id == c.video_id) else {
            return Err(format!("Clip {n}: it refers to a video that is not in the project."));
        };
        if !c.start.is_finite() || !c.end.is_finite() {
            return Err(format!("Clip {n}: start and end must be numbers."));
        }
        if c.start < 0.0 {
            return Err(format!("Clip {n}: start ({:.2}s) is before the start of {}.", c.start, v.file_name));
        }
        if c.start >= c.end {
            return Err(format!("Clip {n}: start ({:.2}s) must be before end ({:.2}s).", c.start, c.end));
        }
        // Small tolerance for float round trips through the UI.
        if c.end > v.duration + 1e-3 {
            return Err(format!(
                "Clip {n}: end ({:.2}s) is past the end of {} ({:.2}s).",
                c.end, v.file_name, v.duration
            ));
        }
    }
    Ok(())
}
