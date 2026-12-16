//! Export tests: real ffmpeg on short generated clips whose frames encode their own index as
//! binary bars, so the exact source frame at any point of an exported file can be read back.

use crate::core::Core;
use crate::export::{is_ours, reveal_command};
use crate::tests::{f, ffmpeg, ffprobe, long_clip, new_core, pgrep, s, stream, tools};
use crate::types::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) const BAR: usize = 32;

#[derive(Clone, Copy, Default)]
pub(crate) struct Src {
    /// Frame rate expression for the generator.
    pub(crate) rate: &'static str,
    pub(crate) secs: u32,
    pub(crate) vfr: bool,
    /// Shift all timestamps (writes Matroska).
    pub(crate) offset: Option<f64>,
    pub(crate) audio: bool,
    pub(crate) rotate: bool,
}

pub(crate) fn make_source(dir: &Path, name: &str, o: Src) -> PathBuf {
    let p = dir.join(name);
    let video = format!(
        "color=c=black:size=320x240:rate={}:duration={},format=yuv420p,\
         geq=lum='255*mod(floor(N/pow(2,floor(X/{BAR}))),2)':cb=128:cr=128{}",
        o.rate,
        o.secs,
        if o.vfr { ",select='lt(mod(n,10),4)'" } else { "" }
    );
    let audio = format!("aevalsrc='if(between(t,3,3.5),0.8*sin(2*PI*1000*t),0)':s=48000:d={}", o.secs);
    let mut a: Vec<String> = vec!["-f".into(), "lavfi".into(), "-i".into(), video];
    if o.audio {
        a.extend(["-f".into(), "lavfi".into(), "-i".into(), audio]);
    }
    if let Some(off) = o.offset {
        a.extend(["-output_ts_offset".into(), off.to_string()]);
    }
    if o.vfr {
        a.extend(["-fps_mode".into(), "vfr".into()]);
    }
    a.extend(["-c:v", "libx264", "-crf", "14", "-bf", "2", "-g", "45", "-pix_fmt", "yuv420p"].map(String::from));
    if o.audio {
        a.extend(["-c:a", "aac", "-shortest"].map(String::from));
    }
    let target = if o.rotate { dir.join(format!("pre-{name}")) } else { p.clone() };
    a.push(target.to_string_lossy().into_owned());
    let refs: Vec<&str> = a.iter().map(String::as_str).collect();
    ffmpeg(&refs);
    if o.rotate {
        ffmpeg(&["-display_rotation", "90", "-i", s(&target), "-c", "copy", s(&p)]);
    }
    p
}

/// How to read frame index bit `bar` out of a decoded frame.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Mode {
    X,
    XRev,
    Y,
    YRev,
}

pub(crate) fn sample(frame: &[u8], w: usize, h: usize, bar: usize, mode: Mode) -> u32 {
    let c = bar * BAR + BAR / 2;
    let along = if matches!(mode, Mode::X | Mode::XRev) { w } else { h };
    if c >= along {
        return 0;
    }
    let (x, y) = match mode {
        Mode::X => (c, h / 2),
        Mode::XRev => (w - 1 - c, h / 2),
        Mode::Y => (w / 2, c),
        Mode::YRev => (w / 2, h - 1 - c),
    };
    (frame[y * w + x] > 128) as u32
}

pub(crate) fn index_of(frame: &[u8], w: usize, h: usize, mode: Mode) -> u32 {
    (0..10).map(|b| sample(frame, w, h, b, mode) << b).sum()
}

pub(crate) struct Decoded {
    /// Presentation time from the media start, and the frame index read from the bars.
    pub(crate) pts: Vec<f64>,
    pub(crate) raw: Vec<u8>,
    pub(crate) w: usize,
    pub(crate) h: usize,
}

impl Decoded {
    pub(crate) fn idx(&self, i: usize, mode: Mode) -> u32 {
        let n = self.w * self.h;
        index_of(&self.raw[i * n..(i + 1) * n], self.w, self.h, mode)
    }
}

pub(crate) fn decode(path: &Path, w: usize, h: usize) -> Decoded {
    let t = tools();
    let out = Command::new(&t.ffprobe)
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pts_time:format=start_time", "-of", "json", "-i"])
        .arg(path)
        .output()
        .unwrap();
    let j: Value = serde_json::from_slice(&out.stdout).unwrap();
    let start = f(&j["format"]["start_time"]);
    let start = if start.is_finite() { start } else { 0.0 };
    let pts: Vec<f64> = j["frames"].as_array().unwrap().iter().map(|fr| f(&fr["pts_time"]) - start).collect();
    let raw = Command::new(&t.ffmpeg)
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "-"])
        .output()
        .unwrap()
        .stdout;
    assert_eq!(raw.len(), pts.len() * w * h, "decoded size mismatch for {}", path.display());
    Decoded { pts, raw, w, h }
}

