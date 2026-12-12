//! Registers the infrared pass onto the colour pass.
//!
//! The two passes are separate trips of the carriage, so the infrared lands a few pixels off
//! (measured on the OpticFilm 8200i: about 5 px vertically and 0.5–2.5 px horizontally at
//! 7200 dpi, an affine drift; under 1 px at 1800 dpi). Method: phase correlation of band-passed
//! tiles on a 5 × 5 grid (dust and edges show in both passes), a least-squares affine fit with
//! outlier rejection, then a bicubic resample of the infrared.

use rayon::prelude::*;
use rustfft::{FftPlanner, num_complex::Complex32};

use crate::ops::{Plane, gaussian};

/// `mov = [a b c; d e f] · [x y 1]`: where the reference pixel (x, y) is found in the moving image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine(pub [f64; 6]);

impl Affine {
    pub const IDENTITY: Affine = Affine([1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);

    #[inline]
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        let m = &self.0;
        (m[0] * x + m[1] * y + m[2], m[3] * x + m[4] * y + m[5])
    }
}

/// A smooth displacement map: at grid node (i, j), at full-size pixel (`x0 + i·step`,
/// `y0 + j·step`), the moving image's content lies `dx, dy` from the reference's.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub x0: f64,
    pub y0: f64,
    pub step: f64,
    pub nx: usize,
    pub ny: usize,
    pub dx: Vec<f64>,
    pub dy: Vec<f64>,
}

impl Field {
    /// The displacement at (x, y): bilinear between nodes, the edge nodes' values beyond them.
    pub fn at(&self, x: f64, y: f64) -> (f64, f64) {
        let fx = ((x - self.x0) / self.step).clamp(0.0, (self.nx - 1) as f64);
        let fy = ((y - self.y0) / self.step).clamp(0.0, (self.ny - 1) as f64);
        let (i, j) = ((fx.floor() as usize).min(self.nx.saturating_sub(2)), (fy.floor() as usize).min(self.ny.saturating_sub(2)));
        let (u, v) = (fx - i as f64, fy - j as f64);
        let g = |a: &[f64], i: usize, j: usize| a[j.min(self.ny - 1) * self.nx + i.min(self.nx - 1)];
        let lerp = |a: &[f64]| {
            let top = g(a, i, j) * (1.0 - u) + g(a, i + 1, j) * u;
            let bot = g(a, i, j + 1) * (1.0 - u) + g(a, i + 1, j + 1) * u;
            top * (1.0 - v) + bot * v
        };
        (lerp(&self.dx), lerp(&self.dy))
    }
}

#[derive(Clone, Debug)]
pub struct Alignment {
    pub transform: Affine,
    /// When the passes are not just shifted, scaled or turned (the carriage's speed varies at
    /// high resolution): the measured displacement map, used instead of `transform`.
    pub field: Option<Field>,
    pub tiles_used: usize,
    pub tiles_total: usize,
    /// RMS residual of the fit, px.
    pub residual: f64,
}

fn hann(n: usize) -> Vec<f32> {
    (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (n as f32 - 1.0)).cos()).collect()
}

/// Band-passed, windowed tile in a complex buffer.
fn feature(p: &Plane, x0: usize, y0: usize, t: usize, win: &[f32]) -> Vec<Complex32> {
    let mut tile = p.crop(x0, y0, t, t);
    for v in &mut tile.px {
        *v = (v.max(0.0) * 65535.0 / 64.0).ln_1p();
    }
    let a = gaussian(&tile, 1.0);
    let b = gaussian(&tile, 4.0);
    let mut d: Vec<f32> = a.px.iter().zip(&b.px).map(|(a, b)| a - b).collect();
    let mean = d.iter().sum::<f32>() / d.len() as f32;
    for (i, v) in d.iter_mut().enumerate() {
        *v = (*v - mean) * win[i / t] * win[i % t];
    }
    d.into_iter().map(|v| Complex32::new(v, 0.0)).collect()
}

fn fft2(buf: &mut [Complex32], n: usize, inverse: bool) {
    let mut planner = FftPlanner::<f32>::new();
    let f = if inverse { planner.plan_fft_inverse(n) } else { planner.plan_fft_forward(n) };
    for row in buf.chunks_exact_mut(n) {
        f.process(row);
    }
    let mut col = vec![Complex32::default(); n];
    for x in 0..n {
        for y in 0..n {
            col[y] = buf[y * n + x];
        }
        f.process(&mut col);
        for y in 0..n {
            buf[y * n + x] = col[y];
        }
    }
}

