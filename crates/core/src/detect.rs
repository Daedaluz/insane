//! Dust found by how far each dip stands out of the local noise, not by how dark it is.
//!
//! Input: the infrared as a share of the clear film's with the picture divided out
//! ([`crate::crosstalk::ratio`]): about 1 on film, below 1 at dust. Dark film lets little
//! infrared through, so it is noisier there; picture detail the correction could not take out
//! adds to that "noise" too. Judging every dip against its own surroundings' noise lets specks
//! on light, plain film be found at a few percent while noisy or busy places need a deeper dip.
//!
//! 1. Blob response at a few sizes: a wide blur minus a narrow one (a difference of
//!    Gaussians), positive where something small is darker than its surroundings.
//! 2. Noise at each size: the spread of that response (median absolute deviation) over tiles,
//!    interpolated between tile centres. Dust is sparse, so the median ignores it.
//! 3. Score: the largest response over the sizes, in units of its noise.
//! 4. Two thresholds: a speck starts where the score reaches `high` and takes in the touching
//!    pixels down to `low`, so faint rims join without noise starting marks of its own.

use rayon::prelude::*;

use crate::ops::{Plane, dilate, gaussian};

/// Blob sizes (σ of the narrow blur), px at 1800 dpi: specks of about 2 to 15 px across.
const SIGMAS: [f32; 4] = [0.8, 1.4, 2.5, 4.4];
/// Line widths (σ of the blur before measuring the curvature), px at 1800 dpi.
const RIDGE_SIGMAS: [f32; 2] = [1.0, 2.0];
/// Noise tiles, px at 1800 dpi.
const TILE: f32 = 48.0;

/// The scores: `blob`, the largest blob response over the sizes, in noise units (what starts
/// a speck); `pixel`, how far each pixel itself is below its surroundings, in noise units (what
/// a speck may take in, so a mark keeps to its speck's own size). Both 0 outside `area`.
pub struct Scores {
    pub blob: Plane,
    pub pixel: Plane,
    /// The line score (noise units): thin dark lines, for marks that turn out long.
    pub ridge: Plane,
}

/// The dust scores inside `area`.
pub fn score(u: &Plane, area: (usize, usize, usize, usize), scale: f32) -> Scores {
    let scale = scale.max(0.5);
    let (w, h) = (u.w, u.h);
    let mut best = Plane::new(w, h);
    for s in SIGMAS {
        let s = s * scale;
        let narrow = gaussian(u, s);
        let wide = gaussian(u, (4.0 * s).max(6.0 * scale));
        let r = Plane { w, h, px: wide.px.par_iter().zip(&narrow.px).map(|(a, b)| a - b).collect() };
        let noise = noise_map(&r, area, (TILE * scale).round() as usize);
        best.px.par_iter_mut().enumerate().for_each(|(i, b)| {
            let v = r.px[i] / noise.px[i];
            if v > *b {
                *b = v;
            }
        });
    }
    // Thin dark lines (scratches, hairs): the curvature across the line, the larger eigenvalue
    // of the Hessian of the blurred infrared (positive in a valley), at two widths. Kept apart:
    // it also answers to fine picture texture, so it only counts for long marks.
    let mut ridge = Plane::new(w, h);
    for s in RIDGE_SIGMAS {
        let s = s * scale;
        let g = gaussian(u, s);
        let mut r = Plane::new(w, h);
        r.px.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            if y == 0 || y + 1 >= h {
                return;
            }
            for x in 1..w - 1 {
                let at = |dx: isize, dy: isize| g.px[(y as isize + dy) as usize * w + (x as isize + dx) as usize];
                let c = at(0, 0);
                let dxx = at(1, 0) - 2.0 * c + at(-1, 0);
                let dyy = at(0, 1) - 2.0 * c + at(0, -1);
                let dxy = (at(1, 1) - at(-1, 1) - at(1, -1) + at(-1, -1)) / 4.0;
                let l = (dxx + dyy) / 2.0 + (((dxx - dyy) / 2.0).powi(2) + dxy * dxy).sqrt();
                row[x] = s * s * l;
            }
        });
        let noise = noise_map(&r, area, (TILE * scale).round() as usize);
        ridge.px.par_iter_mut().enumerate().for_each(|(i, b)| {
            let v = r.px[i] / noise.px[i];
            if v > *b {
                *b = v;
            }
        });
    }
    // Each pixel against its surroundings (the second size's wide blur), lightly smoothed.
    let px = gaussian(u, 0.5 * scale);
    let wide = gaussian(u, (4.0 * SIGMAS[1] * scale).max(6.0 * scale));
    let r = Plane { w, h, px: wide.px.par_iter().zip(&px.px).map(|(a, b)| a - b).collect() };
    let noise = noise_map(&r, area, (TILE * scale).round() as usize);
    let mut pixel = Plane { w, h, px: r.px.par_iter().zip(&noise.px).map(|(a, n)| a / n).collect() };
    let (x0, y0, aw, ah) = area;
    for p in [&mut best, &mut pixel, &mut ridge] {
        p.px.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, v) in row.iter_mut().enumerate() {
                if y < y0 || y >= y0 + ah || x < x0 || x >= x0 + aw {
                    *v = 0.0;
                }
            }
        });
    }
    Scores { blob: best, pixel, ridge }
}

