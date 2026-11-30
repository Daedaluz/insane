//! usage: crosstalk <scan.tif>: how the infrared follows the picture: the median infrared for
//! each band of red (linear), inside the picture.
use filmscan_core::{frame, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap();
    let ir = r.plane(k);
    let f = frame::detect(&ir).unwrap();
    let (x0, y0, w, h, _) = f.crop_rect();
    let (x0, y0) = (x0.max(0) as usize + 20, y0.max(0) as usize + 20);
    let (x1, y1) = ((x0 + w as usize - 40).min(r.width), (y0 + h as usize - 40).min(r.height));
    for (name, c) in [("red", 0), ("green", 1), ("blue", 2)] {
        let p = r.plane(c);
        let mut bins: Vec<Vec<f32>> = vec![Vec::new(); 20];
        for y in y0..y1 { for x in x0..x1 {
            let i = y * r.width + x;
            let v = p.px[i].powf(2.2);
            bins[((v * 20.0) as usize).min(19)].push(ir.px[i]);
        } }
        println!("{name} (linear) → infrared median [count]:");
        for (b, v) in bins.iter_mut().enumerate() {
            if v.len() < 200 { continue; }
            v.sort_by(|a, b| a.total_cmp(b));
            println!("  {:.2}–{:.2}: {:.3} (p10 {:.3}, p90 {:.3}) [{}]", b as f32 / 20.0, (b + 1) as f32 / 20.0, v[v.len() / 2], v[v.len() / 10], v[v.len() * 9 / 10], v.len());
        }
    }
}