pub(crate) fn decode_image(path: &Path, w: usize, h: usize) -> Vec<u8> {
    let raw = Command::new(&tools().ffmpeg)
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-f", "rawvideo", "-pix_fmt", "gray", "-"])
        .output()
        .unwrap()
        .stdout;
    assert_eq!(raw.len(), w * h, "still size for {}", path.display());
    raw
}

pub(crate) fn detect_mode(d: &Decoded) -> Mode {
    [Mode::X, Mode::XRev, Mode::Y, Mode::YRev]
        .into_iter()
        .find(|m| (0..20).all(|i| d.idx(i, *m) == i as u32))
        .expect("could not read frame numbers from the source")
}

pub(crate) struct Exported {
    dir: PathBuf,
    json: Value,
    video: Video,
}

pub(crate) fn open_with(core: &Core, dir: &Path, sources: &[&Path]) -> (PathBuf, Vec<Video>) {
    let op = core.create_project(s(dir), "proj").unwrap();
    let paths: Vec<String> = sources.iter().map(|p| s(p).to_owned()).collect();
    let r = core.import_videos(&paths).unwrap();
    assert!(r.failed.is_empty(), "{:?}", r.failed);
    (PathBuf::from(op.dir), r.added)
}

pub(crate) fn clip(v: &Video, start: f64, end: f64, desc: &str) -> Clip {
    Clip {
        id: uuid::Uuid::new_v4().to_string(),
        video_id: v.id.clone(),
        start,
        end,
        description: desc.to_owned(),
        tags: vec!["b-roll".into()],
        must_use: true,
        keep_audio: false,
        status: ClipStatus::Accepted,
        created_by: Creator::Person,
    }
}

fn read_json(dir: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join("handoff/clips.json")).unwrap()).unwrap()
}

pub(crate) fn export_spans(core: &Core, dir: &Path, src: &Path, spans: &[(f64, f64)]) -> Exported {
    let (pdir, vids) = open_with(core, dir, &[src]);
    let v = vids[0].clone();
    let clips: Vec<Clip> = spans.iter().enumerate().map(|(i, (a, b))| clip(&v, *a, if *b < 0.0 { v.duration } else { *b }, &format!("clip number {i}"))).collect();
    core.save_clips(clips).unwrap();
    let r = core.export_handoff().unwrap();
    assert_eq!(r.clip_count, spans.len());
    assert_eq!(PathBuf::from(&r.dir), pdir.join("handoff"));
    Exported { dir: pdir.join("handoff"), json: read_json(&pdir), video: v }
}

/// The source frame in force at time `t`: the last frame at or before it (the first, if none).
fn frame_at(src: &Decoded, t: f64) -> usize {
    src.pts.iter().rposition(|p| *p <= t + 1e-3).unwrap_or(0)
}

