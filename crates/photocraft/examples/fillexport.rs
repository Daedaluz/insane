//! usage: fillexport <document> <base layer> <mask layer> <file name>: exports what Remove dust
//! would fill: the base layer with the mask layer's mask as an extra channel. Prints the file and
//! the mask's sample index.
use filmscan_photocraft::{Base, MaskSource, PhotoCraft};
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let mut pc = PhotoCraft::connect_or_launch()?;
    let layers = pc.layers(&a[1])?;
    let id = |n: &str| layers.iter().find(|l| l.1 == n).map(|l| l.0.clone()).ok_or(format!("no layer {n}"));
    let (base, mask) = (id(&a[2])?, id(&a[3])?);
    let (file, k) = pc.export_for_fill_masks(&a[1], &Base::Layer(base), &[MaskSource::LayerMask(mask)], "Dust mask", &a[4])?;
    println!("{} {k}", file.display());
    Ok(())
}
