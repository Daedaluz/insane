//! Finds the picture inside the slide mount: a (possibly slightly turned) rectangle to suggest as
//! the crop.
//!
//! Works best on the infrared, where the mount is nearly black and the film bright whatever the
//! picture shows; the colour's brightness works too. Steps, on a copy at most 800 px across:
//! a threshold just above the mount's level, the largest connected bright region, its convex hull, the smallest
//! rectangle around the hull (one side lies on a hull edge: Freeman & Shapira, CACM 1975), then
//! pulled in a little so no mount edge stays inside.

use crate::ops::Plane;

/// A turned rectangle in image pixels: centre, size, and the turn of its width side, degrees
/// clockwise on screen (y down), within ±45.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub cx: f64,
    pub cy: f64,
    pub w: f64,
    pub h: f64,
    pub angle: f64,
}

impl Frame {
    pub fn whole(w: usize, h: usize) -> Frame {
        Frame { cx: w as f64 / 2.0, cy: h as f64 / 2.0, w: w as f64, h: h as f64, angle: 0.0 }
    }

    /// The four corners, clockwise from the top left (before the turn).
    pub fn corners(&self) -> [(f64, f64); 4] {
        let (s, c) = self.angle.to_radians().sin_cos();
        let (hw, hh) = (self.w / 2.0, self.h / 2.0);
        [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)].map(|(x, y)| (self.cx + c * x - s * y, self.cy + s * x + c * y))
    }

    /// The same frame on the image turned clockwise by `quarters` quarter turns; `w`, `h` are
    /// the image's size before the turn.
    pub fn rotated(&self, quarters: u8, w: usize, h: usize) -> Frame {
        let (w, h) = (w as f64, h as f64);
        match quarters % 4 {
            0 => *self,
            1 => Frame { cx: h - self.cy, cy: self.cx, w: self.h, h: self.w, angle: self.angle },
            2 => Frame { cx: w - self.cx, cy: h - self.cy, ..*self },
            _ => Frame { cx: self.cy, cy: w - self.cx, w: self.h, h: self.w, angle: self.angle },
        }
    }

    /// The same frame on the image mirrored left–right (`w` its width).
    pub fn flipped_h(&self, w: usize) -> Frame {
        Frame { cx: w as f64 - self.cx, angle: -self.angle, ..*self }
    }

    /// The same frame on the image mirrored top–bottom (`h` its height).
    pub fn flipped_v(&self, h: usize) -> Frame {
        Frame { cy: h as f64 - self.cy, angle: -self.angle, ..*self }
    }

    /// `image.crop` parameters: the upright box turned clockwise by `angle` about its centre.
    pub fn crop_rect(&self) -> (i64, i64, i64, i64, f64) {
        let (w, h) = (self.w.round().max(1.0), self.h.round().max(1.0));
        ((self.cx - w / 2.0).round() as i64, (self.cy - h / 2.0).round() as i64, w as i64, h as i64, self.angle)
    }
}

fn otsu(v: &[f32]) -> f32 {
    let mut hist = [0u32; 256];
    for &x in v {
        hist[(x.clamp(0.0, 1.0) * 255.0) as usize] += 1;
    }
    let total = v.len() as f64;
    let sum: f64 = hist.iter().enumerate().map(|(i, &c)| i as f64 * c as f64).sum();
    let (mut wb, mut sb, mut best, mut t) = (0.0, 0.0, -1.0, 128usize);
    for (i, &c) in hist.iter().enumerate() {
        wb += c as f64;
        if wb == 0.0 {
            continue;
        }
        let wf = total - wb;
        if wf == 0.0 {
            break;
        }
        sb += i as f64 * c as f64;
        let (mb, mf) = (sb / wb, (sum - sb) / wf);
        let between = wb * wf * (mb - mf) * (mb - mf);
        if between > best {
            best = between;
            t = i;
        }
    }
    (t as f32 + 0.5) / 255.0
}

