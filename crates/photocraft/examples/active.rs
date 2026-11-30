//! usage: active [document]: the active document's name, its layer list and inspect output, raw (changes nothing).
fn main() -> Result<(), String> {
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    let a: Vec<String> = std::env::args().collect();
    let i = match a.get(1) { Some(n) => pc.document_index(n)?.ok_or("no such document")?, None => pc.active_index()? };
    println!("active: {}", pc.active_name()?);
    println!("{}", serde_json::to_string_pretty(&pc.run("layer.list", serde_json::json!({ "document": i }))?).unwrap());
    println!("{}", serde_json::to_string_pretty(&pc.run("document.inspect", serde_json::json!({ "document": i }))?).unwrap());
    Ok(())
}