/// The robust spread (1.4826 × median absolute deviation) of `r` over tiles of side `tile`
/// inside `area`, bilinear between tile centres.
fn noise_map(r: &Plane, area: (usize, usize, usize, usize), tile: usize) -> Plane {
    let (x0, y0, aw, ah) = area;
    let tile = tile.max(8);
    let (nx, ny) = (aw.div_ceil(tile).max(1), ah.div_ceil(tile).max(1));
    let sig: Vec<f32> = (0..nx * ny)
        .into_par_iter()
        .map(|t| {
            let (tx, ty) = (t % nx, t / nx);
            let (xa, ya) = (x0 + tx * tile, y0 + ty * tile);
            let (xb, yb) = ((xa + tile).min(x0 + aw).min(r.w), (ya + tile).min(y0 + ah).min(r.h));
            let mut v: Vec<f32> = Vec::with_capacity(tile * tile);
            for y in ya..yb {
                v.extend_from_slice(&r.px[y * r.w + xa..y * r.w + xb]);
            }
            if v.is_empty() {
                return f32::NAN;
            }
            let mid = v.len() / 2;
            let med = *v.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
            for x in v.iter_mut() {
                *x = (*x - med).abs();
            }
            let mad = *v.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1;
            1.4826 * mad
        })
        .collect();
    // Floor: the quietest tenth of the tiles (a tile of nothing at all must not divide by 0).
    let mut sorted: Vec<f32> = sig.iter().copied().filter(|v| v.is_finite()).collect();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let floor = sorted.get(sorted.len() / 10).copied().unwrap_or(1e-4).max(1e-5);
    let sig: Vec<f32> = sig.into_iter().map(|v| if v.is_finite() { v.max(floor) } else { floor }).collect();
    let at = |tx: usize, ty: usize| sig[ty.min(ny - 1) * nx + tx.min(nx - 1)];
    let mut out = Plane::new(r.w, r.h);
    out.px.par_chunks_mut(r.w).enumerate().for_each(|(y, row)| {
        let fy = ((y as f32 - y0 as f32) / tile as f32 - 0.5).clamp(0.0, (ny - 1) as f32);
        let (ty, v) = (fy.floor() as usize, fy.fract());
        for (x, o) in row.iter_mut().enumerate() {
            let fx = ((x as f32 - x0 as f32) / tile as f32 - 0.5).clamp(0.0, (nx - 1) as f32);
            let (tx, u) = (fx.floor() as usize, fx.fract());
            let top = at(tx, ty) * (1.0 - u) + at(tx + 1, ty) * u;
            let bot = at(tx, ty + 1) * (1.0 - u) + at(tx + 1, ty + 1) * u;
            *o = top * (1.0 - v) + bot * v;
        }
    });
    out
}

/// The score a speck must reach for a sensitivity (the plug-in's rule, so both agree).
pub fn high_for(sensitivity: f32) -> f32 {
    photocraft_dust_mask::mask::score_high(sensitivity)
}

/// The pixel score the rest of a speck is taken in down to.
pub const LOW: f32 = 2.0;

