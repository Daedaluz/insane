//! usage: irview <document name> on|off
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    pc.show_channel_layer(&a[1], "Infrared", "Infrared (view)", "Dust mask", a[2] == "on")?;
    println!("layers {:?}", pc.layers(&a[1])?.iter().map(|l| (&l.1, l.2)).collect::<Vec<_>>());
    Ok(())
}
