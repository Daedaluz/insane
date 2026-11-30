//! usage: bigtif <color.u16> <ir.u16> <w> <h> <scale> <out.tif>: the passes enlarged into a large RGBI scan.
use filmscan_core::{ops::Plane, pipeline, tiff};
fn load(p: &str) -> Vec<u16> { std::fs::read(p).unwrap().chunks_exact(2).map(|c| u16::from_ne_bytes([c[0], c[1]])).collect() }
fn up(p: &Plane, k: usize) -> Plane { let (w, h) = (p.w * k, p.h * k); let mut o = Plane::new(w, h); for y in 0..h { for x in 0..w { o.px[y * w + x] = p.px[(y / k) * p.w + x / k]; } } o }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (w, h, k): (usize, usize, usize) = (a[3].parse().unwrap(), a[4].parse().unwrap(), a[5].parse().unwrap());
    let d = pipeline::develop(&pipeline::Passes { width: w, height: h, color: load(&a[1]), infrared: Some(load(&a[2])) }, &Default::default());
    let (r, g, b, ir) = (up(&d.red, k), up(&d.green, k), up(&d.blue, k), up(d.infrared.as_ref().unwrap(), k));
    tiff::write(std::path::Path::new(&a[6]), &tiff::Rgbi { red: &r, green: &g, blue: &b, extra: vec![("Infrared", &ir)], icc: None, dpi: 7200.0, description: None, meta: Default::default() }).unwrap();
}
