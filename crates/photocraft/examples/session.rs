//! usage: session: PhotoCraft's session (open documents and the active one), raw.
fn main() -> Result<(), String> {
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    println!("{}", serde_json::to_string_pretty(&pc.session()?).unwrap());
    Ok(())
}
