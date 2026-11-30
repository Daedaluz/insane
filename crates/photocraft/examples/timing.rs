//! Times the calls the fill lists use, on every open document.
use serde_json::json;
fn main() -> Result<(), String> {
    let mut pc = filmscan_photocraft::PhotoCraft::attach_if_running().ok_or("PhotoCraft is not running")?;
    let t = std::time::Instant::now();
    let s = pc.call("ui.inspect", json!({}))?;
    println!("ui.inspect {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    for d in s["session"]["documents"].as_array().cloned().unwrap_or_default() {
        let i = d["index"].as_u64().unwrap();
        println!("doc {i} {} {}x{} revision {}", d["name"], d["width"], d["height"], d["revision"]);
        for (m, p) in [("document.inspect", json!({"document": i})), ("layer.list", json!({"document": i, "flat": true})), ("channel.list", json!({}))] {
            let t = std::time::Instant::now();
            let r = pc.run(m, p);
            println!("  {m}: {:.0} ms {}", t.elapsed().as_secs_f64() * 1e3, r.as_ref().map(|v| v.to_string().chars().take(160).collect::<String>()).unwrap_or_else(|e| e.clone()));
        }
    }
    Ok(())
}
