//! Integration tests: real ffmpeg on short generated clips in temp dirs.

use crate::core::Core;
use crate::preview::{aac_encoder, build_args, run_ffmpeg_limited, BuildError, Cancel, Encoder};
use crate::queue::Host;
use crate::tools::{probe_file, Tools};
use crate::types::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Collector {
    pub(crate) events: Mutex<Vec<StatusEvent>>,
    allowed: Mutex<Vec<PathBuf>>,
    pub(crate) exports: Mutex<Vec<ExportProgress>>,
    pub(crate) changes: Mutex<Vec<ProjectChangedEvent>>,
}

impl Host for Collector {
    fn status(&self, e: &StatusEvent) {
        self.events.lock().unwrap().push(e.clone());
    }
    fn allow_previews(&self, dir: &Path) {
        self.allowed.lock().unwrap().push(dir.to_path_buf());
    }
    fn project_changed(&self, e: &ProjectChangedEvent) {
        self.changes.lock().unwrap().push(e.clone());
    }
    fn export_progress(&self, e: &ExportProgress) {
        self.exports.lock().unwrap().push(e.clone());
    }
}

pub(crate) fn tools() -> Tools {
    Tools::locate().expect("ffmpeg must be installed to run these tests")
}

pub(crate) fn ffmpeg(args: &[&str]) {
    let out = Command::new(&tools().ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "ffmpeg {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
}

pub(crate) fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

pub(crate) fn ffprobe(path: &Path) -> Value {
    let out = Command::new(&tools().ffprobe)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams", "-i"])
        .arg(path)
        .output()
        .unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}

pub(crate) fn f(v: &Value) -> f64 {
    v.as_str().and_then(|x| x.parse().ok()).or_else(|| v.as_f64()).unwrap_or(f64::NAN)
}

pub(crate) fn stream<'a>(j: &'a Value, kind: &str) -> Option<&'a Value> {
    j["streams"].as_array().unwrap().iter().find(|s| s["codec_type"] == kind)
}

pub(crate) fn new_core() -> (Arc<Collector>, Core) {
    let host = Arc::new(Collector::default());
    (host.clone(), Core::new(host))
}

fn wait_status(core: &Core, id: &str, secs: u64, pred: impl Fn(&VideoStatus) -> bool) -> VideoStatus {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(st) = core.preview_statuses().get(id)
            && pred(st)
        {
            return st.clone();
        }
        assert!(Instant::now() < end, "timed out; statuses: {:?}", core.preview_statuses());
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_ready(core: &Core, id: &str) -> PathBuf {
    match wait_status(core, id, 120, |s| matches!(s, VideoStatus::Ready { .. } | VideoStatus::Error { .. })) {
        VideoStatus::Ready { preview_path } => PathBuf::from(preview_path),
        other => panic!("preview did not build: {other:?}"),
    }
}

/// Create a project in `dir`, import `clip`, wait for its preview.
fn project_with(core: &Core, dir: &Path, clip: &Path) -> (OpenProject, Video, PathBuf) {
    let op = core.create_project(s(dir), "proj").unwrap();
    let r = core.import_videos(&[s(clip).to_owned()]).unwrap();
    assert!(r.failed.is_empty(), "{:?}", r.failed);
    assert_eq!(r.added.len(), 1);
    let v = r.added[0].clone();
    let preview = wait_ready(core, &v.id);
    (op, v, preview)
}

pub(crate) fn base_clip(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=320x180:rate=30:duration=3",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=3",
        "-c:v", "libx264", "-g", "300", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", s(&p),
    ]);
    p
}

pub(crate) fn keyframe_times(path: &Path) -> Vec<f64> {
    let out = Command::new(&tools().ffprobe)
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time,flags", "-of", "csv=p=0", "-i"])
        .arg(path)
        .output()
        .unwrap();
    let mut t: Vec<f64> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let (pts, flags) = l.split_once(',')?;
            flags.contains('K').then(|| pts.parse().ok()).flatten()
        })
        .collect();
    t.sort_by(|a, b| a.partial_cmp(b).unwrap());
    t
}

