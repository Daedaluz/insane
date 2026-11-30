//! usage: commands <regex-ish substring>...: prints matching engine commands with their params.
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    let v = pc.call("engine.commands", serde_json::json!({}))?;
    let list = v.get("commands").cloned().unwrap_or(v);
    for c in list.as_array().into_iter().flatten() {
        let id = c["id"].as_str().unwrap_or("");
        if a.iter().any(|p| id == p || (p.ends_with('*') && id.starts_with(&p[..p.len() - 1]))) {
            println!("{id}: {}", c["params"].as_str().map(String::from).unwrap_or_else(|| c["params"].to_string()));
        }
    }
    Ok(())
}