/// Sub-pixel shift (sx, sy) and peak height of `reference` within `moving` for one tile.
fn phase(reference: &Plane, moving: &Plane, x0: usize, y0: usize, t: usize, win: &[f32]) -> (f64, f64, f32) {
    let mut a = feature(reference, x0, y0, t, win);
    let mut b = feature(moving, x0, y0, t, win);
    fft2(&mut a, t, false);
    fft2(&mut b, t, false);
    for (a, b) in a.iter_mut().zip(&b) {
        let r = *a * b.conj();
        *a = r / (r.norm() + 1e-9);
    }
    fft2(&mut a, t, true);
    let scale = 1.0 / (t * t) as f32;
    let r: Vec<f32> = a.iter().map(|c| c.re * scale).collect();
    let (mut bi, mut bv) = (0, f32::MIN);
    for (i, &v) in r.iter().enumerate() {
        if v > bv {
            bv = v;
            bi = i;
        }
    }
    let (py, px) = (bi / t, bi % t);
    let sub = |c: usize, m: &dyn Fn(usize) -> f32| -> f64 {
        let (l, mid, rr) = (m((c + t - 1) % t), m(c), m((c + 1) % t));
        let d = l - 2.0 * mid + rr;
        c as f64 + if d != 0.0 { (0.5 * (l - rr) / d) as f64 } else { 0.0 }
    };
    let mut sy = sub(py, &|y| r[y * t + px]);
    let mut sx = sub(px, &|x| r[py * t + x]);
    if sy > t as f64 / 2.0 {
        sy -= t as f64;
    }
    if sx > t as f64 / 2.0 {
        sx -= t as f64;
    }
    (sx, sy, bv)
}

/// Least squares for `v ≈ p·[x y 1]` over the rows; None if singular.
fn lstsq3(rows: &[[f64; 3]], v: &[f64]) -> Option<[f64; 3]> {
    let mut ata = [[0.0f64; 3]; 3];
    let mut atb = [0.0f64; 3];
    for (r, &b) in rows.iter().zip(v) {
        for i in 0..3 {
            atb[i] += r[i] * b;
            for j in 0..3 {
                ata[i][j] += r[i] * r[j];
            }
        }
    }
    let det = |m: &[[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det(&ata);
    if d.abs() < 1e-9 {
        return None;
    }
    let mut out = [0.0; 3];
    for k in 0..3 {
        let mut m = ata;
        for i in 0..3 {
            m[i][k] = atb[i];
        }
        out[k] = det(&m) / d;
    }
    Some(out)
}

/// Shifts of `moving` against `reference` at an `n × n` grid of tiles of side `t`: (centre x,
/// centre y, dx, dy, peak) where dx, dy is where the reference tile's content lies in `moving`
/// relative to the same place. For checking an alignment.
pub fn tile_shifts(reference: &Plane, moving: &Plane, n: usize, t: usize) -> Vec<(f64, f64, f64, f64, f32)> {
    let (w, h) = (reference.w, reference.h);
    let win = hann(t);
    let mut grid = Vec::new();
    for gy in 0..n {
        for gx in 0..n {
            let fy = 0.1 + 0.8 * gy as f64 / (n - 1) as f64;
            let fx = 0.1 + 0.8 * gx as f64 / (n - 1) as f64;
            let y0 = ((fy * h as f64) as isize - t as isize / 2).clamp(0, (h - t) as isize) as usize;
            let x0 = ((fx * w as f64) as isize - t as isize / 2).clamp(0, (w - t) as isize) as usize;
            grid.push((x0, y0));
        }
    }
    grid.par_iter()
        .map(|&(x0, y0)| {
            let (sx, sy, pk) = phase(reference, moving, x0, y0, t, &win);
            (x0 as f64 + t as f64 / 2.0, y0 as f64 + t as f64 / 2.0, -sx, -sy, pk)
        })
        .collect()
}

/// Averages `k × k` blocks.
pub fn bin(p: &Plane, k: usize) -> Plane {
    if k <= 1 {
        return p.clone();
    }
    let (w, h) = (p.w / k, p.h / k);
    let mut o = Plane::new(w, h);
    o.px.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            let mut a = 0.0;
            for yy in 0..k {
                let r = &p.px[(y * k + yy) * p.w + x * k..(y * k + yy) * p.w + x * k + k];
                a += r.iter().sum::<f32>();
            }
            *v = a / (k * k) as f32;
        }
    });
    o
}

/// The longest side the matching works at. At 7200 dpi the infrared is softer than the colour
/// and the finest detail is grain that does not match between the passes: tiles there barely
/// correlate (peaks of 0.01–0.03), while the same scan binned 4× correlates clearly.
const MATCH_SIDE: usize = 2600;

