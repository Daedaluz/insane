//! usage: closedoc <document>: closes an open document in inSANE's PhotoCraft without saving.
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let mut pc = insane_photocraft::PhotoCraft::connect_or_launch()?;
    pc.close_own(&a[1])
}
