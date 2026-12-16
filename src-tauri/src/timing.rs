//! Frame timing: reading video packet timestamps and planning an exact clip cut. No Tauri.
//!
//! All times are seconds from the media start (the container's `start_time`), the same clock
//! `ffmpeg -ss` uses.

use crate::tools::Tools;
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};

/// Tolerance for a start time that went through a float round trip.
const START_EPS: f64 = 1e-3;
/// Tolerance, in frames, when turning a time span into a frame count.
const FRAME_EPS: f64 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    pub num: u32,
    pub den: u32,
    /// The usual name of the rate, as written to clips.json.
    pub nominal: f64,
}

impl Rate {
    pub fn value(&self) -> f64 {
        self.num as f64 / self.den as f64
    }
    pub fn ffmpeg(&self) -> String {
        format!("{}/{}", self.num, self.den)
    }
    /// A track timescale in which every frame time is a whole number of ticks.
    pub fn timescale(&self) -> u32 {
        if self.den == 1 { self.num * 1000 } else { self.num }
    }
}

const STANDARD: [Rate; 8] = [
    Rate { num: 24000, den: 1001, nominal: 23.976 },
    Rate { num: 24, den: 1, nominal: 24.0 },
    Rate { num: 25, den: 1, nominal: 25.0 },
    Rate { num: 30000, den: 1001, nominal: 29.97 },
    Rate { num: 30, den: 1, nominal: 30.0 },
    Rate { num: 50, den: 1, nominal: 50.0 },
    Rate { num: 60000, den: 1001, nominal: 59.94 },
    Rate { num: 60, den: 1, nominal: 60.0 },
];

/// The nearest standard rate; anything above 60 gives 60; an unknown rate gives 30.
pub fn standard_rate(fps: f64) -> Rate {
    if !fps.is_finite() || fps <= 0.0 {
        return STANDARD[4];
    }
    if fps > 60.0 {
        return STANDARD[7];
    }
    STANDARD
        .iter()
        .copied()
        .min_by(|a, b| (a.value() - fps).abs().total_cmp(&(b.value() - fps).abs()))
        .unwrap_or(STANDARD[4])
}

#[derive(Debug, Clone, Default)]
pub struct Timing {
    /// Presentation times of the video frames, sorted, from the media start.
    pub pts: Vec<f64>,
    /// End of the last frame (its time plus its duration).
    pub last_end: f64,
    pub width: u32,
    pub height: u32,
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn time_base(s: &Value) -> Option<f64> {
    let (a, b) = s.as_str()?.split_once('/')?;
    let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
    (b > 0.0 && a > 0.0).then_some(a / b)
}

/// Read the video packet times of stream `video_index`, optionally only those near
/// `[from, to]` (media-start-relative; the result may include a little more).
pub fn read_timing(tools: &Tools, path: &Path, video_index: u32, window: Option<(f64, f64)>) -> Result<Timing, String> {
    // The media start is needed to turn ffprobe's absolute times into media-relative ones.
    let mut cmd = Command::new(&tools.ffprobe);
    cmd.args(["-v", "error", "-print_format", "json", "-select_streams", &video_index.to_string()])
        .args(["-show_entries", "packet=pts,duration:stream=time_base,width,height:format=start_time"]);
    let start_time = if window.is_some() {
        let out = Command::new(&tools.ffprobe)
            .args(["-v", "error", "-print_format", "json", "-show_entries", "format=start_time", "-i"])
            .arg(path)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("Could not run ffprobe: {e}"))?;
        let j: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        num(&j["format"]["start_time"]).filter(|s| s.is_finite()).unwrap_or(0.0)
    } else {
        0.0
    };
    if let Some((from, to)) = window {
        cmd.args(["-read_intervals", &format!("{:.6}%{:.6}", (from + start_time).max(0.0), to + start_time)]);
    }
    let out = cmd
        .arg("-i")
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not run ffprobe: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("ffprobe could not read {}: {}", path.display(), err.lines().last().unwrap_or("")));
    }
    let j: Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("Unreadable ffprobe output: {e}"))?;
    let stream = &j["streams"][0];
    let tb = time_base(&stream["time_base"]).ok_or("The video stream has no time base.")?;
    let start_time = if window.is_some() {
        start_time
    } else {
        num(&j["format"]["start_time"]).filter(|s| s.is_finite()).unwrap_or(0.0)
    };
    let mut packets: Vec<(f64, Option<f64>)> = j["packets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    let pts = num(&p["pts"])?;
                    Some((pts * tb - start_time, num(&p["duration"]).map(|d| d * tb)))
                })
                .collect()
        })
        .unwrap_or_default();
    packets.sort_by(|a, b| a.0.total_cmp(&b.0));
    packets.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9);
    let last_end = match packets.as_slice() {
        [] => 0.0,
        [only] => only.0 + only.1.unwrap_or(0.0),
        [.., prev, last] => last.0 + last.1.unwrap_or(last.0 - prev.0),
    };
    Ok(Timing {
        pts: packets.iter().map(|p| p.0).collect(),
        last_end,
        width: stream["width"].as_u64().unwrap_or(0) as u32,
        height: stream["height"].as_u64().unwrap_or(0) as u32,
    })
}

