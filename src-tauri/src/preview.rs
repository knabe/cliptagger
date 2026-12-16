//! Building one preview file with ffmpeg. No Tauri here.

use crate::tools::{Probe, Tools};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Keyframe spacing we ask for. A frame can only be forced at its own timestamp, so the
/// real gap is this plus up to one frame interval; 0.4 keeps it under 0.5 s at 10 fps and up.
pub const KEYFRAME_INTERVAL: f64 = 0.4;
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(200);
const STDERR_TAIL_BYTES: usize = 8192;
/// VideoToolbox can hang while starting (seen in virtual Macs) and never report an error.
const HARDWARE_START_LIMIT: Duration = Duration::from_secs(30);
/// Set once VideoToolbox has hung, so later previews do not wait for it again.
static HARDWARE_HUNG: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    VideoToolbox,
    X264,
}

#[derive(Debug)]
pub enum BuildError {
    Cancelled,
    /// Killed because nothing was encoded within the start limit.
    Hung,
    Failed(String),
}

/// A running ffmpeg that another thread can kill.
#[derive(Default)]
pub struct Cancel {
    cancelled: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl Cancel {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.child.lock()
            && let Some(c) = g.as_mut()
        {
            let _ = c.kill();
        }
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

pub fn os(s: &str) -> OsString {
    OsString::from(s)
}

/// The AAC encoder to try first. ffmpeg 9.1's own `aac` can loop forever on some sound, so prefer
/// Apple's where this ffmpeg has it. `aac` stays the fallback if Apple's refuses a file.
pub fn aac_encoder(tools: &Tools) -> &'static str {
    static FOUND: OnceLock<bool> = OnceLock::new();
    let apple = *FOUND.get_or_init(|| {
        Command::new(&tools.ffmpeg)
            .args(["-hide_banner", "-nostdin", "-encoders"])
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().any(|w| w == "aac_at"))
    });
    if apple { "aac_at" } else { "aac" }
}

/// Tone-map filters for an HDR source to BT.709 SDR (empty for SDR). Shared by previews and export.
pub fn hdr_filter(probe: &Probe) -> Option<String> {
    if !probe.video.hdr {
        return None;
    }
    let tin = probe.transfer.as_deref().unwrap_or("smpte2084");
    Some(format!(
        "zscale=tin={tin}:pin=bt2020:min=bt2020nc:rin=tv:t=linear:npl=100,format=gbrpf32le,\
         tonemap=tonemap=hable:desat=0,zscale=p=bt709:t=bt709:m=bt709:r=tv"
    ))
}

/// Fit within 1280 px on each side, never upscaling, with even dimensions.
pub const FIT_1280: &str =
    "scale=w='min(1280,iw)':h='min(1280,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2";

pub fn video_filter(probe: &Probe) -> String {
    let mut f = String::from(FIT_1280);
    if let Some(h) = hdr_filter(probe) {
        f.push(',');
        f.push_str(&h);
    }
    f.push_str(",format=yuv420p");
    f
}