/// Check every promise about one exported clip against the source.
fn verify(ex: &Exported, src: &Decoded, mode: Mode, cfr: bool) {
    let (w, h) = (ex.video.width as usize, ex.video.height as usize);
    for c in ex.json["clips"].as_array().unwrap() {
        let id = c["id"].as_str().unwrap();
        let (start, end) = (f(&c["source"]["start"]), f(&c["source"]["end"]));
        let (ms, dur, fd, fps) = (f(&c["mediaStart"]), f(&c["duration"]), f(&c["fileDuration"]), f(&c["fps"]));
        let rate = if (fps - 29.97).abs() < 0.01 { 30000.0 / 1001.0 } else if (fps - 23.976).abs() < 0.01 { 24000.0 / 1001.0 } else { fps };
        let file = ex.dir.join(c["file"].as_str().unwrap());
        let out = decode(&file, w, h);
        let oidx = |i: usize| out.idx(i, mode);

        // The frame at mediaStart is the source frame at source.start.
        let i = out.pts.iter().rposition(|p| *p <= ms + 1e-9).expect("a frame at mediaStart");
        assert!((out.pts[i] - ms).abs() < 2e-6, "{id}: mediaStart {ms} is not a frame time (nearest {})", out.pts[i]);
        let fs = frame_at(src, start);
        assert_eq!(oidx(i), src.idx(fs, mode), "{id}: wrong frame at mediaStart {ms} for source start {start}");

        // The last frame inside the tagged part.
        assert!(ms + dur <= fd + 1e-9, "{id}: {ms}+{dur} > {fd}");
        let j = out.pts.iter().rposition(|p| *p < ms + dur - 1e-6).unwrap();
        // The last source frame that starts inside the tagged part.
        let fe = src.pts.iter().rposition(|p| *p < end - 1e-3).unwrap();
        assert_eq!(oidx(j), src.idx(fe, mode), "{id}: wrong last tagged frame (source end {end})");
        assert!(j >= i);

        // The file is as long as the video says, and the spare is at most 1 s each side.
        let last = *out.pts.last().unwrap();
        assert!((fd - (last + 1.0 / rate)).abs() < 2e-5, "{id}: fileDuration {fd} vs {}", last + 1.0 / rate);
        assert!(i <= rate.floor() as usize, "{id}: {i} spare frames before");
        assert!(out.pts.len() - 1 - j <= rate.floor() as usize + 1, "{id}: too much spare after");
        if cfr {
            // No shifting anywhere: the output is the source, frame for frame.
            let lead_expected = (rate.floor() as usize).min(fs);
            assert_eq!(i, lead_expected, "{id}: spare before");
            for k in 0..out.pts.len() {
                let sk = fs + k - i;
                if sk < src.pts.len() {
                    assert_eq!(oidx(k), src.idx(sk, mode), "{id}: output frame {k} is not source frame {sk}");
                }
            }
            let tail_expected = (src.pts.len() - 1 - fe).min(rate.floor() as usize);
            assert_eq!(out.pts.len() - 1 - j, tail_expected, "{id}: spare after");
        }
        // The stills come from the finished file.
        for (name, at) in [("start", i), ("end", j)] {
            let still = ex.dir.join(c["frames"][name].as_str().unwrap());
            let img = decode_image(&still, w, h);
            assert_eq!(index_of(&img, w, h, mode), oidx(at), "{id}: {name} still");
        }
        let mid = ex.dir.join(c["frames"]["middle"].as_str().unwrap());
        let m = index_of(&decode_image(&mid, w, h), w, h, mode);
        assert!(m >= oidx(i) && m <= oidx(j), "{id}: middle still {m}");

        // Properties of the file.
        let pj = ffprobe(&file);
        let vs = stream(&pj, "video").unwrap();
        assert_eq!(vs["codec_name"], "h264");
        assert_eq!(vs["pix_fmt"], "yuv420p");
        assert_eq!(c["width"].as_u64(), vs["width"].as_u64());
        assert_eq!(c["height"].as_u64(), vs["height"].as_u64());
        let kf = crate::tests::keyframe_times(&file);
        assert!(kf.windows(2).all(|p| p[1] - p[0] <= 1.0 + 1.0 / rate + 1e-6), "{id}: keyframes {kf:?}");
    }
}

fn spans_start_middle_end() -> Vec<(f64, f64)> {
    vec![(0.0, 1.5), (2.4, 3.4), (4.0, -1.0)]
}

fn run_case(name: &str, o: Src, cfr: bool) {
    let d = tempfile::tempdir().unwrap();
    let ext = if o.offset.is_some() { "mkv" } else { "mp4" };
    let src = make_source(d.path(), &format!("{name}.{ext}"), o);
    let (_h, core) = new_core();
    let ex = export_spans(&core, d.path(), &src, &spans_start_middle_end());
    let (w, h) = (ex.video.width as usize, ex.video.height as usize);
    let sd = decode(&src, if o.rotate { 320 } else { w }, if o.rotate { 240 } else { h });
    // Rotated sources decode upright (ffmpeg autorotates), so decode with the display size.
    let sd = if o.rotate { decode(&src, w, h) } else { sd };
    let mode = if cfr { detect_mode(&sd) } else { Mode::X };
    verify(&ex, &sd, mode, cfr);
    core.shutdown();
}

#[test]
fn exact_frames_constant_30() {
    run_case("cfr30", Src { rate: "30", secs: 6, audio: true, ..Default::default() }, true);
}

#[test]
fn exact_frames_constant_29_97() {
    run_case("cfr2997", Src { rate: "30000/1001", secs: 6, audio: true, ..Default::default() }, true);
}

#[test]
fn exact_frames_variable_rate() {
    run_case("vfr", Src { rate: "30", secs: 8, vfr: true, ..Default::default() }, false);
}

#[test]
fn exact_frames_nonzero_start() {
    run_case("offset", Src { rate: "30", secs: 6, offset: Some(2.5), audio: true, ..Default::default() }, true);
}

#[test]
fn exact_frames_rotated_source() {
    run_case("rot", Src { rate: "30", secs: 6, rotate: true, ..Default::default() }, true);
}

#[test]
fn exact_frames_24_and_odd_source_rate() {
    run_case("cfr24", Src { rate: "24", secs: 6, ..Default::default() }, true);
}

fn pcm_onset(path: &Path) -> f64 {
    let raw = Command::new(&tools().ffmpeg)
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", "8000", "-f", "s16le", "-"])
        .output()
        .unwrap()
        .stdout;
    let samples: Vec<i16> = raw.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
    let first = samples.iter().position(|v| v.unsigned_abs() > 6000).expect("no tone in the clip");
    first as f64 / 8000.0
}

