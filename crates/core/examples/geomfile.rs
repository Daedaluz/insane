//! usage: geomfile <file.tif>: turns, mirrors and crops the file, timing each and checking the channels.
use filmscan_core::{frame::Frame, tiff::{self, Geometry}};
fn main() {
    let p = std::path::PathBuf::from(std::env::args().nth(1).unwrap());
    let r = tiff::read_raw16(&p).unwrap();
    let (w, h) = (r.width, r.height);
    let ir_before = r.plane(3);
    for g in [Geometry::Rotate(1), Geometry::Flip { horizontal: true }, Geometry::Flip { horizontal: false }, Geometry::Rotate(3), Geometry::Flip { horizontal: true }, Geometry::Flip { horizontal: false }] {
        let t = std::time::Instant::now();
        let (nw, nh) = tiff::transform_file(&p, g).unwrap();
        println!("{g:?}: {nw}x{nh} in {:.1} s", t.elapsed().as_secs_f32());
    }
    let r2 = tiff::read_raw16(&p).unwrap();
    let back = r2.plane(3);
    let same = ir_before.px.iter().zip(&back.px).all(|(a, b)| (a - b).abs() < 1e-6);
    println!("after a full cycle: {}x{}, names {:?}, infrared identical: {same}", r2.width, r2.height, r2.extra_names);
    let t = std::time::Instant::now();
    let f = Frame { cx: w as f64 / 2.0, cy: h as f64 / 2.0, w: w as f64 * 0.9, h: h as f64 * 0.9, angle: 1.2 };
    let (nw, nh) = tiff::transform_file(&p, Geometry::Crop(f)).unwrap();
    println!("crop with a 1.2° turn: {nw}x{nh} in {:.1} s; description {:?}", t.elapsed().as_secs_f32(), tiff::read_raw16(&p).unwrap().description);
}
