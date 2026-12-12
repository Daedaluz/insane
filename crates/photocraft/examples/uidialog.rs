//! usage: uidialog [confirm|cancel|dismiss]: what PhotoCraft's ui.inspect says about open dialogs (for
//! debugging); with `confirm`, each open dialog is confirmed (its default answer), e.g. the
//! "Switched to CPU rendering" notice of a PhotoCraft on a software renderer in tests.
fn main() -> Result<(), String> {
    let mut pc = insane_photocraft::PhotoCraft::attach_if_running().ok_or("PhotoCraft is not running")?;
    let v = pc.call("ui.inspect", serde_json::json!({}))?;
    fn walk(v: &serde_json::Value, path: String) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, x) in m {
                    let p = format!("{path}/{k}");
                    let kl = k.to_lowercase();
                    if kl.contains("dialog") || kl.contains("modal") || kl.contains("prompt") {
                        println!("{p} = {}", serde_json::to_string(x).unwrap_or_default().chars().take(1500).collect::<String>());
                    } else {
                        walk(x, p);
                    }
                }
            }
            serde_json::Value::Array(a) => a.iter().enumerate().for_each(|(i, x)| walk(x, format!("{path}[{i}]"))),
            _ => {}
        }
    }
    walk(&v, String::new());
    // dismiss (tests): a notice with a choice is confirmed ("Keep Using CPU"), others cancelled
    // ("Later" on the update notice: never Download).
    if let Some(arg) = std::env::args().nth(1).filter(|a| a == "confirm" || a == "cancel" || a == "dismiss") {
        for d in v["dialogs"].as_array().into_iter().flatten() {
            let id = d["id"].clone();
            let how = match arg.as_str() {
                "dismiss" if d["fields"]["choice"].is_string() => "confirm",
                "dismiss" => "cancel",
                a => a,
            };
            println!("{how} {id}: {:?}", pc.call(&format!("ui.dialog.{how}"), serde_json::json!({ "dialog": id })));
        }
    }
    Ok(())
}