pub fn build_args(probe: &Probe, src: &Path, out: &Path, enc: Encoder, aac: &str) -> Vec<OsString> {
    let mut a: Vec<OsString> = ["-hide_banner", "-nostdin", "-nostats", "-loglevel", "error", "-progress", "pipe:1", "-y", "-i"]
        .iter()
        .map(|s| os(s))
        .collect();
    a.push(src.into());
    // Only the main video and the first audio stream; no data, subtitles, chapters or cover art.
    a.extend([os("-map"), format!("0:{}", probe.video_index).into()]);
    if let Some(ai) = probe.audio_index {
        a.extend([os("-map"), format!("0:{ai}").into()]);
    }
    a.extend(["-sn", "-dn", "-map_chapters", "-1", "-map_metadata", "-1"].iter().map(|s| os(s)));
    a.extend([os("-vf"), video_filter(probe).into()]);
    // Keep source timestamps (variable frame rate, nonzero start, A/V offset).
    a.extend(["-fps_mode", "passthrough"].iter().map(|s| os(s)));
    a.extend([os("-force_key_frames"), format!("expr:gte(t,n_forced*{KEYFRAME_INTERVAL})").into()]);
    match enc {
        Encoder::VideoToolbox => a.extend(["-c:v", "h264_videotoolbox", "-b:v", "6M", "-tag:v", "avc1"].iter().map(|s| os(s))),
        Encoder::X264 => a.extend(["-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-profile:v", "high", "-tag:v", "avc1"].iter().map(|s| os(s))),
    }
    a.extend(["-pix_fmt", "yuv420p"].iter().map(|s| os(s)));
    if probe.video.hdr {
        a.extend(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"].iter().map(|s| os(s)));
    }
    // Hold the first frame from 0 when the video starts late, as the export does. Otherwise the
    // player is black at 0. Done on packets because the setpts filter drops frame durations,
    // which cuts the last frame short.
    a.extend(["-bsf:v", "setts=pts='if(eq(N,0),min(PTS,0),PTS)':dts='if(eq(N,0),min(DTS,0),DTS)'"].iter().map(|s| os(s)));
    if probe.audio_index.is_some() {
        a.extend(["-c:a", aac, "-b:a", "160k"].iter().map(|s| os(s)));
    }
    a.extend(["-movflags", "+faststart", "-f", "mp4"].iter().map(|s| os(s)));
    a.push(out.into());
    a
}

fn tail_message(tail: &[u8]) -> String {
    let text = String::from_utf8_lossy(tail);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let start = lines.len().saturating_sub(12);
    lines[start..].join("\n")
}

/// Run ffmpeg, draining stderr on a thread so it cannot fill its pipe and block.
pub fn run_ffmpeg(
    tools: &Tools,
    args: &[OsString],
    duration: f64,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(f64),
) -> Result<(), BuildError> {
    run_ffmpeg_limited(tools, args, duration, cancel, on_progress, None)
}

/// As `run_ffmpeg`, but fails if no output has been encoded within `start_limit`.
pub fn run_ffmpeg_limited(
    tools: &Tools,
    args: &[OsString],
    duration: f64,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(f64),
    start_limit: Option<Duration>,
) -> Result<(), BuildError> {
    let mut child = Command::new(&tools.ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| BuildError::Failed(format!("Could not start ffmpeg: {e}")))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    {
        let mut g = cancel.child.lock().map_err(|_| BuildError::Failed("internal lock error".into()))?;
        *g = Some(child);
        if cancel.is_cancelled()
            && let Some(c) = g.as_mut()
        {
            let _ = c.kill();
        }
    }

    let drain = std::thread::spawn(move || {
        let mut tail: Vec<u8> = Vec::new();
        if let Some(mut e) = stderr {
            let mut buf = [0u8; 4096];
            while let Ok(n) = e.read(&mut buf) {
                if n == 0 {
                    break;
                }
                tail.extend_from_slice(&buf[..n]);
                if tail.len() > STDERR_TAIL_BYTES {
                    let cut = tail.len() - STDERR_TAIL_BYTES;
                    tail.drain(..cut);
                }
            }
        }
        tail
    });

    // ffmpeg reports progress twice a second even when an encoder hangs, so the limit is checked here.
    let begun = Instant::now();
    let mut encoding = false;
    let mut hung = false;
    if let Some(out) = stdout {
        let mut last = Instant::now() - PROGRESS_MIN_INTERVAL;
        let mut last_value = -1.0f64;
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            let us = line
                .strip_prefix("out_time_us=")
                .or_else(|| line.strip_prefix("out_time_ms="))
                .and_then(|v| v.trim().parse::<f64>().ok());
            encoding |= us.is_some_and(|us| us > 0.0)
                || line.strip_prefix("frame=").and_then(|v| v.trim().parse::<u64>().ok()).is_some_and(|n| n > 0);
            if !encoding
                && !hung
                && start_limit.is_some_and(|l| begun.elapsed() >= l)
                && let Ok(mut g) = cancel.child.lock()
                && let Some(c) = g.as_mut()
            {
                hung = true;
                let _ = c.kill();
            }
            if let Some(us) = us {
                let p = (us / 1e6 / duration).clamp(0.0, 1.0);
                if p != last_value && last.elapsed() >= PROGRESS_MIN_INTERVAL {
                    last = Instant::now();
                    last_value = p;
                    on_progress(p);
                }
            }
        }
    }

    let child = cancel.child.lock().ok().and_then(|mut g| g.take());
    let status = match child {
        Some(mut c) => c.wait().map_err(|e| BuildError::Failed(format!("ffmpeg wait failed: {e}")))?,
        None => return Err(BuildError::Failed("ffmpeg process was lost".into())),
    };
    let tail = drain.join().unwrap_or_default();
    if cancel.is_cancelled() {
        return Err(BuildError::Cancelled);
    }
    if hung {
        return Err(BuildError::Hung);
    }
    if status.success() {
        Ok(())
    } else {
        let msg = tail_message(&tail);
        Err(BuildError::Failed(format!(
            "ffmpeg failed ({status}){}{}",
            if msg.is_empty() { "" } else { ":\n" },
            msg
        )))
    }
}

/// Run `encode` with the preferred AAC encoder, and once more with ffmpeg's own if that fails.
pub fn with_aac_fallback(tools: &Tools, mut encode: impl FnMut(&str) -> Result<(), BuildError>) -> Result<(), BuildError> {
    let aac = aac_encoder(tools);
    match encode(aac) {
        Err(BuildError::Failed(_)) if aac != "aac" => encode("aac"),
        other => other,
    }
}

/// Build `out` (written in place; the caller renames it). Tries VideoToolbox, then libx264.
pub fn build_preview(
    tools: &Tools,
    probe: &Probe,
    src: &Path,
    out: &Path,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(f64),
) -> Result<(), BuildError> {
    let duration = probe.video.duration;
    if !HARDWARE_HUNG.load(Ordering::Relaxed) {
        let args = build_args(probe, src, out, Encoder::VideoToolbox, aac_encoder(tools));
        match run_ffmpeg_limited(tools, &args, duration, cancel, on_progress, Some(HARDWARE_START_LIMIT)) {
            Err(BuildError::Failed(_)) => {}
            Err(BuildError::Hung) => HARDWARE_HUNG.store(true, Ordering::Relaxed),
            other => return other,
        }
        let _ = std::fs::remove_file(out);
    }
    with_aac_fallback(tools, |aac| {
        let args = build_args(probe, src, out, Encoder::X264, aac);
        run_ffmpeg(tools, &args, duration, cancel, on_progress)
    })
}
