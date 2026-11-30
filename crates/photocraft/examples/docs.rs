fn main() -> Result<(), String> {
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    for d in pc.document_names()? {
        println!("{d}: channels {:?}; layers {:?}", pc.alpha_channels(&d)?, pc.layers(&d)?.iter().map(|l| (&l.1, l.2)).collect::<Vec<_>>());
    }
    Ok(())
}
