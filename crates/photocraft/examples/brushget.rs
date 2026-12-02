//! usage: brushget [fix]: PhotoCraft's current brush settings, raw; with `fix`, first sets the
//! brush to full strength as Ready to paint does.
fn main() -> Result<(), String> {
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    if std::env::args().nth(1).as_deref() == Some("fix") {
        println!("{:?}", pc.full_strength_brush());
    }
    println!("{}", serde_json::to_string_pretty(&pc.run("brush.get", serde_json::json!({}))?).unwrap());
    Ok(())
}