fn packet_count(path: &Path, sel: &str) -> usize {
    let out = Command::new(&tools().ffprobe)
        .args(["-v", "error", "-select_streams", sel, "-show_entries", "packet=pts_time", "-of", "csv=p=0", "-i"])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.trim().is_empty()).count()
}

pub(crate) fn pgrep(pattern: &str) -> bool {
    Command::new("pgrep").args(["-f", pattern]).output().map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn rotation_swaps_size_and_preview_is_upright() {
    let d = tempfile::tempdir().unwrap();
    let base = base_clip(d.path(), "base.mp4");
    let rot = d.path().join("rot.mp4");
    ffmpeg(&["-display_rotation", "90", "-i", s(&base), "-c", "copy", s(&rot)]);
    let (_h, core) = new_core();
    let (_, v, preview) = project_with(&core, d.path(), &rot);
    assert_eq!((v.width, v.height), (180, 320), "display size must be after rotation");
    let j = ffprobe(&preview);
    let vs = stream(&j, "video").unwrap();
    assert_eq!((vs["width"].as_u64(), vs["height"].as_u64()), (Some(180), Some(320)));
    assert!(vs["side_data_list"].is_null(), "rotation must be applied, not carried: {vs}");
    assert_eq!(vs["pix_fmt"], "yuv420p");
    core.shutdown();
}

#[test]
fn large_and_odd_sizes_are_fitted_and_even() {
    let d = tempfile::tempdir().unwrap();
    let big = d.path().join("big.mkv");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc=size=1919x1079:rate=15:duration=1", "-c:v", "mjpeg", "-pix_fmt", "yuvj444p", s(&big)]);
    let (_h, core) = new_core();
    let (_, v, preview) = project_with(&core, d.path(), &big);
    assert_eq!((v.width, v.height), (1919, 1079));
    let j = ffprobe(&preview);
    let vs = stream(&j, "video").unwrap();
    let (w, h) = (vs["width"].as_u64().unwrap(), vs["height"].as_u64().unwrap());
    assert!(w <= 1280 && h <= 720 && w % 2 == 0 && h % 2 == 0, "{w}x{h}");
    core.shutdown();
}

#[test]
fn no_audio_file() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("silent.mp4");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc=size=320x180:rate=30:duration=2", "-c:v", "libx264", "-pix_fmt", "yuv420p", s(&p)]);
    let (_h, core) = new_core();
    let (_, v, preview) = project_with(&core, d.path(), &p);
    assert!(!v.has_audio);
    assert!(stream(&ffprobe(&preview), "audio").is_none());
    core.shutdown();
}

#[test]
fn variable_frame_rate_is_detected_and_timestamps_kept() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("vfr.mp4");
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=320x180:rate=30:duration=4",
        "-vf", "select='lt(mod(n,10),4)'", "-fps_mode", "vfr", "-c:v", "libx264", "-pix_fmt", "yuv420p", s(&p),
    ]);
    let (_h, core) = new_core();
    let (_, v, preview) = project_with(&core, d.path(), &p);
    assert!(v.variable_frame_rate, "fps {}", v.fps);
    assert_eq!(packet_count(&p, "v:0"), packet_count(&preview, "v:0"), "no frames may be duplicated or dropped");
    core.shutdown();
}

