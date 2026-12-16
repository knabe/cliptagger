//! Finding ffmpeg/ffprobe and probing media files.

use crate::types::Video;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

const FALLBACK_DIRS: [&str; 4] = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/home/linuxbrew/.linuxbrew/bin"];
const INSTALL: &str = if cfg!(target_os = "macos") { "brew install ffmpeg" } else { "sudo apt install ffmpeg" };

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// PATH first, then the usual locations (an app opened from Finder has no Homebrew PATH).
fn find_tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.extend(FALLBACK_DIRS.iter().map(PathBuf::from));
    dirs.into_iter()
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| d.join(name))
        .find(|c| is_executable(c))
}

impl Tools {
    pub fn locate() -> Result<Tools, String> {
        let missing = |name: &str| {
            format!(
                "{name} was not found. Install ffmpeg (for example with `{INSTALL}`). \
                 Looked in PATH, {}.",
                FALLBACK_DIRS.join(", ")
            )
        };
        let ffmpeg = find_tool("ffmpeg").ok_or_else(|| missing("ffmpeg"))?;
        let ffprobe = find_tool("ffprobe").ok_or_else(|| missing("ffprobe"))?;
        Ok(Tools { ffmpeg, ffprobe })
    }
}

/// Everything the preview builder needs besides what is stored in `Video`.
#[derive(Debug, Clone)]
pub struct Probe {
    pub video: Video,
    pub video_index: u32,
    pub audio_index: Option<u32>,
    /// `color_transfer` of the video stream, if tagged.
    pub transfer: Option<String>,
}

pub fn probe_file(tools: &Tools, path: &Path) -> Result<Probe, String> {
    let out = Command::new(&tools.ffprobe)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams", "-i"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not run ffprobe: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
        return Err(format!("Not a readable video file: {line}"));
    }
    let json = String::from_utf8_lossy(&out.stdout);
    parse_probe(&json, path)
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn rate(v: &Value) -> Option<f64> {
    let s = v.as_str()?;
    let (a, b) = s.split_once('/')?;
    let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
    if b > 0.0 && a > 0.0 { Some(a / b) } else { None }
}

fn rotation(stream: &Value) -> i64 {
    if let Some(list) = stream["side_data_list"].as_array() {
        for sd in list {
            if let Some(r) = sd.get("rotation").and_then(num) {
                return r.round() as i64;
            }
        }
    }
    stream["tags"]["rotate"].as_str().and_then(|s| s.trim().parse::<f64>().ok()).map_or(0, |r| r.round() as i64)
}

pub fn parse_probe(json: &str, path: &Path) -> Result<Probe, String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("Unreadable ffprobe output: {e}"))?;
    let streams = root["streams"].as_array().cloned().unwrap_or_default();

    // Main video: not cover art, preferring the default-flagged stream, else the first.
    let candidates: Vec<&Value> = streams
        .iter()
        .filter(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"].as_i64().unwrap_or(0) == 0)
        .collect();
    let vs = candidates
        .iter()
        .find(|s| s["disposition"]["default"].as_i64() == Some(1))
        .or(candidates.first())
        .copied()
        .ok_or("This file has no video stream.")?;
    let audio = streams.iter().find(|s| s["codec_type"] == "audio");

    let video_index = vs["index"].as_u64().ok_or("Video stream has no index.")? as u32;
    let audio_index = audio.and_then(|a| a["index"].as_u64()).map(|i| i as u32);

    let mut width = vs["width"].as_u64().unwrap_or(0) as u32;
    let mut height = vs["height"].as_u64().unwrap_or(0) as u32;
    if width == 0 || height == 0 {
        return Err("Video stream has no picture size.".into());
    }
    if rotation(vs).rem_euclid(180) == 90 {
        std::mem::swap(&mut width, &mut height);
    }

    // Matroska declares its duration as the end time, so it includes a nonzero start.
    let start = num(&root["format"]["start_time"]).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(0.0);
    let is_matroska = root["format"]["format_name"].as_str().is_some_and(|n| n.contains("matroska"));
    let duration = num(&root["format"]["duration"])
        .map(|d| if is_matroska { d - start } else { d })
        .or_else(|| num(&vs["duration"]))
        .filter(|d| d.is_finite() && *d > 0.0)
        .ok_or("Could not determine the duration of this file.")?;

    let avg = rate(&vs["avg_frame_rate"]);
    let r = rate(&vs["r_frame_rate"]);
    let fps = avg
        .or(r)
        .or_else(|| num(&vs["nb_frames"]).map(|n| n / duration))
        .unwrap_or(0.0);
    let variable_frame_rate = match (avg, r) {
        (Some(a), Some(r)) => (a - r).abs() / a.max(r) > 0.01,
        _ => false,
    };

    let transfer = vs["color_transfer"].as_str().map(str::to_owned);
    let hdr = matches!(transfer.as_deref(), Some("arib-std-b67") | Some("smpte2084"));

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());

    Ok(Probe {
        video: Video {
            id: uuid::Uuid::new_v4().to_string(),
            path: path.to_string_lossy().into_owned(),
            file_name,
            duration,
            width,
            height,
            fps,
            variable_frame_rate,
            hdr,
            has_audio: audio.is_some(),
            codec: vs["codec_name"].as_str().unwrap_or("unknown").to_owned(),
        },
        video_index,
        audio_index,
        transfer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_art_is_not_the_video_and_rotation_swaps() {
        let j = r#"{"streams":[
          {"index":0,"codec_type":"video","codec_name":"mjpeg","width":500,"height":500,"disposition":{"attached_pic":1,"default":0}},
          {"index":1,"codec_type":"data","codec_name":"bin_data"},
          {"index":2,"codec_type":"video","codec_name":"hevc","width":1920,"height":1080,
           "avg_frame_rate":"30000/1001","r_frame_rate":"30/1","color_transfer":"arib-std-b67",
           "disposition":{"attached_pic":0,"default":1},
           "side_data_list":[{"side_data_type":"Display Matrix","rotation":-90}]},
          {"index":3,"codec_type":"audio","codec_name":"aac"}],
          "format":{"duration":"12.5","start_time":"0.000000"}}"#;
        let p = parse_probe(j, Path::new("/x/a.mov")).unwrap();
        assert_eq!(p.video_index, 2);
        assert_eq!(p.audio_index, Some(3));
        assert_eq!((p.video.width, p.video.height), (1080, 1920));
        assert!(p.video.hdr && p.video.has_audio && !p.video.variable_frame_rate);
        assert_eq!(p.video.codec, "hevc");
    }

    #[test]
    fn no_video_is_an_error() {
        let j = r#"{"streams":[{"index":0,"codec_type":"audio"}],"format":{"duration":"1"}}"#;
        assert!(parse_probe(j, Path::new("/x/a.m4a")).is_err());
    }
}
