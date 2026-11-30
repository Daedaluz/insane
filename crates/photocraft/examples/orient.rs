//! usage: orient <color.u16> <ir.u16> <w> <h> <out.tif>
use filmscan_core::{dust, pipeline, tiff};
use filmscan_photocraft::PhotoCraft;
fn load(p: &str) -> Vec<u16> { std::fs::read(p).unwrap().chunks_exact(2).map(|c| u16::from_ne_bytes([c[0], c[1]])).collect() }
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let (w, h): (usize, usize) = (a[3].parse().unwrap(), a[4].parse().unwrap());
    let d = pipeline::develop(&pipeline::Passes { width: w, height: h, color: load(&a[1]), infrared: Some(load(&a[2])) }, &Default::default());
    let out = std::path::Path::new(&a[5]);
    tiff::write(out, &tiff::Rgbi { red: &d.red, green: &d.green, blue: &d.blue, extra: vec![("Infrared", d.infrared.as_ref().unwrap())], icc: None, dpi: 900.0, description: None, meta: Default::default() }).map_err(|e| e.to_string())?;
    let mut pc = PhotoCraft::connect_or_launch()?;
    let doc = pc.open(out)?;
    let show = |pc: &mut PhotoCraft, what: &str| -> Result<(), String> {
        let (dw, dh) = pc.document_size(&doc)?;
        println!("{what:12}: {dw}x{dh}, layers {:?}, channels {:?}", pc.fill_sources(&doc)?.layers.iter().map(|l| (l.name.clone(), l.pixels)).collect::<Vec<_>>(), pc.alpha_channels(&doc)?);
        Ok(())
    };
    show(&mut pc, "opened")?;
    pc.name_background(&doc, "Scan")?;
    show(&mut pc, "named")?;
    pc.flip(&doc, true)?;
    pc.flip(&doc, false)?;
    pc.rotate(&doc, 1)?;
    show(&mut pc, "flip,flip,rot")?;
    pc.rebuild_mask_into(&doc, "Infrared", None, "Dust mask", &dust::MaskSettings::for_dpi(900.0).plugin_params(1))?;
    show(&mut pc, "mask")?;
    pc.close_own(&doc)?;
    Ok(())
}
