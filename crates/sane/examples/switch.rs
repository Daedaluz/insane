//! Lists the scanners with the system's SANE, the built-in one and the system's again, in one
//! process, as the app's picker switches between them; and whether each offers `exposure`.
use insane_sane::{Choice, Sane};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    for c in [Choice::System, Choice::Builtin, Choice::System, Choice::Builtin] {
        insane_sane::set_choice(c);
        let sane = Sane::init()?;
        let devs = sane.devices()?;
        let g = devs.iter().find(|d| d.name.starts_with("genesys"));
        let exposure = match g {
            Some(d) => sane.open(&d.name)?.option("exposure").is_ok(),
            None => false,
        };
        println!("{c:?} -> {:?}: {} devices, genesys {:?}, exposure option {exposure}", insane_sane::in_use(), devs.len(), g.map(|d| &d.model));
    }
    Ok(())
}