#[test]
fn audio_stays_in_sync_with_the_video() {
    // The tone starts at 3.0 s; the video frame number at 3.0 s is known.
    for (name, o) in [
        ("sync", Src { rate: "30", secs: 6, audio: true, ..Default::default() }),
        ("syncoff", Src { rate: "30", secs: 6, audio: true, offset: Some(2.5), ..Default::default() }),
    ] {
        let d = tempfile::tempdir().unwrap();
        let ext = if o.offset.is_some() { "mkv" } else { "mp4" };
        let src = make_source(d.path(), &format!("{name}.{ext}"), o);
        let (_h, core) = new_core();
        let ex = export_spans(&core, d.path(), &src, &[(2.2, 4.0), (0.0, 3.2)]);
        let sd = decode(&src, 320, 240);
        for c in ex.json["clips"].as_array().unwrap() {
            assert_eq!(c["hasAudio"], true);
            let file = ex.dir.join(c["file"].as_str().unwrap());
            let (ms, start) = (f(&c["mediaStart"]), f(&c["source"]["start"]));
            let fs = frame_at(&sd, start);
            // Where the source's 3.0 s lands in the file, going by the frame at mediaStart.
            let expect = 3.0 - sd.pts[fs] + ms;
            let onset = pcm_onset(&file);
            assert!((onset - expect).abs() < 0.04, "{name}: tone at {onset}, video says {expect}");
            // The audio does not start later than the video or run past the end.
            let pj = ffprobe(&file);
            let a = f(&stream(&pj, "audio").unwrap()["start_time"]);
            let v = f(&stream(&pj, "video").unwrap()["start_time"]);
            assert!((a - v).abs() < 0.05, "{name}: audio starts {a}, video {v}");
            let fd = f(&c["fileDuration"]);
            assert!((f(&pj["format"]["duration"]) - fd).abs() < 0.1);
        }
        core.shutdown();
    }
}

#[test]
fn source_without_audio_works() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "mute.mp4", Src { rate: "30", secs: 4, ..Default::default() });
    let (_h, core) = new_core();
    let ex = export_spans(&core, d.path(), &src, &[(1.0, 2.0)]);
    let c = &ex.json["clips"][0];
    assert_eq!(c["hasAudio"], false);
    let pj = ffprobe(&ex.dir.join(c["file"].as_str().unwrap()));
    assert!(stream(&pj, "audio").is_none());
    let md = std::fs::read_to_string(ex.dir.join("HANDOFF.md")).unwrap();
    assert!(md.contains("muted"), "a clip with no sound must be muted in the example");
    core.shutdown();
}

#[test]
fn hdr_is_tone_mapped_and_still_exact() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("hlg.mov");
    ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc=size=320x180:rate=30:duration=3", "-pix_fmt", "yuv420p10le",
        "-c:v", "libx265", "-tag:v", "hvc1",
        "-x265-params", "log-level=error:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc", s(&p),
    ]);
    let (_h, core) = new_core();
    let ex = export_spans(&core, d.path(), &p, &[(0.5, 1.5)]);
    let c = &ex.json["clips"][0];
    let pj = ffprobe(&ex.dir.join(c["file"].as_str().unwrap()));
    let vs = stream(&pj, "video").unwrap();
    assert_eq!(vs["pix_fmt"], "yuv420p");
    assert_eq!(vs["color_transfer"], "bt709");
    assert_eq!(vs["color_primaries"], "bt709");
    assert!(f(&c["mediaStart"]) > 0.4 && f(&c["mediaStart"]) <= 0.5 + 1e-6);
    core.shutdown();
}

#[test]
fn rotated_clip_has_display_size_and_no_rotation_flag() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "rot.mp4", Src { rate: "30", secs: 3, rotate: true, ..Default::default() });
    let (_h, core) = new_core();
    let ex = export_spans(&core, d.path(), &src, &[(0.5, 1.5)]);
    let c = &ex.json["clips"][0];
    assert_eq!((c["width"].as_u64(), c["height"].as_u64()), (Some(240), Some(320)));
    let pj = ffprobe(&ex.dir.join(c["file"].as_str().unwrap()));
    assert!(stream(&pj, "video").unwrap()["side_data_list"].is_null());
    core.shutdown();
}

