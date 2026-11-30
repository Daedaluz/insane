//! usage: pair <scan.tif> <out.ppm>: red | infrared side by side, 8× smaller, for a quick look.
use filmscan_core::{align, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap_or(0);
    let (red, ir) = (align::bin(&r.plane(0), 8), align::bin(&r.plane(k), 8));
    let (w, h) = (red.w, red.h);
    let mut out = format!("P5\n{} {}\n255\n", w * 2 + 4, h).into_bytes();
    for y in 0..h {
        for x in 0..w * 2 + 4 {
            let v = if x < w { red.px[y * w + x] } else if x >= w + 4 { ir.px[y * w + x - w - 4] } else { 1.0 };
            out.push((v.clamp(0.0, 1.0) * 255.0) as u8);
        }
    }
    std::fs::write(&a[2], out).unwrap();
}
