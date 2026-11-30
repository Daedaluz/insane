//! usage: fixlayer <document> <layer>: moves a layer back to the canvas origin (from its bounds)
//! and locks its position.
use serde_json::json;
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    let i = pc.activate(&a[1])?;
    let list = pc.run("layer.list", json!({ "document": i }))?;
    let l = list["layers"].as_array().into_iter().flatten().find(|l| l["name"] == a[2].as_str()).cloned().ok_or("no such layer")?;
    let (x, y) = (l["bounds"][0].as_i64().unwrap_or(0), l["bounds"][1].as_i64().unwrap_or(0));
    println!("at {x}, {y}");
    if x != 0 || y != 0 {
        pc.run("layer.setProps", json!({ "layer": l["id"], "locks": { "position": false } }))?;
        pc.run("layer.translate", json!({ "layer": l["id"], "dx": -x, "dy": -y }))?;
    }
    pc.run("layer.setProps", json!({ "layer": l["id"], "locks": { "position": true } }))?;
    println!("{}", pc.run("layer.list", json!({ "document": i }))?["layers"]);
    Ok(())
}