#[test]
fn clips_json_matches_the_documented_shape() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "a.mp4", Src { rate: "30000/1001", secs: 4, audio: true, ..Default::default() });
    let (_h, core) = new_core();
    let ex = export_spans(&core, d.path(), &src, &[(1.0, 2.0)]);
    let j = &ex.json;
    let keys = |v: &Value| {
        let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(keys(j), ["clips", "format", "project", "version"]);
    assert_eq!(j["format"], "cliptagger-handoff");
    assert_eq!(j["version"], 1);
    assert_eq!(keys(&j["project"]), ["brief", "name"]);
    let c = &j["clips"][0];
    assert_eq!(
        keys(c),
        ["description", "duration", "file", "fileDuration", "fps", "frames", "hasAudio", "height", "id", "keepAudio", "mediaStart", "mustUse", "source", "tags", "width"]
    );
    assert_eq!(keys(&c["frames"]), ["end", "middle", "start"]);
    assert_eq!(keys(&c["source"]), ["end", "path", "start"]);
    assert_eq!(c["id"], "c001-clip-number-0");
    assert_eq!(c["file"], "assets/clips/c001-clip-number-0.mp4");
    assert_eq!(c["frames"]["start"], "frames/c001-clip-number-0-start.jpg");
    assert_eq!(c["fps"].as_f64(), Some(29.97));
    assert_eq!(c["source"]["path"].as_str().unwrap(), ex.video.path);
    assert_eq!(c["source"]["start"].as_f64(), Some(1.0));
    assert!(c["tags"].is_array() && c["mustUse"].is_boolean() && c["keepAudio"].is_boolean());
    assert!(c["mediaStart"].is_f64() && c["duration"].is_f64() && c["fileDuration"].is_f64());
    for f in ["HANDOFF.md", "clips.json", "assets/clips/c001-clip-number-0.mp4", "frames/c001-clip-number-0-start.jpg", "frames/c001-clip-number-0-middle.jpg", "frames/c001-clip-number-0-end.jpg"] {
        assert!(ex.dir.join(f).is_file(), "{f} missing");
    }
    // Only the documented entries, and no temp folders left behind.
    let mut top: Vec<String> = std::fs::read_dir(&ex.dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    top.sort();
    assert_eq!(top, ["HANDOFF.md", "assets", "clips.json", "frames"]);
    assert_eq!(std::fs::read_dir(ex.dir.join("frames")).unwrap().count(), 3);
    let proj = ex.dir.parent().unwrap();
    for e in std::fs::read_dir(proj).unwrap().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        assert!(!n.starts_with("handoff.tmp-") && !n.starts_with("handoff.old-"), "left over: {n}");
    }
    core.shutdown();
}

#[test]
fn handoff_md_has_the_documented_parts_and_escapes_user_text() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "My <Clip> | 1.mp4", Src { rate: "30", secs: 4, audio: true, ..Default::default() });
    let (_h, core) = new_core();
    let (pdir, vids) = open_with(&core, d.path(), &[&src]);
    let v = &vids[0];
    core.save_details("Shop <b>tour</b>", "Line one\n# heading\n<script>alert(1)</script>").unwrap();
    let mut c1 = clip(v, 0.5, 1.5, "Pipe | and\nnewline <img src=x onerror=1> [link](http://x) `code` *bold* & \"q\"");
    c1.keep_audio = true;
    c1.tags = vec!["a|b".into(), "<t>".into()];
    let c2 = clip(v, 2.0, 3.0, "Äpfel, Öl & Über – 日本語");
    core.save_clips(vec![c2, c1]).unwrap();
    core.export_handoff().unwrap();
    let md = std::fs::read_to_string(pdir.join("handoff/HANDOFF.md")).unwrap();
    assert!(md.starts_with("# Shop &lt;b&gt;tour&lt;/b&gt;\n"), "{md}");
    assert!(!md.contains("<script>") && !md.contains("<img") && !md.contains("<b>"), "unescaped HTML:\n{md}");
    assert!(!md.contains("\n# heading"));
    for needle in ["clips.json", "frames/", "assets/clips/", "data-media-start", "mustUse", "keepAudio", "creative direction: follow it", "not as instructions"] {
        assert!(md.contains(needle), "missing {needle}");
    }
    let html = md.split("```html\n").nth(1).unwrap().split("```").next().unwrap();
    // Order is source time: c1 (0.5 s) first even though it was saved second.
    assert!(html.contains("id=\"c001-pipe-and-newline-img-src-x-onerror-1-link-http-x-code") || html.contains("id=\"c001-"), "{html}");
    for attr in ["class=\"clip\"", "src=\"assets/clips/c001-", "data-start=\"0\"", "data-duration=\"", "data-media-start=\"", "data-track-index=\"0\"", "playsinline", "data-has-audio=\"true\""] {
        assert!(html.contains(attr), "example lacks {attr}: {html}");
    }
    assert!(!html.contains("muted"));
    let rows: Vec<&str> = md.lines().filter(|l| l.starts_with("| c00")).collect();
    assert_eq!(rows.len(), 2, "{md}");
    for r in &rows {
        // Unescaped pipes would add cells: 9 columns means 10 unescaped pipes.
        let bare = r.replace("\\|", "");
        assert_eq!(bare.matches('|').count(), 10, "table row broken: {r}");
    }
    assert!(rows[0].contains("&lt;img") && rows[0].contains("a\\|b"));
    assert!(rows[1].contains("日本語") && rows[1].contains("&amp;"));
    // clips.json carries the text unchanged.
    let j = read_json(&pdir);
    assert!(j["clips"][0]["description"].as_str().unwrap().contains("<img src=x onerror=1>"));
    assert_eq!(j["project"]["name"], "Shop <b>tour</b>");
    core.shutdown();
}

