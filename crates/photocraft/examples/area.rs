//! usage: area <color.u16> <ir.u16> <w> <h> <out.tif>
use filmscan_core::{dust, pipeline, tiff};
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
    let id = pc.rebuild_mask_in(&doc, "Infrared", None, "Dust mask", &dust::MaskSettings { sensitivity: 90.0, ..s }.plugin_params(1), false)?;
    let (rx, ry, rw, rh) = (300usize, 200usize, 400usize, 300usize);
    pc.run("select.rect", json!({ "x": rx, "y": ry, "width": rw, "height": rh, "antiAlias": false }))?;
    let t = std::time::Instant::now();
    pc.rebuild_mask_in(&doc, "Infrared", Some(&id), "Dust mask", &dust::MaskSettings { sensitivity: 40.0, ..s }.plugin_params(1), true)?;
    println!("inside-selection rebuild: {:.1} s", t.elapsed().as_secs_f32());
    let i = pc.document_index(&doc)?.unwrap();
    let st = pc.run("document.inspect", json!({ "document": i }))?;
    println!("selection after: {} bounds {}; channels {:?}", st["hasSelection"], st["selectionBounds"], pc.alpha_channels(&doc)?);
    pc.run("select.deselect", json!({}))?;
    let (e, k) = pc.export_for_fill(&doc, &Base::Merged, &MaskSource::LayerMask(id), "Dust mask", "area.tif")?;
    let got = tiff::read_raw16(&e).map_err(|e| e.to_string())?.plane(k);
    let m90 = dust::lama_mask(ir, &dust::MaskSettings { sensitivity: 90.0, ..s }, 1);
    let m40 = dust::lama_mask(ir, &dust::MaskSettings { sensitivity: 40.0, ..s }, 1);
    let (mut out_diff, mut in_diff, mut inside_on, mut outside_on) = (0, 0, 0, 0);
    for y in 0..h { for x in 0..w {
        let i = y * w + x;
        let inside = x >= rx && x < rx + rw && y >= ry && y < ry + rh;
        let g = got.px[i] >= 0.5;
        if inside { if g != (m40.px[i] >= 0.5) { in_diff += 1 } if g { inside_on += 1 } }
        else { if g != (m90.px[i] >= 0.5) { out_diff += 1 } if g { outside_on += 1 } }
    }}
    // Specks near the rectangle's edge may be missed (the plug-in sees the old mask outside it).
    let mut in_core_diff = 0;
    for y in ry + 30..ry + rh - 30 { for x in rx + 30..rx + rw - 30 { let i = y * w + x; if (got.px[i] >= 0.5) != (m40.px[i] >= 0.5) { in_core_diff += 1 } } }
    println!("inside, 30 px away from the edge: {in_core_diff} differ");
    println!("outside: {outside_on} px masked, {out_diff} differ from sensitivity 90; inside: {inside_on} px masked, {in_diff} differ from sensitivity 40 (90 would give {})",
        (ry..ry + rh).flat_map(|y| (rx..rx + rw).map(move |x| y * w + x)).filter(|&i| m90.px[i] >= 0.5).count());
    println!("layers {:?}", pc.fill_sources(&doc)?.layers.iter().map(|l| (&l.name, l.pixels, l.has_mask, &l.label)).collect::<Vec<_>>());
    pc.close_own(&doc)?;
    Ok(())
}
