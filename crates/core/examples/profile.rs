//! usage: profile <scan.tif>: the infrared's offset from the red down two columns (binned 4×, tiles 128).
use filmscan_core::{align, tiff};
fn main() {
    let p = std::env::args().nth(1).unwrap();
    let r = tiff::read_raw16(std::path::Path::new(&p)).unwrap();
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap_or(0);
    let (mut red, ir) = (r.plane(0), r.plane(k));
    for v in red.px.iter_mut() { *v = v.powf(2.2); }
    let (rb, ib) = (align::bin(&red, 4), align::bin(&ir, 4));
    let s = align::tile_shifts(&rb, &ib, 19, 128);
    // rows of 19 tiles; print every row for 4 columns
    for (j, row) in s.chunks(19).enumerate() {
        let y = row[0].1 * 4.0;
        let cols: Vec<String> = [2usize, 7, 11, 16].iter().map(|&i| { let (_, _, dx, dy, pk) = row[i]; if pk >= 0.06 { format!("{:+5.1},{:+5.1} ({pk:.2})", dx * 4.0, dy * 4.0) } else { format!("   weak ({pk:.2})   ") } }).collect();
        println!("row {j:2} y {y:5.0}: {}", cols.join("  "));
    }
    println!("x of the columns: {:?}", [2usize, 7, 11, 16].iter().map(|&i| (s[i].0 * 4.0) as i64).collect::<Vec<_>>());
}