#[test]
fn a_video_that_starts_late_has_a_picture_at_zero() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("late.mp4");
    // The sound starts at 0 and the picture 0.2 s later, as in trimmed clips.
    ffmpeg(&[
        "-f", "lavfi", "-i", "sine=frequency=440:duration=3",
        "-itsoffset", "0.2", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=30:duration=3",
        "-fps_mode", "passthrough", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", s(&p),
    ]);
    let times = |path: &Path| -> Vec<f64> {
        let out = Command::new(&tools().ffprobe)
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pts_time", "-of", "csv=p=0", "-i"])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim_end_matches(',').parse().ok()).collect()
    };
    let src = times(&p);
    assert!(src[0] > 0.1, "test setup: first frame at {}", src[0]);
    let (_h, core) = new_core();
    let (_, _, preview) = project_with(&core, d.path(), &p);
    let got = times(&preview);
    assert_eq!(got.len(), src.len());
    assert!(got[0].abs() < 1e-6, "first frame at {}", got[0]);
    // Only the first frame moved.
    for (g, s) in got.iter().zip(&src).skip(1) {
        assert!((g - s).abs() < 0.002, "{g} vs {s}");
    }
    let dur = |path: &Path| f(&stream(&ffprobe(path), "video").unwrap()["duration"]);
    assert!((dur(&preview) - src[0] - dur(&p)).abs() < 0.005, "the last frame was cut short");
    core.shutdown();
}

#[test]
fn nonzero_start_and_av_offset_are_preserved() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("offset.mkv");
    // Everything shifted by 2.5 s, audio a further 0.3 s late.
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=320x180:rate=30:duration=3",
        "-itsoffset", "0.3", "-f", "lavfi", "-i", "sine=frequency=440:duration=3",
        "-output_ts_offset", "2.5", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", s(&p),
    ]);
    let src = ffprobe(&p);
    let src_start = f(&src["format"]["start_time"]);
    assert!((src_start - 2.5).abs() < 0.05, "test setup: start {src_start}");
    let src_v = f(&stream(&src, "video").unwrap()["start_time"]);
    let src_a = f(&stream(&src, "audio").unwrap()["start_time"]);
    let (_h, core) = new_core();
    let (_, v, preview) = project_with(&core, d.path(), &p);
    assert!((v.duration - 3.3).abs() < 0.1, "end of the late audio, measured from the media start: duration {}", v.duration);
    let j = ffprobe(&preview);
    let pv = f(&stream(&j, "video").unwrap()["start_time"]);
    let pa = f(&stream(&j, "audio").unwrap()["start_time"]);
    // Preview time = source time minus the media start, per stream.
    assert!((pv - (src_v - src_start)).abs() < 0.06, "video start {pv} vs {}", src_v - src_start);
    assert!((pa - (src_a - src_start)).abs() < 0.06, "audio start {pa} vs {}", src_a - src_start);
    assert!((pa - pv - (src_a - src_v)).abs() < 0.06, "A/V offset changed");
    let pd = f(&j["format"]["duration"]);
    assert!((pd - v.duration).abs() < 0.2, "preview {pd} vs source {}", v.duration);
    core.shutdown();
}

#[test]
fn cover_art_is_never_the_video() {
    let d = tempfile::tempdir().unwrap();
    let base = base_clip(d.path(), "base.mp4");
    let cover = d.path().join("cover.png");
    ffmpeg(&["-f", "lavfi", "-i", "color=c=red:size=500x500", "-frames:v", "1", s(&cover)]);
    let p = d.path().join("covered.mp4");
    // Cover art first, so it would be stream 0.
    ffmpeg(&["-i", s(&cover), "-i", s(&base), "-map", "0", "-map", "1", "-c", "copy", "-disposition:v:0", "attached_pic", s(&p)]);
    let (_h, core) = new_core();
    let (_, v, preview) = project_with(&core, d.path(), &p);
    assert_eq!((v.width, v.height), (320, 180));
    let j = ffprobe(&preview);
    let videos = j["streams"].as_array().unwrap().iter().filter(|s| s["codec_type"] == "video").count();
    assert_eq!(videos, 1);
    assert_eq!(stream(&j, "video").unwrap()["width"].as_u64(), Some(320));
    core.shutdown();
}

