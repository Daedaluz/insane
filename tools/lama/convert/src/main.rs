//! lama-convert OUT_DIR MODEL.onnx...: Burn code (`<name>.rs`, loading its weights from bytes) and
//! weights (`<name>.bpk`) for each ONNX model, into OUT_DIR.
use burn_onnx::{LoadStrategy, ModelGen};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 2 {
        eprintln!("lama-convert OUT_DIR MODEL.onnx...");
        std::process::exit(2);
    }
    let mut g = ModelGen::new();
    g.out_dir(&a[0]).load_strategy(LoadStrategy::Bytes);
    for m in &a[1..] {
        g.input(m);
    }
    g.run_from_cli();
}