fn hull(mut pts: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    pts.sort_by(|a, b| a.partial_cmp(b).unwrap());
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    let mut lower: Vec<(f64, f64)> = Vec::new();
    for &p in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<(f64, f64)> = Vec::new();
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// The smallest rectangle around a convex hull.
fn min_rect(h: &[(f64, f64)]) -> Frame {
    let mut best: Option<(f64, Frame)> = None;
    for i in 0..h.len() {
        let (a, b) = (h[i], h[(i + 1) % h.len()]);
        let th = (b.1 - a.1).atan2(b.0 - a.0);
        let (s, c) = th.sin_cos();
        let (mut u0, mut u1, mut v0, mut v1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for p in h {
            let (u, v) = (c * p.0 + s * p.1, -s * p.0 + c * p.1);
            u0 = u0.min(u);
            u1 = u1.max(u);
            v0 = v0.min(v);
            v1 = v1.max(v);
        }
        let area = (u1 - u0) * (v1 - v0);
        if best.as_ref().is_none_or(|(a, _)| area < *a) {
            let (cu, cv) = ((u0 + u1) / 2.0, (v0 + v1) / 2.0);
            best = Some((area, Frame { cx: c * cu - s * cv, cy: s * cu + c * cv, w: u1 - u0, h: v1 - v0, angle: th.to_degrees() }));
        }
    }
    let mut f = best.map(|b| b.1).unwrap_or(Frame { cx: 0.0, cy: 0.0, w: 0.0, h: 0.0, angle: 0.0 });
    while f.angle > 45.0 {
        f.angle -= 90.0;
        std::mem::swap(&mut f.w, &mut f.h);
    }
    while f.angle < -45.0 {
        f.angle += 90.0;
        std::mem::swap(&mut f.w, &mut f.h);
    }
    f
}

/// The picture's frame in `p` (the infrared, or the brightness), or None when nothing stands out
/// from the mount (it then covers almost everything or almost nothing).
pub fn detect(p: &Plane) -> Option<Frame> {
    let k = (p.w.max(p.h)).div_ceil(800).max(1);
    let (sw, sh) = (p.w / k, p.h / k);
    if sw < 8 || sh < 8 {
        return None;
    }
    let mut small = vec![0f32; sw * sh];
    for y in 0..sh {
        for x in 0..sw {
            let mut acc = 0.0;
            for yy in 0..k {
                for xx in 0..k {
                    acc += p.px[(y * k + yy) * p.w + x * k + xx];
                }
            }
            small[y * sw + x] = acc / (k * k) as f32;
        }
    }
    // Just above the mount: the darkest 2% is mount, the median is film; 30% of the way up.
    // Otsu's threshold split pictures with dark parts (a fence, a car in shadow: 0.3–0.4 in
    // the infrared) from their bright parts instead of the mount from the picture. The mount is
    // about 0.01 with SANE's infrared dark shading (the 8200i package from r502), 0.08 without.
    let mut sorted = small.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let (p2, p50) = (sorted[sorted.len() / 50], sorted[sorted.len() / 2]);
    let t = if p50 - p2 > 0.1 { p2 + 0.3 * (p50 - p2) } else { otsu(&small) };
    let fg: Vec<bool> = small.iter().map(|&v| v > t).collect();
    // Largest 4-connected bright region.
    let mut label = vec![0u32; sw * sh];
    let (mut best, mut best_n, mut next) = (0u32, 0usize, 1u32);
    let mut stack = Vec::new();
    for start in 0..sw * sh {
        if !fg[start] || label[start] != 0 {
            continue;
        }
        let mut n = 0;
        label[start] = next;
        stack.push(start);
        while let Some(i) = stack.pop() {
            n += 1;
            let (x, y) = (i % sw, i / sw);
            let mut visit = |j: usize| {
                if fg[j] && label[j] == 0 {
                    label[j] = next;
                    stack.push(j);
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x + 1 < sw {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - sw);
            }
            if y + 1 < sh {
                visit(i + sw);
            }
        }
        if n > best_n {
            best_n = n;
            best = next;
        }
        next += 1;
    }
    let share = best_n as f64 / (sw * sh) as f64;
    if !(0.2..0.995).contains(&share) {
        return None;
    }
    // Its boundary pixels' corners, in full-size pixels.
    let mut pts = Vec::new();
    for y in 0..sh {
        for x in 0..sw {
            let i = y * sw + x;
            if label[i] != best {
                continue;
            }
            let edge = x == 0 || y == 0 || x + 1 == sw || y + 1 == sh || label[i - 1] != best || label[i + 1] != best || label[i - sw] != best || label[i + sw] != best;
            if edge {
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    pts.push((((x + dx) * k) as f64, ((y + dy) * k) as f64));
                }
            }
        }
    }
    let mut f = min_rect(&hull(pts));
    // Pull in: 0.6% of the short side plus a downsampled pixel, so the mount's edge stays out.
    let inset = 0.006 * f.w.min(f.h) + k as f64;
    f.w = (f.w - 2.0 * inset).max(1.0);
    f.h = (f.h - 2.0 * inset).max(1.0);
    Some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_parts_of_the_picture_stay_inside() {
        // The mount without and with SANE's infrared dark shading (0.08, 0.008); the top half of
        // the picture dark (0.32), the bottom bright (0.7).
        for mount in [0.08, 0.008] {
            let (w, h) = (1000, 700);
            let mut p = Plane::new(w, h);
            for y in 0..h {
                for x in 0..w {
                    let inside = (50..950).contains(&x) && (40..660).contains(&y);
                    p.px[y * w + x] = if !inside { mount } else if y < 350 { 0.32 } else { 0.7 };
                }
            }
            let f = detect(&p).expect("a frame");
            assert!((f.cy - 350.0).abs() < 4.0 && f.h > 600.0, "mount {mount}: {f:?}");
        }
    }

    #[test]
    fn finds_a_turned_frame() {
        let (w, h) = (1200, 800);
        let truth = Frame { cx: 610.0, cy: 395.0, w: 1000.0, h: 640.0, angle: 2.0 };
        let (s, c) = (-truth.angle).to_radians().sin_cos();
        let mut p = Plane::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = (x as f64 + 0.5 - truth.cx, y as f64 + 0.5 - truth.cy);
                let (u, v) = (c * dx - s * dy, s * dx + c * dy);
                let inside = u.abs() < truth.w / 2.0 && v.abs() < truth.h / 2.0;
                // Mount dark, film bright with some picture in it.
                p.px[y * w + x] = if inside { 0.45 + 0.1 * ((x / 37 + y / 23) % 2) as f32 } else { 0.08 };
            }
        }
        let f = detect(&p).expect("a frame");
        assert!((f.angle - 2.0).abs() < 0.3, "{f:?}");
        assert!((f.cx - truth.cx).abs() < 3.0 && (f.cy - truth.cy).abs() < 3.0, "{f:?}");
        assert!(f.w < truth.w && f.w > truth.w - 25.0 && f.h < truth.h && f.h > truth.h - 25.0, "{f:?}");
        // Turning the image a quarter turn and back gives the same frame.
        let back = f.rotated(1, w, h).rotated(3, h, w);
        assert!((back.cx - f.cx).abs() < 1e-9 && (back.cy - f.cy).abs() < 1e-9 && back.w == f.w);
    }
}

