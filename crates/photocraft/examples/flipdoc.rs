//! usage: flipdoc <document> h|v: mirrors the document's canvas (left–right or top–bottom).
fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    filmscan_photocraft::PhotoCraft::connect_or_launch()?.flip(&a[1], a[2] == "h")
}
