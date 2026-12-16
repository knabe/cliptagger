//! HDR to SDR as a 3D colour table for ffmpeg's `lut3d` filter. Homebrew's ffmpeg has no `zscale`,
//! so the conversion is worked out here and needs nothing beyond ffmpeg's basic filters.

use crate::tools::Probe;
use std::io::Write;
use std::path::Path;

const GRID: usize = 33;
/// Peak brightness that maps to white: 1000 nits, in units of 100 nits.
const PEAK: f64 = 10.0;
const BT2020_TO_BT709: [[f64; 3]; 3] = [
    [1.660491, -0.587641, -0.072850],
    [-0.124550, 1.132900, -0.008349],
    [-0.018151, -0.100579, 1.118730],
];

/// HLG signal to linear scene light, 0..1 (BT.2100).
fn hlg(e: f64) -> f64 {
    let a = 0.17883277;
    let b = 1.0 - 4.0 * a;
    let c = 0.5 - a * f64::ln(4.0 * a);
    if e <= 0.5 { e * e / 3.0 } else { (((e - c) / a).exp() + b) / 12.0 }
}

/// PQ signal to linear display light, 1 = 10000 nits (SMPTE ST 2084).
fn pq(e: f64) -> f64 {
    let (m1, m2) = (2610.0 / 16384.0, 2523.0 / 32.0);
    let (c1, c2, c3) = (3424.0 / 4096.0, 2413.0 / 128.0, 2392.0 / 128.0);
    let p = e.powf(1.0 / m2);
    ((p - c1).max(0.0) / (c2 - c3 * p)).powf(1.0 / m1)
}

/// The Hable curve.
fn hable(x: f64) -> f64 {
    (x * (0.15 * x + 0.05) + 0.004) / (x * (0.15 * x + 0.5) + 0.06) - 0.02 / 0.3
}

/// One BT.2020 HDR colour (R'G'B', 0..1) as BT.709 SDR.
pub(crate) fn convert(rgb: [f64; 3], is_hlg: bool) -> [f64; 3] {
    let light = if is_hlg {
        let l = rgb.map(hlg);
        // The display gamma for a 1000 nit screen, applied to brightness so hues stay put.
        let y = 0.2627 * l[0] + 0.6780 * l[1] + 0.0593 * l[2];
        l.map(|v| v * y.powf(0.2) * PEAK)
    } else {
        rgb.map(|v| pq(v) * 100.0)
    };
    let top = light[0].max(light[1]).max(light[2]).max(1e-6);
    let gain = hable(top.min(PEAK)) / hable(PEAK) / top;
    BT2020_TO_BT709.map(|row| {
        let v: f64 = row.iter().zip(light).map(|(m, l)| m * l * gain).sum();
        v.clamp(0.0, 1.0).powf(1.0 / 2.4)
    })
}

fn table(is_hlg: bool) -> String {
    let at = |i: usize| i as f64 / (GRID - 1) as f64;
    let mut s = format!("LUT_3D_SIZE {GRID}\n");
    for b in 0..GRID {
        for g in 0..GRID {
            for r in 0..GRID {
                let [r, g, b] = convert([at(r), at(g), at(b)], is_hlg);
                s.push_str(&format!("{r:.6} {g:.6} {b:.6}\n"));
            }
        }
    }
    s
}

/// A path as a filter option value: escaped once for the option, once for the filter graph.
fn escape(path: &str) -> String {
    let esc = |s: &str, special: &str| {
        s.chars().fold(String::new(), |mut out, c| {
            if special.contains(c) {
                out.push('\\');
            }
            out.push(c);
            out
        })
    };
    esc(&esc(path, "\\':"), "\\'[],;")
}

/// Filters that turn an HDR source into BT.709 SDR; `None` for SDR. The table is written to
/// `cache`, the project's cache folder, where it is safe to delete.
pub fn hdr_filter(probe: &Probe, cache: &Path) -> Result<Option<String>, String> {
    if !probe.video.hdr {
        return Ok(None);
    }
    let is_hlg = probe.transfer.as_deref() == Some("arib-std-b67");
    let file = cache.join(if is_hlg { "hdr-hlg-v1.cube" } else { "hdr-pq-v1.cube" });
    if !file.is_file() {
        // Renamed into place, so another process never reads half a table.
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(cache)?;
            let tmp = cache.join(format!("hdr-{}.tmp", uuid::Uuid::new_v4()));
            std::fs::File::create(&tmp)?.write_all(table(is_hlg).as_bytes())?;
            std::fs::rename(&tmp, &file)
        };
        write().map_err(|e| format!("Could not write {}: {e}", file.display()))?;
    }
    let path = file.to_str().ok_or_else(|| format!("{} is not a readable path.", file.display()))?;
    // The HDR side data goes too, or the result would still claim to be HDR.
    Ok(Some(format!(
        "scale=in_color_matrix=bt2020:in_range=tv,format=gbrp10le,lut3d=file={}:interp=tetrahedral,\
         scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,sidedata=mode=delete,\
         setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709",
        escape(path)
    )))
}

#[cfg(test)]
mod tests {
    use super::convert;

    #[test]
    fn greys_stay_grey_and_match_the_reference() {
        // Reference: ffmpeg's zscale + tonemap=hable on the same signal levels.
        for (is_hlg, level, want) in [
            (true, 0.0, 0.0), (true, 0.25, 0.256), (true, 0.5, 0.490), (true, 0.75, 0.758), (true, 1.0, 1.0),
            (false, 0.25, 0.200), (false, 0.5, 0.604), (false, 0.75, 1.0), (false, 1.0, 1.0),
        ] {
            let [r, g, b] = convert([level; 3], is_hlg);
            assert!((g - want).abs() < 0.01, "hlg {is_hlg} at {level}: {g}, want {want}");
            assert!((r - g).abs() < 0.002 && (b - g).abs() < 0.002, "tinted grey {r} {g} {b}");
        }
    }
}
