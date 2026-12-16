//! Writing the handoff folder. No Tauri: progress goes out through a callback.

use crate::handoff::{self, HandoffClip, HandoffFile, HandoffFrames, HandoffProject, HandoffSource};
use crate::hdr::hdr_filter;
use crate::preview::{os, run_ffmpeg, with_aac_fallback, BuildError, Cancel, FIT_1280};
use crate::timing::{measure, plan_clip, read_timing, standard_rate, Plan, Rate};
use crate::tools::{probe_file, Probe, Tools};
use crate::store::{lock_file, EXPORT_LOCK_FILE};
use crate::types::{Clip, ClipStatus, ExportProgress, ExportResult, Project};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const HANDOFF_DIR: &str = "handoff";
pub const CANCELLED: &str = "Export cancelled.";
const TMP_PREFIX: &str = "handoff.tmp-";
const OLD_PREFIX: &str = "handoff.old-";
/// How far around a clip the source's frame times are read (spare footage is at most 1 s).
const READ_BEFORE: f64 = 3.0;
const READ_AFTER: f64 = 2.5;

enum Stop {
    Cancelled,
    Failed(String),
}

impl From<BuildError> for Stop {
    fn from(e: BuildError) -> Stop {
        match e {
            BuildError::Cancelled => Stop::Cancelled,
            BuildError::Hung => Stop::Failed("ffmpeg stopped responding.".to_owned()),
            BuildError::Failed(m) => Stop::Failed(m),
        }
    }
}

impl From<String> for Stop {
    fn from(m: String) -> Stop {
        Stop::Failed(m)
    }
}

pub fn handoff_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(HANDOFF_DIR)
}

fn is_real_dir(p: &Path) -> bool {
    p.symlink_metadata().map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false)
}

