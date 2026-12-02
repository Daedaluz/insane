//! Objects: mask regions too large for dust tiles (a car, a sign). Each is filled in one pass from
//! a crop with as much picture around it as the object is large, scaled down to fit a tile when
//! it is bigger, so LaMa sees the scene's structure (a road, a horizon) and not only grain, and
//! no tile seams cross it. A scaled-down fill comes back smoother than the film around it, so it
//! gets grain copied from the picture around the object.

/// A region is an object (not dust) at this many pixels or more with this mean width (pixels
/// over its bounding box's long side): blobs, not hairs or scratches, which stay with the tiles.
const MIN_AREA: usize = 2500;
const MIN_WIDTH: f32 = 12.0;
/// Objects closer than this are filled together (strokes painted over one thing).
const JOIN: usize = 24;
/// Picture kept around an object: its own size, at least this.
const MIN_CONTEXT: usize = 160;
/// Pixels outside the mask blended towards the fill, for a soft edge.
pub const FEATHER: usize = 2;

/// An object to fill: its bounding box (rows y0..y1, columns x0..x1, exclusive ends).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Object {
    pub y0: usize,
    pub y1: usize,
    pub x0: usize,
    pub x1: usize,
}

/// Splits `hole` (w x h, non-zero = to fill): returns the objects and, for each pixel, whether it
/// belongs to one (the rest is dust). 8-connected regions.
pub fn split(w: usize, h: usize, hole: &[u8]) -> (Vec<Object>, Vec<bool>) {
    let mut label = vec![u32::MAX; w * h];
    let mut boxes: Vec<(Object, usize)> = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if hole[start] == 0 || label[start] != u32::MAX {
            continue;
        }
        let id = boxes.len() as u32;
        let (mut b, mut n) = (Object { y0: start / w, y1: start / w + 1, x0: start % w, x1: start % w + 1 }, 0);
        label[start] = id;
        stack.push(start);
        while let Some(p) = stack.pop() {
            n += 1;
            let (y, x) = (p / w, p % w);
            b.y0 = b.y0.min(y);
            b.y1 = b.y1.max(y + 1);
            b.x0 = b.x0.min(x);
            b.x1 = b.x1.max(x + 1);
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let (yy, xx) = (y as i32 + dy, x as i32 + dx);
                    if yy < 0 || xx < 0 || yy >= h as i32 || xx >= w as i32 {
                        continue;
                    }
                    let q = yy as usize * w + xx as usize;
                    if hole[q] != 0 && label[q] == u32::MAX {
                        label[q] = id;
                        stack.push(q);
                    }
                }
            }
        }
        boxes.push((b, n));
    }
    let is_object: Vec<bool> = boxes
        .iter()
        .map(|(b, n)| *n >= MIN_AREA && *n as f32 / (b.y1 - b.y0).max(b.x1 - b.x0) as f32 >= MIN_WIDTH)
        .collect();
    // Join objects whose boxes come within JOIN of each other.
    let mut objects: Vec<Object> = boxes.iter().zip(&is_object).filter(|(_, o)| **o).map(|((b, _), _)| *b).collect();
    loop {
        let mut merged = false;
        'outer: for i in 0..objects.len() {
            for j in i + 1..objects.len() {
                let (a, b) = (objects[i], objects[j]);
                let near = a.y0 < b.y1 + JOIN && b.y0 < a.y1 + JOIN && a.x0 < b.x1 + JOIN && b.x0 < a.x1 + JOIN;
                if near {
                    objects[i] = Object { y0: a.y0.min(b.y0), y1: a.y1.max(b.y1), x0: a.x0.min(b.x0), x1: a.x1.max(b.x1) };
                    objects.remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            break;
        }
    }
    let in_object = label.iter().map(|&l| l != u32::MAX && is_object[l as usize]).collect();
    (objects, in_object)
}

