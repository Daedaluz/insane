//! usage: rgbshift <scan.tif>: how far the green and blue sit from the red, on a 7 × 7 grid
//! (full-size px, from 2× binned tiles; peak height in brackets).
use filmscan_core::{align, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let red = align::bin(&r.plane(0), 2);
    for (name, k) in [("green", 1), ("blue", 2)] {
        let c = align::bin(&r.plane(k), 2);
        println!("{name} − red:");
        for row in align::tile_shifts(&red, &c, 7, 256).chunks(7) {
            println!("  {}", row.iter().map(|(_, _, dx, dy, pk)| format!("{:+5.1},{:+5.1} ({pk:.2})", dx * 2.0, dy * 2.0)).collect::<Vec<_>>().join(" "));
        }
    }
}
