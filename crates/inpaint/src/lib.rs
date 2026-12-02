//! Dust filling with LaMa on the GPU: big-lama (batch norms folded, f16, without FFT ops; made by
//! `tools/lama/make-models.sh`) as Burn code, run on Vulkan, so it needs only the graphics driver
//! and the weights.
//!
//! A large image is filled in tiles, as `lama_fill.py` does: a grid of [`BIG`]-px tiles, each a
//! cell of `BIG - 2 * MARGIN` with [`MARGIN`] of picture around it (clipped to the image and
//! mirrored out to the tile's size), and only the cell's own holes are taken from it. Where a cell
//! has dust in only a few places, those places get [`SMALL`]-px tiles instead, when that is
//! cheaper (a small tile costs about a quarter of a big one).
//!
//! Large regions (objects: a car, a sign; see [`objects`]) are not tiled: after the dust, each is
//! filled in one pass from a crop with its own size of picture around it, scaled down to a tile
//! when larger, with grain added back and a soft edge.

pub mod objects;

#[allow(clippy::all, unused, non_snake_case)]
mod lama512 {
    include!("model/lama512.rs");
}
#[allow(clippy::all, unused, non_snake_case)]
mod lama1024 {
    include!("model/lama1024.rs");
}

use std::path::{Path, PathBuf};
use std::time::Instant;

use burn::prelude::*;
use burn::tensor::{DeviceKind, FloatDType, IntDType, TensorData, f16};
use burn_store::{BurnpackStore, ModuleSnapshot};

/// Context kept around a tile's cell, in pixels.
pub const MARGIN: usize = 160;
/// The two tile sizes (one compiled model each).
pub const BIG: usize = 1024;
pub const SMALL: usize = 512;
/// A small tile's run time over a big one's (measured on a Radeon 890M: 0.415 s / 1.81 s).
const SMALL_COST: f32 = 0.23;

/// Where the weights are: `$FILMSCAN_LAMA_MODELS`, else `~/.local/share/filmscan/lama`.
pub fn model_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("FILMSCAN_LAMA_MODELS") {
        return d.into();
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    data.join("filmscan/lama")
}

fn weights(dir: &Path, size: usize) -> PathBuf {
    dir.join(format!("lama{size}.bpk"))
}

/// Whether the weights are installed.
pub fn available() -> bool {
    let d = model_dir();
    weights(&d, SMALL).is_file() && weights(&d, BIG).is_file()
}

/// How far a fill is.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    /// A step without parts: loading, compiling the GPU code.
    Step(String),
    /// `done` of `total` tiles.
    Tiles { done: usize, total: usize },
}

/// The models, loaded on the GPU.
pub struct Lama {
    small: lama512::Model,
    big: lama1024::Model,
    device: Device,
}

impl Lama {
    /// Loads both models from [`model_dir`] onto the default GPU through Vulkan, in f16.
    pub fn load() -> Result<Self, String> {
        let dir = model_dir();
        let mut device = Device::vulkan(DeviceKind::DefaultDevice);
        // Once per device and process: a second Lama finds it set already.
        if let Err(e) = device.configure((FloatDType::F16, IntDType::I32)) {
            if !matches!(e, burn::tensor::DeviceError::AlreadyInitialized { .. }) {
                return Err(format!("the GPU cannot run LaMa in half precision: {e}"));
            }
        }
        let small = load_model(lama512::Model::new(&device), &weights(&dir, SMALL))?;
        let big = load_model(lama1024::Model::new(&device), &weights(&dir, BIG))?;
        Ok(Lama { small, big, device })
    }

    /// Frees the models and hands the GPU memory they used back.
    pub fn release(self) {
        let Lama { small, big, device } = self;
        drop(small);
        drop(big);
        let _ = device.sync();
        device.memory_cleanup();
    }

    /// One tile: `img` 3 x size x size and `mask` size x size, 0..1 → 3 x size x size.
    fn run(&self, size: usize, img: Vec<f32>, mask: Vec<f32>) -> Result<Vec<f32>, String> {
        let i: Tensor<4> = Tensor::from_data(TensorData::new(img, [1, 3, size, size]).convert::<f16>(), &self.device);
        let m: Tensor<4> = Tensor::from_data(TensorData::new(mask, [1, 1, size, size]).convert::<f16>(), &self.device);
        let out = match size {
            SMALL => self.small.forward(i, m),
            BIG => self.big.forward(i, m),
            _ => return Err(format!("no model for {size} px tiles")),
        };
        out.into_data().convert::<f32>().try_to_vec::<f32>().map_err(|e| format!("{e:?}"))
    }

