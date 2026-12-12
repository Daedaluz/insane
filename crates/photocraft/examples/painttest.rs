//! usage: painttest <document> scan|infrared: breaks the paint state (Scan layer selected, the
//! Infrared channel targeted, the mask layer hidden with its mask off, a selection), then
//! makes it ready to paint and prints the state.
use insane_photocraft::{PhotoCraft, Reference};
use serde_json::json;
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let d = &a[1];
    let mut pc = PhotoCraft::connect_or_launch()?;
    let i = pc.activate(d)?;
    let layers = pc.layers(d)?;
    let scan = layers.iter().find(|l| l.1 == "Scan").unwrap().0.clone();
    let mask = layers.iter().find(|l| l.1 == "Dust mask").unwrap().0.clone();
    pc.run("layer.setProps", json!({ "layer": mask, "visible": false }))?;
    pc.run("layer.layerMask.enabled", json!({ "layer": mask, "enabled": false }))?;
    pc.run("layer.select", json!({ "layer": scan }))?;
    pc.run("select.all", json!({}))?;
    pc.run("channel.target", json!({ "channel": "Infrared" }))?;
    let st = pc.run("document.inspect", json!({ "document": i }))?;
    println!("broken: target {} selection {}", st["channels"]["target"], st["hasSelection"]);
    let r = if a[2] == "infrared" { Reference::Infrared } else { Reference::Scan };
    println!("notes: {:?}", pc.ready_to_paint(d, None, r, None, "Scan", "Infrared", "Dust removed")?);
    let st = pc.run("document.inspect", json!({ "document": i }))?;
    println!("now: target {} selection {} active {}", st["channels"]["target"], st["hasSelection"], st["activeLayer"]);
    println!("layers: {:?}", pc.layers(d)?);
    Ok(())
}
