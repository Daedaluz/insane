//! An end-to-end run of the app's own jobs, without the window, for testing:
//!   e2e quick <exposure>                       quick scan; preview + exposure check
//!   e2e open <scan.tif>                        open a saved scan; every preview it sends
//!   e2e download                               LaMa's weights from upstream (to $INSANE_LAMA_MODELS)
//!   e2e warmup                                 LaMa's GPU warm-up; GPU memory held after it
//!   e2e fill <in.tif> <mask sample> <out.tif>   LaMa on the GPU as Remove dust runs it
//!   e2e scan <dpi> <exposure> <name>           scan, save, open, crop, mask (90), export before,
//!                                              LaMa, export after
//! Pictures and files go to $E2E_OUT (default: the current folder).
#[allow(dead_code)]
#[path = "../src/job.rs"]
mod job;

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};

use insane_photocraft::{Base, MaskSource, PhotoCraft};
use job::Msg;

fn out() -> PathBuf {
    std::env::var_os("E2E_OUT").map(PathBuf::from).unwrap_or_else(|| ".".into())
}

fn ppm(path: &std::path::Path, w: usize, h: usize, rgba: &[u8]) {
    let mut v = format!("P6\n{w} {h}\n255\n").into_bytes();
    for p in rgba.chunks(4) {
        v.extend_from_slice(&p[..3]);
    }
    std::fs::write(path, v).unwrap();
}

/// Runs until a terminal message; prints the log; returns what was seen.
#[derive(Default)]
struct Seen {
    preview: Option<(usize, usize, Vec<u8>, usize, usize, Option<insane_core::frame::Frame>)>,
    exposure: Option<(insane_core::exposure::Check, u32, u32)>,
    opened: Option<(String, u32)>,
    made: Option<serde_json::Value>,
    failed: Option<String>,
}

fn wait(rx: &mpsc::Receiver<Msg>, label: &str, stop: impl Fn(&Msg) -> bool) -> Seen {
    let t = std::time::Instant::now();
    let mut s = Seen::default();
    while let Ok(m) = rx.recv() {
        let end = stop(&m);
        match m {
            Msg::Stage(x) => println!("[{label} {:5.1}s] stage: {x}", t.elapsed().as_secs_f32()),
            Msg::Log(x) => println!("[{label} {:5.1}s] {x}", t.elapsed().as_secs_f32()),
            Msg::Preview { w, h, rgba, full_w, full_h, frame } => s.preview = Some((w, h, rgba, full_w, full_h, frame)),
            Msg::Exposure { check, at, suggested } => {
                println!("[{label}] exposure {at}%: clipped {:.3}%, overflow {:.4}%, p99.9 {:.3}, suggested {suggested}%", check.clipped * 100.0, check.overflow * 100.0, check.bright);
                s.exposure = Some((check, at, suggested));
            }
            Msg::Opened { name, dpi } => s.opened = Some((name, dpi)),
            Msg::RemaskDone(id) => s.made = id,
            Msg::Failed(e) => {
                println!("[{label}] FAILED: {e}");
                s.failed = Some(e);
            }
            Msg::Done(p) => println!("[{label} {:5.1}s] done: {}", t.elapsed().as_secs_f32(), p.display()),
            _ => {}
        }
        if end || s.failed.is_some() {
            break;
        }
    }
    println!("[{label}] took {:.1} s", t.elapsed().as_secs_f32());
    s
}

fn settings(dpi: u32, exposure: u32, name: &str) -> job::Settings {
    let profile = std::fs::read_dir(dirs().join(".local/share/color/icc/silverfast"))
        .ok()
        .and_then(|d| d.flatten().map(|e| e.path()).find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("SFprofT"))));
    job::Settings {
        dpi,
        exposure,
        infrared: true,
        ir_channels: [true; 3],
        picture_out: true,
        profile,
        orientation: insane_core::ops::Orientation { mirror: std::env::var_os("E2E_MIRROR").is_some(), ..Default::default() },
        folder: dirs().join("Pictures/Scans"),
        name: name.into(),
        device: None,
        sensitivity: 90.0,
        open_in_photocraft: true,
    }
}

