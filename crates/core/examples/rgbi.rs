//! Raw colour + IR passes (from the sane `scan` example) -> aligned RGBI TIFF.
//! usage: rgbi <color.u16> <ir.u16> <width> <height> <dpi> <out.tif> [profile.icc]
use filmscan_core::{align, ops, tiff};

fn load(path: &str, w: usize, h: usize) -> Vec<ops::Plane> {
    let b = std::fs::read(path).unwrap();
    let v: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_ne_bytes([c[0], c[1]])).collect();
    ops::planes_from_u16(w, h, 3, &v)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (w, h): (usize, usize) = (a[3].parse().unwrap(), a[4].parse().unwrap());
    let dpi: f64 = a[5].parse().unwrap();
    let mut c = load(&a[1], w, h);
    let i = load(&a[2], w, h);
    // The infrared comes in all three channels: average them (less noise).
    let mut ir = ops::Plane::new(w, h);
    for k in 0..w * h {
        ir.px[k] = (i[0].px[k] + i[1].px[k] + i[2].px[k]) / 3.0;
    }
    let t = std::time::Instant::now();
    let al = align::measure(&c[0], &ir);
    println!("alignment {:?} ({} of {} tiles, rms {:.2} px) in {:.0} ms", al.transform, al.tiles_used, al.tiles_total, al.residual, t.elapsed().as_secs_f64() * 1e3);
    let mut ir = align::warp(&ir, al.transform);
    for p in c.iter_mut() {
        p.rotate180();
        p.encode_gamma(2.2);
    }
    ir.rotate180();
    let icc = a.get(7).map(|p| std::fs::read(p).unwrap());
    let t = std::time::Instant::now();
    tiff::write(std::path::Path::new(&a[6]), &tiff::Rgbi {
        red: &c[0], green: &c[1], blue: &c[2],
        extra: vec![("Infrared", &ir)],
        icc: icc.as_deref(), dpi,
        description: Some("RGB gamma 2.2; Infrared linear, aligned to the colour pass".into()),
        meta: Default::default(),
    }).unwrap();
    println!("wrote {} in {:.0} ms", a[6], t.elapsed().as_secs_f64() * 1e3);
}
