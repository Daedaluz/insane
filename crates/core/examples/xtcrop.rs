//! usage: xtcrop <scan.tif> <dpi> <out.ppm> <cx> <cy> <size> <sensitivity>: a full-size crop:
//! the colour | the corrected infrared (stretched) | the mask over it.
use filmscan_core::{crosstalk, dust, frame, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let dpi: f64 = a[2].parse().unwrap();
    let (cx, cy, c, sens): (usize, usize, usize, f32) = (a[4].parse().unwrap(), a[5].parse().unwrap(), a[6].parse().unwrap(), a[7].parse().unwrap());
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap();
    let ir = r.plane(k);
    let mut lin = r.plane(0);
    for v in lin.px.iter_mut() { *v = v.powf(2.2); }
    let f = frame::detect(&ir).unwrap();
    let (x, y, w, h, _) = f.crop_rect();
    let area = (x.max(0) as usize + 8, y.max(0) as usize + 8, w as usize - 16, h as usize - 16);
    let (fixed, _) = crosstalk::remove(&ir, &lin, area, (dpi / 1800.0) as f32).unwrap();
    let m = dust::lama_mask(&fixed, &dust::MaskSettings { sensitivity: sens, ..dust::MaskSettings::for_dpi(dpi) }, 1);
    let (rp, gp, bp) = (r.plane(0), r.plane(1), r.plane(2));
    let w = r.width;
    let mut out = format!("P6\n{} {c}\n255\n", 3 * c + 8).into_bytes();
    for yy in cy - c / 2..cy + c / 2 {
        for col in 0..3 {
            for xx in cx - c / 2..cx + c / 2 {
                let i = yy * w + xx;
                let v = (((fixed.px[i] - 0.6) / 0.4).clamp(0.0, 1.0) * 255.0) as u8;
                out.extend_from_slice(&match col {
                    0 => [(rp.px[i] * 255.0) as u8, (gp.px[i] * 255.0) as u8, (bp.px[i] * 255.0) as u8],
                    1 => [v, v, v],
                    _ => if m.px[i] >= 0.5 { [0, 255, 0] } else { [v, v, v] },
                });
            }
            if col < 2 { for _ in 0..4 { out.extend_from_slice(&[255, 0, 0]); } }
        }
    }
    std::fs::write(&a[3], out).unwrap();
}
