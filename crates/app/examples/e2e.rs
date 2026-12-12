//! An end-to-end run of the app's own jobs, without the window, for testing:
//!   e2e quick <exposure>                       quick scan; preview + exposure check
//!   e2e open <scan.tif>                        open a saved scan; every preview it sends
//!   e2e download                               LaMa's weights from upstream (to $INSANE_LAMA_MODELS)
//!   e2e warmup                                 LaMa's GPU warm-up; GPU memory held after it
//!   e2e fill <in.tif> <mask sample> <out.tif>   LaMa on the GPU as Remove dust runs it
//!   e2e scan <dpi> <exposure> <name>           New scan (a project), crop, mask (90), LaMa
//!   e2e newfrom <scan.tif> <name>              a new project from a saved scan's planes (as New scan
//!                                              would make it from the scanner)
//!   e2e rescanfrom <project> <scan.tif>        a rescan from a saved scan's planes, into a project
//!   e2e project <project>                      open a project; print its passes and the document
//!   e2e passwork <project> <pass>              crop (first time), mask and LaMa in one pass
//!   e2e adopt <scan.tif>                       make a loose scan a project
//!   e2e import <image>                         open an image as a new project
//!   e2e importfix <image> <x> <y> <w> <h>      import, then LaMa on the image's pass inside that
//!                                              rectangle (the selection as the mask)
//! The projects folder: $E2E_PROJECTS (default ~/Pictures/Scans).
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
        folder: projects(),
        name: name.into(),
        device: None,
        sensitivity: 90.0,
        open_in_photocraft: true,
    }
}

fn projects() -> PathBuf {
    std::env::var_os("E2E_PROJECTS").map(PathBuf::from).unwrap_or_else(|| dirs().join("Pictures/Scans"))
}

/// A saved scan's planes as developing would give them.
fn planes_of(tif: &std::path::Path) -> (insane_core::pipeline::Developed, insane_core::tiff::Raw16) {
    let raw = insane_core::tiff::read_raw16(tif).unwrap();
    // $E2E_TURN: quarter turns, then "m" to mirror (as a rescan developed with pass 1's setting
    // would come out), e.g. "2m".
    let turn = std::env::var("E2E_TURN").unwrap_or_default();
    let o = insane_core::ops::Orientation { quarters: turn.trim_end_matches('m').parse().unwrap_or(0), mirror: turn.ends_with('m') };
    let get = |n: &str| raw.extra_names.iter().position(|x| x == n).map(|i| raw.plane(3 + i).oriented(o));
    let d = insane_core::pipeline::Developed {
        red: raw.plane(0).oriented(o),
        green: raw.plane(1).oriented(o),
        blue: raw.plane(2).oriented(o),
        infrared: get("Infrared"),
        alignment: None,
        picture_out: None,
        dust_score: get("Dust score"),
    };
    (d, raw)
}

fn print_project(dir: &std::path::Path) {
    let p = insane_core::project::Project::load(dir).unwrap();
    println!("project {}: document {}, geometry {:?}", p.name, p.document(), p.geometry);
    for q in &p.passes {
        println!("  {}: file {}, size {:?}, group {:?}, layer {:?}, channels {:?}, placement {:?}", q.label(), q.file, q.size, q.group, q.layer, q.channels, q.placement.as_ref().map(|x| (x.tiles_used, x.residual, x.match_score)));
    }
    for l in &p.log {
        println!("  log: {l}");
    }
    let mut files: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| format!("{} ({} B)", e.file_name().to_string_lossy(), e.metadata().map(|m| m.len()).unwrap_or(0))).collect();
    files.sort();
    println!("  files: {}", files.join(", "));
}

