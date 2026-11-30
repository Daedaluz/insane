//! Runs the dust-mask algorithm natively on a raw little-endian `f32` image (one channel, 0..1).
//!
//! usage: run_raw <in.f32> <width> <height> <out.f32> [sensitivity size grow]
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("usage: run_raw <in.f32> <width> <height> <out.f32> [sensitivity size grow]");
        std::process::exit(2);
    }
    let (w, h): (usize, usize) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let bytes = std::fs::read(&a[1]).unwrap();
    let mut img: Vec<f32> = bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    assert_eq!(img.len(), w * h, "size mismatch");
    let json = format!(
        r#"{{"sensitivity": {}, "size": {}, "grow": {}}}"#,
        a.get(5).map_or("70", String::as_str),
        a.get(6).map_or("12", String::as_str),
        a.get(7).map_or("2", String::as_str)
    );
    let p = photocraft_dust_mask::params_from_json(json.as_bytes());
    let mut scratch = vec![0f32; photocraft_dust_mask::mask::scratch_len(w, h, &p)];
    let t = Instant::now();
    photocraft_dust_mask::mask::dust_mask(&mut img, w, h, &p, &mut scratch);
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    let covered = img.iter().filter(|&&v| v >= 0.5).count();
    println!("{p:?}: {ms:.0} ms native, {:.3}% of pixels masked", 100.0 * covered as f64 / (w * h) as f64);
    let out: Vec<u8> = img.iter().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(&a[4], out).unwrap();
}
