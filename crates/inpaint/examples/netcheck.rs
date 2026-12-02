//! usage: netcheck <big-lama.pt> <dir> <size>: the hand-written network on <dir>/t<size>-{img,mask}.f32
//! against PyTorch's <dir>/t<size>-ref.f32; timings.
use burn::prelude::*;
use burn::tensor::{DeviceKind, FloatDType, IntDType, TensorData, f16};

fn read(p: &str) -> Vec<f32> {
    std::fs::read(p).unwrap().chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect()
}

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let (pt, dir, size): (&str, &str, usize) = (&a[1], &a[2], a[3].parse().unwrap());
    let mut d = Device::vulkan(DeviceKind::DefaultDevice);
    d.configure((FloatDType::F16, IntDType::I32)).map_err(|e| e.to_string())?;
    let t = std::time::Instant::now();
    let w = filmscan_inpaint::torchscript::read(std::path::Path::new(pt))?;
    let net = filmscan_inpaint::net::Lama::load(&w, &d)?;
    drop(w);
    println!("read + load: {:.2} s", t.elapsed().as_secs_f32());
    let img: Tensor<4> = Tensor::from_data(TensorData::new(read(&format!("{dir}/t{size}-img.f32")), [1, 3, size, size]).convert::<f16>(), &d);
    let mask: Tensor<4> = Tensor::from_data(TensorData::new(read(&format!("{dir}/t{size}-mask.f32")), [1, 1, size, size]).convert::<f16>(), &d);
    let reference = read(&format!("{dir}/t{size}-ref.f32"));
    let mut out = Vec::new();
    for i in 0..4 {
        let t = std::time::Instant::now();
        out = net.forward(img.clone(), mask.clone()).into_data().convert::<f32>().try_to_vec::<f32>().unwrap();
        println!("run {i}: {:.0} ms", t.elapsed().as_secs_f32() * 1000.0);
    }
    let m = read(&format!("{dir}/t{size}-mask.f32"));
    let (mut max, mut sum, mut n, mut nan) = (0f32, 0f64, 0usize, 0usize);
    for (i, (x, y)) in out.iter().zip(&reference).enumerate() {
        if x.is_nan() { nan += 1; continue; }
        max = max.max((x - y).abs());
        if m[i % (size * size)] > 0.0 { sum += (x - y).abs() as f64; n += 1; }
    }
    println!("vs PyTorch: max diff {:.2} of 255, mean in holes {:.3} of 255, NaN {nan}", max * 255.0, sum / n.max(1) as f64 * 255.0);
    Ok(())
}