/// How to cut one clip so that the frame showing at `start` lands exactly on a frame slot of
/// the constant-rate output.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// Input seek (`-ss`), seconds from the media start.
    pub seek: f64,
    /// Output frames before the tagged part (the spare lead, at most 1 s).
    pub lead_frames: u32,
    /// Output frames in total: lead, tagged part and spare tail.
    pub total_frames: u32,
    /// Output frames in the tagged part.
    pub tagged_frames: u32,
    /// Source time of the frame that shows at the clip's start.
    pub first_frame_pts: f64,
}

pub fn plan_clip(t: &Timing, rate: Rate, start: f64, end: f64) -> Result<Plan, String> {
    let r = rate.value();
    if t.pts.is_empty() {
        return Err(format!("No video frames were found around {start:.2}s."));
    }
    let after = t.pts.partition_point(|p| *p <= start + START_EPS);
    let f = t.pts[after.saturating_sub(1)];
    let first = t.pts[0];
    let available = (((f - first) * r) + FRAME_EPS).floor().max(0.0);
    let lead = ((r + 1e-6).floor()).min(available) as u32;
    // A hair early, so float error cannot drop the first frame; the frame before it is further away.
    let seek = (f - lead as f64 / r - 0.1 / r).max(0.0);
    if t.last_end <= f {
        return Err(format!("There is no video after {start:.2}s."));
    }
    // Frame slots from the clip's first frame to the end of the source's video.
    let to_source_end = (((t.last_end - f) * r - FRAME_EPS).ceil().max(1.0)) as u32;
    let tagged = (((end - f) * r - FRAME_EPS).ceil().max(1.0) as u32).min(to_source_end);
    // Spare after: at most 1 s, and only what the source has.
    let tail = ((r + 1e-6).floor() as u32).min(to_source_end - tagged);
    let total = lead + tagged + tail;
    Ok(Plan { seek, lead_frames: lead, total_frames: total, tagged_frames: tagged, first_frame_pts: f })
}

/// What was really produced, in whole microseconds so the three numbers always agree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Produced {
    pub media_start: f64,
    pub duration: f64,
    pub file_duration: f64,
    pub tagged_frames: u32,
}