/// Measures where `reference` content lies in `moving` (both the same size).
/// Use the red channel as the reference: of the dyes it looks most like the infrared.
/// Large scans are measured binned to about [`MATCH_SIDE`] px and the fit scaled back up.
pub fn measure(reference: &Plane, moving: &Plane) -> Alignment {
    let k = reference.w.max(reference.h).div_ceil(MATCH_SIDE).max(1);
    let (rb, mb) = if k == 1 { (reference.clone(), moving.clone()) } else { (bin(reference, k), bin(moving, k)) };
    let a = measure_level(&rb, &mb);
    // Full-size pixel f sits at binned (f − o) / k with o = (k − 1) / 2 (block centres).
    let [l00, l01, c0, l10, l11, c1] = a.transform.0;
    let (kf, o) = (k as f64, (k as f64 - 1.0) / 2.0);
    let t = Affine([l00, l01, kf * c0 + o - (l00 * o + l01 * o), l10, l11, kf * c1 + o - (l10 * o + l11 * o)]);
    let mut out = Alignment { transform: t, residual: a.residual * kf, ..a };
    // Not explained by one shift/scale/turn: measure a displacement map. Only for large misfits:
    // at 7200 dpi single tiles are only good to about ±3 px (the infrared is soft and striped),
    // and on a scan checked speck by speck the affine fit was within ±1 px everywhere while the
    // map, following that noise, was no better.
    if out.tiles_used >= 4 && out.residual > 5.0 {
        if let Some(f) = measure_field(&rb, &mb, &a.transform, k) {
            out.field = Some(f);
        }
    }
    out
}

/// A displacement map on `reference`/`moving` (binned `k` times), in full-size pixels: tiles of
/// 256 on a grid every 128 (binned) px; nodes that match weakly take the affine `fallback`, and
/// each node is replaced by its 3 × 3 median where it strays from it by more than a pixel (full
/// size, a few binned tenths), then lightly smoothed.
fn measure_field(reference: &Plane, moving: &Plane, fallback: &Affine, k: usize) -> Option<Field> {
    let (w, h) = (reference.w, reference.h);
    let t = 256usize.min(w.min(h) / 2).next_power_of_two();
    if t < 64 {
        return None;
    }
    let step = t / 2;
    let nx = (w - t) / step + 1;
    let ny = (h - t) / step + 1;
    if nx < 2 || ny < 2 {
        return None;
    }
    let win = hann(t);
    let nodes: Vec<(usize, usize)> = (0..ny).flat_map(|j| (0..nx).map(move |i| (i * step, j * step))).collect();
    let raw: Vec<(f64, f64)> = nodes
        .par_iter()
        .map(|&(x0, y0)| {
            let (cx, cy) = (x0 as f64 + t as f64 / 2.0, y0 as f64 + t as f64 / 2.0);
            let (sx, sy, pk) = phase(reference, moving, x0, y0, t, &win);
            if pk >= 0.06 {
                (-sx, -sy)
            } else {
                let (mx, my) = fallback.apply(cx, cy);
                (mx - cx, my - cy)
            }
        })
        .collect();
    let at = |v: &[(f64, f64)], i: isize, j: isize, c: usize| {
        let (i, j) = (i.clamp(0, nx as isize - 1) as usize, j.clamp(0, ny as isize - 1) as usize);
        if c == 0 { v[j * nx + i].0 } else { v[j * nx + i].1 }
    };
    // Median 3 × 3 for strays, then a 3 × 3 mean.
    let limit = 1.0 / k as f64; // one full-size pixel
    let mut clean = raw.clone();
    for j in 0..ny as isize {
        for i in 0..nx as isize {
            for c in 0..2 {
                let mut n: Vec<f64> = (-1..=1).flat_map(|b| (-1..=1).map(move |a| (a, b))).map(|(a, b)| at(&raw, i + a, j + b, c)).collect();
                n.sort_by(|a, b| a.total_cmp(b));
                let med = n[4];
                let v = at(&raw, i, j, c);
                if (v - med).abs() > limit {
                    let e = &mut clean[j as usize * nx + i as usize];
                    if c == 0 { e.0 = med } else { e.1 = med }
                }
            }
        }
    }
    let mut dx = vec![0.0; nx * ny];
    let mut dy = vec![0.0; nx * ny];
    for j in 0..ny as isize {
        for i in 0..nx as isize {
            let (mut sx, mut sy) = (0.0, 0.0);
            for b in -1..=1 {
                for a in -1..=1 {
                    sx += at(&clean, i + a, j + b, 0);
                    sy += at(&clean, i + a, j + b, 1);
                }
            }
            dx[j as usize * nx + i as usize] = sx / 9.0 * k as f64;
            dy[j as usize * nx + i as usize] = sy / 9.0 * k as f64;
        }
    }
    let (kf, o) = (k as f64, (k as f64 - 1.0) / 2.0);
    Some(Field { x0: (t as f64 / 2.0) * kf + o, y0: (t as f64 / 2.0) * kf + o, step: step as f64 * kf, nx, ny, dx, dy })
}