/// The mask (1 = dust): pixels joined to a seed (a blob score of at least `high` that is
/// itself darker than its surroundings) through pixels whose own score is at least `low`
/// (8-connected), grown by `grow` px.
///
/// With `picture` (the red, linear, and the infrared as scanned, the same size), long thin
/// marks that are the picture's own lines and edges, which the correction did not quite take
/// out, are dropped:
/// - along a step in the red (an edge: bright one side, dark the other), while a hair darkens
///   the red along it and leaves both sides alike;
/// - a line much darker in the red than in the infrared (a pole against the sky): dust blocks
///   both about alike, the film's dyes darken the infrared only a little.
pub fn mask(s: &Scores, high: f32, low: f32, grow: usize, picture: Option<(&Plane, &Plane)>, scale: f32) -> Plane {
    let (w, h) = (s.blob.w, s.blob.h);
    let mut comps = components(s, high, low);
    if let Some((red, ir)) = picture {
        let lines = picture_lines(&comps, red, ir, scale);
        comps = comps.into_iter().zip(lines).filter(|(_, l)| !l).map(|(c, _)| c).collect();
    }
    let mut m = Plane::new(w, h);
    for c in &comps {
        for &j in c {
            m.px[j] = 1.0;
        }
    }
    dilate(&m, grow)
}

/// The marks before any are dropped: each a list of pixel indices.
pub fn components(s: &Scores, high: f32, low: f32) -> Vec<Vec<usize>> {
    let (score, pixel) = (&s.blob, &s.pixel);
    let (w, h) = (score.w, score.h);
    let mut seen = vec![false; w * h];
    let mut comps: Vec<Vec<usize>> = Vec::new();
    let mut stack = Vec::new();
    for i in 0..w * h {
        if score.px[i] < high || pixel.px[i] < low || seen[i] {
            continue;
        }
        seen[i] = true;
        stack.push(i);
        let mut comp = Vec::new();
        while let Some(j) = stack.pop() {
            comp.push(j);
            let (x, y) = ((j % w) as isize, (j / w) as isize);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let (xx, yy) = (x + dx, y + dy);
                    if xx < 0 || yy < 0 || xx >= w as isize || yy >= h as isize {
                        continue;
                    }
                    let k = yy as usize * w + xx as usize;
                    if !seen[k] && pixel.px[k] >= low {
                        seen[k] = true;
                        stack.push(k);
                    }
                }
            }
        }
        comps.push(comp);
    }
    comps
}

/// The marks started by either score (blob or line), for the channel to sort.
fn components_any(s: &Scores, high: f32, low: f32) -> Vec<Vec<usize>> {
    let either = Scores {
        blob: Plane { w: s.blob.w, h: s.blob.h, px: s.blob.px.par_iter().zip(&s.ridge.px).map(|(a, b)| a.max(*b)).collect() },
        pixel: s.pixel.clone(),
        ridge: Plane::new(0, 0),
    };
    components(&either, high, low)
}

/// Whether a mark is long: at least 14 px (at 1800 dpi) along its main axis.
fn long(c: &[usize], w: usize, scale: f32) -> bool {
    let n = c.len() as f32;
    if n < 6.0 {
        return false;
    }
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    for &j in c {
        sx += (j % w) as f32;
        sy += (j / w) as f32;
    }
    let (mx, my) = (sx / n, sy / n);
    let (mut xx, mut yy, mut xy) = (0.0f32, 0.0f32, 0.0f32);
    for &j in c {
        let (dx, dy) = ((j % w) as f32 - mx, (j / w) as f32 - my);
        xx += dx * dx;
        yy += dy * dy;
        xy += dx * dy;
    }
    let (xx, yy, xy) = (xx / n, yy / n, xy / n);
    let l1 = (xx + yy) / 2.0 + (((xx - yy) / 2.0).powi(2) + xy * xy).sqrt();
    // A line of length L has a variance of L²/12 along it.
    (12.0 * l1).sqrt() >= 14.0 * scale
}

/// For each mark, whether it is one of the picture's own lines or edges (see [`mask`]).
pub fn picture_lines(comps: &[Vec<usize>], red: &Plane, ir: &Plane, scale: f32) -> Vec<bool> {
    let (w, h) = (red.w, red.h);
    let log = |p: &Plane| {
        let soft = gaussian(p, scale.max(0.5));
        Plane { w, h, px: soft.px.par_iter().map(|v| v.max(1e-4).ln()).collect() }
    };
    let (lr, li) = (log(red), log(ir));
    comps.par_iter().map(|c| picture_line(c, &lr, &li, scale)).collect()
}

