//! The dust-mask algorithm, independent of the plug-in ABI (no allocation, no `std`).
//!
//! Input: one channel of infrared transmission, `f32` in 0..1, row-major. Dust, hairs and
//! scratches block infrared, so they are small spots darker than their surroundings; the film's
//! dyes are (mostly) transparent to infrared, so the picture itself shows only weakly.
//!
//! 1. Background: a grey-level closing (local maximum, then local minimum, square window of
//!    radius `size`). It removes dark features narrower than the window and keeps larger dark
//!    areas and their edges where they are, so picture content is not taken for dust.
//! 2. Darkening: `(background - ir) / background`, the fraction of infrared a spot blocks.
//! 3. Mask: 0 below `threshold`, 1 from `1.5 × threshold` up, a ramp in between (a soft edge
//!    for the fill); areas whose background is too dark to judge (the slide mount, about 0.1 against 0.5–0.7 for
//!    film on an OpticFilm 8200i) are left out, with a margin of the window size.
//! 4. Grow: a local maximum of the mask over `grow` pixels covers the faint halo around a speck.
//!
//! The output (1 = dust) replaces the input.

/// Parameters, already validated and clamped by the host.
#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// Largest speck radius to detect, in pixels (the closing window's radius).
    pub size: usize,
    /// Minimum darkening that counts as dust, 0..1.
    pub threshold: f32,
    /// Pixels to grow the mask by.
    pub grow: usize,
    /// Background below this (0..1) is too dark to judge: no mask there.
    pub floor: f32,
    /// Make the mask hard (0 or 1 at 50%) instead of soft-edged…
    pub hard: bool,
    /// …and then grow it by this many pixels (a square), to cover each speck's rim. This is the
    /// mask an inpainting fill wants.
    pub expand: usize,
    /// Box-smoothing radius applied to the infrared first (0 = none). The infrared's pixel noise
    /// is about ±2.5 %; the background (a closing, a local maximum) picks up its peaks, and at high
    /// sensitivity plain film then reads as dust. Specks are wider than this.
    pub smooth: usize,
}

/// The smoothing radius for a speck size: 1 px at size 12 (1800 dpi), 2 px at 24 (7200 dpi).
pub const fn smooth_for(size: usize) -> usize {
    (size + 6) / 12
}

/// Context the algorithm needs around each output pixel.
pub const fn context(p: &Params) -> usize {
    2 * p.size + p.grow + p.smooth + if p.hard { p.expand } else { 0 }
}

/// Side of the blocks the "too dark to judge" test works on.
const BLOCK: usize = 16;

const fn max_radius(p: &Params) -> usize {
    let r = if p.size > p.grow { p.size } else { p.grow };
    if p.expand > r { p.expand } else { r }
}

/// Scratch `f32`s [`filter2d`] needs for a `w × h` image and radius up to `r`.
pub const fn work_len(w: usize, h: usize, r: usize) -> usize {
    2 * (h + 2 * r) * w + 3 * (w + 2 * r)
}

const fn grid_len(w: usize, h: usize) -> usize {
    2 * w.div_ceil(BLOCK) * h.div_ceil(BLOCK)
}

/// Scratch `f32`s [`dust_mask`] needs for a `w × h` buffer.
pub const fn scratch_len(w: usize, h: usize, p: &Params) -> usize {
    w * h + grid_len(w, h) + work_len(w, h, max_radius(p))
}

