//! Contact sheets for the agent tool: a grid of frames, each with its real time in a strip
//! under it. Labels are drawn here with a built-in bitmap font, so no ffmpeg build needs drawtext.

use crate::hdr::hdr_filter;
use crate::preview::os;
use crate::queue::{preview_is_current, preview_path};
use crate::timing::{read_timing, Timing};
use crate::tools::{probe_file, Tools};
use crate::types::Video;
use serde::Serialize;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const MAX_TILES_PER_SHEET: usize = 12;
pub const MAX_TILES_PER_CALL: usize = 120;
pub const SHEET_WIDTH: usize = 1600;
pub(crate) const GAP: usize = 4;
const FONT_SCALE: usize = 3;
pub(crate) const LABEL_H: usize = 7 * FONT_SCALE + 12;
const BG: [u8; 3] = [28, 28, 28];
const STRIP: [u8; 3] = [8, 8, 8];
const INK: [u8; 3] = [255, 255, 255];

pub enum Select {
    Default,
    Every(f64),
    Range { from: f64, to: f64, count: usize },
    At(Vec<f64>),
}

/// The times to show, validated.
pub fn plan_times(sel: &Select, duration: f64) -> Result<Vec<f64>, String> {
    let times: Vec<f64> = match sel {
        Select::Default => (0..24).map(|i| (i as f64 + 0.5) * duration / 24.0).collect(),
        Select::Every(step) => {
            if !step.is_finite() || *step <= 0.0 {
                return Err("--every must be a positive number of seconds.".into());
            }
            let n = (duration / step).floor() as usize + 1;
            if n > MAX_TILES_PER_CALL {
                return Err(too_many(n));
            }
            (0..n).map(|i| i as f64 * step).collect()
        }
        Select::Range { from, to, count } => {
            if *count == 0 {
                return Err("--count must be at least 1.".into());
            }
            if *count > MAX_TILES_PER_CALL {
                return Err(too_many(*count));
            }
            if !(from.is_finite() && to.is_finite()) || from > to {
                return Err("--from must not be after --to.".into());
            }
            if *count == 1 {
                vec![*from]
            } else {
                (0..*count).map(|i| from + (to - from) * i as f64 / (*count - 1) as f64).collect()
            }
        }
        Select::At(v) => {
            if v.is_empty() {
                return Err("--at needs at least one time.".into());
            }
            if v.len() > MAX_TILES_PER_CALL {
                return Err(too_many(v.len()));
            }
            v.clone()
        }
    };
    for t in &times {
        if !t.is_finite() || *t < 0.0 {
            return Err(format!("A time ({t}) is before the start of the video."));
        }
        if *t > duration + 1.0 {
            return Err(format!("A time ({t:.3} s) is past the end of the video ({duration:.3} s)."));
        }
    }
    Ok(times)
}

