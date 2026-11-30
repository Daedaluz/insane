//! usage: irlook <scan.tif> <out.ppm>: the infrared, small, with its histogram's percentiles.
use filmscan_core::{align, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap_or(0);
    let ir = align::bin(&r.plane(k), 8);
    let mut v = ir.px.clone();
    v.sort_by(|a, b| a.total_cmp(b));
    let q = |f: f64| v[((v.len() - 1) as f64 * f) as usize];
    println!("{}x{}: p1 {:.3} p5 {:.3} p10 {:.3} p25 {:.3} p50 {:.3} p75 {:.3} p95 {:.3} p99 {:.3}", ir.w, ir.h, q(0.01), q(0.05), q(0.1), q(0.25), q(0.5), q(0.75), q(0.95), q(0.99));
    let mut out = format!("P5\n{} {}\n255\n", ir.w, ir.h).into_bytes();
    out.extend(ir.px.iter().map(|x| (x.clamp(0.0, 1.0) * 255.0) as u8));
    std::fs::write(&a[2], out).unwrap();
    println!("frame: {:?}", filmscan_core::frame::detect(&r.plane(k)));
}