#[test]
fn hdr_hlg_is_tone_mapped_to_8bit_bt709() {
    let top = tempfile::tempdir().unwrap();
    // The colour table's path goes into a filter, so every special character has to survive.
    let d = tempfile::Builder::new().prefix("it's [a], b; c=d \\ 100% é ").tempdir_in(top.path()).unwrap();
    let p = d.path().join("hlg.mov");
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=320x180:rate=30:duration=2", "-pix_fmt", "yuv420p10le",
        "-c:v", "libx265", "-tag:v", "hvc1",
        "-x265-params", "log-level=error:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc", s(&p),
    ]);
    let (_h, core) = new_core();
    let (_, v, preview) = project_with(&core, d.path(), &p);
    assert!(v.hdr);
    let j = ffprobe(&preview);
    let vs = stream(&j, "video").unwrap();
    assert_eq!(vs["pix_fmt"], "yuv420p");
    assert_eq!(vs["color_transfer"], "bt709");
    core.shutdown();
}

#[test]
fn an_encoder_that_never_starts_is_stopped_but_a_slow_one_is_not() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let fake = |name: &str, body: &str| {
        let p = d.path().join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        Tools { ffmpeg: p, ffprobe: PathBuf::new() }
    };
    let run = |t: &Tools| run_ffmpeg_limited(t, &[], 1.0, &Cancel::default(), &mut |_| {}, Some(Duration::from_secs(1)));
    // Keeps reporting, like a real ffmpeg whose encoder hangs, but never gets anywhere.
    let stuck = fake("stuck", "while :; do echo frame=0; echo out_time_us=N/A; sleep 0.1; done");
    let begun = Instant::now();
    assert!(matches!(run(&stuck), Err(BuildError::Hung)));
    assert!(begun.elapsed() < Duration::from_secs(10));
    // Once something is encoded the limit no longer applies.
    let slow = fake("slow", "echo frame=1; for i in 1 2 3 4 5; do sleep 0.4; echo frame=1; done");
    assert!(run(&slow).is_ok());
}

#[test]
fn keyframes_at_least_every_half_second_with_both_encoders() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("long_gop.mp4");
    // Source has one keyframe per 10 s; the preview must not inherit that.
    ffmpeg(&["-f", "lavfi", "-i", "testsrc=size=320x180:rate=30:duration=10", "-c:v", "libx264", "-g", "300", "-pix_fmt", "yuv420p", s(&p)]);
    let t = tools();
    let probe = probe_file(&t, &p).unwrap();
    for enc in [Encoder::VideoToolbox, Encoder::X264] {
        let out = d.path().join(format!("{enc:?}.mp4"));
        let args = build_args(&probe, &p, &out, enc, aac_encoder(&t), None);
        let limit = (enc == Encoder::VideoToolbox).then_some(Duration::from_secs(30));
        match run_ffmpeg_limited(&t, &args, probe.video.duration, &Cancel::default(), &mut |_| {}, limit) {
            Ok(()) => {}
            Err(e) if enc == Encoder::VideoToolbox => {
                eprintln!("VideoToolbox unavailable here, skipped: {e:?}");
                continue;
            }
            Err(e) => panic!("{enc:?}: {e:?}"),
        }
        let k = keyframe_times(&out);
        assert!(k.len() >= 19, "{enc:?}: only {} keyframes", k.len());
        assert!(k[0] < 0.05, "{enc:?}: first keyframe at {}", k[0]);
        let dur = f(&ffprobe(&out)["format"]["duration"]);
        let mut all = k.clone();
        all.push(dur);
        let worst = all.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
        assert!(worst <= 0.5, "{enc:?}: gap {worst}s between keyframes");
    }
}