/// Replaces the infrared in `buf` (`w × h`) by the dust mask. `scratch` must hold at least
/// [`scratch_len`] values.
pub fn dust_mask(buf: &mut [f32], w: usize, h: usize, p: &Params, scratch: &mut [f32]) {
    let n = w * h;
    assert!(buf.len() >= n && scratch.len() >= scratch_len(w, h, p) && w > 0 && h > 0);
    let (bg, rest) = scratch.split_at_mut(n);
    let (grid, work) = rest.split_at_mut(grid_len(w, h));

    // 0. Values of exactly 0 or 1 are not infrared (the mount reads about 0.1, film about 0.5):
    // they are a mask around the area being looked at (a layer mask outside the selection). Stand
    // in the mean of the real values there, so they read as plain film, neither as mount (which
    // would hide specks near them) nor as bright background (which would make false specks).
    let unknown = |v: f32| v <= 1e-5 || v >= 1.0 - 1e-5;
    let (mut sum, mut count) = (0.0f64, 0usize);
    for &v in buf[..n].iter() {
        if !unknown(v) && v > p.floor {
            sum += v as f64;
            count += 1;
        }
    }
    let stand_in = if count > 0 { (sum / count as f64) as f32 } else { 0.5 };
    for v in buf[..n].iter_mut() {
        if unknown(*v) {
            // A negative value marks it; restored below.
            *v = -stand_in;
        }
    }
    for (b, &v) in bg.iter_mut().zip(buf[..n].iter()) {
        *b = v.abs();
    }
    // 0b. Smooth: the values compared lightly (3 × 3, so small specks keep their contrast),
    // the background more (its local maximum would otherwise pick up the noise's peaks).
    if p.smooth > 0 {
        box_blur(bg, w, h, 1, work);
        for (v, &b) in buf[..n].iter_mut().zip(bg.iter()) {
            if *v >= 0.0 {
                *v = b;
            }
        }
        if p.smooth > 1 {
            box_blur(bg, w, h, p.smooth - 1, work);
        }
    }

    // 1. background = closing(ir)
    if p.size > 0 {
        filter2d(bg, w, h, p.size, true, work);
        filter2d(bg, w, h, p.size, false, work);
    }

    // Areas too dark to judge (the slide mount, unexposed film edge), widened by the window
    // (the edge between film and mount is not a clean step, and its notches look like specks).
    // Worked out on 16 × 16 blocks: a block is dark when its darkest background is, and a pixel
    // is near dark when a dark block lies within the window around it.
    let (gw, gh) = (w.div_ceil(BLOCK), h.div_ceil(BLOCK));
    let (dark, near) = grid.split_at_mut(gw * gh);
    for v in dark.iter_mut() {
        *v = 0.0;
    }
    for y in 0..h {
        let row = &bg[y * w..y * w + w];
        let grow_ = &mut dark[(y / BLOCK) * gw..(y / BLOCK) * gw + gw];
        for (x, &b) in row.iter().enumerate() {
            if b <= p.floor {
                grow_[x / BLOCK] = 1.0;
            }
        }
    }
    let reach = (p.size + p.grow).div_ceil(BLOCK) + 1;
    for by in 0..gh {
        for bx in 0..gw {
            let (y0, y1) = (by.saturating_sub(reach), (by + reach + 1).min(gh));
            let (x0, x1) = (bx.saturating_sub(reach), (bx + reach + 1).min(gw));
            let mut any = 0.0;
            for yy in y0..y1 {
                for xx in x0..x1 {
                    if dark[yy * gw + xx] > 0.0 {
                        any = 1.0;
                    }
                }
            }
            near[by * gw + bx] = any;
        }
    }

    // 2 + 3. darkening -> soft mask
    let t = p.threshold.max(1e-4);
    let inv_span = 1.0 / (0.5 * t);
    for y in 0..h {
        let near_row = &near[(y / BLOCK) * gw..(y / BLOCK) * gw + gw];
        let bg_row = &bg[y * w..y * w + w];
        let row = &mut buf[y * w..y * w + w];
        for x in 0..w {
            // SAFETY: x < w and x / BLOCK < gw.
            let (b, ir, nd) = unsafe { (*bg_row.get_unchecked(x), *row.get_unchecked(x), *near_row.get_unchecked(x / BLOCK)) };
            let m = if ir < 0.0 || nd > 0.0 || b <= p.floor { 0.0 } else { (((b - ir) / b - t) * inv_span).clamp(0.0, 1.0) };
            unsafe { *row.get_unchecked_mut(x) = m };
        }
    }

    // 4. grow
    if p.grow > 0 {
        filter2d(&mut buf[..n], w, h, p.grow, true, work);
    }

    // 5. hard edge and expand
    if p.hard {
        for v in buf[..n].iter_mut() {
            *v = if *v >= 0.5 { 1.0 } else { 0.0 };
        }
        if p.expand > 0 {
            filter2d(&mut buf[..n], w, h, p.expand, true, work);
        }
    }
}

/// What a "Dust score" channel holds: 0 where a pixel is not darker than its surroundings
/// (by at least 2 noise units), else the blob score (noise units) divided by this.
pub const SCORE_MAX: f32 = 32.0;

