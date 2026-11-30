//! usage: frame <color.u16> <ir.u16> <w> <h>: develops and prints the detected frame (infrared and colour).
use filmscan_core::{frame, ops, pipeline};
fn load(p: &str) -> Vec<u16> { std::fs::read(p).unwrap().chunks_exact(2).map(|c| u16::from_ne_bytes([c[0], c[1]])).collect() }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (w, h): (usize, usize) = (a[3].parse().unwrap(), a[4].parse().unwrap());
    let d = pipeline::develop(&pipeline::Passes { width: w, height: h, color: load(&a[1]), infrared: Some(load(&a[2])) }, &Default::default());
    println!("image {}x{}", d.red.w, d.red.h);
    println!("from infrared: {:?}", frame::detect(d.infrared.as_ref().unwrap()));
    let mut lum = ops::Plane::new(d.red.w, d.red.h);
    for i in 0..lum.px.len() { lum.px[i] = (d.red.px[i] + d.green.px[i] + d.blue.px[i]) / 3.0; }
    println!("from colour:   {:?}", frame::detect(&lum));
}
