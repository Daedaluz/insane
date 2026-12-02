//! Dust: the mask from the infrared channel (the same algorithm as the PhotoCraft plug-in) and
//! the fill with LaMa.
//!
//! The fill runs the LaMa model through `~/.local/opt/lama/lama_fill.py` (PyTorch on the GPU via
//! ROCm, or the CPU) for now; it reads the RGBI TIFF and the mask and writes a filled RGBI TIFF
//! plus the final mask it used. A native wgpu backend can replace it behind [`fill`].

use std::path::{Path, PathBuf};
use std::process::Command;

use photocraft_dust_mask::{mask, params};

use crate::ops::Plane;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaskSettings {
    /// 1..100, default 90 (for an infrared with the picture taken out; about 70 without).
    pub sensitivity: f32,
    /// Largest speck radius, px at the scan's resolution.
    pub size: usize,
    /// Growth around each speck, px.
    pub grow: usize,
}

impl Default for MaskSettings {
    fn default() -> Self {
        MaskSettings { sensitivity: 90.0, size: 12, grow: 2 }
    }
}

impl MaskSettings {
    /// The defaults were tuned at 1800 dpi; lengths scale with the resolution.
    pub fn for_dpi(dpi: f64) -> Self {
        let k = (dpi / 1800.0).max(0.5);
        MaskSettings { size: ((12.0 * k).round() as usize).clamp(1, 24), grow: ((2.0 * k).round() as usize).clamp(1, 16), ..Default::default() }
    }
}

impl MaskSettings {
    /// The plug-in's parameters for the mask LaMa fills (hard edge, expanded by `expand` px),
    /// so the mask made here and the one the plug-in makes in PhotoCraft are the same.
    pub fn plugin_params(&self, expand: usize) -> String {
        format!(r#"{{"sensitivity":{},"size":{},"grow":{},"hard":true,"expand":{}}}"#, self.sensitivity, self.size, self.grow, expand)
    }

    /// The same for the plug-in's score mode, run on a "Dust score" channel.
    pub fn score_params(&self, expand: usize) -> String {
        format!(r#"{{"sensitivity":{},"size":{},"grow":{},"hard":true,"expand":{},"score":true}}"#, self.sensitivity, self.size, self.grow, expand)
    }
}

/// Dust mask (1 = dust) from a linear infrared plane, soft-edged.
pub fn mask_from_ir(ir: &Plane, s: &MaskSettings) -> Plane {
    run_mask(ir, &params(s.sensitivity, s.size, s.grow, false, 0))
}

/// The mask as LaMa will use it: hard at 50% and grown by `expand` px to cover each speck's
/// rim. What the "Dust mask" channel shows is exactly what gets filled.
pub fn lama_mask(ir: &Plane, s: &MaskSettings, expand: usize) -> Plane {
    run_mask(ir, &params(s.sensitivity, s.size, s.grow, true, expand))
}

fn run_mask(ir: &Plane, p: &mask::Params) -> Plane {
    let p = *p;
    let mut buf = ir.px.clone();
    let mut scratch = vec![0f32; mask::scratch_len(ir.w, ir.h, &p)];
    mask::dust_mask(&mut buf, ir.w, ir.h, &p, &mut scratch);
    Plane { w: ir.w, h: ir.h, px: buf }
}

/// The mask the plug-in makes from a "Dust score" channel (its score mode), natively.
pub fn score_mask(score: &Plane, s: &MaskSettings, expand: usize) -> Plane {
    let mut buf = score.px.clone();
    let mut scratch = vec![0f32; mask::score_scratch_len(score.w, score.h, s.grow, expand)];
    mask::score_mask(&mut buf, score.w, score.h, mask::score_high(s.sensitivity), s.grow, expand, &mut scratch);
    Plane { w: score.w, h: score.h, px: buf }
}

pub fn coverage(m: &Plane) -> f32 {
    m.px.iter().filter(|&&v| v >= 0.5).count() as f32 / m.px.len().max(1) as f32
}

/// Where the LaMa tool lives.
pub fn lama_dir() -> PathBuf {
    std::env::var_os("FILMSCAN_LAMA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/opt/lama"))
}

pub fn lama_available() -> bool {
    let d = lama_dir();
    d.join("lama_fill.py").is_file() && d.join("big-lama.pt").is_file() && d.join(".venv/bin/python").is_file()
}

/// Fills the dust in the TIFF `input` with LaMa, taking the mask from its extra channel
/// `mask_channel` (0-based sample index, e.g. 4 for the second extra channel after RGB): hard at
/// 50%, not grown (the channel already is the final mask). Writes the filled image to `output`;
/// only the masked pixels differ from `input`. Returns the tool's report line.
pub fn fill_from_channel(input: &Path, mask_channel: usize, output: &Path) -> Result<String, String> {
    fill_from_channel_with(input, mask_channel, output, |_| {})
}

/// How far a LaMa run is, as the tool reports it: `done` of `total` (tiles; 0 of 0 for a step
/// without parts) and what it is doing.
#[derive(Clone, Debug, PartialEq)]
pub struct FillProgress {
    pub done: u32,
    pub total: u32,
    pub text: String,
}

/// [`fill_from_channel`], calling `progress` for each step and tile while the tool runs.
pub fn fill_from_channel_with(
    input: &Path,
    mask_channel: usize,
    output: &Path,
    mut progress: impl FnMut(FillProgress),
) -> Result<String, String> {
    use std::io::{BufRead, BufReader, Read};
    use std::process::Stdio;
    let d = lama_dir();
    let mut child = Command::new(d.join(".venv/bin/python"))
        .arg("-I")
        .arg(d.join("lama_fill.py"))
        .arg(input)
        .arg(format!("channel:{mask_channel}"))
        .arg(output)
        .args(["--threshold", "0.5", "--expand", "0", "--progress"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run LaMa: {e}"))?;
    // stderr on its own thread, so a chatty tool cannot block on a full pipe.
    let mut stderr = child.stderr.take().unwrap();
    let errs = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let mut report = Vec::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let Ok(line) = line else { break };
        match parse_progress(&line) {
            Some(p) => progress(p),
            None if !line.trim().is_empty() => report.push(line.trim().to_string()),
            None => {}
        }
    }
    let status = child.wait().map_err(|e| format!("LaMa: {e}"))?;
    let err = errs.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("LaMa failed: {}", err.lines().filter(|l| !l.contains("Warning")).last().unwrap_or("")));
    }
    Ok(report.join("\n"))
}

/// "@progress DONE TOTAL TEXT", as `lama_fill.py --progress` writes it.
fn parse_progress(line: &str) -> Option<FillProgress> {
    let mut it = line.strip_prefix("@progress ")?.splitn(3, ' ');
    let done = it.next()?.parse().ok()?;
    let total = it.next()?.parse().ok()?;
    Some(FillProgress { done, total, text: it.next().unwrap_or("").to_string() })
}

#[cfg(test)]
mod tests {
    #[test]
    fn progress_lines() {
        let p = super::parse_progress("@progress 3 40 Tile 3 of 40").unwrap();
        assert_eq!((p.done, p.total, p.text.as_str()), (3, 40, "Tile 3 of 40"));
        assert!(super::parse_progress("lama: 100x100, 1% masked, 2.0 s").is_none());
    }
}
