//! usage: readypaint <document> [scan|infrared]: PhotoCraft::ready_to_paint, as the Ready to
//! paint button does.
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let r = if a.get(2).map(String::as_str) == Some("infrared") { filmscan_photocraft::Reference::Infrared } else { filmscan_photocraft::Reference::Scan };
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    println!("{:?}", pc.ready_to_paint(&a[1], None, r, "Scan", "Dust removed")?);
    let id = pc.layers(&a[1])?.into_iter().find(|l| l.1 == "Dust mask").unwrap().0;
    println!("erasing the green now: {:?}", pc.run("paint.stroke", serde_json::json!({ "points": [[10, 10], [11, 10]], "size": 4, "erase": true, "target": "pixels", "layer": id })).map(|_| "allowed!"));
    pc.run("channel.target", serde_json::json!({ "channel": "mask" }))?;
    Ok(())
}
