//! usage: expcheck <scan.tif> <exposure %>: clipping and the suggested exposure for a saved scan.
use filmscan_core::{exposure, frame, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let cur: u32 = a[2].parse().unwrap();
    let k = r.extra_names.iter().position(|n| n == "Infrared").map(|i| 3 + i);
    let area = k.and_then(|k| frame::detect(&r.plane(k))).map(|f| {
        let (x, y, w, h, _) = f.crop_rect();
        (x.max(0) as usize, y.max(0) as usize, w as usize, h as usize)
    });
    let c = exposure::check(&r.plane(0), &r.plane(1), &r.plane(2), 2.2, area);
    println!("area {area:?}: {c:?}; too bright: {}; suggest {}%", c.too_bright(), c.suggest(cur, 100, 400));
}
