//! big-lama (LaMa's FFC ResNet generator) in Burn, with its weights from the TorchScript
//! `big-lama.pt` under their own names.
//!
//! As loaded, every batch norm is folded into the convolution(s) feeding it (the activations
//! before normalising reach ~2e5, past f16's 65504; after it, ~3e3), and the network runs in the
//! device's float type (f16 here). The Fourier units' rfft2/irfft2 (orthonormal) are matrix
//! products with cos/sin tables, made per spatial size, so one set of weights serves any tile
//! size (a multiple of 8).

use std::collections::HashMap;
use std::sync::Mutex;

use burn::prelude::*;
use burn::tensor::activation::{relu, sigmoid};
use burn::tensor::module::{conv_transpose2d, conv2d};
use burn::tensor::ops::{ConvOptions, ConvTransposeOptions};

use crate::torchscript::Tensor as Raw;

const EPS: f32 = 1e-5;

/// The weights as read, by name.
pub type Weights = HashMap<String, Raw>;

fn get<'a>(w: &'a Weights, name: &str) -> Result<&'a Raw, String> {
    w.get(name).ok_or_else(|| format!("big-lama.pt has no {name}"))
}

/// A batch norm as a per-channel scale and shift.
fn bn(w: &Weights, p: &str) -> Result<(Vec<f32>, Vec<f32>), String> {
    let (g, b, m, v) = (get(w, &format!("{p}.weight"))?, get(w, &format!("{p}.bias"))?, get(w, &format!("{p}.running_mean"))?, get(w, &format!("{p}.running_var"))?);
    let s: Vec<f32> = g.data.iter().zip(&v.data).map(|(g, v)| g / (v + EPS).sqrt()).collect();
    let t = b.data.iter().zip(&m.data).zip(&s).map(|((b, m), s)| b - m * s).collect();
    Ok((s, t))
}

/// A conv weight [out, in, k, k] with each output channel scaled.
fn scaled(raw: &Raw, s: &[f32]) -> Raw {
    let per = raw.data.len() / raw.shape[0];
    Raw { shape: raw.shape.clone(), data: raw.data.iter().enumerate().map(|(i, v)| v * s[i / per]).collect() }
}

/// A 1x1 conv over interleaved (re, im) channels, weight [2c, 2c, 1, 1] and bias [2c], reordered
/// to take and give all real parts first, then all imaginary ones.
fn deinterleave(w: &Raw, b: &[f32]) -> (Raw, Vec<f32>) {
    let n = w.shape[0];
    let c = n / 2;
    let from = |j: usize| if j < c { 2 * j } else { 2 * (j - c) + 1 };
    let data = (0..n * n).map(|i| w.data[from(i / n) * n + from(i % n)]).collect();
    (Raw { shape: w.shape.clone(), data }, (0..n).map(|j| b[from(j)]).collect())
}

fn t4(r: &Raw, d: &Device) -> Tensor<4> {
    let s = [r.shape[0], r.shape[1], r.shape[2], r.shape[3]];
    Tensor::from_data(TensorData::new(r.data.clone(), s).convert::<burn::tensor::f16>(), d)
}

fn t1(v: Vec<f32>, d: &Device) -> Tensor<1> {
    let n = v.len();
    Tensor::from_data(TensorData::new(v, [n]).convert::<burn::tensor::f16>(), d)
}

fn opts(stride: usize) -> ConvOptions<2> {
    ConvOptions::new([stride, stride], [0, 0], [1, 1], 1)
}

/// Reflection padding by `p`, as gathers of rows and columns (faster in Burn than its Reflect
/// pad here); the index tables are made once per size.
fn rpad(x: Tensor<4>, p: usize) -> Tensor<4> {
    if p == 0 {
        return x;
    }
    let [_, _, h, w] = x.dims();
    let device = x.device();
    let (iy, ix) = (reflect_index(h, p, &device), reflect_index(w, p, &device));
    x.select(2, iy).select(3, ix)
}

