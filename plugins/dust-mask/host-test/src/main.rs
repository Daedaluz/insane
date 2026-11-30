//! Runs the dust-mask plug-in through PhotoCraft's plug-in host on one channel, as
//! `plugin.run` does on a targeted alpha channel: 16-bit gray surface in, mask out.
//!
//! usage: dust-mask-host-test <plugin.wasm> <in.f32> <width> <height> <out.f32> [sensitivity size grow]
use std::time::Instant;

use photocraft_color::{ColorMode, PixelFormat, SampleType};
use photocraft_geom::Rect;
use photocraft_plugins::{Limits, Plugin};
use photocraft_raster::Surface;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 6 {
        eprintln!("usage: dust-mask-host-test <plugin.wasm> <in.f32> <width> <height> <out.f32> [sensitivity size grow]");
        std::process::exit(2);
    }
    let wasm = std::fs::read(&a[1]).expect("plugin");
    let (w, h): (i32, i32) = (a[3].parse().unwrap(), a[4].parse().unwrap());
    let bytes = std::fs::read(&a[2]).expect("input");
    let px: Vec<f32> = bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    assert_eq!(px.len(), (w * h) as usize);

    // An alpha channel of a 16-bit document.
    let mut s = Surface::new(PixelFormat { mode: ColorMode::Grayscale, sample: SampleType::U16, alpha: false });
    s.write_region(Rect::new(0, 0, w, h), &px);

    let t = Instant::now();
    let plugin = Plugin::load(&wasm, Limits::default()).expect("load");
    println!("loaded in {:.0} ms: {:?}", t.elapsed().as_secs_f64() * 1e3, plugin.manifest().name);

    let mut params = serde_json::Map::new();
    for (i, key) in ["sensitivity", "size", "grow"].iter().enumerate() {
        if let Some(v) = a.get(6 + i) {
            params.insert((*key).into(), serde_json::json!(v.parse::<f64>().unwrap()));
        }
    }
    let t = Instant::now();
    let out = plugin.apply(&s, Rect::new(0, 0, w, h), None, &serde_json::Value::Object(params)).expect("apply");
    println!("applied {w}x{h} ({:.1} MP) in {:.0} ms", (w as f64 * h as f64) / 1e6, t.elapsed().as_secs_f64() * 1e3);

    let m = out.read_region(Rect::new(0, 0, w, h));
    let covered = m.iter().filter(|&&v| v >= 0.5).count();
    println!("{:.3}% of pixels masked", 100.0 * covered as f64 / m.len() as f64);
    let bytes: Vec<u8> = m.iter().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(&a[5], bytes).expect("output");
}