/// The "Dust score" channel Film Scan saves (see [`photocraft_dust_mask::mask::SCORE_MAX`]):
/// 0 where a pixel is not itself dark, else its blob score / SCORE_MAX (at least a little above
/// 0). Marks that are the picture's own lines (found at the lowest threshold, sensitivity 100)
/// are 0 throughout, so no sensitivity brings them back.
pub fn score_channel(s: &Scores, red: &Plane, ir: &Plane, scale: f32) -> Plane {
    use photocraft_dust_mask::mask::SCORE_MAX;
    let (w, h) = (s.blob.w, s.blob.h);
    let mut out = Plane {
        w,
        h,
        px: s.blob.px.par_iter().zip(&s.pixel.px).map(|(&b, &p)| if p >= LOW { (b.max(0.5) / SCORE_MAX).min(0.9999) } else { 0.0 }).collect(),
    };
    let comps = components_any(s, high_for(100.0), LOW);
    let lines = picture_lines(&comps, red, ir, scale);
    for (c, line) in comps.iter().zip(lines) {
        if line {
            for &j in c {
                out.px[j] = 0.0;
            }
        } else if long(c, w, scale) {
            // A scratch or hair: its line score counts too.
            for &j in c {
                let v = s.ridge.px[j].max(s.blob.px[j]).max(0.5);
                out.px[j] = (v / SCORE_MAX).min(0.9999);
            }
        }
    }
    out
}

/// The whole step for a scan: the "Dust score" channel from the infrared (aligned, as scanned)
/// and the red (linear), inside `area` (the picture without the mount).
pub fn dust_score(ir: &Plane, red: &Plane, area: (usize, usize, usize, usize), scale: f32) -> Option<Plane> {
    let (u, _) = crate::crosstalk::ratio(ir, red, area, scale)?;
    let s = score(&u, area, scale);
    Some(score_channel(&s, red, ir, scale))
}

/// For checking: a mark's shape and what the red and infrared do across it, as
/// (length², width², red step, red dip, infrared dip) in px² and log units, or None when it is
/// too small or not long and thin; and the verdict.
pub fn line_measure(c: &[usize], red: &Plane, ir: &Plane, scale: f32) -> (Option<[f32; 5]>, bool) {
    let (w, h) = (red.w, red.h);
    let log = |p: &Plane| {
        let soft = gaussian(p, scale.max(0.5));
        Plane { w, h, px: soft.px.iter().map(|v| v.max(1e-4).ln()).collect() }
    };
    let (lr, li) = (log(red), log(ir));
    (line_stats(c, &lr, &li, scale), picture_line(c, &lr, &li, scale))
}

fn line_stats(c: &[usize], lr: &Plane, li: &Plane, scale: f32) -> Option<[f32; 5]> {
    let w = lr.w;
    let n = c.len() as f32;
    if n < 6.0 {
        return None;
    }
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    for &j in c {
        sx += (j % w) as f32;
        sy += (j / w) as f32;
    }
    let (mx, my) = (sx / n, sy / n);
    let (mut xx, mut yy, mut xy) = (0.0f32, 0.0f32, 0.0f32);
    for &j in c {
        let (dx, dy) = ((j % w) as f32 - mx, (j / w) as f32 - my);
        xx += dx * dx;
        yy += dy * dy;
        xy += dx * dy;
    }
    let (xx, yy, xy) = (xx / n, yy / n, xy / n);
    let tr = xx + yy;
    let det = xx * yy - xy * xy;
    let disc = (tr * tr / 4.0 - det).max(0.0).sqrt();
    let (l1, l2) = (tr / 2.0 + disc, (tr / 2.0 - disc).max(0.05));
    if l1 < 9.0 * l2 || l1.sqrt() * 3.5 < 8.0 * scale {
        return None;
    }
    let ang = 0.5 * (2.0 * xy).atan2(xx - yy) + std::f32::consts::FRAC_PI_2;
    let (nx, ny) = (ang.cos(), ang.sin());
    let d = 2.0 * l2.sqrt() + 2.0 * scale;
    let sample = |p: &Plane, x: f32, y: f32| {
        let (x, y) = (x.clamp(0.0, (w - 2) as f32), y.clamp(0.0, (p.h - 2) as f32));
        let (ix, iy) = (x as usize, y as usize);
        let (u, v) = (x - ix as f32, y - iy as f32);
        let g = |a: usize, b: usize| p.px[b * w + a];
        (g(ix, iy) * (1.0 - u) + g(ix + 1, iy) * u) * (1.0 - v) + (g(ix, iy + 1) * (1.0 - u) + g(ix + 1, iy + 1) * u) * v
    };
    let (mut step, mut dip, mut dip_ir) = (0.0f32, 0.0f32, 0.0f32);
    for &j in c {
        let (x, y) = ((j % w) as f32, (j / w) as f32);
        let (a, b, mid) = (sample(lr, x + nx * d, y + ny * d), sample(lr, x - nx * d, y - ny * d), sample(lr, x, y));
        step += (a - b).abs();
        dip += ((a + b) / 2.0 - mid).max(0.0);
        let (a, b, mid) = (sample(li, x + nx * d, y + ny * d), sample(li, x - nx * d, y - ny * d), sample(li, x, y));
        dip_ir += ((a + b) / 2.0 - mid).max(0.0);
    }
    Some([l1, l2, step / n, dip / n, dip_ir / n])
}

