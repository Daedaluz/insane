//! usage: scoremask <scored.tif> <sensitivity> <out.f32> [expand]: the mask the plug-in makes
//! from the scan's Dust score (hard, grown as Film Scan asks for LaMa), as raw float32 for
//! lama_fill.py; prints how much of the frame it covers.
use filmscan_core::{dust, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let sens: f32 = a[2].parse().unwrap();
    let expand: usize = a.get(4).and_then(|v| v.parse().ok()).unwrap_or(1);
    let k = 3 + r.extra_names.iter().position(|n| n == "Dust score").expect("a Dust score channel");
    let s = dust::MaskSettings { sensitivity: sens, ..dust::MaskSettings::for_dpi(r.dpi.unwrap_or(1800.0)) };
    let m = dust::score_mask(&r.plane(k), &s, expand);
    let bytes: Vec<u8> = m.px.iter().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(&a[3], bytes).unwrap();
    println!("mask covers {:.2}% of the frame", dust::coverage(&m) * 100.0);
}
