//! usage: layerinfo <document>: PhotoCraft's layer list for a document, raw.
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    let i = pc.activate(&a[1])?;
    println!("{}", serde_json::to_string_pretty(&pc.run("layer.list", serde_json::json!({ "document": i }))?).unwrap());
    Ok(())
}
