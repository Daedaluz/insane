//! usage: savedoc <document> <file name>: saves a full copy (layers, channels) of an open
//! document into PhotoCraft's write folder, for checking what PhotoCraft holds.
use serde_json::json;
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    pc.activate(&a[1])?;
    let copy = "filmscan savedoc copy";
    pc.run("image.duplicate", json!({ "name": copy }))?;
    pc.activate(copy)?;
    let r = pc.call("app.save", json!({ "path": a[2], "tiffCompression": "none" }));
    println!("{r:?}");
    std::thread::sleep(std::time::Duration::from_secs(2));
    pc.close_own(copy)?;
    pc.activate(&a[1])?;
    Ok(())
}
