//! usage: cleanir <in.tif> <out.tif>: writes a copy of a saved scan as new scans are: the
//! picture taken out of its infrared and a "Dust score" channel added; RGB, profile, names,
//! metadata and dpi are kept. The input's infrared must be as scanned (not already corrected).
use filmscan_core::{crosstalk, detect, frame, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    if r.description.as_deref().is_some_and(|d| d.contains("picture taken out of the infrared")) {
        eprintln!("{}: its infrared is already corrected", a[1]);
        std::process::exit(1);
    }
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").expect("an Infrared channel");
    let (red, green, blue, ir) = (r.plane(0), r.plane(1), r.plane(2), r.plane(k));
    let mut lin = red.clone();
    for v in lin.px.iter_mut() { *v = v.powf(2.2); }
    let dpi = r.dpi.unwrap_or(1800.0);
    let scale = (dpi / 1800.0) as f32;
    let f = frame::detect(&ir).expect("the picture's frame");
    let (x, y, w, h, _) = f.crop_rect();
    let inset = (8.0 * scale).round() as i64;
    let area = ((x + inset).max(0) as usize, (y + inset).max(0) as usize, (w - 2 * inset).max(1) as usize, (h - 2 * inset).max(1) as usize);
    let t = std::time::Instant::now();
    let score = detect::dust_score(&ir, &lin, area, scale).expect("a fit");
    let (fixed, curve) = crosstalk::remove(&ir, &lin, area, scale).expect("a fit");
    println!("under the darkest parts {:.0}% of the infrared came through; dust score in {:.1} s", curve.factor[0] * 100.0, t.elapsed().as_secs_f32());
    let others: Vec<(String, filmscan_core::ops::Plane)> =
        r.extra_names.iter().enumerate().filter(|(i, n)| 3 + i != k && n.as_str() != "Dust score").map(|(i, n)| (n.clone(), r.plane(3 + i))).collect();
    let mut extra: Vec<(&str, &filmscan_core::ops::Plane)> = vec![("Infrared", &fixed), ("Dust score", &score)];
    extra.extend(others.iter().map(|(n, p)| (n.as_str(), p)));
    let desc = Some(format!("{}; picture taken out of the infrared; dust score", r.description.clone().unwrap_or_default()));
    tiff::write(std::path::Path::new(&a[2]), &tiff::Rgbi { red: &red, green: &green, blue: &blue, extra, icc: r.icc.as_deref(), dpi, description: desc, meta: r.meta.clone() }).unwrap();
    println!("wrote {}", a[2]);
}
