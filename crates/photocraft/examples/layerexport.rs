//! usage: layerexport <document> <layer> <mask layer> <file name>: exports one layer alone
//! (the others hidden for the export, then shown as they were) with the mask layer's mask as an
//! extra channel; prints the file and the mask's sample index.
use filmscan_photocraft::{Base, MaskSource, PhotoCraft};
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let mut pc = PhotoCraft::connect_or_launch()?;
    let layers = pc.layers(&a[1])?;
    let id = |n: &str| layers.iter().find(|l| l.1 == n).map(|l| l.0.clone()).ok_or(format!("no layer {n}"));
    let (l, m) = (id(&a[2])?, id(&a[3])?);
    let r = pc.export_for_fill_masks(&a[1], &Base::Layer(l), &[MaskSource::LayerMask(m)], &a[3], &a[4])?;
    println!("{} {}", r.0.display(), r.1);
    Ok(())
}
