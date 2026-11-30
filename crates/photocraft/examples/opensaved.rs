//! usage: opensaved <color.u16> <ir.u16> <w> <h> <out.tif>
use filmscan_core::{dust, frame, pipeline, tiff};
use filmscan_photocraft::PhotoCraft;
fn load(p: &str) -> Vec<u16> { std::fs::read(p).unwrap().chunks_exact(2).map(|c| u16::from_ne_bytes([c[0], c[1]])).collect() }
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let (w, h): (usize, usize) = (a[3].parse().unwrap(), a[4].parse().unwrap());
    let d = pipeline::develop(&pipeline::Passes { width: w, height: h, color: load(&a[1]), infrared: Some(load(&a[2])) }, &Default::default());
    let out = std::path::Path::new(&a[5]);
    let icc = std::fs::read(format!("{}/.local/share/color/icc/silverfast/SFprofT (OpticFilm 8200i).icc", std::env::var("HOME").unwrap())).ok();
    tiff::write(out, &tiff::Rgbi { red: &d.red, green: &d.green, blue: &d.blue, extra: vec![("Infrared", d.infrared.as_ref().unwrap())], icc: icc.as_deref(), dpi: 900.0, description: None, meta: Default::default() }).map_err(|e| e.to_string())?;
    let t = std::time::Instant::now();
    let r = tiff::read_raw16(out).map_err(|e| e.to_string())?;
    let k = 3 + r.extra_names.iter().position(|n| n == "Infrared").ok_or("no Infrared name")?;
    println!("read {}x{}x{} dpi {:?} names {:?} in {:.2} s; frame {:?}", r.width, r.height, r.samples, r.dpi, r.extra_names, t.elapsed().as_secs_f32(), frame::detect(&r.plane(k)));
    let mut pc = PhotoCraft::connect_or_launch()?;
    let name = out.file_name().unwrap().to_string_lossy().to_string();
    for round in 1..=2 {
        let doc = match pc.document_index(&name)? { Some(_) => { pc.activate(&name)?; format!("{name} (switched)") } None => pc.open(out)? };
        if round == 1 {
            pc.rebuild_mask_into(&name, "Infrared", None, "Dust mask", &dust::MaskSettings::for_dpi(900.0).plugin_params(1))?;
        }
        println!("round {round}: {doc}; open documents {:?}; layers {:?}", pc.document_names()?, pc.layers(&name)?.iter().map(|l| &l.1).collect::<Vec<_>>());
    }
    pc.close_own(&name)?;
    Ok(())
}