fn reflect_index(n: usize, p: usize, d: &Device) -> Tensor<1, Int> {
    thread_local! {
        static CACHE: std::cell::RefCell<HashMap<(usize, usize), Tensor<1, Int>>> = Default::default();
    }
    CACHE.with(|c| {
        c.borrow_mut()
            .entry((n, p))
            .or_insert_with(|| {
                let v: Vec<i32> = (0..n + 2 * p).map(|i| (i as i64 - p as i64).unsigned_abs() as usize).map(|j| if j < n { j } else { 2 * (n - 1) - j } as i32).collect();
                Tensor::from_data(TensorData::new(v, [n + 2 * p]), d)
            })
            .clone()
    })
}

/// rfft2 / irfft2 (orthonormal) over the last two axes of an `h` x `w` map, as matmuls.
struct Fourier {
    cw: Tensor<4>,
    sw: Tensor<4>,
    ch: Tensor<4>,
    sh: Tensor<4>,
    icw: Tensor<4>,
    isw: Tensor<4>,
}

impl Fourier {
    fn new(h: usize, w: usize, d: &Device) -> Self {
        let kw = w / 2 + 1;
        let s = 1.0 / ((h * w) as f64).sqrt();
        let pi2 = 2.0 * std::f64::consts::PI;
        let table = |rows: usize, cols: usize, f: &dyn Fn(usize, usize) -> f64| -> Tensor<4> {
            let v: Vec<f32> = (0..rows * cols).map(|i| f(i / cols, i % cols) as f32).collect();
            Tensor::from_data(TensorData::new(v, [1, 1, rows, cols]).convert::<burn::tensor::f16>(), d)
        };
        let coef = |k: usize| if k == 0 || (w % 2 == 0 && k == w / 2) { 1.0 } else { 2.0 };
        let aw = |x: usize, k: usize| pi2 * (x * k) as f64 / w as f64;
        let ah = |a: usize, b: usize| pi2 * (a * b) as f64 / h as f64;
        Fourier {
            cw: table(w, kw, &|x, k| aw(x, k).cos() * s),
            sw: table(w, kw, &|x, k| -aw(x, k).sin() * s),
            ch: table(h, h, &|a, b| ah(a, b).cos()),
            sh: table(h, h, &|a, b| ah(a, b).sin()),
            icw: table(kw, w, &|k, x| aw(x, k).cos() * coef(k) * s),
            isw: table(kw, w, &|k, x| -aw(x, k).sin() * coef(k) * s),
        }
    }
}

/// A Fourier unit: the spectrum's (re, im) per channel through a 1x1 conv, BN and ReLU. The
/// conv's channels, interleaved in big-lama (re0, im0, re1, …), are reordered at load to all real
/// parts then all imaginary ones, so the spectrum is two halves joined and split, not interleaved.
struct FourierUnit {
    w: Tensor<4>,
    b: Tensor<1>,
}

impl FourierUnit {
    fn forward(&self, x: Tensor<4>, f: &Fourier) -> Tensor<4> {
        let [n, c, h, _] = x.dims();
        let (ar, ai) = (x.clone().matmul(f.cw.clone()), x.matmul(f.sw.clone()));
        let yr = f.ch.clone().matmul(ar.clone()) + f.sh.clone().matmul(ai.clone());
        let yi = f.ch.clone().matmul(ai) - f.sh.clone().matmul(ar);
        let _ = (n, h);
        let y = relu(conv2d(Tensor::cat(vec![yr, yi], 1), self.w.clone(), Some(self.b.clone()), opts(1)));
        let (yr, yi) = (y.clone().narrow(1, 0, c), y.narrow(1, c, c));
        let zr = f.ch.clone().matmul(yr.clone()) - f.sh.clone().matmul(yi.clone());
        let zi = f.ch.clone().matmul(yi) + f.sh.clone().matmul(yr);
        zr.matmul(f.icw.clone()) + zi.matmul(f.isw.clone())
    }
}

