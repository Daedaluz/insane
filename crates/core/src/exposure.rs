//! How well a colour pass's exposure fits the picture: how much of it is clipped, whether the
//! sensor overflowed, and an exposure that keeps the highlights.
//!
//! The 8200i's exposure option lengthens the sensor's integration time, so the light collected
//! grows roughly in proportion to it. Past the sensor's limit the brightest parts clip to
//! white, and the green line, the most sensitive, spills charge into its neighbours along the
//! sensor: dark things next to a blown-out sky turn pure green.

use crate::ops::Plane;

/// A linear value at or above this counts as clipped.
const CLIP: f32 = 0.995;
/// Where the suggestion puts the picture's brightest parts (linear), a little below clipping.
const TARGET: f32 = 0.92;
/// The share of the brightest picture pixels left out when judging (specular glints).
const TOP: f64 = 0.001;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Check {
    /// Share of the picture with a channel clipped.
    pub clipped: f64,
    /// Share of the picture where green clipped but red and blue are well below it: the
    /// sensor's overflow, the green edges.
    pub overflow: f64,
    /// The brightest channel at the 99.9th percentile, linear (≥ 0.995: clipped).
    pub bright: f32,
}

impl Check {
    /// Too much: highlights clipped beyond a few glints, or any green overflow worth seeing.
    pub fn too_bright(&self) -> bool {
        self.clipped > 0.002 || self.overflow > 0.0002
    }

    /// An exposure (%) for this picture, from the one it was scanned with, within `lo..=hi`, in
    /// steps of 10. When the highlights clipped, how far over is unknown: this halves, and a
    /// new quick scan tells more.
    pub fn suggest(&self, current: u32, lo: u32, hi: u32) -> u32 {
        let e = if self.bright >= CLIP || self.too_bright() {
            current as f32 / 2.0
        } else {
            current as f32 * TARGET / self.bright.max(1e-3)
        };
        ((e / 10.0).floor() as u32 * 10).clamp(lo, hi)
    }
}

/// Checks `red`, `green`, `blue` (gamma-encoded with `gamma`, 0..1) inside `area`
/// (x, y, w, h; the picture without the mount), or all of it.
pub fn check(red: &Plane, green: &Plane, blue: &Plane, gamma: f32, area: Option<(usize, usize, usize, usize)>) -> Check {
    let (w, h) = (red.w, red.h);
    let (x0, y0, aw, ah) = area.unwrap_or((0, 0, w, h));
    let (x1, y1) = ((x0 + aw).min(w), (y0 + ah).min(h));
    let lin = |v: f32| v.max(0.0).powf(gamma);
    let (mut n, mut clipped, mut overflow) = (0u64, 0u64, 0u64);
    // A histogram of the brightest channel, for the percentile.
    let mut hist = vec![0u64; 1024];
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * w + x;
            let (r, g, b) = (lin(red.px[i]), lin(green.px[i]), lin(blue.px[i]));
            let m = r.max(g).max(b);
            n += 1;
            if m >= CLIP {
                clipped += 1;
            }
            if g >= CLIP && r < 0.7 && b < 0.7 {
                overflow += 1;
            }
            hist[((m.clamp(0.0, 1.0) * 1023.0) as usize).min(1023)] += 1;
        }
    }
    if n == 0 {
        return Check { clipped: 0.0, overflow: 0.0, bright: 0.0 };
    }
    let mut left = (n as f64 * TOP).ceil() as u64;
    let mut bright = 0.0;
    for (k, &c) in hist.iter().enumerate().rev() {
        if c >= left {
            bright = k as f32 / 1023.0;
            break;
        }
        left -= c;
    }
    Check { clipped: clipped as f64 / n as f64, overflow: overflow as f64 / n as f64, bright }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planes(f: impl Fn(usize, usize) -> (f32, f32, f32)) -> (Plane, Plane, Plane) {
        let (w, h) = (200, 100);
        let (mut r, mut g, mut b) = (Plane::new(w, h), Plane::new(w, h), Plane::new(w, h));
        for y in 0..h {
            for x in 0..w {
                let (vr, vg, vb) = f(x, y);
                r.px[y * w + x] = vr;
                g.px[y * w + x] = vg;
                b.px[y * w + x] = vb;
            }
        }
        (r, g, b)
    }

    #[test]
    fn headroom_suggests_more() {
        // Brightest at 0.5 linear: twice the exposure would still fit (to 0.92).
        let (r, g, b) = planes(|x, _| {
            let v = 0.5 * x as f32 / 199.0;
            (v, v, v)
        });
        let c = check(&r, &g, &b, 1.0, None);
        assert!(!c.too_bright());
        assert_eq!(c.suggest(100, 100, 400), 180);
    }

    #[test]
    fn clipped_sky_and_green_edges() {
        // The top third is blown out; a dark pole through it reads pure green.
        let (r, g, b) = planes(|x, y| match (y < 33, (95..105).contains(&x)) {
            (true, true) => (0.3, 1.0, 0.35),
            (true, false) => (1.0, 1.0, 1.0),
            _ => (0.4, 0.4, 0.4),
        });
        let c = check(&r, &g, &b, 1.0, None);
        assert!(c.too_bright());
        assert!(c.overflow > 0.01);
        assert_eq!(c.suggest(400, 100, 400), 200);
        assert_eq!(c.suggest(150, 100, 400), 100);
    }
}
