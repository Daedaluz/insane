//! Lists scanners and the first genesys scanner's options ($FILMSCAN_SANE picks the library).
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(c) = filmscan_sane::Choice::from_env() {
        filmscan_sane::set_choice(c);
    }
    let sane = filmscan_sane::Sane::init()?;
    println!("library: {:?}", filmscan_sane::in_use());
    let devs = sane.devices()?;
    for d in &devs {
        println!("{} | {} {} ({})", d.name, d.vendor, d.model, d.kind);
    }
    let Some(d) = devs.iter().find(|d| d.name.starts_with("genesys")) else { return Ok(()) };
    let dev = sane.open(&d.name)?;
    for o in dev.options() {
        if matches!(o.kind, filmscan_sane::Kind::Group) {
            continue;
        }
        let v = dev.get(&o.name).ok();
        println!("{:16} {:?} active={} {:?} = {:?}", o.name, o.kind, o.active, o.constraint, v);
    }
    Ok(())
}
