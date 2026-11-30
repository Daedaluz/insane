//! Takes the picture out of the infrared.
//!
//! The film's dyes are not quite transparent to infrared: where the picture is dark, the
//! infrared is darker too (on an OpticFilm 8200i slide, about 0.49 under the darkest red against
//! 0.84 on clear film, measured before SANE did dark shading on infrared; with it both are lower,
//! the dark end more). The speck finder then takes dark trees, corners and edges
//! for dust. The curve is fitted on each scan, so either works.
//! Dust blocks the infrared and the colour alike, but the picture darkens the infrared only a
//! little for a lot of red, so the infrared is divided by what the red predicts for it:
//! a curve fitted on the scan itself (the median infrared for each level of red, which the
//! scattered dust hardly moves), made rising and scaled to 1 on clear film.
//!
//! Only the picture's area is corrected; the mount (dark in both) stays as it was, so it is
//! still seen as too dark to judge.

use crate::ops::{Plane, dilate, gaussian};

/// Red levels are binned on a log scale from 10⁻⁴ to 1.
const BINS: usize = 64;
const LOG_MIN: f32 = -4.0;
/// Fewer samples than this in a bin: its value is taken from its neighbours.
const MIN_COUNT: usize = 50;

/// The fitted curve: the share of the clear film's infrared that comes through at each red
/// level (bin centres on the log scale), 0..1, rising.
#[derive(Clone, Debug)]
pub struct Curve {
    pub factor: Vec<f32>,
    /// The clear film's infrared.
    pub clear: f32,
}

fn bin_of(red: f32) -> f32 {
    let t = red.max(1e-4).log10();
    ((t - LOG_MIN) / -LOG_MIN * BINS as f32 - 0.5).clamp(0.0, (BINS - 1) as f32)
}

impl Curve {
    pub fn at(&self, red: f32) -> f32 {
        let b = bin_of(red);
        let i = (b.floor() as usize).min(BINS - 2);
        let u = b - i as f32;
        self.factor[i] * (1.0 - u) + self.factor[i + 1] * u
    }
}

/// Fits the curve from `ir` and `red` (linear, the same size) inside `area` (x, y, w, h).
pub fn fit(ir: &Plane, red: &Plane, area: (usize, usize, usize, usize)) -> Option<Curve> {
    let (x0, y0, aw, ah) = area;
    let (x1, y1) = ((x0 + aw).min(ir.w), (y0 + ah).min(ir.h));
    // Medians by histogram: 256 levels of infrared per bin.
    let mut hist = vec![[0u32; 256]; BINS];
    let mut count = [0usize; BINS];
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * ir.w + x;
            let v = ir.px[i];
            if v <= 0.0 || v >= 1.0 {
                continue;
            }
            let b = bin_of(red.px[i]).round() as usize;
            hist[b][(v * 255.0) as usize] += 1;
            count[b] += 1;
        }
    }
    let median = |b: usize| {
        let mut left = count[b] / 2;
        for (k, &c) in hist[b].iter().enumerate() {
            if c as usize > left {
                return (k as f32 + 0.5) / 255.0;
            }
            left -= c as usize;
        }
        1.0
    };
    let known: Vec<(usize, f32)> = (0..BINS).filter(|&b| count[b] >= MIN_COUNT).map(|b| (b, median(b))).collect();
    if known.len() < 4 {
        return None;
    }
    // Between known bins: linear; beyond them: the nearest.
    let mut v = vec![0.0f32; BINS];
    for (b, slot) in v.iter_mut().enumerate() {
        *slot = match known.iter().position(|&(k, _)| k >= b) {
            Some(0) => known[0].1,
            None => known[known.len() - 1].1,
            Some(j) => {
                let ((ka, va), (kb, vb)) = (known[j - 1], known[j]);
                if kb == b { vb } else { va + (vb - va) * (b - ka) as f32 / (kb - ka) as f32 }
            }
        };
    }
    // Rising with the red (more light, more infrared), then scaled to the clear film.
    for b in 1..BINS {
        v[b] = v[b].max(v[b - 1]);
    }
    let top = v[BINS - 1].max(1e-3);
    Some(Curve { factor: v.into_iter().map(|x| (x / top).clamp(0.05, 1.0)).collect(), clear: top })
}