fn dirs() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap())
}

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    for n in insane_photocraft::move_old_folders() {
        eprintln!("{n}");
    }
    if let Some(c) = insane_sane::Choice::from_env() {
        insane_sane::set_choice(c);
    }
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    match a[1].as_str() {
        "quick" => {
            let e: u32 = a[2].parse().unwrap();
            job::spawn_quick(settings(1800, e, "quick"), cancel, tx, || {});
            let s = wait(&rx, "quick", |m| matches!(m, Msg::QuickDone | Msg::Failed(_)));
            if let Some((w, h, rgba, fw, fh, f)) = s.preview {
                ppm(&out().join(format!("quick-{e}.ppm")), w, h, &rgba);
                println!("quick preview {w}x{h} of {fw}x{fh}, frame {f:?}");
            }
        }
        "open" => {
            // Opens a saved scan as the Open button does; writes every preview it sends.
            job::spawn_open(PathBuf::from(&a[2]), settings(1800, 100, "open"), tx, || {});
            let t = std::time::Instant::now();
            let mut n = 0;
            while let Ok(m) = rx.recv() {
                match m {
                    Msg::Preview { w, h, rgba, full_w, full_h, frame } => {
                        n += 1;
                        ppm(&out().join(format!("open-preview-{n}.ppm")), w, h, &rgba);
                        println!("[{:5.1}s] preview {n}: {w}x{h} of {full_w}x{full_h}, frame {frame:?}", t.elapsed().as_secs_f32());
                    }
                    Msg::Log(l) => println!("[{:5.1}s] {l}", t.elapsed().as_secs_f32()),
                    Msg::Done(_) => break,
                    Msg::Failed(e) => return Err(e),
                    _ => {}
                }
            }
        }
        "download" => {
            let t = std::time::Instant::now();
            let mut last = 0;
            let p = insane_inpaint::download::download(&AtomicBool::new(false), |d, n| {
                if d >= last + 50_000_000 || d == n {
                    println!("[{:5.1}s] {d} of {n}", t.elapsed().as_secs_f32());
                    last = d;
                }
            })?;
            println!("downloaded and checked: {}", p.display());
        }
        "warmup" => {
            // This process's GPU memory (amdgpu's per-client counters), in MiB.
            let gpu = || -> u64 {
                let mut seen = std::collections::HashSet::new();
                let mut kib = 0;
                for e in std::fs::read_dir("/proc/self/fdinfo").into_iter().flatten().flatten() {
                    let t = std::fs::read_to_string(e.path()).unwrap_or_default();
                    let id = t.lines().find(|l| l.starts_with("drm-client-id")).map(String::from);
                    if !t.contains("amdgpu") || id.is_none() || !seen.insert(id) {
                        continue;
                    }
                    for l in t.lines().filter(|l| l.starts_with("drm-memory-vram") || l.starts_with("drm-memory-gtt")) {
                        kib += l.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                    }
                }
                kib / 1024
            };
            let before = gpu();
            let s = insane_inpaint::warm_up()?;
            println!("warm-up {s:.1} s; GPU memory held: {before} MiB before, {} MiB after", gpu());
        }
        "fill" => {
            let t = std::time::Instant::now();
            let mut last = String::new();
            let r = job::fill_on_gpu(std::path::Path::new(&a[2]), a[3].parse().unwrap(), std::path::Path::new(&a[4]), &mut |d, n, text| {
                if n == 0 || d <= 1 || d == n {
                    println!("[{:5.1}s] {d}/{n} {text}", t.elapsed().as_secs_f32());
                }
                last = text.to_string();
            })?;
            println!("{r} ({:.1} s in all)", t.elapsed().as_secs_f32());
        }
        "scan" => {
            let (dpi, e, name): (u32, u32, &str) = (a[2].parse().unwrap(), a[3].parse().unwrap(), &a[4]);
            job::spawn(settings(dpi, e, name), cancel, tx.clone(), || {});
            let s = wait(&rx, "scan", |m| matches!(m, Msg::Done(_) | Msg::Failed(_)));
            if s.failed.is_some() {
                return Err("scan failed".into());
            }
            let (w, h, rgba, fw, fh, frame) = s.preview.unwrap();
            ppm(&out().join(format!("{name}-preview.ppm")), w, h, &rgba);
            println!("preview {w}x{h} of {fw}x{fh}, frame {frame:?}");
            let (doc, dpi) = s.opened.unwrap();
            // Crop to the suggested frame, as the Crop in PhotoCraft button.
            if let Some(f) = frame {
                println!("crop rect {:?}", f.crop_rect());
                job::spawn_geometry(Some(doc.clone()), insane_core::tiff::Geometry::Crop(f), 90.0, dpi, tx.clone(), || {});
                wait(&rx, "crop", |m| matches!(m, Msg::Log(_)));
            }
            // The Dust mask, new layer, sensitivity 90.
            job::spawn_remask(doc.clone(), None, String::new(), false, 90.0, dpi, tx.clone(), || {});
            let s = wait(&rx, "mask", |m| matches!(m, Msg::RemaskDone(_)));
            let id = s.made.ok_or("no mask")?;
            let mut pc = PhotoCraft::connect_or_launch()?;
            let masks = vec![MaskSource::LayerMask(id.clone())];
            let (before, k) = pc.export_for_fill_masks(&doc, &Base::Merged, &masks, job::MASK_LAYER, &format!("{name}-e2e-before.tif"))?;
            println!("before: {} (mask channel {k})", before.display());
            println!("layers: {:?}", pc.layers(&doc)?);
            println!("channels: {:?}", pc.alpha_channels(&doc)?);
            job::spawn_removal(job::Fill { document: doc.clone(), base: Base::Merged, masks: masks.clone(), into: None, name: String::new() }, tx.clone(), || {});
            let s = wait(&rx, "lama", |m| matches!(m, Msg::Done(_) | Msg::Failed(_)));
            if s.failed.is_some() {
                return Err("removal failed".into());
            }
            let (after, k) = pc.export_for_fill_masks(&doc, &Base::Merged, &masks, job::MASK_LAYER, &format!("{name}-e2e-after.tif"))?;
            println!("after: {} (mask channel {k})", after.display());
            println!("layers: {:?}", pc.layers(&doc)?);
        }
        _ => return Err("e2e quick <exposure> | scan <dpi> <exposure> <name>".into()),
    }
    Ok(())
}
