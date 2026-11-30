//! usage: maskplugin <color.u16> <ir.u16> <w> <h> <out.tif>: can the plug-in run on a fill layer's
//! mask, and can Apply Image copy the infrared into it?
use filmscan_core::{dust, pipeline, tiff};
use filmscan_photocraft::{Base, MaskSource, PhotoCraft, DUST_MASK_ID};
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
    pc.ensure_dust_plugin()?;
    pc.run("layer.newFillLayer.solidColor", json!({ "color": "#00ff00" }))?;
    let id = pc.layers(&doc)?[0].0.clone();
    pc.run("layer.rasterize.fillContent", json!({ "layer": id.clone() }))?;
    let id = pc.layers(&doc)?[0].0.clone();
    println!("after rasterize: {:?}", pc.fill_sources(&doc)?.layers.iter().map(|l| (&l.name, l.pixels, l.has_mask)).collect::<Vec<_>>());
    if !pc.fill_sources(&doc)?.layers[0].has_mask { pc.run("layer.layerMask.revealAll", json!({ "layer": id.clone() }))?; }
    pc.run("layer.select", json!({ "layer": id.clone() }))?;
    pc.run("channel.target", json!({ "channel": "mask" }))?;
    let r1 = pc.run("image.applyImage", json!({ "source": { "layer": "merged", "channel": "Infrared" }, "blending": "normal", "opacity": 100 }));
    println!("apply image into the mask: {:?}", r1.as_ref().map(|_| "ok"));
    let s = dust::MaskSettings::for_dpi(900.0);
    let r2 = pc.run("plugin.run", json!({ "id": DUST_MASK_ID, "params": serde_json::from_str::<serde_json::Value>(&s.plugin_params(1)).unwrap(), "target": "mask" }));
    println!("plug-in on the mask: {:?}", r2.as_ref().map(|_| "ok"));
    if r1.is_ok() && r2.is_ok() {
        pc.run("channel.target", json!({ "channel": "composite" }))?;
        let (e, k) = pc.export_for_fill(&doc, &Base::Merged, &MaskSource::LayerMask(id), "Dust mask", "mp.tif")?;
        let got = tiff::read_raw16(&e).map_err(|e| e.to_string())?.plane(k);
        let want = dust::lama_mask(ir, &s, 1);
        let diff = got.px.iter().zip(&want.px).filter(|(a, b)| (**a >= 0.5) != (**b >= 0.5)).count();
        println!("mask {:.2}% vs {:.2}%, {diff} px differ; channels {:?}", 100.0 * dust::coverage(&got), 100.0 * dust::coverage(&want), pc.alpha_channels(&doc)?);
    }
    pc.close_own(&doc)?;
    Ok(())
}
