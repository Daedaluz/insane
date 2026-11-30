//! usage: softedge <color.u16> <ir.u16> <w> <h> <out.tif>: a feathered ellipse selection must not
//! leave its outline in the mask.
use filmscan_core::{dust, ops, pipeline, tiff};
use filmscan_photocraft::{Base, MaskSource, PhotoCraft};
use serde_json::json;
fn load(p: &str) -> Vec<u16> { std::fs::read(p).unwrap().chunks_exact(2).map(|c| u16::from_ne_bytes([c[0], c[1]])).collect() }
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let mut pc = PhotoCraft::connect_or_launch()?;
    let (w, h): (usize, usize) = (a[3].parse().unwrap(), a[4].parse().unwrap());
    let d = pipeline::develop(&pipeline::Passes { width: w, height: h, color: load(&a[1]), infrared: Some(load(&a[2])) }, &Default::default());
    let ir = d.infrared.as_ref().unwrap();
    let out = std::path::Path::new(&a[5]);
    tiff::write(out, &tiff::Rgbi { red: &d.red, green: &d.green, blue: &d.blue, extra: vec![("Infrared", ir)], icc: None, dpi: 900.0, description: None, meta: Default::default() }).map_err(|e| e.to_string())?;
    let doc = pc.open(out)?;
    let s = dust::MaskSettings::for_dpi(900.0);
    let id = pc.rebuild_mask_in(&doc, "Infrared", None, "Dust mask", &dust::MaskSettings { sensitivity: 1.0, ..s }.plugin_params(1), false)?;
    let (cx, cy, rx, ry) = (640.0f64, 440.0f64, 260.0f64, 180.0f64);
    pc.run("select.rect", json!({ "x": (cx - rx) as i64, "y": (cy - ry) as i64, "width": (2.0 * rx) as u64, "height": (2.0 * ry) as u64, "ellipse": true, "antiAlias": true, "feather": 4 }))?;
    pc.rebuild_mask_in(&doc, "Infrared", Some(&id), "Dust mask", &dust::MaskSettings { sensitivity: 80.0, ..s }.plugin_params(1), true)?;
    println!("channels after: {:?}", pc.alpha_channels(&doc)?);
    pc.run("select.deselect", json!({}))?;
    let (e, k) = pc.export_for_fill(&doc, &Base::Merged, &MaskSource::LayerMask(id), "Dust mask", "soft.tif")?;
    let got = tiff::read_raw16(&e).map_err(|e| e.to_string())?.plane(k);
    let m40 = ops::dilate(&dust::lama_mask(ir, &dust::MaskSettings { sensitivity: 80.0, ..s }, 1), 2);
    let m1 = ops::dilate(&dust::lama_mask(ir, &dust::MaskSettings { sensitivity: 1.0, ..s }, 1), 2);
    let m80_exact = dust::lama_mask(ir, &dust::MaskSettings { sensitivity: 80.0, ..s }, 1);
    let (mut ring, mut ring_false, mut inside_on, mut want_in, mut in_diff) = (0, 0, 0, 0, 0);
    for y in 0..h { for x in 0..w {
        let i = y * w + x;
        let r = (((x as f64 - cx) / rx).powi(2) + ((y as f64 - cy) / ry).powi(2)).sqrt();
        let on = got.px[i] >= 0.5;
        if (r - 1.0).abs() < 0.04 { ring += 1; if on && m40.px[i] < 0.5 && m1.px[i] < 0.5 { ring_false += 1 } }
        if r < 0.96 && on { inside_on += 1 }
        if r < 0.96 && m80_exact.px[i] >= 0.5 { want_in += 1 }
        if r < 0.96 && on != (m80_exact.px[i] >= 0.5) { in_diff += 1 }
    }}
    println!("edge band: {ring} px, marked without a speck there: {ring_false}; inside: {inside_on} px marked, expected {want_in}, {in_diff} differ");
    pc.close_own(&doc)?;
    Ok(())
}