/// The picture inside `f`, upright: `p` resampled (bicubic) so the frame's width side is
/// horizontal. Size: the frame's, rounded.
pub fn crop_upright(p: &Plane, f: &Frame) -> Plane {
    use rayon::prelude::*;
    let (ow, oh) = (f.w.round().max(1.0) as usize, f.h.round().max(1.0) as usize);
    let (s, c) = f.angle.to_radians().sin_cos();
    let (w, h) = (p.w as isize, p.h as isize);
    let mut out = Plane::new(ow, oh);
    out.px.par_chunks_mut(ow).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            // Output pixel centre in frame coordinates, turned onto the image.
            let (u, v) = (x as f64 + 0.5 - ow as f64 / 2.0, y as f64 + 0.5 - oh as f64 / 2.0);
            let (sx, sy) = (f.cx + c * u - s * v - 0.5, f.cy + s * u + c * v - 0.5);
            let (fx, fy) = (sx.floor(), sy.floor());
            let (kx, ky) = (crate::align::cubic((sx - fx) as f32), crate::align::cubic((sy - fy) as f32));
            let (ix, iy) = (fx as isize, fy as isize);
            let mut acc = 0.0;
            for (j, wy) in ky.iter().enumerate() {
                let yy = (iy + j as isize - 1).clamp(0, h - 1) as usize;
                let r = &p.px[yy * p.w..yy * p.w + p.w];
                let mut a = 0.0;
                for (i, wx) in kx.iter().enumerate() {
                    a += wx * r[(ix + i as isize - 1).clamp(0, w - 1) as usize];
                }
                acc += wy * a;
            }
            *o = acc.clamp(0.0, 1.0);
        }
    });
    out
}

#[cfg(test)]
mod crop_tests {
    use super::*;

    #[test]
    fn upright_crop_without_a_turn_is_a_plain_crop() {
        let p = Plane { w: 8, h: 6, px: (0..48).map(|i| i as f32 / 48.0).collect() };
        let f = Frame { cx: 4.0, cy: 3.0, w: 4.0, h: 2.0, angle: 0.0 };
        let c = crop_upright(&p, &f);
        assert_eq!((c.w, c.h), (4, 2));
        assert!((c.px[0] - p.px[2 * 8 + 2]).abs() < 1e-5 && (c.px[7] - p.px[3 * 8 + 5]).abs() < 1e-5, "{:?}", c.px);
    }
}