/// A folder this app wrote: a real directory whose clips.json says so.
pub fn is_ours(dir: &Path) -> bool {
    if !is_real_dir(dir) {
        return false;
    }
    std::fs::read_to_string(dir.join("clips.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|v| v["format"] == handoff::FORMAT)
}

fn check_replaceable(final_dir: &Path) -> Result<(), String> {
    if final_dir.symlink_metadata().is_err() || is_ours(final_dir) {
        return Ok(());
    }
    Err(format!(
        "{} already exists and was not made by ClipTagger (it has no ClipTagger clips.json), so it was left alone. \
         Move or rename it, then export again.",
        final_dir.display()
    ))
}

/// Remove temp folders from earlier exports that did not finish, and put back a handoff that a
/// crash left half-swapped. Only touches entries of the project folder with our own names.
fn clean_stale(project_dir: &Path) {
    let final_dir = handoff_dir(project_dir);
    let Ok(rd) = std::fs::read_dir(project_dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let p = e.path();
        if !is_real_dir(&p) {
            continue;
        }
        if name.starts_with(TMP_PREFIX) {
            let _ = std::fs::remove_dir_all(&p);
        } else if name.starts_with(OLD_PREFIX) {
            if final_dir.symlink_metadata().is_err() && is_ours(&p) {
                let _ = std::fs::rename(&p, &final_dir);
            } else {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
    }
}

/// Replace `handoff/` with the finished folder, keeping the old one if anything goes wrong.
fn swap_in(project_dir: &Path, tmp: &Path) -> Result<(), String> {
    let final_dir = handoff_dir(project_dir);
    check_replaceable(&final_dir)?;
    if final_dir.symlink_metadata().is_err() {
        return std::fs::rename(tmp, &final_dir).map_err(|e| format!("Could not put the handoff folder in place: {e}"));
    }
    let old = project_dir.join(format!("{OLD_PREFIX}{}", uuid::Uuid::new_v4()));
    std::fs::rename(&final_dir, &old).map_err(|e| format!("Could not replace the old handoff folder: {e}"))?;
    if let Err(e) = std::fs::rename(tmp, &final_dir) {
        let _ = std::fs::rename(&old, &final_dir);
        return Err(format!("Could not put the handoff folder in place; the old one was kept: {e}"));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// Every problem that would stop the export, found before any encoding.
fn problems(project: &Project) -> Vec<String> {
    let mut out = Vec::new();
    if project.clips.is_empty() {
        out.push("There are no accepted clips to export. Tag at least one clip, or accept the suggested ones.".to_owned());
    }
    for (i, c) in project.clips.iter().enumerate() {
        let n = i + 1;
        if c.description.trim().is_empty() {
            out.push(format!("Clip {n} has no description. Describe every clip before exporting."));
        }
        match project.videos.iter().find(|v| v.id == c.video_id) {
            None => out.push(format!("Clip {n} refers to a video that is not in the project.")),
            Some(v) if !Path::new(&v.path).is_file() => {
                out.push(format!("The source video {} is missing ({}). Put it back where it was.", v.file_name, v.path));
            }
            Some(_) => {}
        }
    }
    out.sort();
    out.dedup();
    out
}

fn ordered_clips(project: &Project) -> Vec<&Clip> {
    let pos: HashMap<&str, usize> = project.videos.iter().enumerate().map(|(i, v)| (v.id.as_str(), i)).collect();
    let mut clips: Vec<&Clip> = project.clips.iter().collect();
    clips.sort_by(|a, b| {
        let (pa, pb) = (pos.get(a.video_id.as_str()), pos.get(b.video_id.as_str()));
        pa.cmp(&pb).then(a.start.total_cmp(&b.start)).then(a.end.total_cmp(&b.end))
    });
    clips
}

fn clip_args(probe: &Probe, src: &Path, out: &Path, rate: Rate, plan: &Plan, aac: &str, hdr: Option<&str>) -> Vec<OsString> {
    let mut a: Vec<OsString> = ["-hide_banner", "-nostdin", "-nostats", "-loglevel", "error", "-progress", "pipe:1", "-y"]
        .iter()
        .map(|s| os(s))
        .collect();
    // Input seek: accurate (decodes from the keyframe before and drops what is earlier), measured
    // from the media start, and it moves audio and video together so they stay in sync.
    a.extend([os("-ss"), format!("{:.6}", plan.seek).into(), os("-i")]);
    a.push(src.into());
    a.extend([os("-map"), format!("0:{}", probe.video_index).into()]);
    if let Some(ai) = probe.audio_index {
        a.extend([os("-map"), format!("0:{ai}").into()]);
    }
    a.extend(["-sn", "-dn", "-map_chapters", "-1", "-map_metadata", "-1"].iter().map(|s| os(s)));
    // Constant rate with frame slots starting at 0, so the frame at the clip start lands on a slot.
    let mut vf = format!("fps=fps={}:start_time=0:round=near", rate.ffmpeg());
    if let Some(h) = hdr {
        vf.push(',');
        vf.push_str(h);
    }
    vf.push_str(",scale=w=trunc(iw/2)*2:h=trunc(ih/2)*2,format=yuv420p");
    a.extend([os("-vf"), vf.into()]);
    if probe.audio_index.is_some() {
        // Pad a late-starting audio stream with silence so it begins at 0 like the video.
        a.extend([os("-af"), os("aresample=async=1:first_pts=0")]);
    }
    a.extend(["-fps_mode", "passthrough"].iter().map(|s| os(s)));
    a.extend([os("-force_key_frames"), os("expr:gte(t,n_forced*1)")]);
    a.extend(["-c:v", "libx264", "-preset", "fast", "-crf", "16", "-profile:v", "high", "-tag:v", "avc1"].iter().map(|s| os(s)));
    a.extend(["-pix_fmt", "yuv420p"].iter().map(|s| os(s)));
    a.extend([os("-video_track_timescale"), rate.timescale().to_string().into()]);
    if probe.video.hdr {
        a.extend(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"].iter().map(|s| os(s)));
    }
    if probe.audio_index.is_some() {
        a.extend(["-c:a", aac, "-b:a", "192k"].iter().map(|s| os(s)));
    }
    // Exactly the planned frames. ffmpeg keeps a frame only if the cut is more than half a frame
    // past its time, so `-t` sits a quarter frame after the last frame's end; `-frames:v` is exact
    // and `-t` cuts the audio to match.
    let t = (plan.total_frames as f64 + 0.25) / rate.value();
    a.extend([os("-t"), format!("{t:.6}").into(), os("-frames:v"), plan.total_frames.to_string().into()]);
    a.extend(["-movflags", "+faststart", "-f", "mp4"].iter().map(|s| os(s)));
    a.push(out.into());
    a
}

/// Three stills from the finished clip file, by frame number, in one decoding pass.
fn make_stills(tools: &Tools, clip_file: &Path, frames_dir: &Path, id: &str, picks: [u32; 3], cancel: &Cancel) -> Result<(), Stop> {
    let mut unique: Vec<u32> = picks.to_vec();
    unique.sort_unstable();
    unique.dedup();
    let select = unique.iter().map(|n| format!("eq(n,{n})")).collect::<Vec<_>>().join("+");
    let pattern = frames_dir.join(format!(".{id}-still-%d.jpg"));
    let mut a: Vec<OsString> = ["-hide_banner", "-nostdin", "-nostats", "-loglevel", "error", "-progress", "pipe:1", "-y", "-i"]
        .iter()
        .map(|s| os(s))
        .collect();
    a.push(clip_file.into());
    a.extend([os("-an"), os("-vf"), format!("select='{select}',{FIT_1280}").into()]);
    a.extend(["-fps_mode", "passthrough", "-frames:v"].iter().map(|s| os(s)));
    a.push(unique.len().to_string().into());
    a.extend(["-q:v", "3", "-start_number", "0"].iter().map(|s| os(s)));
    a.push(pattern.into());
    run_ffmpeg(tools, &a, 1.0, cancel, &mut |_| {})?;
    let temp = |k: usize| frames_dir.join(format!(".{id}-still-{k}.jpg"));
    let names = ["start", "middle", "end"];
    for (name, pick) in names.iter().zip(picks) {
        let k = unique.iter().position(|u| *u == pick).unwrap_or(0);
        let from = temp(k);
        if !from.is_file() {
            return Err(Stop::Failed(format!("ffmpeg did not produce the {name} still for {id}.")));
        }
        std::fs::copy(&from, frames_dir.join(format!("{id}-{name}.jpg")))
            .map_err(|e| Stop::Failed(format!("Could not write the {name} still for {id}: {e}")))?;
    }
    for k in 0..unique.len() {
        let _ = std::fs::remove_file(temp(k));
    }
    Ok(())
}

fn make_clip(tools: &Tools, probe: &Probe, clip: &Clip, id: &str, tmp: &Path, cancel: &Cancel) -> Result<HandoffClip, Stop> {
    let src = Path::new(&probe.video.path);
    let rate = standard_rate(probe.video.fps);
    let timing = read_timing(
        tools,
        src,
        probe.video_index,
        Some(((clip.start - READ_BEFORE).max(0.0), clip.end + READ_AFTER)),
    )?;
    let plan = plan_clip(&timing, rate, clip.start, clip.end)?;
    if cancel.is_cancelled() {
        return Err(Stop::Cancelled);
    }

    let hdr = hdr_filter(probe, &tmp.with_file_name("cache"))?;
    let rel = format!("assets/clips/{id}.mp4");
    let out = tmp.join(&rel);
    with_aac_fallback(tools, |aac| run_ffmpeg(tools, &clip_args(probe, src, &out, rate, &plan, aac, hdr.as_deref()), 1.0, cancel, &mut |_| {}))?;

    // Describe the file as written, not as planned.
    let made = read_timing(tools, &out, 0, None)?;
    let produced = measure(&made.pts, rate, plan.lead_frames, plan.tagged_frames)?;
    let lead = plan.lead_frames;
    let n = produced.tagged_frames;
    make_stills(tools, &out, &tmp.join("frames"), id, [lead, lead + (n - 1) / 2, lead + n - 1], cancel)?;

    Ok(HandoffClip {
        id: id.to_owned(),
        description: clip.description.clone(),
        tags: clip.tags.clone(),
        must_use: clip.must_use,
        keep_audio: clip.keep_audio,
        file: rel,
        media_start: produced.media_start,
        duration: produced.duration,
        file_duration: produced.file_duration,
        width: made.width,
        height: made.height,
        fps: rate.nominal,
        has_audio: probe.audio_index.is_some(),
        frames: HandoffFrames {
            start: format!("frames/{id}-start.jpg"),
            middle: format!("frames/{id}-middle.jpg"),
            end: format!("frames/{id}-end.jpg"),
        },
        source: HandoffSource { path: probe.video.path.clone(), start: clip.start, end: clip.end },
    })
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(path)?;
        f.write_all(bytes)?;
        f.sync_all()
    };
    write().map_err(|e| format!("Could not write {}: {e}", path.display()))
}

fn build(
    tools: &Tools,
    project: &Project,
    tmp: &Path,
    cancel: &Cancel,
    progress: &dyn Fn(ExportProgress),
) -> Result<usize, Stop> {
    let dir_err = |e: std::io::Error| Stop::Failed(format!("Could not create the export folder: {e}"));
    std::fs::create_dir_all(tmp.join("assets/clips")).map_err(dir_err)?;
    std::fs::create_dir_all(tmp.join("frames")).map_err(dir_err)?;

    let clips = ordered_clips(project);
    let mut probes: HashMap<&str, Probe> = HashMap::new();
    for c in &clips {
        if probes.contains_key(c.video_id.as_str()) {
            continue;
        }
        let Some(v) = project.videos.iter().find(|v| v.id == c.video_id) else { continue };
        let mut p = probe_file(tools, Path::new(&v.path)).map_err(|m| Stop::Failed(format!("{}: {m}", v.file_name)))?;
        p.video.path = v.path.clone();
        probes.insert(c.video_id.as_str(), p);
    }

    let total = clips.len();
    let mut out = Vec::with_capacity(total);
    for (i, c) in clips.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        progress(ExportProgress { project_id: project.id.clone(), done: i, total, description: c.description.clone() });
        let id = handoff::clip_id(i + 1, &c.description);
        let Some(probe) = probes.get(c.video_id.as_str()) else { continue };
        let made = make_clip(tools, probe, c, &id, tmp, cancel).map_err(|e| match e {
            Stop::Failed(m) => Stop::Failed(format!("Clip {} \"{}\" could not be exported: {m}", i + 1, c.description.trim())),
            other => other,
        })?;
        out.push(made);
    }
    if cancel.is_cancelled() {
        return Err(Stop::Cancelled);
    }

    let file = HandoffFile {
        format: handoff::FORMAT.to_owned(),
        version: handoff::FORMAT_VERSION,
        project: HandoffProject { name: project.name.clone(), brief: project.brief.clone() },
        clips: out,
    };
    write_file(&tmp.join("HANDOFF.md"), handoff::handoff_md(&file).as_bytes())?;
    let json = serde_json::to_vec_pretty(&file).map_err(|e| Stop::Failed(format!("Could not encode clips.json: {e}")))?;
    write_file(&tmp.join("clips.json"), &json)?;
    Ok(total)
}

/// Export the project's clips to `<project_dir>/handoff`. Keeps the existing handoff unless
/// every clip succeeds.
pub fn run_export(
    tools: &Tools,
    project_dir: &Path,
    full: &Project,
    cancel: &Cancel,
    progress: &dyn Fn(ExportProgress),
) -> Result<ExportResult, String> {
    // Only accepted clips are exported; suggestions are counted and left out.
    let mut project = full.clone();
    project.clips.retain(|c| c.status == ClipStatus::Accepted);
    let left_out = full.clips.len() - project.clips.len();
    let project = &project;
    let found = problems(project);
    if !found.is_empty() {
        let mut m = found.join("\n");
        if left_out > 0 {
            m.push_str(&format!("\n{left_out} suggested clip{} not counted: accept {} first.", if left_out == 1 { " was" } else { "s were" }, if left_out == 1 { "it" } else { "them" }));
        }
        return Err(m);
    }
    // One export per project at a time, across the app and the command line. With this lock
    // held no other export has a live temp folder, so cleaning stale ones below is safe.
    let _export_lock = lock_file(
        &project_dir.join(EXPORT_LOCK_FILE),
        std::time::Duration::ZERO,
        "Another export of this project is already running (in the app or from the command line).",
    )?;
    let final_dir = handoff_dir(project_dir);
    check_replaceable(&final_dir)?;
    clean_stale(project_dir);

    let tmp = project_dir.join(format!("{TMP_PREFIX}{}", uuid::Uuid::new_v4()));
    let result = build(tools, project, &tmp, cancel, progress);
    let total = match result {
        Ok(n) => n,
        Err(stop) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(match stop {
                Stop::Cancelled => CANCELLED.to_owned(),
                Stop::Failed(m) => m,
            });
        }
    };
    if cancel.is_cancelled() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(CANCELLED.to_owned());
    }
    if let Err(m) = swap_in(project_dir, &tmp) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(m);
    }
    progress(ExportProgress { project_id: project.id.clone(), done: total, total, description: String::new() });
    Ok(ExportResult { dir: final_dir.to_string_lossy().into_owned(), clip_count: total, suggestions_left_out: left_out })
}

/// The command that shows `path`: selected in Finder, or opened in the Linux file manager.
pub fn reveal_command(path: &Path) -> std::process::Command {
    if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("/usr/bin/open");
        c.arg("-R").arg(path);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path);
        c
    }
}