fn too_many(n: usize) -> String {
    format!("{n} frames in one call is too many (the limit is {MAX_TILES_PER_CALL}). Narrow it with --from/--to, or use a larger --every.")
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TileInfo {
    /// Number printed on the tile, counting from 1 over the whole call.
    pub tile: usize,
    /// Counting from 1.
    pub row: usize,
    pub column: usize,
    pub requested: f64,
    /// The time of the frame actually shown.
    pub time: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetInfo {
    pub sheet: usize,
    pub file: String,
    pub width: usize,
    pub height: usize,
    pub tiles: Vec<TileInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FramesResult {
    pub video_id: String,
    pub file_name: String,
    /// "preview" or "source": which file the frames were read from.
    pub read_from: String,
    pub sheets: Vec<SheetInfo>,
}

// 5x7 glyphs, one byte per row, bit 4 is the left pixel.
fn glyph(c: char) -> [u8; 7] {
    match c {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        _ => [0; 7],
    }
}

/// An RGB24 picture.
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Canvas {
    pub fn new(w: usize, h: usize, fill: [u8; 3]) -> Canvas {
        let mut px = Vec::with_capacity(w * h * 3);
        for _ in 0..w * h {
            px.extend_from_slice(&fill);
        }
        Canvas { w, h, px }
    }

    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, c: [u8; 3]) {
        for yy in y..(y + h).min(self.h) {
            for xx in x..(x + w).min(self.w) {
                let i = (yy * self.w + xx) * 3;
                self.px[i..i + 3].copy_from_slice(&c);
            }
        }
    }

    fn blit(&mut self, x: usize, y: usize, w: usize, h: usize, rgb: &[u8]) {
        for row in 0..h {
            if y + row >= self.h {
                break;
            }
            let n = w.min(self.w.saturating_sub(x));
            let dst = ((y + row) * self.w + x) * 3;
            self.px[dst..dst + n * 3].copy_from_slice(&rgb[row * w * 3..row * w * 3 + n * 3]);
        }
    }

    pub fn text(&mut self, x: usize, y: usize, s: &str, scale: usize, c: [u8; 3]) {
        let mut cx = x;
        for ch in s.chars() {
            for (ry, bits) in glyph(ch).iter().enumerate() {
                for rx in 0..5 {
                    if bits & (0x10 >> rx) != 0 {
                        self.rect(cx + rx * scale, y + ry * scale, scale, scale, c);
                    }
                }
            }
            cx += 6 * scale;
        }
    }
}

fn round6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

/// `m:ss.mmm`, or `h:mm:ss.mmm` from an hour on.
pub fn format_time(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    let (h, m, s, ms) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    if h > 0 { format!("{h}:{m:02}:{s:02}.{ms:03}") } else { format!("{}:{s:02}.{ms:03}", m) }
}

/// The frame shown at `t`: the last one at or before it (the first, if none), with the
/// time to seek to so that exactly this frame is the first one decoded.
fn frame_at(t: &Timing, want: f64) -> (usize, f64, f64) {
    let after = t.pts.partition_point(|p| *p <= want + 1e-3);
    let i = after.saturating_sub(1);
    let p = t.pts[i];
    let seek = if i > 0 {
        p - (p - t.pts[i - 1]) / 2.0
    } else if t.pts.len() > 1 {
        p - (t.pts[1] - p) / 2.0
    } else {
        p
    };
    (i, p, seek.max(0.0))
}

struct Reader<'a> {
    tools: &'a Tools,
    file: PathBuf,
    video_index: u32,
    hdr: Option<String>,
    tw: usize,
    th: usize,
}

impl Reader<'_> {
    fn run(&self, seek: f64, only_first: bool) -> Result<Vec<u8>, String> {
        let mut vf = format!("scale={}:{}:flags=lanczos", self.tw, self.th);
        if let Some(h) = &self.hdr {
            vf.push(',');
            vf.push_str(h);
        }
        vf.push_str(",format=rgb24");
        let mut a: Vec<OsString> = ["-hide_banner", "-nostdin", "-nostats", "-loglevel", "error"].iter().map(|s| os(s)).collect();
        a.extend([os("-ss"), format!("{seek:.6}").into(), os("-i")]);
        a.push(self.file.clone().into());
        a.extend([os("-map"), format!("0:{}", self.video_index).into(), os("-an"), os("-sn"), os("-dn")]);
        a.extend([os("-vf"), vf.into(), os("-fps_mode"), os("passthrough")]);
        if only_first {
            a.extend([os("-frames:v"), os("1")]);
        }
        a.extend(["-f", "rawvideo", "-"].iter().map(|s| os(s)));
        let out = Command::new(&self.tools.ffmpeg)
            .args(&a)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("Could not run ffmpeg: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("ffmpeg could not read frames from {}: {}", self.file.display(), err.lines().last().unwrap_or("")));
        }
        Ok(out.stdout)
    }

    /// The pixels of one frame. The last frame of a file is read by decoding to the end and
    /// keeping the final picture, which cannot miss it.
    fn grab(&self, seek: f64, is_last: bool, back_off: f64) -> Result<Vec<u8>, String> {
        let size = self.tw * self.th * 3;
        if !is_last {
            let b = self.run(seek, true)?;
            if b.len() >= size {
                return Ok(b[..size].to_vec());
            }
        }
        let b = self.run((seek - back_off).max(0.0), false)?;
        if b.len() < size {
            return Err(format!("No frame could be read near {seek:.3} s of {}.", self.file.display()));
        }
        Ok(b[b.len() - size..].to_vec())
    }
}

fn jpeg(tools: &Tools, c: &Canvas, out: &Path) -> Result<(), String> {
    let mut child = Command::new(&tools.ffmpeg)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s"])
        .arg(format!("{}x{}", c.w, c.h))
        .args(["-i", "-", "-frames:v", "1", "-q:v", "2"])
        .arg(out)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not run ffmpeg: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("ffmpeg has no input pipe.")?;
    let data = c.px.clone();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&data);
    });
    let out_status = child.wait_with_output().map_err(|e| format!("ffmpeg failed: {e}"))?;
    let _ = writer.join();
    if !out_status.status.success() {
        return Err(format!("Could not write the sheet: {}", String::from_utf8_lossy(&out_status.stderr).trim()));
    }
    Ok(())
}

/// Which file to read and how.
pub struct Source {
    pub file: PathBuf,
    pub video_index: u32,
    pub hdr: Option<String>,
    pub read_from: &'static str,
}