/// The infrared with the picture divided out inside `area` (x, y, w, h). `red` is linear;
/// `scale` is the resolution against 1800 dpi (2 at 3600 dpi), for the distances below.
///
/// - The red is softened (σ = 1 px at 1800 dpi): the infrared is softer than it.
/// - The infrared is divided by what the darkest red within 1 px predicts, so the last pixel or
///   so of misregistration at an edge does not leave a dark rim.
/// - How far the result is trusted shrinks its departures from the clear film's level: by the spread of
///   the prediction within 5 px (fine picture detail such as leaves, where it cannot be exact)
///   and by the prediction itself (little infrared comes through dark film, so it is noisy).
///   On plain film both are 1 and specks keep their full contrast.
pub fn remove(ir: &Plane, red: &Plane, area: (usize, usize, usize, usize), scale: f32) -> Option<(Plane, Curve)> {
    let scale = scale.max(0.5);
    let soft = gaussian(red, scale);
    let curve = fit(ir, &soft, area)?;
    let min_of = |p: &Plane, r: usize| {
        let inv = Plane { w: p.w, h: p.h, px: p.px.iter().map(|v| 1.0 - v).collect() };
        let d = dilate(&inv, r);
        Plane { w: d.w, h: d.h, px: d.px.into_iter().map(|v| 1.0 - v).collect() }
    };
    let near = min_of(&soft, (scale.round() as usize).max(1));
    let detail = (5.0 * scale).round() as usize;
    let (dmin, dmax) = (min_of(&soft, detail), dilate(&soft, detail));
    let (x0, y0, aw, ah) = area;
    let (x1, y1) = ((x0 + aw).min(ir.w), (y0 + ah).min(ir.h));
    let mut out = ir.clone();
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * ir.w + x;
            let v = ir.px[i];
            if v > 0.0 && v < 1.0 {
                let f = curve.at(near.px[i]);
                let trust = curve.at(dmin.px[i]) / curve.at(dmax.px[i]) * f;
                out.px[i] = (curve.clear - (curve.clear - v / f) * trust).clamp(1e-4, 0.9999);
            }
        }
    }
    Some((out, curve))
}

/// The infrared as a share of the clear film's, with the picture divided out and nothing
/// shrunk: `ir / f(darkest red within 1 px) / clear`, about 1 on film and below 1 at dust.
/// Outside `area` (the mount) it is 1. For [`crate::detect`], which judges dips against the
/// local noise instead of trusting some places less.
pub fn ratio(ir: &Plane, red: &Plane, area: (usize, usize, usize, usize), scale: f32) -> Option<(Plane, Curve)> {
    let scale = scale.max(0.5);
    let soft = gaussian(red, scale);
    let curve = fit(ir, &soft, area)?;
    let inv = Plane { w: soft.w, h: soft.h, px: soft.px.iter().map(|v| 1.0 - v).collect() };
    let near = dilate(&inv, (scale.round() as usize).max(1));
    let (x0, y0, aw, ah) = area;
    let (x1, y1) = ((x0 + aw).min(ir.w), (y0 + ah).min(ir.h));
    let mut out = Plane { w: ir.w, h: ir.h, px: vec![1.0; ir.px.len()] };
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * ir.w + x;
            let v = ir.px[i];
            if v > 0.0 && v < 1.0 {
                out.px[i] = v / curve.at(1.0 - near.px[i]) / curve.clear;
            }
        }
    }
    Some((out, curve))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The infrared on clear film times what comes through under `red`, roughly as measured
    /// on an OpticFilm 8200i slide (0.46 under the darkest red, 0.88 at 0.1, all at 0.7).
    fn through(red: f32) -> f32 {
        let t = (red.max(1e-3).log10() + 3.0) / 2.85; // 0 at 0.001, 1 at 0.7
        0.84 * (0.46 + 0.54 * t.clamp(0.0, 1.0).powf(0.6))
    }

    #[test]
    fn dark_picture_goes_dust_stays() {
        // A picture: a dark left half (red 0.003–0.03) and a light right half (0.1–0.7), in
        // steps across; the infrared follows it. A speck on each half blocks 60 % of both.
        let (w, h) = (200, 100);
        let (mut ir, mut red) = (Plane::new(w, h), Plane::new(w, h));
        for y in 0..h {
            for x in 0..w {
                let u = (x % 100) as f32 / 99.0;
                let mut r = if x < 100 { 0.003 * 10f32.powf(u) } else { 0.1 + 0.6 * u };
                let mut i = through(r);
                let speck = |cx: usize| (x as isize - cx as isize).pow(2) + (y as isize - 50).pow(2) < 9;
                if speck(50) || speck(150) {
                    r *= 0.4;
                    i *= 0.4;
                }
                ir.px[y * w + x] = i;
                red.px[y * w + x] = r;
            }
        }
        let (out, _) = remove(&ir, &red, (0, 0, w, h), 1.0).unwrap();
        let at = |x: usize, y: usize| out.px[y * w + x];
        // The picture is gone: dark and light film read alike…
        assert!((at(20, 20) - at(180, 20)).abs() < 0.03, "{} vs {}", at(20, 20), at(180, 20));
        assert!((ir.px[20 * w + 20] - ir.px[20 * w + 180]).abs() > 0.2);
        // …the speck on light film keeps most of its contrast, and the one on dark film (where
        // the infrared is noisy and trusted less) still shows clearly.
        assert!(at(150, 50) < at(150, 20) * 0.6, "light-side speck {} vs {}", at(150, 50), at(150, 20));
        assert!(at(50, 50) < at(50, 20) * 0.85, "dark-side speck {} vs {}", at(50, 50), at(50, 20));
    }
}