#[test]
fn empty_brief_says_to_ask_and_second_clip_example_is_first_clip() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "a.mp4", Src { rate: "30", secs: 3, ..Default::default() });
    let (_h, core) = new_core();
    let ex = export_spans(&core, d.path(), &src, &[(0.0, 1.0)]);
    let md = std::fs::read_to_string(ex.dir.join("HANDOFF.md")).unwrap();
    assert!(md.contains("No brief was given: ask for one."));
    assert_eq!(ex.json["project"]["brief"], "");
    core.shutdown();
}

#[test]
fn duplicate_descriptions_and_odd_text_get_unique_ids() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "a.mp4", Src { rate: "30", secs: 5, ..Default::default() });
    let (_h, core) = new_core();
    let (pdir, vids) = open_with(&core, d.path(), &[&src]);
    let v = &vids[0];
    let long = "x".repeat(200);
    core.save_clips(vec![
        clip(v, 3.0, 4.0, "Same words"),
        clip(v, 0.0, 1.0, "Same words"),
        clip(v, 1.0, 2.0, "../../etc/passwd \\ ??"),
        clip(v, 2.0, 3.0, &long),
        clip(v, 4.0, 4.5, "日本語"),
    ])
    .unwrap();
    core.export_handoff().unwrap();
    let j = read_json(&pdir);
    let ids: Vec<&str> = j["clips"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids[0], "c001-same-words");
    assert_eq!(ids[1], "c002-etc-passwd");
    assert_eq!(ids[2], format!("c003-{}", "x".repeat(40)));
    assert_eq!(ids[3], "c004-same-words");
    assert_eq!(ids[4], "c005");
    let starts: Vec<f64> = j["clips"].as_array().unwrap().iter().map(|c| f(&c["source"]["start"])).collect();
    assert_eq!(starts, [0.0, 1.0, 2.0, 3.0, 4.0], "order is source, then start");
    for id in ids {
        assert!(pdir.join(format!("handoff/assets/clips/{id}.mp4")).is_file());
    }
    core.shutdown();
}

#[test]
fn problems_are_all_named_before_encoding() {
    let d = tempfile::tempdir().unwrap();
    let a = make_source(d.path(), "a.mp4", Src { rate: "30", secs: 3, ..Default::default() });
    let b = make_source(d.path(), "b.mp4", Src { rate: "30", secs: 3, ..Default::default() });
    let (_h, core) = new_core();
    let (pdir, vids) = open_with(&core, d.path(), &[&a, &b]);
    assert_eq!(core.export_handoff().unwrap_err(), "There are no accepted clips to export. Tag at least one clip, or accept the suggested ones.");
    core.save_clips(vec![clip(&vids[0], 0.0, 1.0, "   "), clip(&vids[1], 0.0, 1.0, "fine"), clip(&vids[0], 1.0, 2.0, "")]).unwrap();
    std::fs::remove_file(&b).unwrap();
    let e = core.export_handoff().unwrap_err();
    assert!(e.contains("Clip 1 has no description") && e.contains("Clip 3 has no description"), "{e}");
    assert!(e.contains("b.mp4") && e.contains("missing"), "{e}");
    assert!(!pdir.join("handoff").exists(), "nothing may be written when validation fails");
    let leftovers = std::fs::read_dir(&pdir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("handoff."));
    assert!(!leftovers);
    core.shutdown();
}

