//! usage: resave <file.tif> <saved name>: opens a file in PhotoCraft, saves it into PhotoCraft's
//! write folder as TIFF and closes it, for checking what PhotoCraft keeps.
use serde_json::json;
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    let doc = pc.open(std::path::Path::new(&a[1]))?;
    println!("{:?}", pc.call("app.save", json!({ "path": a[2], "tiffCompression": "none" })));
    std::thread::sleep(std::time::Duration::from_secs(2));
    pc.close_own(&doc)
}
