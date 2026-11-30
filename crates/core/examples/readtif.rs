fn main() {
    for p in std::env::args().skip(1) {
        let t = std::time::Instant::now();
        match filmscan_core::tiff::read_raw16(std::path::Path::new(&p)) {
            Ok(r) => println!("{p}: {}x{}x{} dpi {:?} extras {:?} ({:.2} s)", r.width, r.height, r.samples, r.dpi, r.extra_names, t.elapsed().as_secs_f32()),
            Err(e) => println!("{p}: {e}"),
        }
    }
}