    /// Fills the holes of an 8-bit RGB image (`rgb8`, w x h x 3; `hole`, w x h, non-zero = to
    /// fill): dust in tiles, then objects. Returns the fill (0..1 RGB) and how much of it to take
    /// per pixel (1 in the holes, less in the soft edge around objects, 0 elsewhere), and what was
    /// done.
    pub fn fill(&self, w: usize, h: usize, rgb8: &[u8], hole: &[u8], mut progress: impl FnMut(Progress)) -> Result<Filled, String> {
        assert_eq!(rgb8.len(), w * h * 3);
        assert_eq!(hole.len(), w * h);
        let t = Instant::now();
        let mut out = Filled { rgb: rgb8.iter().map(|&v| v as f32 / 255.0).collect(), alpha: vec![0.0; w * h], report: Report::default() };
        // FILMSCAN_NO_OBJECTS=1: everything as dust, in tiles (for comparing).
        let (objs, in_object) = if std::env::var_os("FILMSCAN_NO_OBJECTS").is_some() { (Vec::new(), vec![false; w * h]) } else { objects::split(w, h, hole) };
        let dust: Vec<u8> = hole.iter().zip(&in_object).map(|(&v, &o)| (v != 0 && !o) as u8).collect();
        let jobs = plan(w, h, &dust);
        let total = jobs.len() + objs.len();
        progress(Progress::Tiles { done: 0, total });
        for (n, &(size, cell)) in jobs.iter().enumerate() {
            fill_cell(self, w, h, rgb8, &dust, &mut out, size, cell)?;
            progress(Progress::Tiles { done: n + 1, total });
        }
        if !objs.is_empty() {
            // The objects' context without the dust.
            let clean: Vec<u8> = out.rgb.iter().map(|v| (v * 255.0 + 0.5) as u8).collect();
            for (n, o) in objs.iter().enumerate() {
                fill_object(self, w, h, &clean, &in_object, &mut out, *o)?;
                progress(Progress::Tiles { done: jobs.len() + n + 1, total });
            }
        }
        let big = jobs.iter().filter(|j| j.0 == BIG).count();
        let masked = hole.iter().filter(|&&v| v != 0).count() as f32 / hole.len().max(1) as f32;
        out.report = Report { big, small: jobs.len() - big, objects: objs.len(), masked, seconds: t.elapsed().as_secs_f32() };
        Ok(out)
    }
}

/// A fill: per pixel the filled colour and how much of it to take.
pub struct Filled {
    /// w x h x 3, 0..1.
    pub rgb: Vec<f32>,
    /// w x h, 0..1.
    pub alpha: Vec<f32>,
    pub report: Report,
}

/// Loads the models and runs a blank tile of each size, so the GPU code is compiled (and cached
/// on disk) before the first real fill, then frees it all. Returns the seconds it took.
pub fn warm_up() -> Result<f32, String> {
    let t = Instant::now();
    let lama = Lama::load()?;
    for size in [SMALL, BIG] {
        lama.run(size, vec![0.5; 3 * size * size], vec![0.0; size * size])?;
    }
    lama.release();
    Ok(t.elapsed().as_secs_f32())
}

/// What a fill did.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub big: usize,
    pub small: usize,
    pub objects: usize,
    /// The share of the image that is dust.
    pub masked: f32,
    pub seconds: f32,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "LaMa (GPU): {:.2}% masked, {} tiles of {BIG} px and {} of {SMALL} px, {} object{}, {:.1} s",
            self.masked * 100.0,
            self.big,
            self.small,
            self.objects,
            if self.objects == 1 { "" } else { "s" },
            self.seconds
        )
    }
}

fn load_model<M: Module + ModuleSnapshot>(mut model: M, path: &Path) -> Result<M, String> {
    let mut store = BurnpackStore::from_file(path);
    model
        .load_from(&mut store)
        .map_err(|e| format!("cannot load LaMa's weights {}: {e} (made by tools/lama/make-models.sh with the same code?)", path.display()))?;
    Ok(model)
}

/// A cell: rows y0..y1, columns x0..x1.
type Cell = (usize, usize, usize, usize);

fn has_hole(w: usize, hole: &[u8], (y0, y1, x0, x1): Cell) -> bool {
    (y0..y1).any(|y| hole[y * w + x0..y * w + x1].iter().any(|&v| v != 0))
}

