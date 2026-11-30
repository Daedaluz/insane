//! usage: maskdump <document> <layer> <file name>: exports the document (as it shows) with two
//! extra channels: the layer's layer mask and its transparency, for checking what a mask layer
//! holds. Changes no pixels; leaves the layer's mask as the paint target.
use serde_json::json;
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let (d, layer, file) = (&a[1], &a[2], &a[3]);
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    pc.activate(d)?;
    let id = pc.layers(d)?.into_iter().find(|l| &l.1 == layer).ok_or("no such layer")?.0;
    for (src, name) in [("mask", "dump mask"), ("transparency", "dump transparency")] {
        pc.run("select.loadSelection", json!({ "channel": src, "layer": id, "operation": "new" }))?;
        pc.run("select.saveSelection", json!({ "channel": "new", "name": name }))?;
    }
    let _ = pc.run("select.deselect", json!({}));
    let chans = pc.alpha_channels(d)?;
    println!("channels: {chans:?}");
    let r = pc.export_tiff(d, file);
    for name in ["dump mask", "dump transparency"] {
        let _ = pc.run("channel.delete", json!({ "channel": name }));
    }
    pc.run("layer.select", json!({ "layer": id }))?;
    pc.run("channel.target", json!({ "channel": "mask" }))?;
    println!("{:?}", r?);
    Ok(())
}
