//! usage: xtcmp <scan.tif> <dpi> <out.ppm> [sensitivity…]: dust masks without and with the
//! picture taken out of the infrared: coverage, and a picture (top: before, bottom: after) at
//! the first sensitivity, the mask in green over the red, 2× smaller.
use filmscan_core::{align, crosstalk, dust, frame, ops::Plane, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let dpi: f64 = a[2].parse().unwrap();
    let sens: Vec<f32> = a[4..].iter().map(|s| s.parse().unwrap()).collect();
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap();
    let (ir, red) = (r.plane(k), r.plane(0));
    let mut lin = red.clone();
    for v in lin.px.iter_mut() { *v = v.powf(2.2); }
    let f = frame::detect(&ir).unwrap();
    let (x, y, w, h, _) = f.crop_rect();
    let inset = 8usize;
    let area = (x.max(0) as usize + inset, y.max(0) as usize + inset, w as usize - 2 * inset, h as usize - 2 * inset);
    let t = std::time::Instant::now();
    let (fixed, curve) = crosstalk::remove(&ir, &lin, area, (dpi / 1800.0) as f32).unwrap();
    println!("corrected in {:.2} s; curve (every 8th bin): {:?}", t.elapsed().as_secs_f32(), curve.factor.iter().step_by(8).map(|v| (v * 100.0).round() / 100.0).collect::<Vec<_>>());
    let cover = |m: &Plane| {
        let (mut n, mut on) = (0, 0);
        for yy in area.1..area.1 + area.3 { for xx in area.0..area.0 + area.2 { n += 1; if m.px[yy * m.w + xx] >= 0.5 { on += 1; } } }
        on as f64 / n as f64 * 100.0
    };
    let mut first = None;
    for &s in &sens {
        let st = dust::MaskSettings { sensitivity: s, ..dust::MaskSettings::for_dpi(dpi) };
        let (m0, m1) = (dust::lama_mask(&ir, &st, 1), dust::lama_mask(&fixed, &st, 1));
        println!("sensitivity {s}: before {:.2}%, after {:.2}%", cover(&m0), cover(&m1));
        if first.is_none() { first = Some((m0, m1)); }
    }
    let (m0, m1) = first.unwrap();
    let (b0, b1, rb) = (align::bin(&m0, 2), align::bin(&m1, 2), align::bin(&red, 2));
    let (bw, bh) = (rb.w, rb.h);
    let mut out = format!("P6\n{bw} {}\n255\n", bh * 2 + 6).into_bytes();
    for (row, m) in [(0, &b0), (1, &b1)] {
        for yy in 0..bh { for xx in 0..bw {
            let i = yy * bw + xx;
            let g = (rb.px[i] * 200.0) as u8;
            out.extend_from_slice(&if m.px[i] > 0.2 { [0, 255, 0] } else { [g, g, g] });
        } }
        if row == 0 { for _ in 0..bw * 6 { out.extend_from_slice(&[255, 0, 0]); } }
    }
    std::fs::write(&a[3], out).unwrap();
}