/// The global branch's spectral transform: 1x1 conv + BN + ReLU, the Fourier unit added, 1x1
/// conv (scaled by the block's global BN).
struct Spectral {
    w1: Tensor<4>,
    b1: Tensor<1>,
    fu: FourierUnit,
    w2: Tensor<4>,
}

/// One FFC + BN + ReLU with a local and a global part (in the residual blocks).
struct Ffc {
    /// local ← local, local ← global (side by side would be one conv, but two are faster in
    /// Burn), global ← local; the BN shifts on the l2l and l2g convs.
    l2l: Tensor<4>,
    g2l: Tensor<4>,
    l2g: Tensor<4>,
    bl: Tensor<1>,
    bg: Tensor<1>,
    g2g: Spectral,
}

impl Ffc {
    fn load(w: &Weights, p: &str, d: &Device) -> Result<Self, String> {
        let (sl, tl) = bn(w, &format!("{p}.bn_l"))?;
        let (sg, tg) = bn(w, &format!("{p}.bn_g"))?;
        let f = format!("{p}.ffc");
        let g = format!("{f}.convg2g");
        let (s1, t1_) = bn(w, &format!("{g}.conv1.1"))?;
        let (sf, tf) = bn(w, &format!("{g}.fu.bn"))?;
        Ok(Ffc {
            l2l: t4(&scaled(get(w, &format!("{f}.convl2l.weight"))?, &sl), d),
            g2l: t4(&scaled(get(w, &format!("{f}.convg2l.weight"))?, &sl), d),
            l2g: t4(&scaled(get(w, &format!("{f}.convl2g.weight"))?, &sg), d),
            bl: t1(tl, d),
            bg: t1(tg, d),
            g2g: Spectral {
                w1: t4(&scaled(get(w, &format!("{g}.conv1.0.weight"))?, &s1), d),
                b1: t1(t1_, d),
                fu: {
                    let (wr, br) = deinterleave(&scaled(get(w, &format!("{g}.fu.conv_layer.weight"))?, &sf), &tf);
                    FourierUnit { w: t4(&wr, d), b: t1(br, d) }
                },
                w2: t4(&scaled(get(w, &format!("{g}.conv2.weight"))?, &sg), d),
            },
        })
    }

    fn forward(&self, l: Tensor<4>, g: Tensor<4>, f: &Fourier) -> (Tensor<4>, Tensor<4>) {
        let (lp, gp) = (rpad(l.clone(), 1), rpad(g.clone(), 1));
        let lo = conv2d(lp.clone(), self.l2l.clone(), Some(self.bl.clone()), opts(1)) + conv2d(gp, self.g2l.clone(), None, opts(1));
        let x = relu(conv2d(g, self.g2g.w1.clone(), Some(self.g2g.b1.clone()), opts(1)));
        let spectral = conv2d(x.clone() + self.g2g.fu.forward(x, f), self.g2g.w2.clone(), None, opts(1));
        let go = conv2d(lp, self.l2g.clone(), Some(self.bg.clone()), opts(1)) + spectral;
        (relu(lo), relu(go))
    }
}

/// A conv (reflect-padded, folded BN) + ReLU of the encoder.
struct Down {
    w: Tensor<4>,
    b: Tensor<1>,
    stride: usize,
    pad: usize,
}

impl Down {
    fn forward(&self, x: Tensor<4>) -> Tensor<4> {
        relu(conv2d(rpad(x, self.pad), self.w.clone(), Some(self.b.clone()), opts(self.stride)))
    }
}

/// A transposed conv (folded BN) + ReLU of the decoder.
struct Up {
    w: Tensor<4>,
    b: Tensor<1>,
}

/// big-lama on a device.
pub struct Lama {
    enc: [Down; 3],
    /// The encoder's last conv: a local and a global output.
    down_l: Down,
    down_g: Down,
    blocks: Vec<[Ffc; 2]>,
    up: [Up; 3],
    out_w: Tensor<4>,
    out_b: Tensor<1>,
    fourier: Mutex<HashMap<(usize, usize), std::sync::Arc<Fourier>>>,
    device: Device,
}

