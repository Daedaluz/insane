//! usage: specks <scan.tif>: after aligning the infrared (affine, and with the displacement map),
//! how far each dust speck's centre in the infrared is from the same speck in the red.
use filmscan_core::{align, dust, ops::Plane, tiff};
fn centroid(p: &Plane, bg: &Plane, x0: usize, y0: usize, r: usize) -> Option<(f64, f64, f64)> {
    let (mut sw, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for y in y0.saturating_sub(r)..(y0 + r).min(p.h) { for x in x0.saturating_sub(r)..(x0 + r).min(p.w) {
        let i = y * p.w + x;
        let d = (bg.px[i] - p.px[i]).max(0.0) as f64;
        sw += d; sx += d * x as f64; sy += d * y as f64;
    } }
    (sw > 0.0).then(|| (sx / sw, sy / sw, sw))
}
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let r = tiff::read_raw16(std::path::Path::new(&path)).unwrap();
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap_or(0);
    let (mut red, ir) = (r.plane(0), r.plane(k));
    for v in red.px.iter_mut() { *v = v.powf(2.2); }
    let m = align::measure(&red, &ir);
    let red_bg = filmscan_core::ops::gaussian(&red, 12.0);
    for (name, al) in [("affine", align::Alignment { field: None, ..m.clone() }), ("displacement map", m.clone())] {
        let a = align::apply(&ir, &al);
        let a_bg = filmscan_core::ops::gaussian(&a, 12.0);
        let mask = dust::lama_mask(&a, &dust::MaskSettings { sensitivity: 60.0, ..dust::MaskSettings::for_dpi(7200.0) }, 0);
        // Small compact specks: sample mask pixels on a coarse lattice, one speck per 300 px cell.
        let mut offs = Vec::new();
        let cell = 300;
        for cy in (cell..a.h - cell).step_by(cell) { for cx in (cell..a.w - cell).step_by(cell) {
            let mut best: Option<(usize, usize, f32)> = None;
            for y in cy..cy + cell { for x in cx..cx + cell {
                let i = y * a.w + x;
                if mask.px[i] >= 0.5 { let d = a_bg.px[i] - a.px[i]; if best.is_none_or(|b| d > b.2) { best = Some((x, y, d)); } }
            } }
            let Some((x, y, _)) = best else { continue };
            let (Some((ix, iy, iw)), Some((rx, ry, rw))) = (centroid(&a, &a_bg, x, y, 10), centroid(&red, &red_bg, x, y, 10)) else { continue };
            if iw < 2.0 || rw < 2.0 { continue }
            offs.push((x, y, ix - rx, iy - ry));
        } }
        let mut dx: Vec<f64> = offs.iter().map(|o| o.2).collect();
        let mut dy: Vec<f64> = offs.iter().map(|o| o.3).collect();
        dx.sort_by(|a, b| a.total_cmp(b)); dy.sort_by(|a, b| a.total_cmp(b));
        let q = |v: &[f64], f: f64| v[((v.len() - 1) as f64 * f) as usize];
        println!("{name}: {} specks; infrared − red offset: x median {:+.2} (middle half {:+.2}..{:+.2}), y median {:+.2} (middle half {:+.2}..{:+.2})",
            offs.len(), q(&dx, 0.5), q(&dx, 0.25), q(&dx, 0.75), q(&dy, 0.5), q(&dy, 0.25), q(&dy, 0.75));
        // by region: thirds of the frame
        for (ry, label) in [(0..a.h / 3, "top"), (a.h / 3..2 * a.h / 3, "middle"), (2 * a.h / 3..a.h, "bottom")] {
            let sel: Vec<_> = offs.iter().filter(|o| ry.contains(&o.1)).collect();
            if sel.is_empty() { continue }
            let mx = sel.iter().map(|o| o.2).sum::<f64>() / sel.len() as f64;
            let my = sel.iter().map(|o| o.3).sum::<f64>() / sel.len() as f64;
            println!("   {label:6}: {} specks, mean offset {mx:+.2}, {my:+.2}", sel.len());
        }
    }
}
