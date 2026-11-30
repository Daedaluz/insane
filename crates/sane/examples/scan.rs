//! Scans a colour pass and an infrared pass; writes raw native-endian u16 files.
//! usage: scan <dpi> <out-prefix>
use std::sync::atomic::AtomicBool;
use filmscan_sane::{Sane, Value};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().collect();
    let dpi: f64 = a[1].parse()?;
    let sane = Sane::init()?;
    let name = sane.devices()?.into_iter().find(|d| d.name.starts_with("genesys")).ok_or("no scanner")?.name;
    let dev = sane.open(&name)?;
    let stop = AtomicBool::new(false);
    for (pass, source) in [("color", "Transparency Adapter"), ("ir", "Transparency Adapter Infrared")] {
        dev.set("source", Value::Text(source.into()))?;
        dev.set("mode", Value::Text("Color".into()))?;
        dev.set("depth", Value::Number(16.0))?;
        dev.set("resolution", Value::Number(dpi))?;
        let t = std::time::Instant::now();
        let mut last = 0;
        let img = dev.scan(&stop, |f| {
            let p = (f * 10.0) as i32;
            if p != last { last = p; eprint!("{}%.. ", p * 10); }
        })?;
        eprintln!();
        println!("{pass}: {}x{}x{} depth {} in {:.1} s", img.width, img.height, img.channels, img.depth, t.elapsed().as_secs_f32());
        let bytes: Vec<u8> = img.data.iter().flat_map(|v| v.to_ne_bytes()).collect();
        std::fs::write(format!("{}-{pass}-{}x{}x{}.u16", a[2], img.width, img.height, img.channels), bytes)?;
    }
    Ok(())
}