/// Resamples `moving` into the reference frame with `a`: its displacement map if it has one,
/// else its affine transform.
pub fn apply(moving: &Plane, a: &Alignment) -> Plane {
    match &a.field {
        Some(f) => warp_field(moving, f),
        None => warp(moving, a.transform),
    }
}

/// Like [`warp`], with a displacement map: out(x, y) = moving((x, y) + field(x, y)).
pub fn warp_field(moving: &Plane, f: &Field) -> Plane {
    let (w, h) = (moving.w, moving.h);
    let mut out = Plane::new(w, h);
    out.px.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let (ddx, ddy) = f.at(x as f64, y as f64);
            let (sx, sy) = (x as f64 + ddx, y as f64 + ddy);
            let (fx, fy) = (sx.floor(), sy.floor());
            let (kx, ky) = (cubic((sx - fx) as f32), cubic((sy - fy) as f32));
            let (ix, iy) = (fx as isize, fy as isize);
            let mut acc = 0.0;
            for (j, wy) in ky.iter().enumerate() {
                let yy = (iy + j as isize - 1).clamp(0, h as isize - 1) as usize;
                let r = &moving.px[yy * w..yy * w + w];
                let mut s = 0.0;
                for (i, wx) in kx.iter().enumerate() {
                    s += wx * r[(ix + i as isize - 1).clamp(0, w as isize - 1) as usize];
                }
                acc += wy * s;
            }
            *o = acc;
        }
    });
    out
}

fn measure_level(reference: &Plane, moving: &Plane) -> Alignment {
    let (w, h) = (reference.w, reference.h);
    let t = 256usize.min(w.min(h) / 2).next_power_of_two().max(32);
    let t = if t > w.min(h) { t / 2 } else { t };
    let win = hann(t);
    let mut grid = Vec::new();
    for gy in 0..7 {
        for gx in 0..7 {
            let fy = 0.12 + 0.76 * gy as f64 / 6.0;
            let fx = 0.1 + 0.8 * gx as f64 / 6.0;
            let y0 = ((fy * h as f64) as isize - t as isize / 2).clamp(0, (h - t) as isize) as usize;
            let x0 = ((fx * w as f64) as isize - t as isize / 2).clamp(0, (w - t) as isize) as usize;
            grid.push((x0, y0));
        }
    }
    let pts: Vec<(f64, f64, f64, f64, f32)> = grid
        .par_iter()
        .map(|&(x0, y0)| {
            let (sx, sy, pk) = phase(reference, moving, x0, y0, t, &win);
            let (cx, cy) = (x0 as f64 + t as f64 / 2.0, y0 as f64 + t as f64 / 2.0);
            (cx, cy, cx - sx, cy - sy, pk)
        })
        .collect();
    let mut good: Vec<_> = pts.iter().filter(|p| p.4 >= 0.06).copied().collect();
    let total = pts.len();
    if good.len() < 4 {
        if good.is_empty() {
            return Alignment { transform: Affine::IDENTITY, field: None, tiles_used: 0, tiles_total: total, residual: f64::NAN };
        }
        let n = good.len() as f64;
        let dx = good.iter().map(|p| p.2 - p.0).sum::<f64>() / n;
        let dy = good.iter().map(|p| p.3 - p.1).sum::<f64>() / n;
        return Alignment { transform: Affine([1.0, 0.0, dx, 0.0, 1.0, dy]), field: None, tiles_used: good.len(), tiles_total: total, residual: f64::NAN };
    }
    let mut fit = Affine::IDENTITY;
    let mut residual = f64::NAN;
    for _ in 0..3 {
        let rows: Vec<[f64; 3]> = good.iter().map(|p| [p.0, p.1, 1.0]).collect();
        let mx: Vec<f64> = good.iter().map(|p| p.2).collect();
        let my: Vec<f64> = good.iter().map(|p| p.3).collect();
        let (Some(a), Some(b)) = (lstsq3(&rows, &mx), lstsq3(&rows, &my)) else { break };
        fit = Affine([a[0], a[1], a[2], b[0], b[1], b[2]]);
        let res: Vec<f64> = good
            .iter()
            .map(|p| {
                let (x, y) = fit.apply(p.0, p.1);
                (x - p.2).hypot(y - p.3)
            })
            .collect();
        residual = (res.iter().map(|r| r * r).sum::<f64>() / res.len() as f64).sqrt();
        let mut sorted = res.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let limit = (3.0 * sorted[sorted.len() / 2]).max(0.5);
        let keep: Vec<_> = good.iter().zip(&res).filter(|(_, r)| **r < limit).map(|(p, _)| *p).collect();
        if keep.len() == good.len() || keep.len() < 4 {
            break;
        }
        good = keep;
    }
    Alignment { transform: fit, field: None, tiles_used: good.len(), tiles_total: total, residual }
}