fn print_tree(pc: &mut PhotoCraft, doc: &str) {
    let src = pc.fill_sources(doc).unwrap();
    for l in &src.layers {
        let mut depth = String::new();
        let mut parent = l.parent.clone();
        while let Some(p) = parent {
            depth += "    ";
            parent = src.layers.iter().find(|x| x.id == p).and_then(|x| x.parent.clone());
        }
        println!("  {depth}{} {:?}{}{}{}", l.id, l.name, if l.group { " [group]" } else { "" }, if l.has_mask { " [mask]" } else { "" }, if l.visible { "" } else { " (hidden)" });
    }
    println!("  channels: {:?}", src.channels);
}

fn dirs() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap())
}

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    if let Some(c) = insane_sane::Choice::from_env() {
        insane_sane::set_choice(c);
    }
    insane_photocraft::set_work_folder(projects());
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
            job::spawn(settings(dpi, e, name), job::ScanTarget::New { name: name.into() }, None, cancel, tx.clone(), || {});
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
                job::spawn_geometry(Some(doc.clone()), Some(projects().join(name)), insane_core::tiff::Geometry::Crop(f), 90.0, dpi, tx.clone(), || {});
                wait(&rx, "crop", |m| matches!(m, Msg::Log(_)));
            }
            // The Dust mask, new layer, sensitivity 90.
            let dir = projects().join(name);
            let pass = job::pass_ctx(&dir, &insane_core::project::Project::load(&dir).unwrap(), 1);
            job::spawn_remask(doc.clone(), None, String::new(), false, 90.0, dpi, pass.clone(), tx.clone(), || {});
            let s = wait(&rx, "mask", |m| matches!(m, Msg::RemaskDone(_)));
            let id = s.made.ok_or("no mask")?;
            let mut pc = PhotoCraft::connect_or_launch()?;
            let masks = vec![MaskSource::LayerMask(id.clone())];
            let (before, k) = pc.export_for_fill_masks(&doc, &Base::Merged, &masks, job::MASK_LAYER, &format!("{name}-e2e-before.tif"))?;
            println!("before: {} (mask channel {k})", before.display());
            println!("layers: {:?}", pc.layers(&doc)?);
            println!("channels: {:?}", pc.alpha_channels(&doc)?);
            job::spawn_removal(job::Fill { document: doc.clone(), base: Base::Merged, masks: masks.clone(), into: None, name: String::new(), pass }, tx.clone(), || {});
            let s = wait(&rx, "lama", |m| matches!(m, Msg::Done(_) | Msg::Failed(_)));
            if s.failed.is_some() {
                return Err("removal failed".into());
            }
            let (after, k) = pc.export_for_fill_masks(&doc, &Base::Merged, &masks, job::MASK_LAYER, &format!("{name}-e2e-after.tif"))?;
            println!("after: {} (mask channel {k})", after.display());
            println!("layers: {:?}", pc.layers(&doc)?);
        }
        "newfrom" => {
            let (tif, name) = (PathBuf::from(&a[2]), a[3].clone());
            let (d, raw) = planes_of(&tif);
            let dpi = raw.dpi.unwrap_or(1800.0).round() as u32;
            let mut s = settings(dpi, 100, &name);
            s.profile = None;
            let src = job::Source { meta: raw.meta.clone(), exposure: Some(100), range: Some((100, 400)), device: None };
            let dir = projects().join(&name);
            let tx2 = tx.clone();
            std::thread::spawn(move || {
                let send = |m: Msg| {
                    let _ = tx2.send(m);
                };
                match job::new_project(&s, &dir, &name, &d, &src, None, &send) {
                    Ok(p) => send(Msg::Done(p)),
                    Err(e) => send(Msg::Failed(e)),
                }
            });
            let s = wait(&rx, "newfrom", |m| matches!(m, Msg::Done(_) | Msg::Failed(_)));
            if s.failed.is_some() {
                return Err("newfrom failed".into());
            }
            print_project(&projects().join(&a[3]));
            let (doc, _) = s.opened.ok_or("not opened")?;
            print_tree(&mut PhotoCraft::connect_or_launch()?, &doc);
        }
        "rescanfrom" => {
            let (dir, tif) = (PathBuf::from(&a[2]), PathBuf::from(&a[3]));
            let (d, raw) = planes_of(&tif);
            let dpi = raw.dpi.unwrap_or(1800.0).round() as u32;
            let mut s = settings(dpi, 100, "rescan");
            s.profile = None;
            let src = job::Source { meta: raw.meta.clone(), exposure: Some(150), range: Some((100, 400)), device: None };
            let tx2 = tx.clone();
            let d2 = dir.clone();
            std::thread::spawn(move || {
                let send = |m: Msg| {
                    let _ = tx2.send(m);
                };
                match job::rescan(&s, &d2, &d, &src, None, &send) {
                    Ok(p) => send(Msg::Done(p)),
                    Err(e) => send(Msg::Failed(e)),
                }
            });
            let s = wait(&rx, "rescan", |m| matches!(m, Msg::Done(_) | Msg::Failed(_)));
            print_project(&dir);
            if let Some((w, h, rgba, ..)) = s.preview {
                ppm(&out().join("rescan-preview.ppm"), w, h, &rgba);
            }
            if s.failed.is_some() {
                return Err("rescan failed".into());
            }
            let (doc, _) = s.opened.ok_or("not opened")?;
            print_tree(&mut PhotoCraft::connect_or_launch()?, &doc);
        }
        "project" => {
            let dir = PathBuf::from(&a[2]);
            job::spawn_open_project(dir.clone(), settings(1800, 100, "open"), tx, || {});
            let s = wait(&rx, "project", |m| matches!(m, Msg::Done(_) | Msg::Failed(_)));
            if let Some((w, h, rgba, fw, fh, f)) = &s.preview {
                ppm(&out().join("project-preview.ppm"), *w, *h, rgba);
                println!("preview {w}x{h} of {fw}x{fh}, frame {f:?}");
            }
            if s.failed.is_some() {
                return Err("open failed".into());
            }
            print_project(&dir);
            let (doc, _) = s.opened.ok_or("not opened")?;
            print_tree(&mut PhotoCraft::connect_or_launch()?, &doc);
        }
        "passwork" => {
            // In one pass, as the tabs do: crop to the suggested frame (when nothing is cropped
            // yet), a Dust mask at 90, LaMa on the pass alone.
            let dir = PathBuf::from(&a[2]);
            let n: u32 = a[3].parse().unwrap();
            job::spawn_open_project(dir.clone(), settings(1800, 100, "open"), tx.clone(), || {});
            let s = wait(&rx, "open", |m| matches!(m, Msg::Done(_) | Msg::Failed(_)));
            let (doc, dpi) = s.opened.clone().ok_or("not opened")?;
            let p = insane_core::project::Project::load(&dir).unwrap();
            if p.geometry.is_empty() {
                if let Some((.., Some(f))) = s.preview {
                    job::spawn_geometry(Some(doc.clone()), Some(dir.clone()), insane_core::tiff::Geometry::Crop(f), 90.0, dpi, tx.clone(), || {});
                    wait(&rx, "crop", |m| matches!(m, Msg::Log(l) if l.contains("cropped") || l.contains("not") || l.contains("too large")));
                }
            }
            let p = insane_core::project::Project::load(&dir).unwrap();
            let pass = job::pass_ctx(&dir, &p, n).ok_or("no such pass in the document")?;
            job::spawn_remask(doc.clone(), None, String::new(), false, 90.0, dpi, Some(pass.clone()), tx.clone(), || {});
            let s = wait(&rx, "mask", |m| matches!(m, Msg::RemaskDone(_)));
            let id = s.made.ok_or("no mask")?;
            let mut pc = PhotoCraft::connect_or_launch()?;
            let src = pc.fill_sources(&doc)?;
            let in_pass = |l: &insane_photocraft::LayerInfo| {
                let mut parent = l.parent.clone();
                while let Some(x) = parent {
                    if x == pass.group {
                        return true;
                    }
                    parent = src.layers.iter().find(|y| y.id == x).and_then(|y| y.parent.clone());
                }
                false
            };
            let base: Vec<serde_json::Value> = src.layers.iter().filter(|l| l.pixels && !l.is_mask_layer() && in_pass(l)).map(|l| l.id.clone()).collect();
            println!("pass {n}: base layers {base:?}, mask {id}");
            job::spawn_removal(job::Fill { document: doc.clone(), base: Base::Layers(base), masks: vec![MaskSource::LayerMask(id)], into: None, name: String::new(), pass: Some(pass) }, tx.clone(), || {});
            let s = wait(&rx, "lama", |m| matches!(m, Msg::Done(_) | Msg::Failed(_)));
            if s.failed.is_some() {
                return Err("removal failed".into());
            }
            print_project(&dir);
            print_tree(&mut pc, &doc);
        }
        "import" | "importfix" => {
            let file = PathBuf::from(&a[2]);
            job::spawn_import(file.clone(), settings(1800, 100, "import"), tx.clone(), || {});
            let s = wait(&rx, "import", |m| matches!(m, Msg::Done(_) | Msg::Failed(_)));
            if s.failed.is_some() {
                return Err("import failed".into());
            }
            if let Some((w, h, rgba, fw, fh, f)) = &s.preview {
                ppm(&out().join("import-preview.ppm"), *w, *h, rgba);
                println!("preview {w}x{h} of {fw}x{fh}, frame {f:?}");
            }
            let (doc, _) = s.opened.ok_or("not opened")?;
            let dir = std::fs::read_dir(projects()).unwrap().flatten().map(|e| e.path()).filter(|p| p.join("project.json").is_file()).max_by_key(|p| std::fs::metadata(p.join("project.json")).and_then(|m| m.modified()).ok()).unwrap();
            print_project(&dir);
            let mut pc = PhotoCraft::connect_or_launch()?;
            print_tree(&mut pc, &doc);
            if a[1] == "importfix" {
                let n = |i: usize| a[i].parse::<u64>().unwrap();
                pc.activate(&doc)?;
                pc.run("select.rect", serde_json::json!({ "x": n(3), "y": n(4), "width": n(5), "height": n(6), "antiAlias": false }))?;
                let p = insane_core::project::Project::load(&dir).unwrap();
                let pass = job::pass_ctx(&dir, &p, 1).ok_or("no pass")?;
                let src = pc.fill_sources(&doc)?;
                let base: Vec<serde_json::Value> = src.layers.iter().filter(|l| l.pixels && !l.is_mask_layer() && l.parent.as_ref() == Some(&pass.group)).map(|l| l.id.clone()).collect();
                job::spawn_removal(job::Fill { document: doc.clone(), base: Base::Layers(base), masks: vec![MaskSource::Selection], into: None, name: String::new(), pass: Some(pass) }, tx.clone(), || {});
                let s = wait(&rx, "lama", |m| matches!(m, Msg::Done(_) | Msg::Failed(_)));
                if s.failed.is_some() {
                    return Err("removal failed".into());
                }
                let _ = pc.run("select.deselect", serde_json::json!({}));
                let shot = pc.export_base(&doc, &Base::Merged, job::MASK_LAYER, "importfix-after.tif")?;
                println!("after: {}", shot.display());
                print_tree(&mut pc, &doc);
            }
        }
        "adopt" => {
            job::spawn_adopt(PathBuf::from(&a[2]), settings(1800, 100, "adopt"), tx, || {});
            let s = wait(&rx, "adopt", |m| matches!(m, Msg::Done(_) | Msg::Failed(_)));
            if s.failed.is_some() {
                return Err("adopt failed".into());
            }
            let dir = PathBuf::from(&a[2]).with_extension("");
            print_project(&dir);
            if let Some((doc, _)) = s.opened {
                print_tree(&mut PhotoCraft::connect_or_launch()?, &doc);
            }
        }
        _ => return Err("e2e quick <exposure> | scan <dpi> <exposure> <name> | newfrom <tif> <name> | rescanfrom <project> <tif> | project <dir> | passwork <dir> <pass> | adopt <tif>".into()),
    }
    Ok(())
}
