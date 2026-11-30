//! usage: applyinto <color.u16> <ir.u16> <w> <h> <out.tif>
use filmscan_core::{dust, pipeline, tiff};
use filmscan_photocraft::{Base, MaskSource, PhotoCraft, exchange_dir};
use serde_json::json;
fn load(p: &str) -> Vec<u16> { std::fs::read(p).unwrap().chunks_exact(2).map(|c| u16::from_ne_bytes([c[0], c[1]])).collect() }
fn layer_pixels(pc: &mut PhotoCraft, doc: &str, id: &serde_json::Value, name: &str) -> Result<filmscan_core::ops::Plane, String> {
    let (e, _) = pc.export_for_fill_masks(doc, &Base::Layer(id.clone()), &[MaskSource::Selection], "Dust mask", name)?;
    Ok(tiff::read_raw16(&e).map_err(|e| e.to_string())?.plane(0))
}
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let (w, h): (usize, usize) = (a[3].parse().unwrap(), a[4].parse().unwrap());
    let d = pipeline::develop(&pipeline::Passes { width: w, height: h, color: load(&a[1]), infrared: Some(load(&a[2])) }, &Default::default());
    let out = std::path::Path::new(&a[5]);
    tiff::write(out, &tiff::Rgbi { red: &d.red, green: &d.green, blue: &d.blue, extra: vec![("Infrared", d.infrared.as_ref().unwrap())], icc: None, dpi: 900.0, description: None, meta: Default::default() }).map_err(|e| e.to_string())?;
    let mut pc = PhotoCraft::connect_or_launch()?;
    let doc = pc.open(out)?;
    pc.name_background(&doc, "Scan")?;
    let mask = pc.rebuild_mask_into(&doc, "Infrared", None, "Dust mask", &dust::MaskSettings::for_dpi(900.0).plugin_params(1))?;
    pc.run("select.rect", json!({ "x": 100, "y": 100, "width": 30, "height": 10 }))?;
    pc.run("select.saveSelection", json!({ "channel": "new", "name": "Scratch" }))?;
    pc.run("select.rect", json!({ "x": 400, "y": 400, "width": 20, "height": 20, "antiAlias": false }))?;
    let scan = pc.layers(&doc)?.into_iter().find(|l| l.1 == "Scan").unwrap().0;
    // The Scan layer's pixels before (whole layer: select all for the export's mask).
    pc.run("select.all", json!({}))?;
    let before = layer_pixels(&mut pc, &doc, &scan, "ai-before.tif")?;
    pc.run("select.rect", json!({ "x": 400, "y": 400, "width": 20, "height": 20, "antiAlias": false }))?;
    let masks = vec![MaskSource::LayerMask(mask), MaskSource::Channel("Scratch".into()), MaskSource::Selection];
    let (e, k) = pc.export_for_fill_masks(&doc, &Base::Merged, &masks, "Dust mask", "ai.tif")?;
    let m = tiff::read_raw16(&e).map_err(|e| e.to_string())?.plane(k);
    println!("combined mask: {:.3}% ({} px)", 100.0 * dust::coverage(&m), m.px.iter().filter(|&&v| v >= 0.5).count());
    let filled = exchange_dir().join(format!("ai-{}.tif", std::process::id()));
    println!("{}", dust::fill_from_channel(&e, k, &filled)?);
    let new = pc.place_fill(&doc, &filled, "Dust removed (LaMa)", &Base::Merged, "Dust mask")?.ok_or("no new layer")?;
    pc.apply_into(&doc, &new, &scan, &masks)?;
    let di = pc.document_index(&doc)?.unwrap();
    let sel = pc.run("document.inspect", json!({"document": di}))?["hasSelection"].clone();
    println!("layers {:?}; channels {:?}; selection kept: {sel}", pc.layers(&doc)?.iter().map(|l| &l.1).collect::<Vec<_>>(), pc.alpha_channels(&doc)?);
    pc.run("select.all", json!({}))?;
    let after = layer_pixels(&mut pc, &doc, &scan, "ai-after.tif")?;
    let (mut inside, mut outside) = (0, 0);
    for i in 0..m.px.len() {
        if (before.px[i] - after.px[i]).abs() > 1.0 / 65535.0 { if m.px[i] >= 0.5 { inside += 1 } else { outside += 1 } }
    }
    println!("Scan layer changed: {inside} px inside the mask, {outside} px outside it");
    pc.close_own(&doc)?;
    Ok(())
}
