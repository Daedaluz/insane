//! Places a rescan of the slide onto the project's document.
//!
//! The rescan is developed with pass 1's turn and mirror. The project's geometry (crops, turns,
//! mirrors since pass 1) and the resolutions give a first guess of where each document pixel
//! lies in it; the guess is resampled, measured against the document's pass 1 with the same
//! alignment as the infrared's (tiles, phase correlation, an affine fit), and the two maps are
//! combined so the rescan is resampled once. A slide that does not match is refused.

use crate::align::{self, Affine, warp_to};
use crate::ops::Plane;
use crate::project::{Placement, compose};

/// Below this, the rescan is not taken to be the same picture.
pub const MIN_MATCH: f64 = 0.6;

pub struct Placed {
    /// The rescan's planes on the document's pixel grid.
    pub planes: Vec<Plane>,
    pub placement: Placement,
}

/// `reference`: the document's pass 1 as it is now (one channel, e.g. red); `moving`: the
/// rescan's planes as developed; `guess`: where each document pixel (index coordinates) lies in
/// the rescan, from the geometry.
pub fn place(reference: &Plane, moving: &[Plane], guess: Affine) -> Result<Placed, String> {
    let first = moving.first().ok_or("the rescan has no channels")?;
    let (w, h) = (reference.w, reference.h);
    let rough = warp_to(first, guess, w, h);
    let a = align::measure(reference, &rough);
    if a.tiles_used < 4 {
        return Err(format!(
            "the rescan could not be lined up with the document (only {} of {} areas matched): is it the same slide, the same way round?",
            a.tiles_used, a.tiles_total
        ));
    }
    let combined = compose(&guess, &a.transform);
    let planes: Vec<Plane> = match &a.field {
        None => moving.iter().map(|p| warp_to(p, combined, w, h)).collect(),
        // A displacement map: the rough guess, then the map (resampled twice).
        Some(_) => moving.iter().map(|p| align::apply(&warp_to(p, guess, w, h), &a)).collect(),
    };
    let score = similarity(reference, &planes[0]);
    if score < MIN_MATCH {
        return Err(format!("the rescan does not match the document (similarity {score:.2}, at least {MIN_MATCH} wanted): is it the same slide?"));
    }
    Ok(Placed { planes, placement: Placement { residual: a.residual, tiles_used: a.tiles_used, tiles_total: a.tiles_total, match_score: score, transform: combined.0 } })
}

/// Correlation of two same-size images, binned to about 512 px and with their edges left out
/// (the rescan may not reach them): 1 for the same picture at any brightness and contrast.
pub fn similarity(a: &Plane, b: &Plane) -> f64 {
    let k = a.w.max(a.h).div_ceil(512).max(1);
    let (a, b) = (align::bin(a, k), align::bin(b, k));
    let (mx, my) = (a.w / 20, a.h / 20);
    let mut v: Vec<(f64, f64)> = Vec::with_capacity(a.w * a.h);
    for y in my..a.h - my {
        for x in mx..a.w - mx {
            v.push((a.px[y * a.w + x] as f64, b.px[y * b.w + x] as f64));
        }
    }
    let n = v.len().max(1) as f64;
    let (ma, mb) = (v.iter().map(|p| p.0).sum::<f64>() / n, v.iter().map(|p| p.1).sum::<f64>() / n);
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (x, y) in v {
        sab += (x - ma) * (y - mb);
        saa += (x - ma).powi(2);
        sbb += (y - mb).powi(2);
    }
    if saa <= 0.0 || sbb <= 0.0 { 0.0 } else { sab / (saa * sbb).sqrt() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Frame, crop_upright};
    use crate::project::{Step, to_index};

    fn blobs(w: usize, h: usize, seed: u64) -> Plane {
        let mut p = Plane::new(w, h);
        let mut s = seed;
        let mut rnd = || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) as f64 / (1u64 << 31) as f64
        };
        let dots: Vec<(f64, f64, f64)> = (0..(w * h / 400)).map(|_| (rnd() * w as f64, rnd() * h as f64, 1.0 + rnd() * 3.0)).collect();
        for &(bx, by, r) in &dots {
            let (x0, x1) = ((bx - 10.0).max(0.0) as usize, ((bx + 10.0) as usize).min(w - 1));
            let (y0, y1) = ((by - 10.0).max(0.0) as usize, ((by + 10.0) as usize).min(h - 1));
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let d2 = (x as f64 - bx).powi(2) + (y as f64 - by).powi(2);
                    p.px[y * w + x] += (0.5 * (-d2 / (2.0 * r * r)).exp()) as f32;
                }
            }
        }
        for v in &mut p.px {
            *v = (0.3 + *v).min(1.0);
        }
        p
    }

    /// The slide, cropped and straightened in the document; the rescan is the whole frame again,
    /// shifted a little and a bit darker: placed back on the document's grid.
    #[test]
    fn rescan_lands_on_the_document() {
        let slide = blobs(900, 640, 7);
        let f = Frame { cx: 452.0, cy: 318.0, w: 700.0, h: 480.0, angle: 1.5 };
        let doc = crop_upright(&slide, &f);
        let step = Step::Crop { cx: f.cx, cy: f.cy, w: f.w, h: f.h, angle: f.angle, size: [900, 640] };
        // The holder went back in 6 px to the right and 3 px down; a darker exposure.
        let shift = Affine([1.0, 0.0, -6.0, 0.0, 1.0, -3.0]);
        let mut rescan = align::warp(&slide, shift);
        for v in &mut rescan.px {
            *v *= 0.7;
        }
        let guess = to_index(&step.back());
        let placed = place(&doc, std::slice::from_ref(&rescan), guess).unwrap();
        assert!(placed.placement.match_score > 0.95, "{:?}", placed.placement);
        // Compare inside, away from the edges the rescan does not reach.
        let p = &placed.planes[0];
        let mut worst = 0.0f32;
        for y in 40..doc.h - 40 {
            for x in 40..doc.w - 40 {
                worst = worst.max((p.px[y * doc.w + x] / 0.7 - doc.px[y * doc.w + x]).abs());
            }
        }
        assert!(worst < 0.06, "worst {worst}");
    }

    #[test]
    fn another_slide_is_refused() {
        let doc = blobs(600, 400, 1);
        let other = blobs(600, 400, 99);
        assert!(place(&doc, &[other], Affine::IDENTITY).is_err());
    }
}