#[test]
fn project_round_trip_and_clip_validation() {
    let d = tempfile::tempdir().unwrap();
    let clip = base_clip(d.path(), "a.mp4");
    let (_h, core) = new_core();
    let (op, v, _) = project_with(&core, d.path(), &clip);
    let dir = op.dir.clone();

    let mk = |id: &str, start: f64, end: f64| Clip {
        id: id.into(), video_id: v.id.clone(), start, end,
        description: "a shot".into(), tags: vec!["x".into()], must_use: true, keep_audio: false,
        status: ClipStatus::Accepted, created_by: Creator::Person,
    };
    // Invalid lists are refused whole and change nothing.
    for bad in [
        vec![mk("c", 1.0, 1.0)],
        vec![mk("c", 2.0, 1.0)],
        vec![mk("c", -0.1, 1.0)],
        vec![mk("c", 0.0, v.duration + 1.0)],
        vec![mk("c", 0.0, f64::NAN)],
        vec![mk("c", 0.0, 1.0), mk("c", 1.0, 2.0)],
        vec![Clip { video_id: "nope".into(), ..mk("c", 0.0, 1.0) }],
    ] {
        assert!(core.save_clips(bad).is_err());
    }
    let p = core.save_clips(vec![mk("c1", 0.0, 1.0), mk("c2", 1.0, v.duration)]).unwrap();
    assert_eq!(p.clips.len(), 2);
    let p = core.save_details("Renamed", "make it fast").unwrap();
    assert_eq!((p.name.as_str(), p.brief.as_str()), ("Renamed", "make it fast"));
    assert!(core.save_details("  ", "x").is_err());

    // A video used by clips cannot be removed.
    assert!(core.remove_video(&v.id).unwrap_err().contains("used by 2 clips"));

    // Reopen from disk in a fresh backend: identical project, preview already there.
    core.shutdown();
    let (_h2, core2) = new_core();
    let reopened = core2.open_project(&dir).unwrap();
    assert_eq!(reopened.project, p);
    assert!(matches!(reopened.statuses[&v.id], VideoStatus::Ready { .. }), "{:?}", reopened.statuses);
    let json: Value = serde_json::from_slice(&std::fs::read(Path::new(&dir).join("project.json")).unwrap()).unwrap();
    assert_eq!(json["version"], 1);
    assert!(json["videos"][0]["fileName"].is_string() && json["clips"][0]["videoId"].is_string());
    // No temp files left behind.
    let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
    assert!(leftovers.iter().all(|n| !n.to_string_lossy().ends_with(".tmp")), "{leftovers:?}");

    // Removing works once clips are gone, and deletes the preview.
    core2.save_clips(vec![]).unwrap();
    let preview = match &reopened.statuses[&v.id] { VideoStatus::Ready { preview_path } => PathBuf::from(preview_path), _ => unreachable!() };
    assert!(preview.exists());
    let p = core2.remove_video(&v.id).unwrap();
    assert!(p.videos.is_empty());
    assert!(!preview.exists());
    assert!(clip.exists(), "source video must never be touched");
    core2.shutdown();
}

#[test]
fn duplicate_and_bad_imports() {
    let d = tempfile::tempdir().unwrap();
    let clip = base_clip(d.path(), "a.mp4");
    let junk = d.path().join("notes.txt");
    std::fs::write(&junk, "hello").unwrap();
    let (_h, core) = new_core();
    core.create_project(s(d.path()), "proj").unwrap();
    let c = s(&clip).to_owned();
    let r = core.import_videos(&[c.clone(), c.clone(), s(&junk).to_owned(), "/definitely/not/here.mp4".into()]).unwrap();
    assert_eq!(r.added.len(), 1, "same path twice in one call is added once");
    assert_eq!(r.failed.len(), 2);
    assert!(r.failed.iter().all(|f| !f.message.is_empty()));
    let again = core.import_videos(&[c]).unwrap();
    assert!(again.added.is_empty() && again.failed.is_empty(), "already imported: skipped");
    core.shutdown();
}

