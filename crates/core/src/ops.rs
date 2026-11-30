//! Plain image operations on planar f32 channels (0..1).

use rayon::prelude::*;

/// One channel, row-major.
#[derive(Clone, Debug)]
pub struct Plane {
    pub w: usize,
    pub h: usize,
    pub px: Vec<f32>,
}

impl Plane {
    pub fn new(w: usize, h: usize) -> Self {
        Plane { w, h, px: vec![0.0; w * h] }
    }

    #[inline]
    pub fn at(&self, x: usize, y: usize) -> f32 {
        self.px[y * self.w + x]
    }

    pub fn rotate180(&mut self) {
        self.px.reverse();
    }

    /// Mirrors left–right.
    pub fn flip_h(&self) -> Plane {
        let mut out = self.clone();
        out.px.par_chunks_mut(self.w).for_each(|row| row.reverse());
        out
    }

    /// Mirrors top–bottom.
    pub fn flip_v(&self) -> Plane {
        let mut out = Plane::new(self.w, self.h);
        out.px.par_chunks_mut(self.w).enumerate().for_each(|(y, row)| row.copy_from_slice(&self.px[(self.h - 1 - y) * self.w..(self.h - y) * self.w]));
        out
    }

    /// Applies an [`Orientation`].
    pub fn oriented(&self, o: Orientation) -> Plane {
        let r = self.rotate(o.quarters);
        if o.mirror { r.flip_h() } else { r }
    }

    /// Turns the plane clockwise by `quarters` quarter turns.
    pub fn rotate(&self, quarters: u8) -> Plane {
        let (w, h) = (self.w, self.h);
        match quarters % 4 {
            0 => self.clone(),
            2 => {
                let mut p = self.clone();
                p.rotate180();
                p
            }
            q => {
                // 90° clockwise: new (x, y) = old (y, h-1-x); 270°: old (w-1-y, x).
                let mut out = Plane::new(h, w);
                out.px.par_chunks_mut(h).enumerate().for_each(|(y, row)| {
                    for (x, o) in row.iter_mut().enumerate() {
                        *o = if q == 1 { self.px[(h - 1 - x) * w + y] } else { self.px[x * w + (w - 1 - y)] };
                    }
                });
                out
            }
        }
    }

    /// Crop to `[x, y, w, h]` (clamped to the plane).
    pub fn crop(&self, x: usize, y: usize, w: usize, h: usize) -> Plane {
        let (x, y) = (x.min(self.w), y.min(self.h));
        let (w, h) = (w.min(self.w - x), h.min(self.h - y));
        let mut px = Vec::with_capacity(w * h);
        for r in y..y + h {
            px.extend_from_slice(&self.px[r * self.w + x..r * self.w + x + w]);
        }
        Plane { w, h, px }
    }

    /// Encode linear values with a pure power curve (`1/gamma`), e.g. 2.2 for the SilverFast
    /// profiles, which expect gamma-2.2 input.
    pub fn encode_gamma(&mut self, gamma: f32) {
        let e = 1.0 / gamma;
        self.px.par_iter_mut().for_each(|v| *v = v.max(0.0).powf(e));
    }
}

/// How an image is turned and mirrored: first turned clockwise by `quarters` quarter turns, then,
/// with `mirror`, mirrored left–right. Every combination of turns and flips is one of these 8.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Orientation {
    pub quarters: u8,
    pub mirror: bool,
}

impl Orientation {
    pub const UPRIGHT: Orientation = Orientation { quarters: 0, mirror: false };

    /// This, then turned clockwise by `r` quarter turns.
    pub fn then_rotate(self, r: u8) -> Orientation {
        // rot ∘ mirror = mirror ∘ rot⁻¹
        let q = if self.mirror { self.quarters + 4 - r % 4 } else { self.quarters + r };
        Orientation { quarters: q % 4, mirror: self.mirror }
    }

    /// This, then mirrored left–right.
    pub fn then_flip_h(self) -> Orientation {
        Orientation { quarters: self.quarters, mirror: !self.mirror }
    }

    /// This, then mirrored top–bottom (a left–right mirror and a half turn).
    pub fn then_flip_v(self) -> Orientation {
        self.then_flip_h().then_rotate(2)
    }
}

/// Split interleaved u16 samples (`channels` per pixel) into f32 planes.
pub fn planes_from_u16(w: usize, h: usize, channels: usize, data: &[u16]) -> Vec<Plane> {
    (0..channels)
        .map(|c| Plane { w, h, px: data.iter().skip(c).step_by(channels).map(|&v| v as f32 / 65535.0).collect() })
        .collect()
}