/// The crop to fill `o` from: the object with its own size of picture around it (at least
/// MIN_CONTEXT), clipped to the image.
pub fn crop(o: Object, w: usize, h: usize) -> Object {
    let ctx = (o.y1 - o.y0).max(o.x1 - o.x0).max(MIN_CONTEXT);
    Object { y0: o.y0.saturating_sub(ctx), y1: (o.y1 + ctx).min(h), x0: o.x0.saturating_sub(ctx), x1: (o.x1 + ctx).min(w) }
}

/// Area-average downscale of a `w` x `h` plane by `k` (≤ 1) to `dw` x `dh`.
pub fn shrink(src: &[f32], w: usize, h: usize, dw: usize, dh: usize) -> Vec<f32> {
    let (sy, sx) = (h as f32 / dh as f32, w as f32 / dw as f32);
    let mut out = vec![0f32; dw * dh];
    for y in 0..dh {
        let (a0, a1) = ((y as f32 * sy) as usize, (((y + 1) as f32 * sy).ceil() as usize).min(h).max((y as f32 * sy) as usize + 1));
        for x in 0..dw {
            let (b0, b1) = ((x as f32 * sx) as usize, (((x + 1) as f32 * sx).ceil() as usize).min(w).max((x as f32 * sx) as usize + 1));
            let mut s = 0f32;
            for yy in a0..a1 {
                for xx in b0..b1 {
                    s += src[yy * w + xx];
                }
            }
            out[y * dw + x] = s / ((a1 - a0) * (b1 - b0)) as f32;
        }
    }
    out
}

/// Bilinear sample of a `w` x `h` plane at (y, x) in its pixel coordinates (clamped).
pub fn sample(src: &[f32], w: usize, h: usize, y: f32, x: f32) -> f32 {
    let y = y.clamp(0.0, (h - 1) as f32);
    let x = x.clamp(0.0, (w - 1) as f32);
    let (y0, x0) = (y.floor() as usize, x.floor() as usize);
    let (y1, x1) = ((y0 + 1).min(h - 1), (x0 + 1).min(w - 1));
    let (fy, fx) = (y - y0 as f32, x - x0 as f32);
    let top = src[y0 * w + x0] * (1.0 - fx) + src[y0 * w + x1] * fx;
    let bot = src[y1 * w + x0] * (1.0 - fx) + src[y1 * w + x1] * fx;
    top * (1.0 - fy) + bot * fy
}

/// Box blur of radius `r` (separable, clamped edges).
pub fn blur(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    if r == 0 {
        return src.to_vec();
    }
    let pass = |src: &[f32], len: usize, lines: usize, at: &dyn Fn(usize, usize) -> usize| {
        let mut out = vec![0f32; src.len()];
        for l in 0..lines {
            let mut acc = 0f32;
            let n = (2 * r + 1) as f32;
            let get = |i: i64| src[at(l, i.clamp(0, len as i64 - 1) as usize)];
            for i in -(r as i64)..=(r as i64) {
                acc += get(i);
            }
            for i in 0..len {
                out[at(l, i)] = acc / n;
                acc += get(i as i64 + r as i64 + 1) - get(i as i64 - r as i64);
            }
        }
        out
    };
    let a = pass(src, w, h, &|l, i| l * w + i);
    pass(&a, h, w, &|l, i| i * w + l)
}

/// Distance (in pixels, chessboard) from each pixel of a `w` x `h` crop to the nearest `inside`
/// pixel, up to `max` (farther: max + 1). 0 inside.
pub fn near(inside: &[bool], w: usize, h: usize, max: usize) -> Vec<u8> {
    let mut d: Vec<u8> = inside.iter().map(|&i| if i { 0 } else { (max + 1) as u8 }).collect();
    for step in 1..=max as u8 {
        let prev = d.clone();
        for y in 0..h {
            for x in 0..w {
                if prev[y * w + x] <= step {
                    continue;
                }
                let hit = (y.saturating_sub(1)..(y + 2).min(h)).any(|yy| (x.saturating_sub(1)..(x + 2).min(w)).any(|xx| prev[yy * w + xx] == step - 1));
                if hit {
                    d[y * w + x] = step;
                }
            }
        }
    }
    d
}

