//! usage: locktest <scan.tif>: opens a scan, names its layer Scan (position locked), then checks
//! that a move is refused or ignored, a canvas flip still works and a mask can be built.
use serde_json::json;
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    let doc = pc.open(std::path::Path::new(&a[1]))?;
    pc.name_background(&doc, "Scan")?;
    let i = pc.activate(&doc)?;
    let id = pc.layers(&doc)?.last().unwrap().0.clone();
    println!("move: {:?}", pc.run("layer.translate", json!({ "layer": id, "dx": 40, "dy": 600 })));
    println!("after move: {}", pc.run("layer.list", json!({ "document": i }))?["layers"]);
    println!("flip: {:?}", pc.flip(&doc, true));
    println!("after flip: {}", pc.run("layer.list", json!({ "document": i }))?["layers"]);
    let p = filmscan_core::dust::MaskSettings::for_dpi(3600.0).plugin_params(1);
    println!("mask: {:?}", pc.rebuild_mask_into(&doc, "Infrared", None, "Dust mask", &p));
    let l = pc.run("layer.list", json!({ "document": i }))?;
    println!("layers: {}", l["layers"]);
    let mid = pc.layers(&doc)?.first().unwrap().0.clone();
    println!("move mask layer: {:?}", pc.run("layer.translate", json!({ "layer": mid, "dx": 40, "dy": 40 })));
    println!("final: {}", pc.run("layer.list", json!({ "document": i }))?["layers"]);
    pc.close_own(&doc)?;
    Ok(())
}
