//! usage: realign <in.tif> <out.tif>: aligns the Infrared channel of a saved scan to its colour
//! again (with the current method) and writes a copy; RGB, profile, names and dpi are kept.
use filmscan_core::{align, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").expect("an Infrared channel");
    let (red, green, blue, ir) = (r.plane(0), r.plane(1), r.plane(2), r.plane(k));
    let mut lin = red.clone();
    for v in lin.px.iter_mut() { *v = v.powf(2.2); }
    let m = align::measure(&lin, &ir);
    let (dx, dy) = m.transform.apply(r.width as f64 / 2.0, r.height as f64 / 2.0);
    println!("correction at the centre: {:+.1}, {:+.1} px ({} of {} tiles, map: {})", dx - r.width as f64 / 2.0, dy - r.height as f64 / 2.0, m.tiles_used, m.tiles_total, m.field.is_some());
    let fixed = align::apply(&ir, &m);
    let others: Vec<(String, filmscan_core::ops::Plane)> = r.extra_names.iter().enumerate().filter(|(i, _)| 3 + i != k).map(|(i, n)| (n.clone(), r.plane(3 + i))).collect();
    let mut extra: Vec<(&str, &filmscan_core::ops::Plane)> = vec![("Infrared", &fixed)];
    extra.extend(others.iter().map(|(n, p)| (n.as_str(), p)));
    let desc = r.description.clone().map(|d| format!("{d}; infrared realigned"));
    tiff::write(std::path::Path::new(&a[2]), &tiff::Rgbi { red: &red, green: &green, blue: &blue, extra, icc: r.icc.as_deref(), dpi: r.dpi.unwrap_or(7200.0), description: desc, meta: r.meta.clone() }).unwrap();
    println!("wrote {}", a[2]);
}