/// The grain's strength per channel (RMS of the high-pass `hp`, `w` x `h` per channel) in the
/// flattest quarter of the 32 px blocks outside the mask (`mask` > 0: the object): flat areas
/// hold grain only, busier ones edges and texture too.
pub fn grain_strength(hp: &[Vec<f32>], mask: &[f32], w: usize, h: usize) -> [f32; 3] {
    const B: usize = 32;
    let mut blocks: Vec<(f32, [f32; 3])> = Vec::new();
    for y in (0..h.saturating_sub(B)).step_by(B) {
        for x in (0..w.saturating_sub(B)).step_by(B) {
            if (y..y + B).any(|yy| (x..x + B).any(|xx| mask[yy * w + xx] > 0.0)) {
                continue;
            }
            let mut e = [0f32; 3];
            for (c, p) in hp.iter().enumerate().take(3) {
                e[c] = (y..y + B).flat_map(|yy| (x..x + B).map(move |xx| p[yy * w + xx].powi(2))).sum::<f32>() / (B * B) as f32;
            }
            blocks.push((e.iter().sum(), e));
        }
    }
    if blocks.is_empty() {
        return [0.0; 3];
    }
    blocks.sort_by(|a, b| a.0.total_cmp(&b.0));
    let n = (blocks.len() / 4).max(1);
    let mut s = [0f32; 3];
    for (_, e) in &blocks[..n] {
        for c in 0..3 {
            s[c] += e[c];
        }
    }
    s.map(|v| (v / n as f32).sqrt())
}

/// A small deterministic random generator (xorshift) for picking grain patches.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }
    /// A standard normal value (Box–Muller).
    pub fn normal(&mut self) -> f32 {
        let u1 = (self.below(1 << 24) as f32 + 1.0) / (1u32 << 24) as f32;
        let u2 = self.below(1 << 24) as f32 / (1u32 << 24) as f32;
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f32::consts::PI * u2).cos()
    }

    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blobs_are_objects_hairs_and_specks_are_dust() {
        let (w, h) = (400, 300);
        let mut hole = vec![0u8; w * h];
        // A 60 x 60 blob: an object.
        for y in 100..160 {
            for x in 50..110 {
                hole[y * w + x] = 1;
            }
        }
        // A hair: 250 px long, 3 wide.
        for y in 20..23 {
            for x in 100..350 {
                hole[y * w + x] = 1;
            }
        }
        // A speck.
        hole[250 * w + 300] = 1;
        let (objects, in_object) = split(w, h, &hole);
        assert_eq!(objects, vec![Object { y0: 100, y1: 160, x0: 50, x1: 110 }]);
        assert!(in_object[120 * w + 70]);
        assert!(!in_object[21 * w + 200]);
        assert!(!in_object[250 * w + 300]);
    }

    #[test]
    fn near_objects_join() {
        let (w, h) = (400, 200);
        let mut hole = vec![0u8; w * h];
        for (x0, x1) in [(20, 80), (90, 150)] {
            for y in 50..110 {
                for x in x0..x1 {
                    hole[y * w + x] = 1;
                }
            }
        }
        let (objects, _) = split(w, h, &hole);
        assert_eq!(objects, vec![Object { y0: 50, y1: 110, x0: 20, x1: 150 }]);
    }

    #[test]
    fn shrink_averages_and_blur_keeps_flat() {
        let src = vec![0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0];
        assert_eq!(shrink(&src, 4, 2, 2, 1), vec![0.5, 0.5]);
        let flat = vec![0.3f32; 25];
        assert!(blur(&flat, 5, 5, 2).iter().all(|v| (v - 0.3).abs() < 1e-6));
    }
}
