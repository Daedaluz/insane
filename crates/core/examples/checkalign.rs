//! usage: checkalign <scan.tif> [crop.png]: measures and corrects the Infrared against the red,
//! then shows what is left on a 5 × 5 grid (binned 4×, where tiles match clearly).
use filmscan_core::{align, tiff};
fn grid(red: &filmscan_core::ops::Plane, ir: &filmscan_core::ops::Plane, title: &str) {
    let (rb, ib) = (align::bin(red, 4), align::bin(ir, 4));
    let s = align::tile_shifts(&rb, &ib, 5, 256);
    println!("{title} (full-size px):");
    for row in s.chunks(5) {
        println!("  {}", row.iter().map(|(_, _, dx, dy, pk)| format!("{:+5.1},{:+5.1} ({pk:.2})", dx * 4.0, dy * 4.0)).collect::<Vec<_>>().join(" "));
    }
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap_or(0);
    let (mut red, ir) = (r.plane(0), r.plane(k));
    for v in red.px.iter_mut() { *v = v.powf(2.2); }
    grid(&red, &ir, "before");
    let t = std::time::Instant::now();
    let m = align::measure(&red, &ir);
    println!("measured {:?} ({} of {} tiles, rms {:.2} px) in {:.1} s", m.transform, m.tiles_used, m.tiles_total, m.residual, t.elapsed().as_secs_f32());
    println!("displacement map: {}", m.field.as_ref().map(|f| format!("{} × {} nodes every {:.0} px", f.nx, f.ny, f.step)).unwrap_or_else(|| "none".into()));
    let fixed = align::apply(&ir, &m);
    grid(&red, &fixed, "after");
    if let Some(out) = a.get(2) {
        // A crop around the darkest infrared speck: red | infrared before | after.
        let (w, _) = (red.w, red.h);
        let mut best = (f32::MAX, 0usize);
        for (i, v) in fixed.px.iter().enumerate() { let (x, y) = (i % w, i / w); if x > 1500 && x < w - 1500 && y > 1500 && y < red.h - 1500 && *v < best.0 { best = (*v, i); } }
        let (cx, cy) = (best.1 % w, best.1 / w);
        let c = 120usize;
        let crop = |p: &filmscan_core::ops::Plane| -> Vec<f32> { let mut v = Vec::new(); for y in cy - c..cy + c { for x in cx - c..cx + c { v.push(p.px[y * w + x]); } } let mx = v.iter().cloned().fold(0.0f32, f32::max).max(1e-3); v.iter().map(|x| x / mx).collect() };
        let parts = [crop(&red), crop(&ir), crop(&fixed)];
        let s = 2 * c;
        let mut img = image_bytes(s * 3 + 8, s);
        for (n, p) in parts.iter().enumerate() { for y in 0..s { for x in 0..s { let v = (p[y * s + x].powf(1.0 / 2.2) * 255.0) as u8; let o = (y * (s * 3 + 8) + n * (s + 4) + x) * 3; img[o..o + 3].copy_from_slice(&[v, v, v]); } } }
        std::fs::write(out, ppm(s * 3 + 8, s, &img)).unwrap();
        println!("crop at {cx},{cy} written");
    }
}
fn image_bytes(w: usize, h: usize) -> Vec<u8> { vec![255u8; w * h * 3] }
fn ppm(w: usize, h: usize, px: &[u8]) -> Vec<u8> { let mut v = format!("P6\n{w} {h}\n255\n").into_bytes(); v.extend_from_slice(px); v }