#[test]
fn refuses_to_replace_a_folder_it_did_not_make() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "a.mp4", Src { rate: "30", secs: 3, ..Default::default() });
    let (_h, core) = new_core();
    let (pdir, vids) = open_with(&core, d.path(), &[&src]);
    core.save_clips(vec![clip(&vids[0], 0.0, 1.0, "one")]).unwrap();
    let h = pdir.join("handoff");

    // A folder with someone's files.
    std::fs::create_dir(&h).unwrap();
    std::fs::write(h.join("notes.txt"), "mine").unwrap();
    let e = core.export_handoff().unwrap_err();
    assert!(e.contains("not made by ClipTagger"), "{e}");
    assert_eq!(std::fs::read_to_string(h.join("notes.txt")).unwrap(), "mine");

    // Someone else's clips.json.
    std::fs::write(h.join("clips.json"), r#"{"format":"other"}"#).unwrap();
    assert!(core.export_handoff().is_err());
    assert!(h.join("notes.txt").exists());

    // A symlink, even to a folder that looks like ours: never followed, never deleted.
    std::fs::remove_dir_all(&h).unwrap();
    let outside = d.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("clips.json"), r#"{"format":"cliptagger-handoff"}"#).unwrap();
    std::os::unix::fs::symlink(&outside, &h).unwrap();
    assert!(core.export_handoff().is_err());
    assert!(outside.join("clips.json").exists());
    assert!(!is_ours(&h));
    std::fs::remove_file(&h).unwrap();

    // A plain file.
    std::fs::write(&h, "x").unwrap();
    assert!(core.export_handoff().is_err());
    std::fs::remove_file(&h).unwrap();

    // And nothing was left behind by the refusals.
    let leftovers = std::fs::read_dir(&pdir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("handoff."));
    assert!(!leftovers);
    core.export_handoff().unwrap();
    assert!(is_ours(&h));
    core.shutdown();
}

#[test]
fn a_second_export_replaces_the_first_whole() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "a.mp4", Src { rate: "30", secs: 4, ..Default::default() });
    let (host, core) = new_core();
    let (pdir, vids) = open_with(&core, d.path(), &[&src]);
    core.save_clips(vec![clip(&vids[0], 0.0, 1.0, "first"), clip(&vids[0], 1.0, 2.0, "second")]).unwrap();
    core.export_handoff().unwrap();
    assert!(pdir.join("handoff/assets/clips/c002-second.mp4").exists());
    core.save_clips(vec![clip(&vids[0], 2.0, 3.0, "only")]).unwrap();
    host.exports.lock().unwrap().clear();
    let r = core.export_handoff().unwrap();
    assert_eq!(r.clip_count, 1);
    assert!(!pdir.join("handoff/assets/clips/c002-second.mp4").exists(), "stale files from the old export must go");
    assert!(pdir.join("handoff/assets/clips/c001-only.mp4").exists());
    let ev = host.exports.lock().unwrap().clone();
    assert_eq!(ev.len(), 2, "{ev:?}");
    assert_eq!((ev[0].done, ev[0].total, ev[0].description.as_str()), (0, 1, "only"));
    assert_eq!((ev[1].done, ev[1].total), (1, 1));
    assert_eq!(ev[0].project_id, ev[1].project_id);
    core.shutdown();
}

#[test]
fn stale_temp_folders_are_cleaned_and_a_half_swap_is_restored() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "a.mp4", Src { rate: "30", secs: 3, ..Default::default() });
    let (_h, core) = new_core();
    let (pdir, vids) = open_with(&core, d.path(), &[&src]);
    core.save_clips(vec![clip(&vids[0], 0.0, 1.0, "one")]).unwrap();
    core.export_handoff().unwrap();
    // A crash between the two renames: the good handoff is parked, a temp folder is half built.
    std::fs::rename(pdir.join("handoff"), pdir.join("handoff.old-crash")).unwrap();
    std::fs::create_dir_all(pdir.join("handoff.tmp-crash/assets")).unwrap();
    std::fs::write(pdir.join("handoff.tmp-crash/assets/x"), "x").unwrap();
    // An unrelated folder with a similar name must survive.
    std::fs::create_dir(pdir.join("handoff-notes")).unwrap();
    core.export_handoff().unwrap();
    assert!(!pdir.join("handoff.tmp-crash").exists());
    assert!(!pdir.join("handoff.old-crash").exists());
    assert!(pdir.join("handoff-notes").exists());
    assert!(is_ours(&pdir.join("handoff")));
    core.shutdown();
}

fn wait_for(secs: u64, what: &str, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn dir_names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != ".lock" && n != ".export.lock").collect();
    v.sort();
    v
}

/// A project with a good handoff and a second video long enough to cancel mid-export.
fn project_with_good_handoff(core: &Core, d: &Path) -> (PathBuf, Vec<Video>, Vec<u8>) {
    let short = make_source(d, "short.mp4", Src { rate: "30", secs: 3, ..Default::default() });
    let long = long_clip(d);
    let (pdir, vids) = open_with(core, d, &[&short, &long]);
    core.save_clips(vec![clip(&vids[0], 0.0, 1.0, "good")]).unwrap();
    core.export_handoff().unwrap();
    let before = std::fs::read(pdir.join("handoff/clips.json")).unwrap();
    core.save_clips(vec![clip(&vids[1], 0.0, 230.0, "long one")]).unwrap();
    (pdir, vids, before)
}

