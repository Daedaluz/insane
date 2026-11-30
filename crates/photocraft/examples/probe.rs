//! Prints the active document's channels as PhotoCraft reports them.
fn main() -> Result<(), String> {
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    let doc = pc.active_index()?;
    let d = pc.run("document.inspect", serde_json::json!({ "document": doc }))?;
    println!("doc {doc}: {} {}x{} depth {}", d["name"], d["width"], d["height"], d["depth"]);
    println!("channels: {}", d["channels"]);
    println!("channel.list: {}", pc.run("channel.list", serde_json::json!({}))?);
    Ok(())
}