/// The preview when it is ready and current, else the source (tone-mapped if HDR).
pub fn pick_source(tools: &Tools, project_dir: &Path, video: &Video) -> Result<Source, String> {
    let src = Path::new(&video.path);
    if !src.is_file() {
        return Err(format!("The source video {} is missing ({}).", video.file_name, video.path));
    }
    let prev = preview_path(&crate::project::previews_dir(project_dir), &video.id);
    if preview_is_current(&prev, src) {
        return Ok(Source { file: prev, video_index: 0, hdr: None, read_from: "preview" });
    }
    let probe = probe_file(tools, src)?;
    Ok(Source { file: src.to_path_buf(), video_index: probe.video_index, hdr: hdr_filter(&probe, &project_dir.join("cache"))?, read_from: "source" })
}

/// Tile width and height, and the columns a full row has: portrait video gets more columns.
pub(crate) fn tile_size(video: &Video) -> (usize, usize, usize) {
    let cols = if video.height > video.width { 6 } else { 4 };
    let tw = ((SHEET_WIDTH - GAP * (cols + 1)) / cols) & !1;
    let (w, h) = (video.width.max(1) as usize, video.height.max(1) as usize);
    (tw, ((tw * h + w / 2) / w) & !1, cols)
}

pub fn make_sheets(tools: &Tools, source: &Source, video: &Video, times: &[f64], out_dir: &Path) -> Result<FramesResult, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("Could not create {}: {e}", out_dir.display()))?;
    let timing = read_timing(tools, &source.file, source.video_index, None)?;
    if timing.pts.is_empty() {
        return Err(format!("No video frames were found in {}.", video.file_name));
    }
    let (tw, th, nominal_cols) = tile_size(video);
    let reader = Reader { tools, file: source.file.clone(), video_index: source.video_index, hdr: source.hdr.clone(), tw, th };
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let prefix = format!("{}-{}", &video.id[..video.id.len().min(8)], &unique[..8]);
    let last = timing.pts.len() - 1;

    let mut sheets = Vec::new();
    let mut number = 0;
    for (si, chunk) in times.chunks(MAX_TILES_PER_SHEET).enumerate() {
        let cols = nominal_cols.min(chunk.len());
        let rows = chunk.len().div_ceil(cols);
        let cell_h = th + LABEL_H;
        let mut canvas = Canvas::new(cols * (tw + GAP) + GAP, rows * (cell_h + GAP) + GAP, BG);
        let mut tiles = Vec::new();
        for (k, want) in chunk.iter().enumerate() {
            number += 1;
            let (i, p, seek) = frame_at(&timing, *want);
            let gap = if i > 0 { p - timing.pts[i - 1] } else { 0.5 };
            let rgb = reader.grab(seek, i == last, (gap * 2.0).max(1.0))?;
            let (row, col) = (k / cols, k % cols);
            let (x, y) = (GAP + col * (tw + GAP), GAP + row * (cell_h + GAP));
            canvas.blit(x, y, tw, th, &rgb);
            canvas.rect(x, y + th, tw, LABEL_H, STRIP);
            canvas.text(x + 8, y + th + 6, &format!("#{number}  {}", format_time(p)), FONT_SCALE, INK);
            tiles.push(TileInfo { tile: number, row: row + 1, column: col + 1, requested: round6(*want), time: round6(p) });
        }
        let file = out_dir.join(format!("{prefix}-sheet{:02}.jpg", si + 1));
        jpeg(tools, &canvas, &file)?;
        let file = file.canonicalize().unwrap_or(file);
        sheets.push(SheetInfo { sheet: si + 1, file: file.to_string_lossy().into_owned(), width: canvas.w, height: canvas.h, tiles });
    }
    Ok(FramesResult { video_id: video.id.clone(), file_name: video.file_name.clone(), read_from: source.read_from.to_owned(), sheets })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(format_time(3.5), "0:03.500");
        assert_eq!(format_time(75.0625), "1:15.063");
        assert_eq!(format_time(3723.4), "1:02:03.400");
    }

    #[test]
    fn plans() {
        assert_eq!(plan_times(&Select::Default, 48.0).unwrap().len(), 24);
        assert_eq!(plan_times(&Select::Every(2.0), 10.0).unwrap(), [0.0, 2.0, 4.0, 6.0, 8.0, 10.0]);
        let r = plan_times(&Select::Range { from: 1.0, to: 2.0, count: 3 }, 10.0).unwrap();
        assert_eq!(r, [1.0, 1.5, 2.0]);
        assert_eq!(plan_times(&Select::Range { from: 4.0, to: 9.0, count: 1 }, 10.0).unwrap(), [4.0]);
        assert!(plan_times(&Select::Every(0.01), 100.0).unwrap_err().contains("too many"));
        assert!(plan_times(&Select::At(vec![11.5]), 10.0).is_err());
        assert!(plan_times(&Select::At(vec![10.0004]), 10.0).is_ok());
        assert!(plan_times(&Select::Range { from: 3.0, to: 1.0, count: 2 }, 10.0).is_err());
    }
}
