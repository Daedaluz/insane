//! usage: detcmp <scan.tif> <dpi> <out-prefix> <sensitivity>... : the current finder (picture
//! taken out, closing in the plug-in) against noise-relative detection: coverage and speck
//! counts per sensitivity, and pictures at the first one: <prefix>-all.ppm (2× smaller; top
//! current, bottom new) and <prefix>-crop.ppm (full size, an asphalt patch: infrared | current | new).
use filmscan_core::{align, crosstalk, detect, dust, frame, ops::Plane, tiff};
fn components(m: &Plane) -> usize {
    let (w, h) = (m.w, m.h);
    let mut seen = vec![false; w * h];
    let mut n = 0;
    for i in 0..w * h {
        if m.px[i] < 0.5 || seen[i] { continue; }
        n += 1;
        let mut st = vec![i];
        seen[i] = true;
        while let Some(j) = st.pop() {
            let (x, y) = ((j % w) as isize, (j / w) as isize);
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
                let (xx, yy) = (x + dx, y + dy);
                if xx < 0 || yy < 0 || xx >= w as isize || yy >= h as isize { continue; }
                let k = yy as usize * w + xx as usize;
                if !seen[k] && m.px[k] >= 0.5 { seen[k] = true; st.push(k); }
            }
        }
    }
    n
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let dpi: f64 = a[2].parse().unwrap();
    let scale = (dpi / 1800.0) as f32;
    let sens: Vec<f32> = a[4..].iter().map(|s| s.parse().unwrap()).collect();
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap();
    let (ir, red) = (r.plane(k), r.plane(0));
    let mut lin = red.clone();
    for v in lin.px.iter_mut() { *v = v.powf(2.2); }
    let f = frame::detect(&ir).unwrap();
    let (x, y, w, h, _) = f.crop_rect();
    let inset = (8.0 * scale).round() as i64;
    let area = ((x + inset).max(0) as usize, (y + inset).max(0) as usize, (w - 2 * inset) as usize, (h - 2 * inset) as usize);
    let (old_ir, _) = crosstalk::remove(&ir, &lin, area, scale).unwrap();
    let t = std::time::Instant::now();
    let (u, _) = crosstalk::ratio(&ir, &lin, area, scale).unwrap();
    let s = detect::score(&u, area, scale);
    println!("score in {:.2} s", t.elapsed().as_secs_f32());
    let cover = |m: &Plane| {
        let (mut n, mut on) = (0, 0);
        for yy in area.1..area.1 + area.3 { for xx in area.0..area.0 + area.2 { n += 1; if m.px[yy * m.w + xx] >= 0.5 { on += 1; } } }
        on as f64 / n as f64 * 100.0
    };
    let grow = ((2.0 * scale).round() as usize).max(1);
    let t = std::time::Instant::now();
    let channel = detect::score_channel(&s, &lin, &ir, scale);
    println!("score channel in {:.2} s", t.elapsed().as_secs_f32());
    let mut first = None;
    for &sv in &sens {
        let old = dust::lama_mask(&old_ir, &dust::MaskSettings { sensitivity: sv, ..dust::MaskSettings::for_dpi(dpi) }, 1);
        let hi = detect::high_for(sv);
        let new = detect::mask(&s, hi, detect::LOW, grow, if std::env::var("NO_EDGES").is_ok() { None } else { Some((&lin, &ir)) }, scale);
        let via = dust::score_mask(&channel, &dust::MaskSettings { sensitivity: sv, ..dust::MaskSettings::for_dpi(dpi) }, 0);
        println!("  through the channel and the plug-in's score mode: {:.2}% ({} marks)", cover(&via), components(&via));
        println!("sensitivity {sv}: current {:.2}% ({} marks), new {:.2}% ({} marks)", cover(&old), components(&old), cover(&new), components(&new));
        if first.is_none() { first = Some((old, new)); }
    }
    let (old, new) = first.unwrap();
    let (bo, bn, rb) = (align::bin(&old, 2), align::bin(&new, 2), align::bin(&red, 2));
    let (bw, bh) = (rb.w, rb.h);
    let mut out = format!("P6\n{bw} {}\n255\n", bh * 2 + 6).into_bytes();
    for (row, m) in [(0, &bo), (1, &bn)] {
        for i in 0..bw * bh { let g = (rb.px[i] * 200.0) as u8; out.extend_from_slice(&if m.px[i] > 0.2 { [0, 255, 0] } else { [g, g, g] }); }
        if row == 0 { for _ in 0..bw * 6 { out.extend_from_slice(&[255, 0, 0]); } }
    }
    std::fs::write(format!("{}-all.ppm", a[3]), out).unwrap();
    let (cx, cy, c) = ((1100.0 * scale) as usize, (1300.0 * scale) as usize, 400usize);
    let wd = r.width;
    let mut out = format!("P6\n{} {c}\n255\n", 3 * c + 8).into_bytes();
    for yy in cy - c / 2..cy + c / 2 {
        for col in 0..3 {
            for xx in cx - c / 2..cx + c / 2 {
                let i = yy * wd + xx;
                let v = (((u.px[i] - 0.7) / 0.35).clamp(0.0, 1.0) * 255.0) as u8;
                let m = match col { 1 => old.px[i], 2 => new.px[i], _ => 0.0 };
                out.extend_from_slice(&if m >= 0.5 { [0, 255, 0] } else { [v, v, v] });
            }
            if col < 2 { for _ in 0..4 { out.extend_from_slice(&[255, 0, 0]); } }
        }
    }
    std::fs::write(format!("{}-crop.ppm", a[3]), out).unwrap();
}
