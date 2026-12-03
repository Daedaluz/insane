//! The README's layer pictures: one crop of a saved scan as the original, the infrared, the dust
//! score, the automatic mask over the original and the result after LaMa.
//!   cargo run --release -p insane --example layers -- SCAN.tif OUT_DIR X Y W H [SENSITIVITY]
//! Writes OUT_DIR/{original,infrared,score,mask,result}.ppm (8-bit, the crop at full resolution).

use std::io::Write;
use std::path::Path;

use insane_core::dust::{self, MaskSettings};
use insane_core::tiff;

/// Context around the crop for LaMa, px.
const MARGIN: usize = 256;

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 6 {
        return Err("usage: layers SCAN.tif OUT_DIR X Y W H [SENSITIVITY]".into());
    }
    let num = |i: usize| a[i].parse::<usize>().map_err(|e| format!("{}: {e}", a[i]));
    let (x0, y0, cw, ch) = (num(2)?, num(3)?, num(4)?, num(5)?);
    let out = Path::new(&a[1]);
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let raw = tiff::read_raw16(Path::new(&a[0])).map_err(|e| e.to_string())?;
    let (w, h, s) = (raw.width, raw.height, raw.samples);
    if x0 + cw > w || y0 + ch > h {
        return Err(format!("the crop leaves the {w}x{h} scan"));
    }
    let extra = |name: &str| raw.extra_names.iter().position(|n| n == name).map(|i| 3 + i).ok_or(format!("no {name} channel"));
    let (ir_at, score_at) = (extra("Infrared")?, extra("Dust score")?);

    let mut settings = MaskSettings::for_dpi(raw.dpi.unwrap_or(1800.0));
    if let Some(v) = a.get(6) {
        settings.sensitivity = v.parse().map_err(|e| format!("{v}: {e}"))?;
    }
    // The mask as the app makes it: the plug-in's score mode, hard, grown 1 px.
    let mask = dust::score_mask(&raw.plane(score_at), &settings, 1);

    let crop = |x: usize, y: usize| (y0 + y) * w + x0 + x;
    let rgb8 = |p: usize, c: usize| ((raw.data[p * s + c] as u32 * 255 + 32767) / 65535) as u8;

    // Original.
    let mut original = Vec::with_capacity(cw * ch * 3);
    for y in 0..ch {
        for x in 0..cw {
            let p = crop(x, y);
            original.extend((0..3).map(|c| rgb8(p, c)));
        }
    }
    write_ppm(&out.join("original.ppm"), cw, ch, &original, 3)?;

    // Infrared: linear, levelled to the crop's 0.5th..99.5th percentiles, gamma 2.2 for viewing.
    let ir: Vec<f32> = (0..cw * ch).map(|i| raw.data[crop(i % cw, i / cw) * s + ir_at] as f32 / 65535.0).collect();
    let mut sorted = ir.clone();
    sorted.sort_by(f32::total_cmp);
    let (lo, hi) = (sorted[sorted.len() / 200], sorted[sorted.len() - 1 - sorted.len() / 200]);
    let infrared: Vec<u8> = ir.iter().map(|&v| (((v - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8).collect();
    write_ppm(&out.join("infrared.ppm"), cw, ch, &infrared, 1)?;

    // Dust score: white = most dust-like (a blob score of 16 or more), black = not dark at all.
    let max = photocraft_dust_mask::mask::SCORE_MAX;
    let score: Vec<u8> = (0..cw * ch)
        .map(|i| {
            let v = raw.data[crop(i % cw, i / cw) * s + score_at] as f32 / 65535.0 * max;
            ((v / 16.0).clamp(0.0, 1.0) * 255.0).round() as u8
        })
        .collect();
    write_ppm(&out.join("score.ppm"), cw, ch, &score, 1)?;

    // The automatic mask over the original, in the mask layers' green.
    let mut over = original.clone();
    let mut holes = 0;
    for i in 0..cw * ch {
        if mask.px[crop(i % cw, i / cw)] >= 0.5 {
            holes += 1;
            for (c, g) in [0.0f32, 255.0, 0.0].into_iter().enumerate() {
                let v = &mut over[i * 3 + c];
                *v = (*v as f32 * 0.25 + g * 0.75).round() as u8;
            }
        }
    }
    write_ppm(&out.join("mask.ppm"), cw, ch, &over, 3)?;

    // Result: LaMa on the crop with a margin of context, as the app fills.
    let (fx, fy) = (x0.saturating_sub(MARGIN), y0.saturating_sub(MARGIN));
    let (fw, fh) = ((x0 + cw + MARGIN).min(w) - fx, (y0 + ch + MARGIN).min(h) - fy);
    let mut frgb = Vec::with_capacity(fw * fh * 3);
    let mut fhole = Vec::with_capacity(fw * fh);
    for y in 0..fh {
        for x in 0..fw {
            let p = (fy + y) * w + fx + x;
            frgb.extend((0..3).map(|c| rgb8(p, c)));
            fhole.push((mask.px[p] >= 0.5) as u8);
        }
    }
    let lama = insane_inpaint::Lama::load()?;
    let filled = lama.fill(fw, fh, &frgb, &fhole, |_| {})?;
    lama.release();
    let mut result = Vec::with_capacity(cw * ch * 3);
    for y in 0..ch {
        for x in 0..cw {
            let q = (y0 - fy + y) * fw + x0 - fx + x;
            let p = crop(x, y);
            let a = filled.alpha[q];
            for c in 0..3 {
                let orig = raw.data[p * s + c] as f32 / 65535.0;
                let v = if a > 0.0 { orig * (1.0 - a) + filled.rgb[q * 3 + c] * a } else { orig };
                result.push((v.clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
    }
    write_ppm(&out.join("result.ppm"), cw, ch, &result, 3)?;
    println!("{cw}x{ch} at {x0},{y0}: sensitivity {}, {holes} px masked ({:.2}%); {}", settings.sensitivity, holes as f32 * 100.0 / (cw * ch) as f32, filled.report);
    Ok(())
}

fn write_ppm(path: &Path, w: usize, h: usize, px: &[u8], channels: usize) -> Result<(), String> {
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?);
    write!(f, "P{}\n{w} {h}\n255\n", if channels == 3 { 6 } else { 5 }).map_err(|e| e.to_string())?;
    f.write_all(px).map_err(|e| e.to_string())
}