/// `out_pts` are the frame times of the finished file. `lead` is the index of the clip's first
/// frame, `tagged` how many frames the tagged part wants.
pub fn measure(out_pts: &[f64], rate: Rate, lead: u32, tagged: u32) -> Result<Produced, String> {
    let lead = lead as usize;
    if out_pts.len() <= lead {
        return Err("ffmpeg produced fewer frames than expected.".into());
    }
    let n = out_pts.len();
    let frame_len = 1.0 / rate.value();
    let file_end = out_pts[n - 1] + frame_len;
    let tagged = (tagged as usize).clamp(1, n - lead);
    let tag_end = if lead + tagged < n { out_pts[lead + tagged] } else { file_end };
    // Round so that a player seeking to mediaStart gets this frame, never the one before it.
    let start_us = (out_pts[lead] * 1e6 - 1e-3).ceil() + 0.0; // + 0.0 turns -0 into 0
    let file_us = (file_end * 1e6 + 1e-3).floor();
    let mut dur_us = ((tag_end - out_pts[lead]) * 1e6).round();
    if start_us + dur_us > file_us {
        dur_us = file_us - start_us;
    }
    if dur_us <= 0.0 {
        return Err("The clip is too short to export.".into());
    }
    Ok(Produced {
        media_start: start_us / 1e6,
        duration: dur_us / 1e6,
        file_duration: file_us / 1e6,
        tagged_frames: tagged as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfr(n: usize, fps: f64, offset: f64) -> Timing {
        Timing { pts: (0..n).map(|i| offset + i as f64 / fps).collect(), last_end: offset + n as f64 / fps, width: 2, height: 2 }
    }

    #[test]
    fn rates() {
        assert_eq!(standard_rate(29.97).nominal, 29.97);
        assert_eq!(standard_rate(29.9700).den, 1001);
        assert_eq!(standard_rate(30.0).nominal, 30.0);
        assert_eq!(standard_rate(23.98).nominal, 23.976);
        assert_eq!(standard_rate(120.0).nominal, 60.0);
        assert_eq!(standard_rate(240.0).nominal, 60.0);
        assert_eq!(standard_rate(14.9).nominal, 23.976);
        assert_eq!(standard_rate(0.0).nominal, 30.0);
        assert_eq!(standard_rate(f64::NAN).nominal, 30.0);
        assert_eq!(standard_rate(59.94).nominal, 59.94);
        assert_eq!(standard_rate(48.0).nominal, 50.0);
    }

    #[test]
    fn plan_middle_start_and_end_of_source() {
        let t = cfr(300, 30.0, 0.0);
        let r = standard_rate(30.0);
        let p = plan_clip(&t, r, 4.0, 6.0).unwrap();
        assert_eq!(p.lead_frames, 30);
        assert!((p.first_frame_pts - 4.0).abs() < 1e-9);
        assert_eq!(p.tagged_frames, 60);
        assert_eq!(p.total_frames, 30 + 90);
        // At the very start there is no lead.
        let p = plan_clip(&t, r, 0.0, 1.0).unwrap();
        assert_eq!((p.lead_frames, p.seek), (0, 0.0));
        // At the very end the tail is empty and the tagged part is the whole rest.
        let p = plan_clip(&t, r, 8.0, 10.0).unwrap();
        assert_eq!((p.tagged_frames, p.total_frames), (60, 90));
        // Between frames, the frame showing wins.
        let p = plan_clip(&t, r, 4.01, 5.0).unwrap();
        assert!((p.first_frame_pts - 4.0).abs() < 1e-9);
        // Float noise below a frame time still selects that frame.
        let p = plan_clip(&t, r, 4.0 - 1e-4, 5.0).unwrap();
        assert!((p.first_frame_pts - 4.0).abs() < 1e-9);
    }

    #[test]
    fn measure_never_passes_the_file_end() {
        let r = standard_rate(30000.0 / 1001.0);
        let pts: Vec<f64> = (0..40).map(|i| i as f64 * 1001.0 / 30000.0).collect();
        let m = measure(&pts, r, 10, 100).unwrap();
        assert!(m.media_start + m.duration <= m.file_duration + 1e-12);
        assert_eq!(m.tagged_frames, 30);
        assert!(m.media_start >= pts[10]);
        assert!(m.media_start - pts[10] < 1e-6 + 1e-9);
        assert!(measure(&pts, r, 40, 1).is_err());
    }
}
