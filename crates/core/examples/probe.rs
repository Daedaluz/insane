//! usage: probe <scan.tif> <dpi> <x0> <y0> <x1> <y1>: the marks (at the lowest threshold) that
//! touch a window, with their size, scores and the line test's measurements. The scan's
//! infrared must be as scanned.
use filmscan_core::{crosstalk, detect, frame, tiff};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = tiff::read_raw16(std::path::Path::new(&a[1])).unwrap();
    let dpi: f64 = a[2].parse().unwrap();
    let win: Vec<usize> = a[3..7].iter().map(|v| v.parse().unwrap()).collect();
    let scale = (dpi / 1800.0) as f32;
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").unwrap();
    let ir = r.plane(k);
    let mut lin = r.plane(0);
    for v in lin.px.iter_mut() { *v = v.powf(2.2); }
    let f = frame::detect(&ir).unwrap();
    let (x, y, w, h, _) = f.crop_rect();
    let inset = (8.0 * scale).round() as i64;
    let area = ((x + inset).max(0) as usize, (y + inset).max(0) as usize, (w - 2 * inset) as usize, (h - 2 * inset) as usize);
    let (u, _) = crosstalk::ratio(&ir, &lin, area, scale).unwrap();
    let s = detect::score(&u, area, scale);
    let wd = r.width;
    let inside = |j: usize| { let (xx, yy) = (j % wd, j / wd); xx >= win[0] && xx < win[2] && yy >= win[1] && yy < win[3] };
    let mut best = (0.0f32, 0usize);
    for yy in win[1]..win[3] { for xx in win[0]..win[2] { let i = yy * wd + xx; if s.blob.px[i] > best.0 { best = (s.blob.px[i], i); } } }
    println!("window: highest blob score {:.1} at {},{}; pixel score there {:.1}; u {:.3}", best.0, best.1 % wd, best.1 / wd, s.pixel.px[best.1], u.px[best.1]);
    for c in detect::components(&s, detect::high_for(100.0), detect::LOW) {
        if !c.iter().any(|&j| inside(j)) { continue; }
        let maxb = c.iter().map(|&j| s.blob.px[j]).fold(0.0f32, f32::max);
        let (xs, ys): (Vec<usize>, Vec<usize>) = c.iter().map(|&j| (j % wd, j / wd)).unzip();
        let (m, line) = detect::line_measure(&c, &lin, &ir, scale);
        println!("mark of {} px, x {}..{}, y {}..{}, max score {:.1} (needs {:.0} at 90): line test {:?} -> {}", c.len(), xs.iter().min().unwrap(), xs.iter().max().unwrap(), ys.iter().min().unwrap(), ys.iter().max().unwrap(), maxb, detect::high_for(90.0), m.map(|m| m.map(|v| (v * 1000.0).round() / 1000.0)), if line { "dropped as picture" } else { "kept" });
    }
}
