//! Runs PhotoCraft's Crop and Straighten Photos detector on a raw RGBA f32 image.
//! usage: scancrop <in.rgba.f32> <width> <height>
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (w, h): (usize, usize) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let b = std::fs::read(&a[1]).unwrap();
    let px: Vec<[f32; 4]> = b
        .chunks_exact(16)
        .map(|c| std::array::from_fn(|i| f32::from_le_bytes(c[i * 4..i * 4 + 4].try_into().unwrap())))
        .collect();
    for p in photocraft_algo::scancrop::find_photos(w, h, &px) {
        println!("{p:?}");
    }
}
