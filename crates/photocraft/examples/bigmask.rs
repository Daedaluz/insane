//! usage: bigmask <color.u16> <ir.u16> <w> <h> <scale> <out.tif>: a large scan (the passes enlarged
//! `scale` times), the mask rebuilt in tiles; times it, compares with Film Scan's own mask.
use filmscan_core::{dust, ops::Plane, pipeline, tiff};
use filmscan_photocraft::{Base, MaskSource, PhotoCraft};
fn load(p: &str) -> Vec<u16> { std::fs::read(p).unwrap().chunks_exact(2).map(|c| u16::from_ne_bytes([c[0], c[1]])).collect() }
fn up(p: &Plane, k: usize) -> Plane {
    let (w, h) = (p.w * k, p.h * k);
    let mut o = Plane::new(w, h);
    for y in 0..h { for x in 0..w { o.px[y * w + x] = p.px[(y / k) * p.w + x / k]; } }
    o
}
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let (w, h, k): (usize, usize, usize) = (a[3].parse().unwrap(), a[4].parse().unwrap(), a[5].parse().unwrap());
    let d = pipeline::develop(&pipeline::Passes { width: w, height: h, color: load(&a[1]), infrared: Some(load(&a[2])) }, &Default::default());
    let (r, g, b, ir) = (up(&d.red, k), up(&d.green, k), up(&d.blue, k), up(d.infrared.as_ref().unwrap(), k));
    let out = std::path::Path::new(&a[6]);
    let t = std::time::Instant::now();
    tiff::write(out, &tiff::Rgbi { red: &r, green: &g, blue: &b, extra: vec![("Infrared", &ir)], icc: None, dpi: 7200.0, description: None, meta: Default::default() }).map_err(|e| e.to_string())?;
    println!("wrote {}x{} in {:.1} s", r.w, r.h, t.elapsed().as_secs_f32());
    let mut pc = PhotoCraft::connect_or_launch()?;
    println!("PhotoCraft on port {}", pc.port());
    let t = std::time::Instant::now();
    let doc = pc.open(out)?;
    println!("opened in {:.1} s", t.elapsed().as_secs_f32());
    let s = dust::MaskSettings::for_dpi(7200.0);
    let t = std::time::Instant::now();
    let id = pc.rebuild_mask_in(&doc, "Infrared", None, "Dust mask", &s.plugin_params(1), false)?;
    println!("mask rebuilt in tiles in {:.1} s; layers {:?}; channels {:?}", t.elapsed().as_secs_f32(), pc.layers(&doc)?.iter().map(|l| &l.1).collect::<Vec<_>>(), pc.alpha_channels(&doc)?);
    let t = std::time::Instant::now();
    let (e, kk) = pc.export_for_fill(&doc, &Base::Merged, &MaskSource::LayerMask(id), "Dust mask", "big.tif")?;
    println!("exported in {:.1} s", t.elapsed().as_secs_f32());
    let got = tiff::read_raw16(&e).map_err(|e| e.to_string())?.plane(kk);
    let _ = std::fs::remove_file(&e);
    let want = dust::lama_mask(&ir, &s, 1);
    let diff = got.px.iter().zip(&want.px).filter(|(a, b)| (**a >= 0.5) != (**b >= 0.5)).count();
    println!("mask {:.3}% vs {:.3}%: {diff} of {} px differ", 100.0 * dust::coverage(&got), 100.0 * dust::coverage(&want), got.px.len());
    pc.close_own(&doc)?;
    let _ = pc.call("app.quit", serde_json::json!({}));
    Ok(())
}
