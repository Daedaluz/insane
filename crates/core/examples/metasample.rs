//! usage: metasample <out.tif>: a small RGB TIFF with scanner metadata, for checking what other
//! programs read from it.
use filmscan_core::{ops::Plane, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let p = Plane { w: 64, h: 48, px: vec![0.5; 64 * 48] };
    let meta = tiff::Meta { make: Some("Plustek".into()), model: Some("OpticFilm 8200i".into()), scanned: Some("2026:11:30 08:07:18".into()) };
    tiff::write(std::path::Path::new(&a[1]), &tiff::Rgbi { red: &p, green: &p, blue: &p, extra: vec![("Infrared", &p)], icc: None, dpi: 1800.0, description: Some("test".into()), meta }).unwrap();
}