/// The blob score a speck must reach for a sensitivity (1..100): 7 noise units at 90, 11 at
/// 70, 5 at 100. Plain noise rarely passes 6 (once in about 10⁵ pixels).
pub fn score_high(sensitivity: f32) -> f32 {
    5.0 + (100.0 - sensitivity.clamp(1.0, 100.0)) * 0.2
}

/// Scratch `f32`s [`score_mask`] needs.
pub const fn score_scratch_len(w: usize, h: usize, grow: usize, expand: usize) -> usize {
    w * h + work_len(w, h, if grow > expand { grow } else { expand })
}

/// Replaces a "Dust score" channel in `buf` by the dust mask (1 = dust): a speck starts where
/// the score reaches `high` and takes in the touching pixels the channel marks as dark (any
/// value above 0, 8-connected), then grows by `grow` and `expand` px. The taking-in is done by
/// sweeps back and forth until nothing changes (no allocation), at most 256 of them.
pub fn score_mask(buf: &mut [f32], w: usize, h: usize, high: f32, grow: usize, expand: usize, scratch: &mut [f32]) {
    let n = w * h;
    assert!(buf.len() >= n && scratch.len() >= score_scratch_len(w, h, grow, expand) && w > 0 && h > 0);
    let (m, work) = scratch.split_at_mut(n);
    let start = high / SCORE_MAX;
    for (o, &v) in m.iter_mut().zip(buf[..n].iter()) {
        *o = if v >= start { 1.0 } else { 0.0 };
    }
    let open = |v: f32| v > 0.0;
    for _ in 0..256 {
        let mut changed = false;
        // Forward: from the left and the row above.
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if m[i] > 0.0 || !open(buf[i]) {
                    continue;
                }
                let lit = (x > 0 && m[i - 1] > 0.0)
                    || (y > 0 && (m[i - w] > 0.0 || (x > 0 && m[i - w - 1] > 0.0) || (x + 1 < w && m[i - w + 1] > 0.0)));
                if lit {
                    m[i] = 1.0;
                    changed = true;
                }
            }
        }
        // Backward: from the right and the row below.
        for y in (0..h).rev() {
            for x in (0..w).rev() {
                let i = y * w + x;
                if m[i] > 0.0 || !open(buf[i]) {
                    continue;
                }
                let lit = (x + 1 < w && m[i + 1] > 0.0)
                    || (y + 1 < h && (m[i + w] > 0.0 || (x > 0 && m[i + w - 1] > 0.0) || (x + 1 < w && m[i + w + 1] > 0.0)));
                if lit {
                    m[i] = 1.0;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    buf[..n].copy_from_slice(m);
    if grow > 0 {
        filter2d(&mut buf[..n], w, h, grow, true, work);
    }
    if expand > 0 {
        filter2d(&mut buf[..n], w, h, expand, true, work);
    }
}

/// Box (mean) filter of radius `r` in place, edges replicated. `work` holds at least `w · h`.
fn box_blur(img: &mut [f32], w: usize, h: usize, r: usize, work: &mut [f32]) {
    let n = w * h;
    let tmp = &mut work[..n];
    let inv = 1.0 / (2 * r + 1) as f32;
    // Rows into tmp.
    for y in 0..h {
        let row = &img[y * w..y * w + w];
        let out = &mut tmp[y * w..y * w + w];
        let at = |i: isize| row[i.clamp(0, w as isize - 1) as usize];
        let mut acc: f32 = (-(r as isize)..=r as isize).map(at).sum();
        for x in 0..w {
            out[x] = acc * inv;
            acc += at(x as isize + r as isize + 1) - at(x as isize - r as isize);
        }
    }
    // Columns back into img.
    for x in 0..w {
        let at = |i: isize| tmp[i.clamp(0, h as isize - 1) as usize * w + x];
        let mut acc: f32 = (-(r as isize)..=r as isize).map(at).sum();
        for y in 0..h {
            img[y * w + x] = acc * inv;
            acc += at(y as isize + r as isize + 1) - at(y as isize - r as isize);
        }
    }
}

/// Separable square max (`max = true`) or min filter of radius `r`, edges replicated, in place.
/// `work` holds at least [`work_len`] values.
pub fn filter2d(img: &mut [f32], w: usize, h: usize, r: usize, max: bool, work: &mut [f32]) {
    if max {
        filter2d_op::<true>(img, w, h, r, work)
    } else {
        filter2d_op::<false>(img, w, h, r, work)
    }
}

fn filter2d_op<const MAX: bool>(img: &mut [f32], w: usize, h: usize, r: usize, work: &mut [f32]) {
    if r == 0 {
        return;
    }
    let big = (h + 2 * r) * w;
    let (g, rest) = work.split_at_mut(big);
    let (hb, lines) = rest.split_at_mut(big);
    // rows
    let ext = w + 2 * r;
    let (src, rest) = lines.split_at_mut(ext);
    let (lg, rest) = rest.split_at_mut(ext);
    let lh = &mut rest[..ext];
    for y in 0..h {
        let row = &mut img[y * w..y * w + w];
        extend(row, r, src);
        van_herk::<MAX>(&src[..ext], r, lg, lh);
        let k = 2 * r + 1;
        for (i, v) in row.iter_mut().enumerate() {
            // SAFETY: i + k - 1 < ext = w + 2r and i < w.
            *v = unsafe { pick::<MAX>(*lg.get_unchecked(i + k - 1), *lh.get_unchecked(i)) };
        }
    }
    // columns, a whole row at a time: van Herk down the image with rows as the samples
    vertical::<MAX>(img, w, h, r, g, hb);
}

/// Vertical van Herk: row `j` of the extended image is image row `clamp(j - r, 0, h - 1)`.
fn vertical<const MAX: bool>(img: &mut [f32], w: usize, h: usize, r: usize, g: &mut [f32], hb: &mut [f32]) {
    let len = h + 2 * r;
    let k = 2 * r + 1;
    let row_of = |j: usize| -> usize { j.saturating_sub(r).min(h - 1) * w };
    let mut b = 0;
    while b < len {
        let end = (b + k).min(len);
        // forward running extreme
        g[b * w..b * w + w].copy_from_slice(&img[row_of(b)..row_of(b) + w]);
        for j in b + 1..end {
            let (prev, cur) = g.split_at_mut(j * w);
            let prev = &prev[(j - 1) * w..];
            let cur = &mut cur[..w];
            let s = &img[row_of(j)..row_of(j) + w];
            for x in 0..w {
                // SAFETY: all three rows are w long.
                unsafe { *cur.get_unchecked_mut(x) = pick::<MAX>(*prev.get_unchecked(x), *s.get_unchecked(x)) };
            }
        }
        // backward running extreme
        hb[(end - 1) * w..end * w].copy_from_slice(&img[row_of(end - 1)..row_of(end - 1) + w]);
        let mut j = end - 1;
        while j > b {
            j -= 1;
            let (cur, next) = hb.split_at_mut((j + 1) * w);
            let cur = &mut cur[j * w..];
            let next = &next[..w];
            let s = &img[row_of(j)..row_of(j) + w];
            for x in 0..w {
                // SAFETY: all three rows are w long.
                unsafe { *cur.get_unchecked_mut(x) = pick::<MAX>(*next.get_unchecked(x), *s.get_unchecked(x)) };
            }
        }
        b = end;
    }
    for y in 0..h {
        let a = &g[(y + k - 1) * w..(y + k) * w];
        let c = &hb[y * w..y * w + w];
        let out = &mut img[y * w..y * w + w];
        for x in 0..w {
            // SAFETY: all three rows are w long.
            unsafe { *out.get_unchecked_mut(x) = pick::<MAX>(*a.get_unchecked(x), *c.get_unchecked(x)) };
        }
    }
}

/// Copies `data` into `src` with `r` replicated samples on each side.
fn extend(data: &[f32], r: usize, src: &mut [f32]) {
    let n = data.len();
    let first = data[0];
    let last = data[n - 1];
    for v in &mut src[..r] {
        *v = first;
    }
    src[r..r + n].copy_from_slice(data);
    for v in &mut src[r + n..n + 2 * r] {
        *v = last;
    }
}

/// van Herk / Gil-Werman: running max (min) within blocks of `k = 2r + 1`, forwards in `g` and
/// backwards in `h`; the window `[i, i + k)` is then `pick(h[i], g[i + k - 1])`.
fn van_herk<const MAX: bool>(src: &[f32], r: usize, g: &mut [f32], h: &mut [f32]) {
    let len = src.len();
    let k = 2 * r + 1;
    let mut i = 0;
    while i < len {
        let end = if i + k < len { i + k } else { len };
        // SAFETY: every index is in i..end ⊆ 0..len, and g, h hold at least len values.
        unsafe {
            *g.get_unchecked_mut(i) = *src.get_unchecked(i);
            for j in i + 1..end {
                *g.get_unchecked_mut(j) = pick::<MAX>(*g.get_unchecked(j - 1), *src.get_unchecked(j));
            }
            *h.get_unchecked_mut(end - 1) = *src.get_unchecked(end - 1);
            let mut j = end - 1;
            while j > i {
                j -= 1;
                *h.get_unchecked_mut(j) = pick::<MAX>(*h.get_unchecked(j + 1), *src.get_unchecked(j));
            }
        }
        i = end;
    }
}

#[inline(always)]
fn pick<const MAX: bool>(a: f32, b: f32) -> f32 {
    if MAX { if a > b { a } else { b } } else if a < b { a } else { b }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;

    fn naive(img: &[f32], w: usize, h: usize, r: usize, max: bool) -> std::vec::Vec<f32> {
        let mut out = vec![0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut v = if max { f32::MIN } else { f32::MAX };
                for dy in -(r as isize)..=r as isize {
                    for dx in -(r as isize)..=r as isize {
                        let yy = (y as isize + dy).clamp(0, h as isize - 1) as usize;
                        let xx = (x as isize + dx).clamp(0, w as isize - 1) as usize;
                        let s = img[yy * w + xx];
                        v = if max { v.max(s) } else { v.min(s) };
                    }
                }
                out[y * w + x] = v;
            }
        }
        out
    }

    #[test]
    fn filter_matches_naive() {
        for (w, h) in [(37usize, 23usize), (23, 37), (1, 9), (9, 1)] {
            let img: std::vec::Vec<f32> = (0..w * h).map(|i| ((i * 7919) % 101) as f32 / 100.0).collect();
            for r in [1usize, 2, 5, 11, 30] {
                for max in [true, false] {
                    let mut a = img.clone();
                    let mut work = vec![0f32; work_len(w, h, r)];
                    filter2d(&mut a, w, h, r, max, &mut work);
                    assert_eq!(a, naive(&img, w, h, r, max), "{w}x{h} r={r} max={max}");
                }
            }
        }
    }

    #[test]
    fn finds_a_speck_and_ignores_a_large_dark_area() {
        let (w, h) = (80, 60);
        let mut ir = vec![0.6f32; w * h];
        // a 3x3 speck at (20, 20), 50% darker
        for y in 19..22 {
            for x in 19..22 {
                ir[y * w + x] = 0.3;
            }
        }
        // a large dark area (picture content), 40 px wide
        for y in 0..h {
            for x in 40..80 {
                ir[y * w + x] = 0.3;
            }
        }
        let p = Params { size: 4, threshold: 0.15, grow: 1, floor: 0.25, hard: false, expand: 0, smooth: 0 };
        let mut scratch = vec![0f32; scratch_len(w, h, &p)];
        dust_mask(&mut ir, w, h, &p, &mut scratch);
        assert_eq!(ir[20 * w + 20], 1.0, "speck centre");
        assert_eq!(ir[22 * w + 22], 1.0, "grown by one");
        assert_eq!(ir[30 * w + 60], 0.0, "inside the large dark area");
        assert_eq!(ir[30 * w + 40], 0.0, "edge of the large dark area");
        assert_eq!(ir[50 * w + 10], 0.0, "clean film");
    }
}

#[cfg(test)]
mod hard_tests {
    use super::*;

    #[test]
    fn hard_mask_is_binary_and_expanded() {
        let (w, h) = (64, 64);
        let mut ir = vec![0.6f32; w * h];
        ir[32 * w + 32] = 0.2; // one dark speck
        let p = Params { size: 4, threshold: 0.15, grow: 1, floor: 0.25, hard: true, expand: 2, smooth: 0 };
        let mut s = vec![0.0; scratch_len(w, h, &p)];
        dust_mask(&mut ir, w, h, &p, &mut s);
        assert!(ir.iter().all(|&v| v == 0.0 || v == 1.0));
        let on = ir.iter().filter(|&&v| v == 1.0).count();
        // 1 px grown by 1 = 3×3, expanded by 2 = 7×7.
        assert_eq!(on, 49, "{on}");
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    /// A speck next to an area of plain 0 and 1 (a mask around the selection) is still found.
    #[test]
    fn mask_values_around_are_not_mount() {
        let (w, h) = (96, 64);
        let mut ir = vec![0.55f32; w * h];
        for y in 0..h {
            for x in 0..40 {
                ir[y * w + x] = if (x + y) % 17 == 0 { 1.0 } else { 0.0 };
            }
        }
        ir[30 * w + 44] = 0.2; // a speck 4 px from the edge of the "mask" area
        let p = Params { size: 6, threshold: 0.15, grow: 1, floor: 0.25, hard: true, expand: 0, smooth: 0 };
        let mut s = vec![0.0; scratch_len(w, h, &p)];
        dust_mask(&mut ir, w, h, &p, &mut s);
        assert_eq!(ir[30 * w + 44], 1.0, "the speck is found");
        let false_hits = (0..h).flat_map(|y| (40..w).map(move |x| (x, y))).filter(|&(x, y)| ir[y * w + x] > 0.0 && (x as i32 - 44).abs() > 2).count();
        assert_eq!(false_hits, 0);
    }
}

#[cfg(test)]
mod score_tests {
    use super::*;

    #[test]
    fn starts_at_high_takes_in_touching_dark_pixels() {
        let (w, h) = (20, 10);
        let mut buf = vec![0.0f32; w * h];
        // A speck: one strong pixel (score 10) with dark neighbours (score 1) in a row; a lone
        // weak pixel (score 4) elsewhere does not start anything.
        for x in 3..8 {
            buf[5 * w + x] = 1.0 / SCORE_MAX;
        }
        buf[5 * w + 5] = 10.0 / SCORE_MAX;
        buf[2 * w + 15] = 4.0 / SCORE_MAX;
        let mut scratch = vec![0.0; score_scratch_len(w, h, 0, 0)];
        score_mask(&mut buf, w, h, score_high(90.0), 0, 0, &mut scratch);
        for x in 0..w {
            assert_eq!(buf[5 * w + x], if (3..8).contains(&x) { 1.0 } else { 0.0 }, "x {x}");
        }
        assert_eq!(buf[2 * w + 15], 0.0);
        assert_eq!(buf.iter().filter(|&&v| v > 0.0).count(), 5);
    }
}

#[cfg(test)]
mod noise_tests {
    use super::*;

    /// Plain film with ±2.5 % noise and two real specks: at a high sensitivity the noise must not
    /// read as dust, and the specks still must.
    #[test]
    fn noise_is_not_dust() {
        let (w, h) = (240, 200);
        let mut seed = 7u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as f64 / (1u64 << 31) as f64) as f32
        };
        let mut ir: Vec<f32> = (0..w * h).map(|_| 0.45 * (1.0 + 0.025 * 1.7 * (rnd() + rnd() + rnd() - 1.5) * 2.0)).collect();
        for (cx, cy) in [(60usize, 60usize), (170, 130)] {
            for y in cy - 3..=cy + 3 {
                for x in cx - 3..=cx + 3 {
                    ir[y * w + x] *= 0.6;
                }
            }
        }
        let (size, sens_t) = (24, 0.086); // 7200 dpi, sensitivity 85
        for (smooth, max_false) in [(0usize, usize::MAX), (smooth_for(size), 0)] {
            let p = Params { size, threshold: sens_t, grow: 1, floor: 0.25, hard: true, expand: 0, smooth };
            let mut m = ir.clone();
            let mut s = vec![0.0; scratch_len(w, h, &p)];
            dust_mask(&mut m, w, h, &p, &mut s);
            let hit = |cx: usize, cy: usize| m[cy * w + cx] == 1.0;
            let far = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|&(x, y)| m[y * w + x] == 1.0)
                .filter(|&(x, y)| [(60usize, 60usize), (170, 130)].iter().all(|&(cx, cy)| x.abs_diff(cx) > 8 || y.abs_diff(cy) > 8)).count();
            assert!(hit(60, 60) && hit(170, 130), "smooth {smooth}: the specks are found");
            if max_false == 0 {
                assert_eq!(far, 0, "smooth {smooth}: no noise marked");
            } else {
                assert!(far > 0, "without smoothing the noise is marked (the case being fixed)");
            }
        }
    }
}