#[test]
fn create_project_refuses_existing_folder_and_bad_names() {
    let d = tempfile::tempdir().unwrap();
    let (_h, core) = new_core();
    core.create_project(s(d.path()), "one").unwrap();
    assert!(core.create_project(s(d.path()), "one").unwrap_err().contains("already exists"));
    assert!(core.create_project(s(d.path()), "../evil").is_err());
    assert!(core.create_project(s(d.path()), "  ").is_err());
    assert!(core.create_project("/no/such/parent", "x").is_err());
    // The failed attempt did not disturb the open project.
    assert!(core.save_details("still open", "").is_ok());
    core.shutdown();
}

#[test]
fn corrupt_and_newer_project_files_are_refused_and_untouched() {
    let d = tempfile::tempdir().unwrap();
    let (_h, core) = new_core();
    for (name, body) in [
        ("garbage", "{ not json".to_string()),
        ("newer", r#"{"version":2,"id":"x","name":"n","videos":[],"clips":[],"somethingNew":true}"#.to_string()),
        ("noversion", r#"{"id":"x","name":"n"}"#.to_string()),
        ("wrongshape", r#"{"version":1,"id":5}"#.to_string()),
    ] {
        let dir = d.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("project.json"), &body).unwrap();
        let err = core.open_project(s(&dir)).unwrap_err();
        assert!(err.contains("untouched"), "{name}: {err}");
        assert_eq!(std::fs::read_to_string(dir.join("project.json")).unwrap(), body, "{name} was modified");
        assert!(!dir.join("cache").exists(), "{name}: refusal must not create anything");
    }
    // Nothing got opened, so nothing can be saved over them.
    assert!(core.save_details("x", "y").is_err());
    core.shutdown();
}

#[test]
fn missing_source_on_open_is_status_missing_not_an_error() {
    let d = tempfile::tempdir().unwrap();
    let clip = base_clip(d.path(), "gone.mp4");
    let (_h, core) = new_core();
    let (op, v, _) = project_with(&core, d.path(), &clip);
    core.shutdown();
    std::fs::remove_file(&clip).unwrap();
    std::fs::remove_file(Path::new(&op.dir).join("cache/previews").join(format!("{}.mp4", v.id))).unwrap();

    let (host, core2) = new_core();
    let reopened = core2.open_project(&op.dir).unwrap();
    assert_eq!(reopened.statuses[&v.id], VideoStatus::Missing);
    assert_eq!(reopened.project.videos.len(), 1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(host.events.lock().unwrap().is_empty(), "no job for a missing source");
    assert_eq!(core2.preview_statuses()[&v.id], VideoStatus::Missing);
    core2.shutdown();
}

#[test]
fn events_and_returned_state_agree_and_scope_is_opened() {
    let d = tempfile::tempdir().unwrap();
    let clip = base_clip(d.path(), "a.mp4");
    let (host, core) = new_core();
    let (op, v, preview) = project_with(&core, d.path(), &clip);
    let events = host.events.lock().unwrap().clone();
    let mine: Vec<_> = events.iter().filter(|e| e.video_id == v.id).collect();
    assert!(mine.iter().all(|e| e.project_id == op.project.id));
    assert_eq!(mine.first().unwrap().status, VideoStatus::Queued);
    assert_eq!(mine.last().unwrap().status, VideoStatus::Ready { preview_path: preview.to_string_lossy().into_owned() });
    let mut last = 0.0;
    for e in &mine {
        if let VideoStatus::Building { progress } = e.status {
            assert!((0.0..=1.0).contains(&progress) && progress >= last);
            last = progress;
        }
    }
    assert_eq!(core.preview_statuses()[&v.id], mine.last().unwrap().status);
    let allowed = host.allowed.lock().unwrap().clone();
    assert_eq!(allowed, vec![Path::new(&op.dir).join("cache").join("previews")]);
    assert!(preview.starts_with(&allowed[0]));
    core.shutdown();
}

pub(crate) fn long_clip(dir: &Path) -> PathBuf {
    let p = dir.join("long.mp4");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=30:duration=240", "-c:v", "libx264", "-preset", "ultrafast", "-g", "300", "-pix_fmt", "yuv420p", s(&p)]);
    p
}

fn assert_no_ffmpeg_and_no_partials(dir: &Path) {
    // The worker deletes the partial file just after its ffmpeg is gone, so wait for both.
    let partials = || -> Vec<PathBuf> {
        std::fs::read_dir(dir.join("proj/cache/previews"))
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "partial")).collect())
            .unwrap_or_default()
    };
    let end = Instant::now() + Duration::from_secs(5);
    while (pgrep(s(dir)) || !partials().is_empty()) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!pgrep(s(dir)), "an ffmpeg for {} is still running", dir.display());
    assert!(partials().is_empty(), "leftover {:?}", partials());
}

