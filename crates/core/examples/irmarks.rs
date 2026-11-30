//! usage: irmarks <scored.tif> <out-prefix> <sensitivity> [cx cy size]: the cleaned infrared
//! (stretched) with the specks from the Dust score marked in green: <prefix>-all.ppm (2× smaller,
//! or full size with FULL=1)
//! and, with a centre and size, <prefix>-crop.ppm at full size.
use filmscan_core::{align, dust, frame, ops::Plane, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let sens: f32 = a[3].parse().unwrap();
    let pos = |n: &str| 3 + r.extra_names.iter().position(|x| x == n).unwrap_or_else(|| panic!("no {n} channel"));
    let (ir, score) = (r.plane(pos("Infrared")), r.plane(pos("Dust score")));
    let dpi = r.dpi.unwrap_or(1800.0);
    let m = dust::score_mask(&score, &dust::MaskSettings { sensitivity: sens, ..dust::MaskSettings::for_dpi(dpi) }, 1);
    // Stretch the infrared from what the picture spans (the mount left out).
    let mut v: Vec<f32> = match frame::detect(&ir) {
        Some(f) => {
            let (x, y, w, h, _) = f.crop_rect();
            let (x, y) = (x.max(0) as usize, y.max(0) as usize);
            (y..(y + h as usize).min(r.height)).flat_map(|yy| (x..(x + w as usize).min(r.width)).map(move |xx| (xx, yy))).map(|(xx, yy)| ir.px[yy * r.width + xx]).collect()
        }
        None => ir.px.clone(),
    };
    v.sort_by(|a, b| a.total_cmp(b));
    // Around the film's own level: the median, from 8 spreads below it to 3 above (so faint
    // specks show as clearly as in a close-up).
    let med = v[v.len() / 2];
    let mut dev: Vec<f32> = v.iter().map(|x| (x - med).abs()).collect();
    dev.sort_by(|a, b| a.total_cmp(b));
    let spread = 1.4826 * dev[dev.len() / 2];
    let (lo, hi) = (med - 8.0 * spread, med + 3.0 * spread);
    let marks = |p: &Plane, q: &Plane| -> Vec<u8> {
        p.px.iter().zip(&q.px).flat_map(|(&i, &mk)| {
            let g = ((i - lo) / (hi - lo)).clamp(0.0, 1.0) * 255.0;
            let t = mk.clamp(0.0, 1.0) * 0.55;
            [(g * (1.0 - t)) as u8, (g * (1.0 - t) + 255.0 * t) as u8, (g * (1.0 - t)) as u8]
        }).collect()
    };
    // FULL=1: the whole frame at full size instead of 2× smaller.
    let k = if std::env::var("FULL").is_ok() { 1 } else { 2 };
    let (bi, bm) = (align::bin(&ir, k), align::bin(&m, k));
    let mut out = format!("P6\n{} {}\n255\n", bi.w, bi.h).into_bytes();
    out.extend(marks(&bi, &bm));
    std::fs::write(format!("{}-all.ppm", a[2]), out).unwrap();
    if a.len() >= 7 {
        // Full size: the infrared alone | with the marks, stretched to the patch itself.
        let (cx, cy, c): (usize, usize, usize) = (a[4].parse().unwrap(), a[5].parse().unwrap(), a[6].parse().unwrap());
        let (x0, y0) = (cx.saturating_sub(c / 2), cy.saturating_sub(c / 2));
        let crop = |p: &Plane| Plane { w: c, h: c, px: (y0..y0 + c).flat_map(|y| (x0..x0 + c).map(move |x| (x, y))).map(|(x, y)| p.px[y.min(p.h - 1) * p.w + x.min(p.w - 1)]).collect() };
        let (ci, cm) = (crop(&ir), crop(&m));
        let mut v = ci.px.clone();
        v.sort_by(|a, b| a.total_cmp(b));
        let (lo, hi) = (v[v.len() / 200], v[v.len() - 1 - v.len() / 200]);
        let px = |i: f32, mk: f32| {
            let g = ((i - lo) / (hi - lo)).clamp(0.0, 1.0) * 255.0;
            if mk >= 0.5 { [(g * 0.35) as u8, (g * 0.35 + 255.0 * 0.65) as u8, (g * 0.35) as u8] } else { [g as u8; 3] }
        };
        let gap = 6;
        let mut out = format!("P6\n{} {c}\n255\n", 2 * c + gap).into_bytes();
        for y in 0..c {
            for x in 0..c { out.extend(px(ci.px[y * c + x], 0.0)); }
            for _ in 0..gap { out.extend([255u8, 255, 255]); }
            for x in 0..c { out.extend(px(ci.px[y * c + x], cm.px[y * c + x])); }
        }
        std::fs::write(format!("{}-crop.ppm", a[2]), out).unwrap();
    }
}
