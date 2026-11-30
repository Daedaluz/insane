//! usage: irmask <scan.tif> <out.ppm> <cx> <cy> <size> <sensitivity>: infrared (stretched) | red | mask on infrared.
use filmscan_core::{dust, ops::Plane, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap();
    let (cx, cy, c, sens): (usize, usize, usize, f32) = (a[3].parse().unwrap(), a[4].parse().unwrap(), a[5].parse().unwrap(), a[6].parse().unwrap());
    let w = r.width;
    let (red, ir) = (r.plane(0), r.plane(k));
    let st = dust::MaskSettings { sensitivity: sens, ..dust::MaskSettings::for_dpi(7200.0) };
    println!("{st:?}");
    let m = dust::lama_mask(&ir, &st, 1);
    let g = |p: &Plane, x: usize, y: usize| p.px[y * w + x];
    let mut v: Vec<f32> = Vec::new();
    for y in cy - c / 2..cy + c / 2 { for x in cx - c / 2..cx + c / 2 { v.push(g(&ir, x, y)); } }
    let mut s = v.clone(); s.sort_by(|a, b| a.total_cmp(b));
    let (lo, hi) = (s[s.len() / 100], s[s.len() * 99 / 100]);
    println!("infrared in the crop: 1% {lo:.3}, median {:.3}, 99% {hi:.3}", s[s.len() / 2]);
    let cw = 3 * c + 8;
    let mut img = Vec::new();
    for y in cy - c / 2..cy + c / 2 { for col in 0..3 { for x in cx - c / 2..cx + c / 2 {
        let i8 = (((g(&ir, x, y) - lo) / (hi - lo)).clamp(0.0, 1.0) * 255.0) as u8;
        let px = match col {
            0 => [i8, i8, i8],
            1 => { let v = (g(&red, x, y) * 255.0) as u8; [v, v, v] }
            _ => if g(&m, x, y) >= 0.5 { [0, 255, 0] } else { [i8, i8, i8] },
        };
        img.extend_from_slice(&px);
    } if col < 2 { for _ in 0..4 { img.extend_from_slice(&[255, 0, 0]) } } } }
    let mut out = format!("P6\n{cw} {c}\n255\n").into_bytes(); out.extend(img);
    std::fs::write(&a[2], out).unwrap();
}