/// Interleave planes back into u16 samples.
pub fn u16_from_planes(planes: &[&Plane]) -> Vec<u16> {
    let n = planes[0].px.len();
    let mut out = vec![0u16; n * planes.len()];
    out.par_chunks_mut(planes.len()).enumerate().for_each(|(i, px)| {
        for (c, p) in planes.iter().enumerate() {
            px[c] = (p.px[i].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
        }
    });
    out
}

/// Separable Gaussian blur (sigma in pixels), edges clamped.
pub fn gaussian(p: &Plane, sigma: f32) -> Plane {
    let r = (3.0 * sigma).ceil() as isize;
    let k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let s: f32 = k.iter().sum();
    let k: Vec<f32> = k.iter().map(|v| v / s).collect();
    let (w, h) = (p.w as isize, p.h as isize);
    let mut tmp = Plane::new(p.w, p.h);
    tmp.px.par_chunks_mut(p.w).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let mut acc = 0.0;
            for (j, kv) in k.iter().enumerate() {
                let xx = (x + j as isize - r).clamp(0, w - 1);
                acc += kv * p.px[y * p.w + xx as usize];
            }
            row[x as usize] = acc;
        }
    });
    let mut out = Plane::new(p.w, p.h);
    out.px.par_chunks_mut(p.w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let mut acc = 0.0;
            for (j, kv) in k.iter().enumerate() {
                let yy = (y as isize + j as isize - r).clamp(0, h - 1);
                acc += kv * tmp.px[yy as usize * p.w + x];
            }
            *o = acc;
        }
    });
    out
}

/// Hard mask: 1 where `p >= level`, else 0.
pub fn threshold(p: &Plane, level: f32) -> Plane {
    Plane { w: p.w, h: p.h, px: p.px.par_iter().map(|&v| if v >= level { 1.0 } else { 0.0 }).collect() }
}

/// Grows white areas by a disk of radius `r` px (a max filter), for covering a speck's rim.
pub fn dilate(p: &Plane, r: usize) -> Plane {
    if r == 0 {
        return p.clone();
    }
    let (w, h) = (p.w, p.h);
    let ri = r as isize;
    let offsets: Vec<(isize, isize)> =
        (-ri..=ri).flat_map(|dy| (-ri..=ri).map(move |dx| (dx, dy))).filter(|(dx, dy)| dx * dx + dy * dy <= ri * ri).collect();
    let mut out = Plane::new(w, h);
    out.px.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let mut m = 0.0f32;
            for &(dx, dy) in &offsets {
                let (xx, yy) = (x as isize + dx, y as isize + dy);
                if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h {
                    m = m.max(p.px[yy as usize * w + xx as usize]);
                    if m >= 1.0 {
                        break;
                    }
                }
            }
            *o = m;
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotations_compose() {
        let p = Plane { w: 3, h: 2, px: vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0] };
        let r = p.rotate(1);
        assert_eq!((r.w, r.h), (2, 3));
        // 1 2 3 / 4 5 6 turned clockwise: 4 1 / 5 2 / 6 3
        assert_eq!(r.px, vec![4.0, 1.0, 5.0, 2.0, 6.0, 3.0]);
        assert_eq!(p.rotate(3).px, vec![3.0, 6.0, 2.0, 5.0, 1.0, 4.0]);
        assert_eq!(r.rotate(1).rotate(1).rotate(1).px, p.px);
        assert_eq!(p.rotate(2).px, r.rotate(1).px);
    }

    #[test]
    fn orientations_compose_like_the_operations() {
        let p = Plane { w: 3, h: 2, px: vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0] };
        // Any sequence of turns and flips equals the single orientation it composes to.
        let ops: [(&str, fn(&Plane) -> Plane, fn(Orientation) -> Orientation); 3] = [
            ("rot", |p| p.rotate(1), |o| o.then_rotate(1)),
            ("h", |p| p.flip_h(), |o| o.then_flip_h()),
            ("v", |p| p.flip_v(), |o| o.then_flip_v()),
        ];
        for seq in 0..3u32.pow(5) {
            let (mut img, mut o, mut s) = (p.clone(), Orientation::UPRIGHT, seq);
            for _ in 0..5 {
                let (_, f, g) = ops[(s % 3) as usize];
                img = f(&img);
                o = g(o);
                s /= 3;
            }
            let q = p.oriented(o);
            assert_eq!((q.w, q.h, &q.px), (img.w, img.h, &img.px), "sequence {seq}");
        }
    }
}