#[inline]
pub(crate) fn cubic(t: f32) -> [f32; 4] {
    // Keys, a = -0.5 (Catmull-Rom).
    let t2 = t * t;
    let t3 = t2 * t;
    [-0.5 * t3 + t2 - 0.5 * t, 1.5 * t3 - 2.5 * t2 + 1.0, -1.5 * t3 + 2.0 * t2 + 0.5 * t, 0.5 * t3 - 0.5 * t2]
}

/// Resamples `moving` into the reference frame: out(x, y) = moving(transform(x, y)), bicubic,
/// edges clamped.
pub fn warp(moving: &Plane, transform: Affine) -> Plane {
    warp_to(moving, transform, moving.w, moving.h)
}

/// [`warp`] into an image of `out_w` × `out_h`: out(x, y) = moving(transform(x, y)).
pub fn warp_to(moving: &Plane, transform: Affine, out_w: usize, out_h: usize) -> Plane {
    let (w, h) = (moving.w, moving.h);
    let mut out = Plane::new(out_w, out_h);
    out.px.par_chunks_mut(out_w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let (sx, sy) = transform.apply(x as f64, y as f64);
            let (fx, fy) = (sx.floor(), sy.floor());
            let (kx, ky) = (cubic((sx - fx) as f32), cubic((sy - fy) as f32));
            let (ix, iy) = (fx as isize, fy as isize);
            let mut acc = 0.0;
            for (j, wy) in ky.iter().enumerate() {
                let yy = (iy + j as isize - 1).clamp(0, h as isize - 1) as usize;
                let r = &moving.px[yy * w..yy * w + w];
                let mut s = 0.0;
                for (i, wx) in kx.iter().enumerate() {
                    s += wx * r[(ix + i as isize - 1).clamp(0, w as isize - 1) as usize];
                }
                acc += wy * s;
            }
            *o = acc;
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(w: usize, h: usize, dx: f64, dy: f64) -> Plane {
        let mut p = Plane::new(w, h);
        let mut seed = 12345u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64
        };
        let blobs: Vec<(f64, f64, f64)> = (0..400).map(|_| (rnd() * w as f64, rnd() * h as f64, 1.0 + rnd() * 3.0)).collect();
        for y in 0..h {
            for x in 0..w {
                let (xf, yf) = (x as f64 - dx, y as f64 - dy);
                let mut v = 0.3;
                for &(bx, by, r) in &blobs {
                    let d2 = (xf - bx).powi(2) + (yf - by).powi(2);
                    if d2 < 100.0 {
                        v += 0.5 * (-d2 / (2.0 * r * r)).exp();
                    }
                }
                p.px[y * w + x] = v.min(1.0) as f32;
            }
        }
        p
    }

    #[test]
    fn binned_measurement_scales_back() {
        // A large image (binned 2× for matching): the shift must come back in full-size pixels.
        let reference = pattern(3200, 1400, 0.0, 0.0);
        let moving = pattern(3200, 1400, -4.0, 17.0);
        let a = measure(&reference, &moving);
        let (x, y) = a.transform.apply(1600.0, 700.0);
        assert!((x - 1596.0).abs() < 0.6 && (y - 717.0).abs() < 0.6, "{a:?}");
    }

    #[test]
    fn finds_and_undoes_a_shift() {
        let reference = pattern(640, 480, 0.0, 0.0);
        let moving = pattern(640, 480, 2.5, -4.0);
        let a = measure(&reference, &moving);
        let (x, y) = a.transform.apply(320.0, 240.0);
        assert!((x - 322.5).abs() < 0.3 && (y - 236.0).abs() < 0.3, "{a:?}");
        let back = warp(&moving, a.transform);
        let (b, r) = (back.crop(20, 20, 600, 440), reference.crop(20, 20, 600, 440));
        let err: f32 = b.px.iter().zip(&r.px).map(|(a, b)| (a - b).abs()).sum::<f32>() / (600.0 * 440.0);
        assert!(err < 0.01, "mean error {err}");
    }
}