/// The tiles to run: per big cell with dust, the cell as one big tile, or its small sub-cells
/// with dust as small tiles when those cost less.
fn plan(w: usize, h: usize, hole: &[u8]) -> Vec<(usize, Cell)> {
    let (core, small_core) = (BIG - 2 * MARGIN, SMALL - 2 * MARGIN);
    let mut jobs = Vec::new();
    for y0 in (0..h).step_by(core) {
        for x0 in (0..w).step_by(core) {
            let cell = (y0, (y0 + core).min(h), x0, (x0 + core).min(w));
            if !has_hole(w, hole, cell) {
                continue;
            }
            let mut subs = Vec::new();
            for sy in (cell.0..cell.1).step_by(small_core) {
                for sx in (cell.2..cell.3).step_by(small_core) {
                    let s = (sy, (sy + small_core).min(cell.1), sx, (sx + small_core).min(cell.3));
                    if has_hole(w, hole, s) {
                        subs.push(s);
                    }
                }
            }
            if (subs.len() as f32) * SMALL_COST < 1.0 {
                jobs.extend(subs.into_iter().map(|s| (SMALL, s)));
            } else {
                jobs.push((BIG, cell));
            }
        }
    }
    jobs
}

/// np.pad(..., mode="symmetric"): index i of the padded row onto 0..n.
fn sym(i: usize, n: usize) -> usize {
    let j = i % (2 * n);
    if j < n { j } else { 2 * n - 1 - j }
}

/// Fills the holes of `cell` with a `size` px tile around it.
#[allow(clippy::too_many_arguments)]
fn fill_cell(lama: &Lama, w: usize, h: usize, rgb8: &[u8], hole: &[u8], out: &mut Filled, size: usize, cell: Cell) -> Result<(), String> {
    let (y0, y1, x0, x1) = cell;
    let (a0, b0) = (y0.saturating_sub(MARGIN), x0.saturating_sub(MARGIN));
    let (a1, b1) = ((y1 + MARGIN).min(h), (x1 + MARGIN).min(w));
    let (ch, cw) = (a1 - a0, b1 - b0);
    let plane = size * size;
    let mut img = vec![0f32; 3 * plane];
    let mut msk = vec![0f32; plane];
    for i in 0..size {
        let y = a0 + sym(i, ch);
        for j in 0..size {
            let p = y * w + b0 + sym(j, cw);
            for c in 0..3 {
                img[c * plane + i * size + j] = rgb8[p * 3 + c] as f32 / 255.0;
            }
            msk[i * size + j] = (hole[p] != 0) as u8 as f32;
        }
    }
    let f = lama.run(size, img, msk)?;
    for y in y0..y1 {
        for x in x0..x1 {
            if hole[y * w + x] != 0 {
                let (i, j) = (y - a0, x - b0);
                for c in 0..3 {
                    out.rgb[(y * w + x) * 3 + c] = f[c * plane + i * size + j].clamp(0.0, 1.0);
                }
                out.alpha[y * w + x] = 1.0;
            }
        }
    }
    Ok(())
}