impl Lama {
    pub fn load(w: &Weights, d: &Device) -> Result<Self, String> {
        let p = |i: usize| format!("generator.model.{i}");
        let down = |i: usize, branch: &str, bn_: &str, stride: usize, pad: usize| -> Result<Down, String> {
            let (s, t) = bn(w, &format!("{}.{bn_}", p(i)))?;
            Ok(Down { w: t4(&scaled(get(w, &format!("{}.ffc.{branch}.weight", p(i)))?, &s), d), b: t1(t, d), stride, pad })
        };
        let up = |i: usize| -> Result<Up, String> {
            // Transposed conv weights are [in, out, k, k]: the BN scales the second axis.
            let (s, t) = bn(w, &p(i + 1))?;
            let raw = get(w, &format!("{}.weight", p(i)))?;
            let bias = get(w, &format!("{}.bias", p(i)))?;
            let (cin, cout, k) = (raw.shape[0], raw.shape[1], raw.shape[2] * raw.shape[3]);
            let data = (0..cin * cout * k).map(|j| raw.data[j] * s[(j / k) % cout]).collect();
            let b = bias.data.iter().zip(&s).zip(&t).map(|((b, s), t)| b * s + t).collect();
            Ok(Up { w: t4(&Raw { shape: raw.shape.clone(), data }, d), b: t1(b, d) })
        };
        let blocks = (5..=22)
            .map(|i| Ok([Ffc::load(w, &format!("{}.conv1", p(i)), d)?, Ffc::load(w, &format!("{}.conv2", p(i)), d)?]))
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Lama {
            enc: [down(1, "convl2l", "bn_l", 1, 0)?, down(2, "convl2l", "bn_l", 2, 1)?, down(3, "convl2l", "bn_l", 2, 1)?],
            down_l: down(4, "convl2l", "bn_l", 2, 1)?,
            down_g: down(4, "convl2g", "bn_g", 2, 1)?,
            blocks,
            up: [up(24)?, up(27)?, up(30)?],
            out_w: t4(get(w, &format!("{}.weight", p(34)))?, d),
            out_b: t1(get(w, &format!("{}.bias", p(34)))?.data.clone(), d),
            fourier: Mutex::new(HashMap::new()),
            device: d.clone(),
        })
    }

    /// Fills `img` (n x 3 x h x w, 0..1) where `mask` (n x 1 x h x w) is 1; h, w multiples of 8.
    pub fn forward(&self, img: Tensor<4>, mask: Tensor<4>) -> Tensor<4> {
        let [_, _, h, w] = img.dims();
        let f = self.fourier.lock().unwrap().entry((h / 8, w / 8)).or_insert_with(|| std::sync::Arc::new(Fourier::new(h / 8, w / 8, &self.device))).clone();
        let keep = mask.clone().neg() + 1.0;
        let x = Tensor::cat(vec![img.clone() * keep.clone(), mask.clone()], 1);
        let x = rpad(x, 3);
        let x = self.enc.iter().fold(x, |x, c| c.forward(x));
        let (mut l, mut g) = (self.down_l.forward(x.clone()), self.down_g.forward(x));
        for [a, b] in &self.blocks {
            let (l1, g1) = a.forward(l.clone(), g.clone(), &f);
            let (l2, g2) = b.forward(l1, g1, &f);
            l = l + l2;
            g = g + g2;
        }
        let mut x = Tensor::cat(vec![l, g], 1);
        for u in &self.up {
            x = relu(conv_transpose2d(x, u.w.clone(), Some(u.b.clone()), ConvTransposeOptions::new([2, 2], [1, 1], [1, 1], [1, 1], 1)));
        }
        let out = sigmoid(conv2d(rpad(x, 3), self.out_w.clone(), Some(self.out_b.clone()), opts(1)));
        mask * out + keep * img
    }
}