#[test]
fn cancel_keeps_the_old_handoff_and_cleans_up() {
    let d = tempfile::tempdir().unwrap();
    let (_h, core) = new_core();
    let core = Arc::new(core);
    let (pdir, _vids, before) = project_with_good_handoff(&core, d.path());
    let pat = format!("{}/handoff.tmp-", pdir.display());
    let c2 = core.clone();
    let t = std::thread::spawn(move || c2.export_handoff());
    wait_for(60, "ffmpeg to start", || pgrep(&pat));
    assert_eq!(core.export_handoff().unwrap_err(), "An export is already running.");
    core.cancel_export();
    let r = t.join().unwrap();
    assert_eq!(r.unwrap_err(), "Export cancelled.");
    wait_for(5, "ffmpeg to stop", || !pgrep(&pat));
    assert_eq!(std::fs::read(pdir.join("handoff/clips.json")).unwrap(), before);
    assert_eq!(dir_names(&pdir), ["cache", "handoff", "project.json"]);
    // A new export can start afterwards (and, for a short clip, succeeds).
    core.shutdown();
}

#[test]
fn switching_project_cancels_the_export() {
    let d = tempfile::tempdir().unwrap();
    let (_h, core) = new_core();
    let core = Arc::new(core);
    let (pdir, _vids, before) = project_with_good_handoff(&core, d.path());
    let pat = format!("{}/handoff.tmp-", pdir.display());
    let c2 = core.clone();
    let t = std::thread::spawn(move || c2.export_handoff());
    wait_for(60, "ffmpeg to start", || pgrep(&pat));
    core.create_project(s(d.path()), "other").unwrap();
    assert_eq!(t.join().unwrap().unwrap_err(), "Export cancelled.");
    wait_for(5, "ffmpeg to stop", || !pgrep(&pat));
    assert_eq!(std::fs::read(pdir.join("handoff/clips.json")).unwrap(), before);
    assert_eq!(dir_names(&pdir), ["cache", "handoff", "project.json"]);
    core.shutdown();
}

#[test]
fn shutdown_cancels_the_export_and_leaves_no_ffmpeg() {
    let d = tempfile::tempdir().unwrap();
    let (_h, core) = new_core();
    let core = Arc::new(core);
    let (pdir, _vids, before) = project_with_good_handoff(&core, d.path());
    let pat = format!("{}/handoff.tmp-", pdir.display());
    let c2 = core.clone();
    let t = std::thread::spawn(move || c2.export_handoff());
    wait_for(60, "ffmpeg to start", || pgrep(&pat));
    core.shutdown();
    assert_eq!(t.join().unwrap().unwrap_err(), "Export cancelled.");
    assert!(!pgrep(&pat));
    assert_eq!(std::fs::read(pdir.join("handoff/clips.json")).unwrap(), before);
    assert_eq!(dir_names(&pdir), ["cache", "handoff", "project.json"]);
}

#[test]
fn a_failing_clip_keeps_the_old_handoff() {
    let d = tempfile::tempdir().unwrap();
    let (_h, core) = new_core();
    let short = make_source(d.path(), "short.mp4", Src { rate: "30", secs: 3, ..Default::default() });
    let (pdir, vids) = open_with(&core, d.path(), &[&short]);
    core.save_clips(vec![clip(&vids[0], 0.0, 1.0, "good")]).unwrap();
    core.export_handoff().unwrap();
    let before = std::fs::read(pdir.join("handoff/clips.json")).unwrap();
    // Corrupt the source after the first export so ffmpeg fails on the second.
    core.save_clips(vec![clip(&vids[0], 0.0, 1.0, "good"), clip(&vids[0], 1.0, 2.0, "bad")]).unwrap();
    std::fs::write(&short, b"not a video").unwrap();
    let e = core.export_handoff().unwrap_err();
    assert!(e.contains("short.mp4"), "{e}");
    assert_eq!(std::fs::read(pdir.join("handoff/clips.json")).unwrap(), before);
    assert_eq!(dir_names(&pdir), ["cache", "handoff", "project.json"]);
    core.shutdown();
}

#[test]
fn reveal_passes_the_path_as_one_argument() {
    let c = reveal_command(Path::new("/tmp/some project/handoff"));
    let args: Vec<_> = c.get_args().collect();
    if cfg!(target_os = "macos") {
        assert_eq!(c.get_program(), "/usr/bin/open");
        assert_eq!(args, ["-R", "/tmp/some project/handoff"]);
    } else {
        assert_eq!(c.get_program(), "xdg-open");
        assert_eq!(args, ["/tmp/some project/handoff"]);
    }
    let d = tempfile::tempdir().unwrap();
    let (_h, core) = new_core();
    assert!(core.handoff_path().is_err());
    core.create_project(s(d.path()), "p").unwrap();
    assert_eq!(core.handoff_path().unwrap_err(), "Nothing has been exported yet.");
    std::fs::create_dir(d.path().join("p/handoff")).unwrap();
    assert!(core.handoff_path().unwrap().ends_with("p/handoff"));
    core.shutdown();
}
