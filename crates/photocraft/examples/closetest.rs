//! usage: closetest <exact document name>: closes every open document of that name (test files only).
fn main() -> Result<(), String> {
    let name = std::env::args().nth(1).unwrap();
    assert!(name.starts_with("filmscan-") && name.contains("test"), "only test documents");
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    let names = pc.document_names()?;
    for i in (0..names.len()).rev().filter(|&i| names[i] == name) {
        pc.run("file.close", serde_json::json!({ "document": i, "save": false }))?;
    }
    println!("open now: {:?}", pc.document_names()?);
    Ok(())
}
