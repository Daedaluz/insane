//! usage: smoothcmp <scan.tif> <out-prefix>: dust masks without and with the smoothing, on the
//! dark and light parts of the film, how many separate specks, and crops.
use filmscan_core::{ops::Plane, tiff};
use photocraft_dust_mask::mask;
fn run(ir: &Plane, sens: f32, smooth: bool) -> Plane {
    let mut p = photocraft_dust_mask::params(sens, 24, 8, true, 1);
    if !smooth { p.smooth = 0; }
    let mut b = ir.px.clone();
    let mut s = vec![0f32; mask::scratch_len(ir.w, ir.h, &p)];
    mask::dust_mask(&mut b, ir.w, ir.h, &p, &mut s);
    Plane { w: ir.w, h: ir.h, px: b }
}
fn specks(m: &Plane) -> usize {
    let (w, h) = (m.w, m.h);
    let mut seen = vec![false; w * h];
    let mut n = 0;
    let mut st = Vec::new();
    for i in 0..w * h { if m.px[i] >= 0.5 && !seen[i] { n += 1; seen[i] = true; st.push(i);
        while let Some(j) = st.pop() { let (x, y) = (j % w, j / w);
            for (dx, dy) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)] { let (xx, yy) = (x as i64 + dx, y as i64 + dy);
                if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h { let k = yy as usize * w + xx as usize; if m.px[k] >= 0.5 && !seen[k] { seen[k] = true; st.push(k); } } } } } }
    n
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap();
    let (w, h) = (r.width, r.height);
    let mut red = r.plane(0);
    for v in red.px.iter_mut() { *v = v.powf(2.2); }
    let ir = r.plane(k);
    let list: Vec<f32> = std::env::var("SENS").ok().map(|s| s.split(",").map(|x| x.parse().unwrap()).collect()).unwrap_or(vec![70.0, 85.0]);
    let pick: f32 = std::env::var("CROP_SENS").ok().map(|s| s.parse().unwrap()).unwrap_or(85.0);
    for sens in list {
        let (m0, m1) = (run(&ir, sens, false), run(&ir, sens, true));
        let (mut d0, mut d1, mut l0, mut l1, mut nd, mut nl) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
        for i in 0..w * h { if ir.px[i] <= 0.25 { continue } let dark = red.px[i] < 0.04;
            if dark { nd += 1; d0 += (m0.px[i] >= 0.5) as u64; d1 += (m1.px[i] >= 0.5) as u64 } else { nl += 1; l0 += (m0.px[i] >= 0.5) as u64; l1 += (m1.px[i] >= 0.5) as u64 } }
        println!("sensitivity {sens}: dark film {:.2}% -> {:.2}% marked, light film {:.2}% -> {:.2}%; separate marks {} -> {}",
            100.0 * d0 as f64 / nd as f64, 100.0 * d1 as f64 / nd as f64, 100.0 * l0 as f64 / nl as f64, 100.0 * l1 as f64 / nl as f64, specks(&m0), specks(&m1));
        if sens == pick {
            for (name, cx, cy) in [("shadow", 2300usize, 5000usize), ("light", 6500, 4300)] {
                let c = 700usize;
                let mut s: Vec<f32> = Vec::new();
                for y in cy - c / 2..cy + c / 2 { for x in cx - c / 2..cx + c / 2 { s.push(ir.px[y * w + x]); } }
                s.sort_by(|a, b| a.total_cmp(b));
                let (lo, hi) = (s[s.len() / 100], s[s.len() * 99 / 100]);
                let cw = 3 * c + 8;
                let mut img = Vec::new();
                for y in cy - c / 2..cy + c / 2 { for col in 0..3 { for x in cx - c / 2..cx + c / 2 { let i = y * w + x;
                    let g = (((ir.px[i] - lo) / (hi - lo)).clamp(0.0, 1.0) * 255.0) as u8;
                    let on = match col { 1 => m0.px[i] >= 0.5, 2 => m1.px[i] >= 0.5, _ => false };
                    img.extend_from_slice(&if on { [0u8, 255, 0] } else { [g, g, g] }); }
                    if col < 2 { for _ in 0..4 { img.extend_from_slice(&[255, 0, 0]) } } } }
                let mut out = format!("P6\n{cw} {c}\n255\n").into_bytes(); out.extend(img);
                std::fs::write(format!("{}-{name}.ppm", a[2]), out).unwrap();
            }
        }
    }
}