/// Whether a mark is a long thin line that belongs to the picture (log red `lr`, log infrared
/// `li`): the red changes clearly across it (a step or a dip of over 5 %) and the infrared dips
/// under a third as much. The film's dyes darken the infrared only a little for a lot of red;
/// dust and scratches dip the infrared at least as much as the red.
fn picture_line(c: &[usize], lr: &Plane, li: &Plane, scale: f32) -> bool {
    match line_stats(c, lr, li, scale) {
        Some([_, _, step, dip, dip_ir]) => {
            let red = step.max(dip);
            red > 0.05 && dip_ir < red / 3.0
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny deterministic noise source (xorshift), roughly normal from four uniforms.
    struct Noise(u32);
    impl Noise {
        fn next(&mut self) -> f32 {
            let mut s = 0.0;
            for _ in 0..4 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 17;
                self.0 ^= self.0 << 5;
                s += self.0 as f32 / u32::MAX as f32 - 0.5;
            }
            s * 1.732 // unit variance
        }
    }

    #[test]
    fn finds_faint_specks_in_quiet_film_not_noise_in_noisy_film() {
        // Left half: quiet film (noise 1 %); right half: dark, noisy film (noise 4 %). Specks of
        // radius 2 px: on the left 4 % deep, on the right 16 % deep (4 noise units each).
        let (w, h) = (400, 200);
        let mut n = Noise(12345);
        let mut u = Plane::new(w, h);
        let specks_left = [(60, 50), (140, 120), (100, 170)];
        let specks_right = [(260, 60), (340, 140)];
        for y in 0..h {
            for x in 0..w {
                let noisy = x >= 200;
                let mut v = 1.0 + n.next() * if noisy { 0.04 } else { 0.01 };
                let near = |c: &(usize, usize)| (x as f32 - c.0 as f32).powi(2) + (y as f32 - c.1 as f32).powi(2) <= 4.0;
                if specks_left.iter().any(near) {
                    v *= 0.96;
                }
                if specks_right.iter().any(near) {
                    v *= 0.84;
                }
                u.px[y * w + x] = v;
            }
        }
        let s = score(&u, (0, 0, w, h), 1.0);
        let m = mask(&s, high_for(90.0), LOW, 0, None, 1.0);
        for c in specks_left.iter().chain(&specks_right) {
            assert!(m.px[c.1 * w + c.0] > 0.0, "missed the speck at {c:?} (score {})", s.blob.px[c.1 * w + c.0]);
        }
        // Outside the specks (and a margin), almost nothing is marked, on either side.
        let all = specks_left.iter().chain(&specks_right).collect::<Vec<_>>();
        let (mut stray_l, mut stray_r) = (0, 0);
        for y in 0..h {
            for x in 0..w {
                let near = all.iter().any(|c| (x as f32 - c.0 as f32).powi(2) + (y as f32 - c.1 as f32).powi(2) <= 64.0);
                if !near && m.px[y * w + x] > 0.0 {
                    if x < 200 { stray_l += 1 } else { stray_r += 1 }
                }
            }
        }
        // Distribution of the score away from specks, for calibrating.
        let mut far: Vec<f32> = Vec::new();
        for y in 10..h - 10 { for x in 10..w - 10 {
            if !all.iter().any(|c| (x as f32 - c.0 as f32).powi(2) + (y as f32 - c.1 as f32).powi(2) <= 64.0) { far.push(s.blob.px[y * w + x]); }
        } }
        far.sort_by(|a, b| a.total_cmp(b));
        let q = |f: f64| far[((far.len() - 1) as f64 * f) as usize];
        eprintln!("score away from specks: p50 {:.2} p90 {:.2} p99 {:.2} p99.9 {:.2} p99.99 {:.2} max {:.2}", q(0.5), q(0.9), q(0.99), q(0.999), q(0.9999), far[far.len() - 1]);
        eprintln!("speck scores: {:?}", all.iter().map(|c| s.blob.px[c.1 * w + c.0]).collect::<Vec<_>>());
        assert!(stray_l + stray_r < 40, "stray marks: {stray_l} quiet, {stray_r} noisy");
    }
}