/// Fills object `o` (its pixels: `in_object` inside its box) in one pass: from a crop with its own
/// size of picture around it, scaled down to a big tile when larger and the fill scaled back up,
/// with the crop's grain added where it was scaled, and a soft edge FEATHER px wide.
fn fill_object(lama: &Lama, w: usize, h: usize, rgb8: &[u8], in_object: &[bool], out: &mut Filled, o: objects::Object) -> Result<(), String> {
    let c = objects::crop(o, w, h);
    let (ch, cw) = (c.y1 - c.y0, c.x1 - c.x0);
    let long = ch.max(cw);
    let (size, k) = if long <= SMALL { (SMALL, 1.0) } else if long <= BIG { (BIG, 1.0) } else { (BIG, BIG as f32 / long as f32) };
    let (dh, dw) = (((ch as f32 * k).round() as usize).clamp(1, size), ((cw as f32 * k).round() as usize).clamp(1, size));
    // The crop's colour planes and mask, then scaled to dh x dw.
    let planes: Vec<Vec<f32>> = (0..3)
        .map(|ch_| (c.y0..c.y1).flat_map(|y| (c.x0..c.x1).map(move |x| rgb8[(y * w + x) * 3 + ch_] as f32 / 255.0)).collect())
        .collect();
    let mask: Vec<f32> = (c.y0..c.y1).flat_map(|y| (c.x0..c.x1).map(move |x| in_object[y * w + x] as u8 as f32)).collect();
    let (small, small_mask) = if k < 1.0 {
        let p: Vec<Vec<f32>> = planes.iter().map(|p| objects::shrink(p, cw, ch, dw, dh)).collect();
        // Any part of the object in a scaled pixel makes it hole.
        let m = objects::shrink(&mask, cw, ch, dw, dh).into_iter().map(|v| (v > 0.0) as u8 as f32).collect();
        (p, m)
    } else {
        (planes.clone(), mask.clone())
    };
    // Mirrored out to the tile, as the dust tiles are.
    let plane = size * size;
    let mut img = vec![0f32; 3 * plane];
    let mut msk = vec![0f32; plane];
    for i in 0..size {
        let y = sym(i, dh);
        for j in 0..size {
            let x = sym(j, dw);
            for ch_ in 0..3 {
                img[ch_ * plane + i * size + j] = small[ch_][y * dw + x];
            }
            msk[i * size + j] = small_mask[y * dw + x];
        }
    }
    let f = lama.run(size, img, msk)?;
    let fill: Vec<Vec<f32>> = (0..3).map(|ch_| (0..dh).flat_map(|y| (0..dw).map(move |x| (y, x))).map(|(y, x)| f[ch_ * plane + y * size + x]).collect()).collect();
    // The region written: the object's box and the soft edge around it, within the crop.
    let f_ = objects::FEATHER;
    let (ry0, ry1, rx0, rx1) = (o.y0.saturating_sub(f_).max(c.y0), (o.y1 + f_).min(c.y1), o.x0.saturating_sub(f_).max(c.x0), (o.x1 + f_).min(c.x1));
    let (rh, rw) = (ry1 - ry0, rx1 - rx0);
    // Grain: where the fill was scaled up it lacks the film's finest structure (what a blur at
    // the scale lost removes). Synthesized, not copied (copies carry bits of signs and edges):
    // noise with that same high-pass, as strong as the grain in the flattest parts around the
    // object. FILMSCAN_NO_GRAIN=1 leaves it out (for comparing).
    let grain: Option<Vec<Vec<f32>>> = (k < 1.0 && std::env::var_os("FILMSCAN_NO_GRAIN").is_none()).then(|| {
        let r = (1.0 / k).ceil() as usize;
        let hp: Vec<Vec<f32>> = planes.iter().map(|p| p.iter().zip(objects::blur(p, cw, ch, r)).map(|(a, b)| a - b).collect()).collect();
        let strength = objects::grain_strength(&hp, &mask, cw, ch);
        let mut rng = objects::Rng::new(0x5eed ^ ((o.y0 as u64) << 20) ^ o.x0 as u64);
        (0..3)
            .map(|c_| {
                let n: Vec<f32> = (0..rh * rw).map(|_| rng.normal()).collect();
                let nb = objects::blur(&n, rw, rh, r);
                let hn: Vec<f32> = n.iter().zip(nb).map(|(a, b)| a - b).collect();
                let sd = (hn.iter().map(|v| v * v).sum::<f32>() / hn.len().max(1) as f32).sqrt().max(1e-6);
                hn.into_iter().map(|v| v / sd * strength[c_]).collect()
            })
            .collect()
    });
    let inside: Vec<bool> = (ry0..ry1).flat_map(|y| (rx0..rx1).map(move |x| in_object[y * w + x])).collect();
    let dist = objects::near(&inside, rw, rh, f_);
    for y in ry0..ry1 {
        for x in rx0..rx1 {
            let q = (y - ry0) * rw + (x - rx0);
            let d = dist[q] as usize;
            if d > f_ {
                continue;
            }
            let a = if d == 0 { 1.0 } else { (f_ + 1 - d) as f32 / (f_ + 1) as f32 };
            let p = y * w + x;
            if out.alpha[p] >= a {
                continue;
            }
            let (cy, cx) = (y - c.y0, x - c.x0);
            let (sy, sx) = ((cy as f32 + 0.5) * dh as f32 / ch as f32 - 0.5, (cx as f32 + 0.5) * dw as f32 / cw as f32 - 0.5);
            for c_ in 0..3 {
                let mut v = objects::sample(&fill[c_], dw, dh, sy, sx);
                if let Some(g) = &grain {
                    v += g[c_][q];
                }
                out.rgb[p * 3 + c_] = v.clamp(0.0, 1.0);
            }
            out.alpha[p] = a;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_padding_matches_numpy_symmetric() {
        // np.pad([0, 1, 2], (0, 7), "symmetric") → 0 1 2 2 1 0 0 1 2 2
        let v: Vec<usize> = (0..10).map(|i| sym(i, 3)).collect();
        assert_eq!(v, [0, 1, 2, 2, 1, 0, 0, 1, 2, 2]);
    }

    #[test]
    fn sparse_dust_gets_small_tiles_dense_gets_big() {
        let (w, h) = (2000, 1500);
        let mut hole = vec![0u8; w * h];
        // One speck in the first big cell: one small tile.
        hole[100 * w + 100] = 1;
        // Specks all over the second big cell (x 704..1408): one big tile.
        for y in (0..704).step_by(100) {
            for x in (704..1408).step_by(100) {
                hole[y * w + x] = 1;
            }
        }
        let jobs = plan(w, h, &hole);
        assert_eq!(jobs.iter().filter(|j| j.0 == SMALL).count(), 1);
        assert_eq!(jobs.iter().filter(|j| j.0 == BIG).count(), 1);
        assert_eq!(jobs.iter().find(|j| j.0 == BIG).unwrap().1, (0, 704, 704, 1408));
    }
}
