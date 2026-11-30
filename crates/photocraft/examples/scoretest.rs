//! usage: scoretest <scored.tif> <sensitivity> [keep|close] [dpi]: opens a scan with a "Dust score" channel,
//! builds the dust mask from it with the plug-in's score mode, and reports the time; with
//! `keep`, leaves the document open to look at.
use filmscan_core::dust;
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let sens: f32 = a[2].parse().map_err(|_| "sensitivity")?;
    let mut pc = filmscan_photocraft::PhotoCraft::connect_or_launch()?;
    let doc = pc.open(std::path::Path::new(&a[1]))?;
    pc.name_background(&doc, "Scan")?;
    println!("channels {:?}", pc.alpha_channels(&doc)?);
    let dpi: f64 = a.get(4).and_then(|d| d.parse().ok()).unwrap_or(1800.0);
    let s = dust::MaskSettings { sensitivity: sens, ..dust::MaskSettings::for_dpi(dpi) };
    let t = std::time::Instant::now();
    let r = pc.rebuild_mask_into(&doc, "Dust score", None, "Dust mask", &s.score_params(1));
    println!("score mode: {r:?} in {:.1} s", t.elapsed().as_secs_f32());
    println!("layers {:?}", pc.layers(&doc)?.iter().map(|l| &l.1).collect::<Vec<_>>());
    if a.get(3).map(String::as_str) != Some("keep") {
        pc.close_own(&doc)?;
    }
    Ok(())
}