fn start_long_build(core: &Core, dir: &Path) -> Video {
    let clip = long_clip(dir);
    core.create_project(s(dir), "proj").unwrap();
    let v = core.import_videos(&[s(&clip).to_owned()]).unwrap().added.remove(0);
    wait_status(core, &v.id, 60, |st| matches!(st, VideoStatus::Building { progress } if *progress > 0.0));
    assert!(pgrep(s(dir)), "ffmpeg should be running");
    v
}

#[test]
fn remove_video_kills_its_ffmpeg() {
    let d = tempfile::tempdir().unwrap();
    let (_h, core) = new_core();
    let v = start_long_build(&core, d.path());
    core.remove_video(&v.id).unwrap();
    assert!(!core.preview_statuses().contains_key(&v.id));
    assert_no_ffmpeg_and_no_partials(d.path());
    assert!(!d.path().join("proj/cache/previews").join(format!("{}.mp4", v.id)).exists());
    core.shutdown();
}

#[test]
fn project_switch_kills_ffmpeg() {
    let d = tempfile::tempdir().unwrap();
    let (_h, core) = new_core();
    let _v = start_long_build(&core, d.path());
    let other = tempfile::tempdir().unwrap();
    core.create_project(s(other.path()), "second").unwrap();
    assert_no_ffmpeg_and_no_partials(d.path());
    assert!(core.preview_statuses().is_empty());
    core.shutdown();
}

#[test]
fn shutdown_kills_ffmpeg() {
    let d = tempfile::tempdir().unwrap();
    let (_h, core) = new_core();
    let _v = start_long_build(&core, d.path());
    core.shutdown();
    assert_no_ffmpeg_and_no_partials(d.path());
}

#[test]
fn stale_partial_files_are_cleaned_on_open() {
    let d = tempfile::tempdir().unwrap();
    let (_h, core) = new_core();
    let op = core.create_project(s(d.path()), "proj").unwrap();
    let stale = Path::new(&op.dir).join("cache/previews/abc.partial");
    std::fs::write(&stale, "half").unwrap();
    core.open_project(&op.dir).unwrap();
    assert!(!stale.exists());
    core.shutdown();
}

#[test]
fn a_failing_build_reports_ffmpegs_message() {
    let d = tempfile::tempdir().unwrap();
    let clip = base_clip(d.path(), "a.mp4");
    let (_h, core) = new_core();
    core.create_project(s(d.path()), "proj").unwrap();
    let v = core.import_videos(&[s(&clip).to_owned()]).unwrap().added.remove(0);
    wait_ready(&core, &v.id);
    // Corrupt the file after import, then rebuild by reopening without the preview.
    let dir = d.path().join("proj");
    std::fs::remove_file(dir.join("cache/previews").join(format!("{}.mp4", v.id))).unwrap();
    std::fs::write(&clip, vec![0u8; 4096]).unwrap();
    core.open_project(s(&dir)).unwrap();
    match wait_status(&core, &v.id, 60, |st| matches!(st, VideoStatus::Error { .. } | VideoStatus::Ready { .. })) {
        VideoStatus::Error { message } => assert!(!message.is_empty()),
        other => panic!("expected error, got {other:?}"),
    }
    core.shutdown();
}
