//! usage: tsread <model.pt>: the tensors a TorchScript archive holds, read as Film Scan reads them.
fn main() -> Result<(), String> {
    let p = std::env::args().nth(1).ok_or("tsread <model.pt>")?;
    let t = std::time::Instant::now();
    let m = filmscan_inpaint::torchscript::read(std::path::Path::new(&p))?;
    let mut k: Vec<_> = m.keys().cloned().collect();
    k.sort();
    println!("{} tensors, {} values, {:.2} s", k.len(), m.values().map(|t| t.data.len()).sum::<usize>(), t.elapsed().as_secs_f32());
    for n in k.iter().take(4).chain(k.iter().rev().take(2)) {
        let t = &m[n];
        println!("{n} {:?} first {:?}", t.shape, &t.data[..3.min(t.data.len())]);
    }
    Ok(())
}
