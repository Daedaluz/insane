//! The work behind the buttons, on a worker thread.
//!
//! * Scan: scan the passes, develop and save an RGBI TIFF (16-bit RGB + an "Infrared" channel);
//!   open it in PhotoCraft and add the "Dust mask" layer: a green fill layer whose layer mask is
//!   the dust found in the infrared, to check and edit there.
//! * Remove dust: take the active PhotoCraft document with its (edited) "Dust mask" layer mask,
//!   fill it with LaMa and add the result as a layer below the mask layer, for a before/after.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use insane_core::project::{self, Project};
use insane_core::{dust, exposure, frame, ops::Orientation, ops::Plane, pipeline, tiff};
use insane_photocraft::{PhotoCraft, exchange_dir};
use insane_sane::{Sane, Value};

#[derive(Clone, Debug)]
pub struct Settings {
    pub dpi: u32,
    /// Exposure, % (100–400), from the driver's exposure option.
    pub exposure: u32,
    pub infrared: bool,
    /// Which channels of the infrared pass (red, green, blue lines) make the infrared.
    pub ir_channels: [bool; 3],
    /// Take the picture out of the infrared (so dark parts are not taken for dust).
    pub picture_out: bool,
    /// ICC profile to embed (the SilverFast profile for the film type), or none.
    pub profile: Option<PathBuf>,
    /// Extra clockwise quarter turns, on top of righting the scanner's upside-down frame.
    pub orientation: Orientation,
    pub folder: PathBuf,
    pub name: String,
    /// The SANE device to scan with (its name), or the first OpticFilm found.
    pub device: Option<String>,
    pub sensitivity: f32,
    pub open_in_photocraft: bool,

}

pub enum Msg {
    Stage(String),
    Progress(f32),
    Log(String),
    /// The developed scan, small, as it now is (turned and mirrored as set). `frame` is the
    /// suggested crop in the scan's pixels (`full_w` × `full_h`), if the picture was found.
    Preview { w: usize, h: usize, rgba: Vec<u8>, full_w: usize, full_h: usize, frame: Option<frame::Frame> },
    /// What the active PhotoCraft document offers to fill from (None: no PhotoCraft or document).
    Sources(Option<FillSources>, Option<(String, u64)>),
    /// The active document did not change since the last reading.
    SourcesUnchanged,
    /// The scanners found, or why not.
    Devices(Result<Vec<(String, String)>, String>),
    /// What the chosen scanner can do, or why it could not be read.
    Caps(Result<Caps, String>),
    /// A quick scan finished (its preview was sent).
    QuickDone,
    /// How the colour pass's exposure fitted: the check, the exposure it was scanned at and the
    /// one suggested.
    Exposure { check: exposure::Check, at: u32, suggested: u32 },
    /// The scan was cropped in PhotoCraft.
    Cropped,
    /// The GPU LaMa's warm-up: started, done (seconds) or failed.
    Lama(LamaState),
    /// A dust-mask rebuild finished (successfully or not).
    RemaskDone(Option<serde_json::Value>),
    /// The scan is open in PhotoCraft under this name, at this resolution.
    Opened { name: String, dpi: u32 },
    /// The project in this folder is the current one, as it now is.
    Project(PathBuf, Project),
    /// A quick scan, held for the next scan's project.
    Prescan(HeldPrescan),
    /// The held quick scan went into a project.
    PrescanKept,
    Done(PathBuf),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum LamaState {
    /// Downloading the weights: bytes so far, of.
    Downloading(u64, u64),
    Preparing,
    Ready(f32),
    Failed(String),
}

/// Downloads LaMa's weights (see [`insane_inpaint::download`]), then readies it on the GPU.
pub fn spawn_lama_download(tx: Sender<Msg>, repaint: impl Fn() + Send + Clone + 'static) {
    std::thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        let r = insane_inpaint::download::download(&cancel, |done, total| {
            let _ = tx.send(Msg::Lama(LamaState::Downloading(done, total)));
            repaint();
        });
        match r {
            Ok(path) => {
                let _ = tx.send(Msg::Log(format!("LaMa downloaded to {}", path.display())));
                spawn_lama_warm_up(tx, repaint);
            }
            Err(e) => {
                let _ = tx.send(Msg::Lama(LamaState::Failed(e)));
                repaint();
            }
        }
    });
}

/// Readies LaMa on the GPU in the background (see [`insane_inpaint::warm_up`]), when its
/// weights are installed.
pub fn spawn_lama_warm_up(tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    if !insane_inpaint::available() {
        return;
    }
    std::thread::spawn(move || {
        let _ = tx.send(Msg::Lama(LamaState::Preparing));
        repaint();
        let r = insane_inpaint::warm_up();
        let _ = tx.send(Msg::Lama(match r {
            Ok(s) => LamaState::Ready(s),
            Err(e) => LamaState::Failed(e),
        }));
        repaint();
    });
}

/// The name of the scan's own layer (instead of "Background").
pub const SCAN_LAYER: &str = "Scan";
/// The layer of an imported image.
pub const IMAGE_LAYER: &str = "Image";

/// The green fill layer whose layer mask is the dust.
pub const MASK_LAYER: &str = "Dust mask";
pub const DUST_LAYER: &str = "Dust removed (LaMa)";

/// The channel with the dust found against the local noise (new scans; see
/// `insane_core::detect`). Masks are made from it when a document has it, else from the
/// infrared.
pub const DUST_SCORE: &str = "Dust score";

/// Which channel to find dust in and the plug-in's parameters for it: the pass's own dust score
/// or infrared, else the document's "Dust score" or "Infrared".
fn dust_source(pc: &mut PhotoCraft, document: &str, pass: Option<&PassCtx>, settings: &dust::MaskSettings) -> Result<(String, bool, String), String> {
    let have = pc.alpha_channels(document)?;
    let (score, ir) = match pass {
        Some(p) => (p.dust_score.clone(), p.infrared.clone()),
        None => (Some(DUST_SCORE.to_string()), Some("Infrared".to_string())),
    };
    if let Some(sc) = score.filter(|c| have.contains(c)) {
        return Ok((sc, true, settings.score_params(1)));
    }
    if let Some(ir) = ir.filter(|c| have.contains(c)) {
        return Ok((ir, false, settings.plugin_params(1)));
    }
    Err(match pass {
        Some(p) => format!("pass {} has no infrared in the document (no {} channel)", p.number, p.infrared.clone().unwrap_or_else(|| "infrared".into())),
        None => format!("\"{document}\" has no Infrared channel to find dust in"),
    })
}

/// Puts a layer inSANE just made at the top of the document into the pass's group (at its
/// top), and shows that pass alone when others would cover it. Says what it hid.
fn into_pass(pc: &mut PhotoCraft, doc: &str, pass: &PassCtx, layer: &serde_json::Value, send: &dyn Fn(Msg)) -> Result<(), String> {
    let inside = pc.fill_sources(doc)?.layers.iter().any(|l| &l.id == layer && l.parent.as_ref() == Some(&pass.group));
    if !inside {
        pc.move_layer(doc, layer, &pass.group, "into")?;
    }
    solo(pc, doc, pass, send)
}

/// Shows the pass's group and hides the other passes' (they would cover it).
fn solo(pc: &mut PhotoCraft, doc: &str, pass: &PassCtx, send: &dyn Fn(Msg)) -> Result<(), String> {
    let hidden = pc.solo_group(doc, &pass.group, &pass.others)?;
    if !hidden.is_empty() {
        send(Msg::Log(format!("PhotoCraft: hid {} to show pass {} (show them again in the Layers panel)", hidden.join(", "), pass.number)));
    }
    Ok(())
}

/// Scans: a new project (`ScanTarget::New`) or a rescan into one. `prescan`, a held quick scan,
/// goes into that project.
pub fn spawn(s: Settings, target: ScanTarget, prescan: Option<HeldPrescan>, cancel: Arc<AtomicBool>, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let send = |m: Msg| {
            let _ = tx.send(m);
            repaint();
        };
        match run(&s, &target, prescan, &cancel, &send) {
            Ok(p) => send(Msg::Done(p)),
            Err(e) => send(Msg::Failed(e)),
        }
    });
}

pub use insane_photocraft::{Base, FillSources, MaskSource};

/// What a Remove dust run fills: `base` of `document` inside `masks` (combined), and where the
/// result goes: a new layer (`into: None`) or merged into a layer.
#[derive(Clone, Debug)]
pub struct Fill {
    pub document: String,
    pub base: Base,
    pub masks: Vec<MaskSource>,
    pub into: Option<serde_json::Value>,
    /// The new layer's name (empty: [`DUST_LAYER`]); "… 2", "… 3" if it is taken.
    pub name: String,
    /// The pass it works in (a project's document), if any.
    pub pass: Option<PassCtx>,
}

/// Opens a saved scan instead of scanning: the preview and the suggested crop from the file, the
/// document in PhotoCraft (switched to if it is open already), and a Dust mask layer if it has
/// none and the setting asks for one.
pub fn spawn_open(path: PathBuf, s: Settings, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let send = |m: Msg| {
            let _ = tx.send(m);
            repaint();
        };
        match open_scan(&path, &s, &send) {
            Ok(p) => send(Msg::Done(p)),
            Err(e) => send(Msg::Failed(e)),
        }
    });
}

fn open_scan(path: &std::path::Path, s: &Settings, send: &dyn Fn(Msg)) -> Result<PathBuf, String> {
    send(Msg::Stage(format!("Reading {}", path.display())));
    let raw = tiff::read_raw16(path).map_err(|e| e.to_string())?;
    if raw.samples < 3 {
        return Err("not an RGB scan".into());
    }
    let (r, g, b) = (raw.plane(0), raw.plane(1), raw.plane(2));
    let ir_index = raw.extra_names.iter().position(|n| n == "Infrared").map(|k| 3 + k).or((raw.samples > 3 && raw.extra_names.is_empty()).then_some(3));
    let ir = ir_index.map(|k| raw.plane(k));
    send(Msg::Progress(0.4));
    let (pw, ph, rgba) = preview(&r, &g, &b);
    let found = match &ir {
        Some(ir) => frame::detect(ir),
        None => {
            let mut lum = Plane::new(r.w, r.h);
            for i in 0..lum.px.len() {
                lum.px[i] = (r.px[i] + g.px[i] + b.px[i]) / 3.0;
            }
            frame::detect(&lum)
        }
    };
    // The file is already turned as it should be: made at the current setting.
    send(Msg::Preview { w: pw, h: ph, rgba, full_w: r.w, full_h: r.h, frame: found });
    // inSANE's own scans say their exposure ("…, exposure 400%, …").
    let at = raw.description.as_deref().and_then(|d| d.split("exposure ").nth(1)).and_then(|t| t.split('%').next()).and_then(|n| n.trim().parse::<u32>().ok());
    if let Some(at) = at {
        report_exposure([&r, &g, &b], found.as_ref(), at, (100, 400), send);
    }
    if ir.is_some() && !raw.extra_names.iter().any(|n| n == DUST_SCORE) {
        send(Msg::Log(if raw.description.as_deref().is_some_and(|d| d.contains("picture taken out of the infrared")) {
            "This scan has no dust score (made before inSANE judged dust against the noise): masks come from the infrared".into()
        } else {
            "This scan's infrared still shows the picture (made before inSANE took it out): dark parts may be taken for dust; a sensitivity around 70 suits it".into()
        }));
    }
    let dpi = raw.dpi.filter(|d| *d > 50.0).map(|d| d.round() as u32).unwrap_or(s.dpi);
    send(Msg::Log(format!(
        "Opened {}: {} × {} px, {dpi} dpi{}",
        path.display(),
        r.w,
        r.h,
        if ir.is_some() { ", with infrared" } else { ", no infrared (no dust mask)" }
    )));
    send(Msg::Progress(0.6));
    if s.open_in_photocraft {
        send(Msg::Stage("Opening in PhotoCraft".into()));
        let mut pc = PhotoCraft::connect_or_launch()?;
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let doc = match pc.document_index(&name)? {
            Some(_) => {
                pc.activate(&name)?;
                send(Msg::Log(format!("PhotoCraft: \"{name}\" was open already; switched to it")));
                // It may be turned, mirrored or cropped there and not saved: show it as it is
                // there, so the buttons here act on what the preview shows.
                match preview_from_photocraft(&mut pc, &name) {
                    Ok(Some(m)) => send(m),
                    Ok(None) => {}
                    Err(e) => send(Msg::Log(format!("The preview is of the file, which may differ from PhotoCraft's copy: {e}"))),
                }
                name
            }
            None => {
                let d = pc.open(path)?;
                pc.name_background(&d, SCAN_LAYER)?;
                d
            }
        };
        send(Msg::Opened { name: doc.clone(), dpi });
    }
    send(Msg::Progress(1.0));
    Ok(path.to_path_buf())
}

/// Opens a project: its preview (pass 1 through the geometry, or PhotoCraft's copy when the
/// document is open there already) and its document in PhotoCraft.
pub fn spawn_open_project(dir: PathBuf, s: Settings, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let send = |m: Msg| {
            let _ = tx.send(m);
            repaint();
        };
        match open_project(&dir, &s, &send) {
            Ok(p) => send(Msg::Done(p)),
            Err(e) => send(Msg::Failed(e)),
        }
    });
}

/// Pass 1 of a project as the document has it (through its geometry), small (`max_side` px
/// at most on the long side): the colour planes, the infrared if any, and the scale (document
/// pixels per preview pixel).
fn project_preview(dir: &std::path::Path, p: &Project, max_side: usize) -> Result<(Vec<Plane>, Option<Plane>, f64), String> {
    let first = p.passes.first().ok_or("the project has no scan")?;
    let raw = tiff::read_raw16(&dir.join(&first.file)).map_err(|e| format!("{}: {e}", first.file))?;
    let [dw, dh] = p.document_size().unwrap_or([raw.width, raw.height]);
    let k = dw.max(dh).div_ceil(max_side).max(1);
    let kf = k as f64;
    // A preview pixel x is the document's k·x; back to pass 1; then binned by k again.
    let s = |f: f64| insane_core::align::Affine([f, 0.0, 0.0, 0.0, f, 0.0]);
    let m = project::to_index(&project::compose(&s(1.0 / kf), &project::compose(&p.document_to_first(), &s(kf))));
    let (ow, oh) = ((dw / k).max(1), (dh / k).max(1));
    let get = |c: usize| insane_core::align::warp_to(&insane_core::align::bin(&raw.plane(c), k), m, ow, oh);
    let rgb = vec![get(0), get(1), get(2)];
    let ir = raw.extra_names.iter().position(|n| n == "Infrared").map(|i| get(3 + i));
    Ok((rgb, ir, kf))
}

fn open_project(dir: &std::path::Path, s: &Settings, send: &dyn Fn(Msg)) -> Result<PathBuf, String> {
    send(Msg::Stage(format!("Opening the project {}", dir.display())));
    let mut p = Project::load(dir).map_err(|e| e.to_string())?;
    if p.passes.is_empty() {
        return Err(format!("{} has no scan yet", dir.display()));
    }
    send(Msg::Project(dir.to_path_buf(), p.clone()));
    let first = p.passes[0].clone();
    let [dw, dh] = p.document_size().unwrap_or(first.size);
    let as_saved = p.clone();
    let preview_of_file = |send: &dyn Fn(Msg)| -> Result<(), String> {
        let (rgb, ir, k) = project_preview(dir, &as_saved, 1800)?;
        // An imported photo has no mount to find a crop from.
        let found = if as_saved.is_imported() { None } else { suggest_frame(&rgb[0], &rgb[1], &rgb[2], ir.as_ref()) };
        let frame = found.map(|f| frame::Frame { cx: (f.cx + 0.5) * k - 0.5, cy: (f.cy + 0.5) * k - 0.5, w: f.w * k, h: f.h * k, angle: f.angle });
        let (pw, ph, rgba) = preview(&rgb[0], &rgb[1], &rgb[2]);
        send(Msg::Preview { w: pw, h: ph, rgba, full_w: dw, full_h: dh, frame });
        if let Some(at) = first.exposure {
            report_exposure([&rgb[0], &rgb[1], &rgb[2]], found.as_ref(), at, (100, 400), send);
        }
        Ok(())
    };
    send(Msg::Log(format!(
        "Project {}: {} pass{}, {dw} × {dh} px, {} dpi",
        p.name,
        p.passes.len(),
        if p.passes.len() == 1 { "" } else { "es" },
        first.dpi
    )));
    send(Msg::Progress(0.3));
    if !s.open_in_photocraft {
        preview_of_file(send)?;
        send(Msg::Progress(1.0));
        return Ok(dir.to_path_buf());
    }
    send(Msg::Stage("Opening in PhotoCraft".into()));
    let mut pc = PhotoCraft::connect_or_launch()?;
    let was_open = pc.document_index(&p.document())?.is_some();
    let doc = project_document(&mut pc, dir, &mut p, send)?;
    refresh_ids(&mut pc, &doc, dir, &mut p)?;
    send(Msg::Progress(0.7));
    // Open already: it may have changes not saved yet; show it as PhotoCraft has it.
    let shown = if was_open {
        match preview_from_photocraft(&mut pc, &doc) {
            Ok(Some(m)) => {
                send(m);
                true
            }
            Ok(None) => false,
            Err(e) => {
                send(Msg::Log(format!("The preview is of the files, which may differ from PhotoCraft's copy: {e}")));
                false
            }
        }
    } else {
        false
    };
    if !shown {
        preview_of_file(send)?;
    }
    send(Msg::Opened { name: doc, dpi: first.dpi });
    send(Msg::Project(dir.to_path_buf(), p));
    send(Msg::Progress(1.0));
    Ok(dir.to_path_buf())
}

/// Makes a loose scan (a TIFF from before projects) a project: a folder of its name next to it,
/// the file moved in as pass 1, and the document (the open one, with its layers, if it is open
/// in PhotoCraft; else made from the file) saved as the project's.
pub fn spawn_adopt(tif: PathBuf, s: Settings, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let send = |m: Msg| {
            let _ = tx.send(m);
            repaint();
        };
        match adopt(&tif, &s, &send) {
            Ok(p) => send(Msg::Done(p)),
            Err(e) => send(Msg::Failed(e)),
        }
    });
}

fn adopt(tif: &std::path::Path, s: &Settings, send: &dyn Fn(Msg)) -> Result<PathBuf, String> {
    let stem = tif.file_stem().map(|n| n.to_string_lossy().to_string()).ok_or("no file name")?;
    let folder = tif.parent().ok_or("no folder")?;
    let dir = folder.join(&stem);
    if dir.exists() {
        return Err(format!("{} exists already", dir.display()));
    }
    send(Msg::Stage(format!("Making {} a project", tif.display())));
    let raw = tiff::read_raw16(tif).map_err(|e| e.to_string())?;
    let desc = raw.description.clone().unwrap_or_default();
    let exposure = desc.split("exposure ").nth(1).and_then(|t| t.split('%').next()).and_then(|n| n.trim().parse::<u32>().ok());
    let quarters = desc.split("turned ").nth(1).and_then(|t| t.split('°').next()).and_then(|n| n.trim().parse::<u32>().ok()).map(|d| (d / 90 % 4) as u8).unwrap_or(0);
    let dpi = raw.dpi.filter(|d| *d > 50.0).map(|d| d.round() as u32).unwrap_or(s.dpi);
    let mut p = Project::new(&stem);
    let (ir, score) = Project::channel_names(1);
    let has = |n: &str| raw.extra_names.iter().any(|x| x == n);
    p.passes.push(project::Pass {
        number: 1,
        file: p.pass_file(1),
        dpi,
        exposure,
        infrared: has("Infrared"),
        ir_channels: [true; 3],
        picture_out: desc.contains("picture taken out"),
        profile: None,
        orientation: project::Turn { quarters, mirror: desc.contains("mirrored") },
        size: [raw.width, raw.height],
        scanned: raw.meta.scanned.clone(),
        device: None,
        group: None,
        layer: None,
        channels: project::Channels { infrared: has("Infrared").then_some(ir), dust_score: has(DUST_SCORE).then_some(score) },
        placement: None,
        imported: None,
    });
    drop(raw);
    let open_name = tif.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut pc = if s.open_in_photocraft { Some(PhotoCraft::connect_or_launch()?) } else { None };
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let moved = dir.join(p.pass_file(1));
    std::fs::rename(tif, &moved).map_err(|e| format!("moving {} into {}: {e}", tif.display(), dir.display()))?;
    p.note(local_time("%Y-%m-%d %H:%M"), format!("Made a project from {}", tif.display()));
    p.save(&dir).map_err(|e| e.to_string())?;
    send(Msg::Log(format!("Moved {} to {}", tif.display(), moved.display())));
    if let Some(pc) = &mut pc {
        let doc = if pc.document_index(&open_name)?.is_some() {
            // Open with its layers: they become pass 1's group, as they are.
            let label = p.passes[0].label();
            let group = pc.group_all(&open_name, &label, PASS_COLOR)?;
            let layers = pc.fill_sources(&open_name)?.layers;
            let scan = layers
                .iter()
                .filter(|l| l.parent.as_ref() == Some(&group) && l.pixels)
                .find(|l| l.name == SCAN_LAYER || l.name == "Background")
                .or_else(|| layers.iter().rev().find(|l| l.parent.as_ref() == Some(&group) && l.pixels))
                .map(|l| l.id.clone());
            let doc = pc.save_as(&open_name, &dir.join(p.document()))?;
            p.passes[0].group = PhotoCraft::id_of(&group);
            p.passes[0].layer = scan.as_ref().and_then(PhotoCraft::id_of);
            send(Msg::Log(format!("PhotoCraft: \"{open_name}\" was open: its layers are pass 1's group, saved as {}", p.document())));
            doc
        } else {
            build_document(pc, &dir, &mut p)?
        };
        p.save(&dir).map_err(|e| e.to_string())?;
        send(Msg::Opened { name: doc, dpi });
    }
    send(Msg::Project(dir.clone(), p));
    Ok(dir)
}

/// Opens an image file (a photo, an old scan from elsewhere: anything PhotoCraft opens) as a
/// new project, to repair it: the original copied into the folder as it is, the document made
/// RGB 16-bit, its layers grouped as the image's, a 16-bit TIFF of it as pass 1's file (for the
/// preview and file-based crops), saved as the project's document.
pub fn spawn_import(file: PathBuf, s: Settings, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let send = |m: Msg| {
            let _ = tx.send(m);
            repaint();
        };
        match import_image(&file, &s, &send) {
            Ok(p) => send(Msg::Done(p)),
            Err(e) => send(Msg::Failed(e)),
        }
    });
}

/// A folder name from a file name: letters, digits and . - _ kept, the rest made "-".
fn folder_name(stem: &str) -> String {
    let n: String = stem.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }).collect();
    let n = n.trim_matches(|c| c == '-' || c == '.').to_string();
    if n.is_empty() { "image".into() } else { n }
}

pub fn import_image(file: &std::path::Path, s: &Settings, send: &dyn Fn(Msg)) -> Result<PathBuf, String> {
    if !file.is_file() {
        return Err(format!("{} is not a file", file.display()));
    }
    let file_name = file.file_name().map(|n| n.to_string_lossy().to_string()).ok_or("no file name")?;
    let stem = folder_name(&file.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    // A folder of its own, named after the file ("-2", "-3", … when taken).
    let mut name = stem.clone();
    let mut k = 2;
    while s.folder.join(&name).exists() {
        name = format!("{stem}-{k}");
        k += 1;
    }
    let dir = s.folder.join(&name);
    send(Msg::Stage(format!("Opening {file_name} as the project {name}")));
    let mut p = Project::new(&name);
    // The original, as it came; beside pass 1's TIFF, which takes "<name>.tif".
    let kept = if file_name == p.pass_file(1) {
        let ext = file.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
        format!("{name}-original.{ext}")
    } else {
        file_name.clone()
    };
    let mut pc = PhotoCraft::connect_or_launch()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let made = (|| -> Result<String, String> {
        let original = dir.join(&kept);
        std::fs::copy(file, &original).map_err(|e| format!("copying {} into {}: {e}", file.display(), dir.display()))?;
        send(Msg::Log(format!("Copied {} to {}", file.display(), original.display())));
        // The picture as 16-bit RGB: an RGB TIFF inSANE reads directly (its own scans, with their
        // infrared), anything else decoded by PhotoCraft and exported flat.
        let raw = match tiff::read_raw16(&original) {
            Ok(r) if r.samples >= 3 => r,
            _ => {
                send(Msg::Stage(format!("Reading {file_name} with PhotoCraft")));
                let doc = pc.open(&original).map_err(|e| format!("PhotoCraft could not open {file_name}: {e}"))?;
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                let exported = pc.export_base(&doc, &Base::Merged, MASK_LAYER, &format!("import-{stamp}.tif"));
                let _ = pc.close_own(&doc);
                let exported = exported?;
                let r = tiff::read_raw16(&exported).map_err(|e| format!("{file_name}: {e}"));
                let _ = std::fs::remove_file(&exported);
                r?
            }
        };
        send(Msg::Progress(0.4));
        let (w, h, n) = (raw.width, raw.height, raw.samples);
        // Grey (with or without alpha) becomes RGB; an alpha sample is left out (the export is flat).
        let colour = if n >= 3 { 3 } else { 1 };
        let plane = |c: usize| raw.plane(if colour == 3 { c } else { 0 });
        let (r, g, b) = (plane(0), plane(1), plane(2));
        let extra = |name: &str| raw.extra_names.iter().position(|x| x == name).map(|i| raw.plane(3 + i));
        let (ir, score) = if colour == 3 { (extra("Infrared"), extra(DUST_SCORE)) } else { (None, None) };
        let dpi = raw.dpi.filter(|d| *d > 1.0).unwrap_or(300.0);
        let description = format!("Imported from {file_name}{}", raw.description.as_deref().map(|d| format!("; {d}")).unwrap_or_default());
        let pass_file = dir.join(p.pass_file(1));
        write_pass(&pass_file, &r, &g, &b, ir.as_ref(), score.as_ref(), raw.icc.as_deref(), dpi, description, raw.meta.clone())?;
        let (ir_name, score_name) = Project::channel_names(1);
        p.passes.push(project::Pass {
            number: 1,
            file: p.pass_file(1),
            dpi: dpi.round() as u32,
            exposure: None,
            infrared: ir.is_some(),
            ir_channels: [true; 3],
            picture_out: score.is_some(),
            profile: None,
            orientation: project::Turn::default(),
            size: [w, h],
            scanned: raw.meta.scanned.clone(),
            device: None,
            group: None,
            layer: None,
            channels: project::Channels { infrared: ir.is_some().then_some(ir_name), dust_score: score.is_some().then_some(score_name) },
            placement: None,
            imported: Some(kept.clone()),
        });
        send(Msg::Progress(0.6));
        build_document(&mut pc, &dir, &mut p)
    })();
    let doc = match made {
        Ok(d) => d,
        Err(e) => {
            // Nothing half-made left behind: the folder holds only the copy and what was written here.
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
    };
    p.note(local_time("%Y-%m-%d %H:%M"), format!("Opened the image {}", file.display()));
    p.save(&dir).map_err(|e| e.to_string())?;
    send(Msg::Progress(0.85));
    let (rgb, _, _) = project_preview(&dir, &p, 1800)?;
    let [dw, dh] = p.document_size().unwrap_or(p.passes[0].size);
    // No suggested crop: that looks for a slide's mount, which a photo does not have.
    let (pw, ph, rgba) = preview(&rgb[0], &rgb[1], &rgb[2]);
    send(Msg::Preview { w: pw, h: ph, rgba, full_w: dw, full_h: dh, frame: None });
    send(Msg::Log(if p.passes[0].infrared {
        format!("Project {name}: {dw} × {dh} px, with its infrared: build the mask from it on the Mask tab")
    } else {
        format!("Project {name}: {dw} × {dh} px. No infrared: paint the damage on the Mask tab (Create mask), then Remove dust")
    }));
    send(Msg::Opened { name: doc, dpi: p.passes[0].dpi });
    send(Msg::Project(dir.clone(), p));
    send(Msg::Progress(1.0));
    Ok(dir)
}

/// The preview and suggested crop of `document` as PhotoCraft holds it now (Msg::Preview), from
/// a small copy. None for large documents: their turns, mirrors and crops are made in the file,
/// so it shows what PhotoCraft has.
fn preview_from_photocraft(pc: &mut PhotoCraft, document: &str) -> Result<Option<Msg>, String> {
    let (w, h) = pc.document_size(document)?;
    if w * h > LARGE_PIXELS {
        return Ok(None);
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let (file, _) = pc.preview_tiff(document, 1600, MASK_LAYER, &format!("insane-preview-{stamp}.tif"))?;
    let channels = pc.alpha_channels(document)?;
    let raw = tiff::read_raw16(&file).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&file);
    let raw = raw?;
    if raw.samples < 3 {
        return Err("PhotoCraft's copy is not RGB".into());
    }
    let (r, g, b) = (raw.plane(0), raw.plane(1), raw.plane(2));
    let ir = channels.iter().position(|c| c == "Infrared").filter(|k| 3 + k < raw.samples).map(|k| raw.plane(3 + k));
    let found = match &ir {
        Some(ir) => frame::detect(ir),
        None => {
            let mut lum = Plane::new(r.w, r.h);
            for i in 0..lum.px.len() {
                lum.px[i] = (r.px[i] + g.px[i] + b.px[i]) / 3.0;
            }
            frame::detect(&lum)
        }
    };
    // The frame in the full document's pixels.
    let (kx, ky) = (w as f64 / r.w as f64, h as f64 / r.h as f64);
    let frame = found.map(|f| frame::Frame { cx: (f.cx + 0.5) * kx - 0.5, cy: (f.cy + 0.5) * ky - 0.5, w: f.w * kx, h: f.h * ky, angle: f.angle });
    let (pw, ph, rgba) = preview(&r, &g, &b);
    Ok(Some(Msg::Preview { w: pw, h: ph, rgba, full_w: w as usize, full_h: h as usize, frame }))
}

/// Reads what the active PhotoCraft document offers to fill (quietly; None when PhotoCraft or a
/// document is not there). Cheap when nothing changed: `known` is the (document, revision) read
/// last time, and the full inspection (slow on large images) only runs when that differs.
pub fn spawn_sources(known: Option<(String, u64)>, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let r = (|| -> Result<Option<(FillSources, (String, u64))>, String> {
            let mut pc = PhotoCraft::attach_if_running().ok_or("PhotoCraft is not running")?;
            let s = pc.session()?;
            let active = s["active"].as_u64().ok_or("no document")?;
            let doc = s["documents"].as_array().and_then(|d| d.get(active as usize)).cloned().ok_or("no document")?;
            let key = (doc["name"].as_str().unwrap_or("").to_string(), doc["revision"].as_u64().unwrap_or(0));
            if known.as_ref() == Some(&key) {
                return Ok(None);
            }
            Ok(Some((pc.fill_sources(&key.0)?, key)))
        })();
        let _ = tx.send(match r {
            Ok(Some((src, key))) => Msg::Sources(Some(src), Some(key)),
            Ok(None) => Msg::SourcesUnchanged,
            Err(_) => Msg::Sources(None, None),
        });
        repaint();
    });
}

pub fn spawn_removal(fill: Fill, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let send = |m: Msg| {
            let _ = tx.send(m);
            repaint();
        };
        match remove_dust(&fill, &send) {
            Ok(p) => send(Msg::Done(p)),
            Err(e) => send(Msg::Failed(e)),
        }
    });
}

/// The scan to work on: `known` (the last scan this window opened) if it is still open, else the
/// active document if it is a scan (has an Infrared channel).
fn scan_document(pc: &mut PhotoCraft, known: Option<String>) -> Result<String, String> {
    if let Some(d) = known {
        if pc.document_index(&d)?.is_some() {
            return Ok(d);
        }
    }
    let d = pc.active_name().map_err(|_| "No scan is open in PhotoCraft".to_string())?;
    if !pc.alpha_channels(&d)?.iter().any(|c| c == "Infrared") {
        return Err(format!("The active document \"{d}\" is not a scan (it has no Infrared channel)"));
    }
    Ok(d)
}

/// The scanner delivers the frame upside down: a half turn, then the user's orientation.
pub fn develop_orientation(user: Orientation) -> Orientation {
    let o = Orientation { quarters: 2, mirror: false }.then_rotate(user.quarters);
    if user.mirror { o.then_flip_h() } else { o }
}

/// Shows or hides the infrared as a view-only layer under the mask layer `under`.
pub fn spawn_show_infrared(document: String, under: Option<serde_json::Value>, on: bool, pass: Option<PassCtx>, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let send = |m: Msg| {
            let _ = tx.send(m);
        };
        let r = (|| -> Result<String, String> {
            let mut pc = PhotoCraft::connect_or_launch()?;
            let doc = document;
            let channel = pass.as_ref().and_then(|p| p.infrared.clone()).unwrap_or_else(|| "Infrared".into());
            if let (Some(p), true) = (&pass, on) {
                solo(&mut pc, &doc, p, &send)?;
            }
            pc.show_channel_layer_under(&doc, &channel, &insane_photocraft::view_layer_name(&channel), under.as_ref(), on)?;
            Ok(if on {
                format!("PhotoCraft: showing the infrared under the Dust mask in \"{doc}\" (view only)")
            } else {
                format!("PhotoCraft: infrared view hidden in \"{doc}\"")
            })
        })();
        let _ = tx.send(Msg::Log(r.unwrap_or_else(|e| e)));
        repaint();
    });
}

/// Makes the scan's mask layer ready to paint in PhotoCraft (see
/// [`PhotoCraft::ready_to_paint`]), with `reference` under it.
pub fn spawn_ready_to_paint(document: String, mask: Option<serde_json::Value>, reference: insane_photocraft::Reference, pass: Option<PassCtx>, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let send = |m: Msg| {
            let _ = tx.send(m);
        };
        let r = (|| -> Result<String, String> {
            let mut pc = PhotoCraft::connect_or_launch()?;
            if let Some(p) = &pass {
                solo(&mut pc, &document, p, &send)?;
            }
            let channel = pass.as_ref().and_then(|p| p.infrared.clone()).unwrap_or_else(|| "Infrared".into());
            let scan = pass.as_ref().and_then(|p| p.scan.clone());
            let notes = pc.ready_to_paint(&document, mask.as_ref(), reference, scan.as_ref(), SCAN_LAYER, &channel, "Dust removed")?;
            let under = match reference {
                insane_photocraft::Reference::Scan => "the scan",
                insane_photocraft::Reference::Infrared => "the infrared",
            };
            let mut t = format!("PhotoCraft: \"{document}\" is ready to paint the dust mask over {under} (white = dust, black = keep)");
            for n in notes {
                t += "; ";
                t += &n;
            }
            Ok(t)
        })();
        let _ = tx.send(Msg::Log(r.unwrap_or_else(|e| format!("Not ready to paint: {e}"))));
        repaint();
    });
}

/// Documents above this many pixels are turned, mirrored and cropped in their file instead of in
/// PhotoCraft: PhotoCraft does those on its main thread, and on a 7200 dpi scan with a mask layer
/// a mirror took 20 s, after which the desktop dropped its window.
const LARGE_PIXELS: u64 = 25_000_000;

/// Layers a file-based change can stand in for: they are made again after reopening.
fn rebuildable(l: &insane_photocraft::LayerInfo) -> bool {
    l.is_mask_layer() || l.name == SCAN_LAYER || l.name == IMAGE_LAYER || l.name == "Background" || insane_photocraft::is_view_layer(&l.name) || (l.group && l.name.starts_with("Pass "))
}

/// The project step for a geometry change on a document of `size`.
fn step_of(g: tiff::Geometry, size: [usize; 2]) -> project::Step {
    match g {
        tiff::Geometry::Rotate(q) => project::Step::Rotate { quarters: q % 4, size },
        tiff::Geometry::Flip { horizontal } => project::Step::Flip { horizontal, size },
        tiff::Geometry::Crop(f) => {
            // As PhotoCraft crops it: the box rounded to whole pixels, turned about its centre.
            let (x, y, w, h, angle) = f.crop_rect();
            project::Step::Crop { cx: x as f64 + w as f64 / 2.0, cy: y as f64 + h as f64 / 2.0, w: w as f64, h: h as f64, angle, size }
        }
    }
}

fn geometry_of(step: &project::Step) -> tiff::Geometry {
    match *step {
        project::Step::Rotate { quarters, .. } => tiff::Geometry::Rotate(quarters),
        project::Step::Flip { horizontal, .. } => tiff::Geometry::Flip { horizontal },
        project::Step::Crop { cx, cy, w, h, angle, .. } => tiff::Geometry::Crop(frame::Frame { cx, cy, w, h, angle }),
    }
}

/// Turns, mirrors or crops the scan open in PhotoCraft (every layer and channel). In a project
/// (`dir`) the step is recorded and the document saved. Large scans are changed in a file
/// instead (PhotoCraft does these on its main thread): a loose scan in its own file; a project's
/// document is made again from a copy of pass 1 with all its steps (pass 1's file stays as
/// scanned). Their Dust mask layer is made again at `sensitivity`. Ends with `Msg::Cropped` for
/// a crop.
pub fn spawn_geometry(document: Option<String>, dir: Option<PathBuf>, g: tiff::Geometry, sensitivity: f32, dpi: u32, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let send = |m: Msg| {
            let _ = tx.send(m);
        };
        let r = (|| -> Result<String, String> {
            let mut pc = PhotoCraft::connect_or_launch()?;
            let mut proj = match &dir {
                Some(d) => Some(Project::load(d).map_err(|e| e.to_string())?),
                None => None,
            };
            let doc = match &proj {
                Some(p) if pc.document_index(&p.document())?.is_some() => p.document(),
                Some(p) => return Err(format!("the project's document {} is not open in PhotoCraft; it applies to the next scan", p.document())),
                None => scan_document(&mut pc, document).map_err(|e| format!("{e}; it applies to the next scan"))?,
            };
            let what = match g {
                tiff::Geometry::Rotate(q) => format!("turned {}° right", 90 * q as u32),
                tiff::Geometry::Flip { horizontal } => format!("mirrored {}", if horizontal { "left–right" } else { "top–bottom" }),
                tiff::Geometry::Crop(f) => format!("cropped to {:.0} × {:.0} px, straightened by {:+.2}°", f.w, f.h, f.angle),
            };
            let (w, h) = pc.document_size(&doc)?;
            let step = step_of(g, [w as usize, h as usize]);
            if w * h <= LARGE_PIXELS {
                match g {
                    tiff::Geometry::Rotate(q) => pc.rotate(&doc, q)?,
                    tiff::Geometry::Flip { horizontal } => pc.flip(&doc, horizontal)?,
                    tiff::Geometry::Crop(f) => {
                        let (x, y, cw, ch, angle) = f.crop_rect();
                        pc.crop(&doc, x, y, cw, ch, angle)?;
                    }
                }
                if let (Some(p), Some(d)) = (&mut proj, &dir) {
                    p.push_step(step);
                    p.note(local_time("%Y-%m-%d %H:%M"), what.clone());
                    p.save(d).map_err(|e| e.to_string())?;
                    save_document(&mut pc, &doc, &d.join(p.document()), &send)?;
                    let _ = tx.send(Msg::Project(d.clone(), p.clone()));
                    return Ok(format!("PhotoCraft: {what} \"{doc}\""));
                }
                return Ok(format!("PhotoCraft: {what} \"{doc}\" (not saved yet)"));
            }
            let src = pc.fill_sources(&doc)?;
            let others: Vec<String> = src.layers.iter().filter(|l| !rebuildable(l)).map(|l| l.name.clone()).collect();
            if !others.is_empty() {
                return Err(format!(
                    "\"{doc}\" is too large to change inside PhotoCraft (it freezes), and changing its file would lose the layers {}. Turn, mirror and crop large scans before removing dust.",
                    others.join(", ")
                ));
            }
            let had_mask = src.layers.iter().any(|l| l.is_mask_layer());
            let t = std::time::Instant::now();
            let (doc, file, (nw, nh)) = match (&mut proj, &dir) {
                (Some(p), Some(d)) => {
                    if p.passes.len() > 1 {
                        return Err(format!(
                            "\"{doc}\" is too large to change inside PhotoCraft (it freezes), and it has {} passes, which would have to be lined up again. Turn, mirror and crop large scans before rescanning.",
                            p.passes.len()
                        ));
                    }
                    // pass 1 with every step so far and this one, in a scratch copy.
                    let tmp = insane_photocraft::exchange_dir();
                    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
                    let work = tmp.join(format!("{}-work.tif", p.name));
                    std::fs::copy(d.join(&p.passes[0].file), &work).map_err(|e| e.to_string())?;
                    let mut size = (p.passes[0].size[0], p.passes[0].size[1]);
                    for st in p.geometry.iter().chain(std::iter::once(&step)) {
                        size = tiff::transform_file(&work, geometry_of(st)).map_err(|e| e.to_string())?;
                    }
                    pc.close_own(&doc)?;
                    let opened = pc.open(&work);
                    let layer_name = if p.is_imported() { IMAGE_LAYER } else { SCAN_LAYER };
                    let opened = opened.and_then(|o| {
                        pc.name_background(&o, layer_name)?;
                        let scan = pc.layers(&o)?.into_iter().find(|l| l.1 == layer_name).map(|l| l.0).ok_or("the scan layer is missing")?;
                        let group = pc.group_layer(&o, &scan, &p.passes[0].label(), PASS_COLOR)?;
                        let o = pc.save_as(&o, &d.join(p.document()))?;
                        p.passes[0].group = PhotoCraft::id_of(&group);
                        p.passes[0].layer = PhotoCraft::id_of(&scan);
                        Ok(o)
                    });
                    let _ = std::fs::remove_file(&work);
                    let o = opened?;
                    p.push_step(step);
                    p.note(local_time("%Y-%m-%d %H:%M"), what.clone());
                    p.save(d).map_err(|e| e.to_string())?;
                    (o, d.join(p.document()), size)
                }
                _ => {
                    let path = pc
                        .document_path(&doc)?
                        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("tif") || x.eq_ignore_ascii_case("tiff")))
                        .ok_or_else(|| format!("\"{doc}\" is too large to change inside PhotoCraft (it freezes), and it has no scan file to change instead"))?;
                    let size = tiff::transform_file(&path, g).map_err(|e| e.to_string())?;
                    pc.close_own(&doc)?;
                    let doc = pc.open(&path)?;
                    pc.name_background(&doc, SCAN_LAYER)?;
                    (doc, path, size)
                }
            };
            if had_mask {
                let settings = dust::MaskSettings { sensitivity, ..dust::MaskSettings::for_dpi(dpi as f64) };
                let pass = match (&proj, &dir) {
                    (Some(p), Some(d)) => pass_ctx(d, p, 1),
                    _ => None,
                };
                let (source, _, params) = dust_source(&mut pc, &doc, pass.as_ref(), &settings)?;
                let id = pc.rebuild_mask_into(&doc, &source, None, MASK_LAYER, &params)?;
                if let Some(p) = &pass {
                    into_pass(&mut pc, &doc, p, &id, &send)?;
                    save_document(&mut pc, &doc, &p.document_file, &send)?;
                }
            }
            if let (Some(p), Some(d)) = (&proj, &dir) {
                let _ = tx.send(Msg::Project(d.clone(), p.clone()));
            }
            let _ = tx.send(Msg::Opened { name: doc.clone(), dpi });
            Ok(format!(
                "Large scan: {what} in {} ({nw} × {nh} px, {:.0} s) and opened again in PhotoCraft{}",
                file.display(),
                t.elapsed().as_secs_f32(),
                if had_mask { "; the Dust mask layer was made again from the infrared (hand edits in it are gone)" } else { "" }
            ))
        })();
        let ok = r.is_ok();
        let _ = tx.send(Msg::Log(r.unwrap_or_else(|e| e)));
        if ok && matches!(g, tiff::Geometry::Crop(_)) {
            let _ = tx.send(Msg::Cropped);
        }
        repaint();
    });
}

/// The pass `n` of the project in `dir` as the tabs work on it (None when it has no group in the
/// document yet).
pub fn pass_ctx(dir: &std::path::Path, p: &Project, n: u32) -> Option<PassCtx> {
    let pass = p.pass(n)?;
    let group = serde_json::json!(pass.group?);
    Some(PassCtx {
        dir: dir.to_path_buf(),
        document_file: dir.join(p.document()),
        number: n,
        group,
        scan: pass.layer.map(|l| serde_json::json!(l)),
        infrared: pass.channels.infrared.clone(),
        dust_score: pass.channels.dust_score.clone(),
        others: p.passes.iter().filter(|q| q.number != n).filter_map(|q| q.group).map(|g| serde_json::json!(g)).collect(),
    })
}

/// An empty mask to paint by hand (see [`PhotoCraft::empty_mask`]): `target`'s mask emptied, or
/// a new mask layer named `new_name` (empty: "Dust mask"). Ends with `Msg::RemaskDone`.
pub fn spawn_empty_mask(document: String, target: Option<serde_json::Value>, new_name: String, pass: Option<PassCtx>, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let mut made = None;
        let send = |m: Msg| {
            let _ = tx.send(m);
        };
        let r = (|| -> Result<String, String> {
            let mut pc = PhotoCraft::connect_or_launch()?;
            let wanted = if new_name.trim().is_empty() { MASK_LAYER } else { new_name.trim() };
            let (id, name) = pc.empty_mask(&document, target.as_ref(), wanted)?;
            if let Some(p) = &pass {
                into_pass(&mut pc, &document, p, &id, &send)?;
                // Moving it may have changed what is selected and targeted: paint-ready again.
                let _ = pc.empty_mask(&document, Some(&id), wanted);
                save_document(&mut pc, &document, &p.document_file, &send)?;
            }
            made = Some(id);
            Ok(if target.is_some() {
                format!("PhotoCraft: emptied the mask of \"{name}\" in \"{document}\" (Undo there brings it back). Paint white where to fill")
            } else {
                format!("PhotoCraft: a new, empty mask layer \"{name}\" in \"{document}\". Paint white where to fill (its mask is targeted, white is the foreground colour)")
            })
        })();
        let _ = tx.send(Msg::Log(r.unwrap_or_else(|e| format!("No empty mask: {e}"))));
        let _ = tx.send(Msg::RemaskDone(made));
        repaint();
    });
}

/// Rebuilds the scan's "Dust mask" layer in PhotoCraft from its Infrared channel at
/// `sensitivity`, inside PhotoCraft with the dust-mask plug-in (no copies or other documents, so
/// nothing flickers; replaces hand edits, which Undo there brings back). `dpi` sizes the speck
/// lengths. Ends with `Msg::RemaskDone`.
/// `target`: the layer whose mask to replace (in place), or None for a new mask layer.
/// `within_selection`: only look inside PhotoCraft's selection, keeping the mask elsewhere.
/// `new_name`: a new layer's name (empty: "Dust mask"; a taken one gets " 2", …).
#[allow(clippy::too_many_arguments)]
pub fn spawn_remask(document: String, target: Option<serde_json::Value>, new_name: String, within_selection: bool, sensitivity: f32, dpi: u32, pass: Option<PassCtx>, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let mut made = None;
        let send = |m: Msg| {
            let _ = tx.send(m);
        };
        let r = (|| -> Result<String, String> {
            let mut pc = PhotoCraft::connect_or_launch()?;
            let settings = dust::MaskSettings { sensitivity, ..dust::MaskSettings::for_dpi(dpi as f64) };
            let (source, is_score, params) = dust_source(&mut pc, &document, pass.as_ref(), &settings)?;
            let wanted = if new_name.trim().is_empty() { MASK_LAYER } else { new_name.trim() };
            let id = pc.rebuild_mask_in(&document, &source, target.as_ref(), wanted, &params, within_selection)?;
            if let Some(p) = &pass {
                into_pass(&mut pc, &document, p, &id, &send)?;
            }
            let name = pc.layers(&document)?.into_iter().find(|l| l.0 == id).map(|l| l.1).unwrap_or_default();
            made = Some(id);
            if let Some(p) = &pass {
                save_document(&mut pc, &document, &p.document_file, &send)?;
            }
            Ok(format!(
                "Dust mask {} at sensitivity {sensitivity:.0} into \"{name}\"{} in \"{document}\" (from {})",
                if within_selection { "rebuilt inside the selection" } else { "rebuilt" },
                pass.as_ref().map(|p| format!(" of pass {}", p.number)).unwrap_or_default(),
                if is_score { format!("the dust score, {source}") } else { format!("the infrared, {source}") }
            ))
        })();
        let _ = tx.send(Msg::Log(r.unwrap_or_else(|e| format!("Dust mask not rebuilt: {e}"))));
        let _ = tx.send(Msg::RemaskDone(made));
        repaint();
    });
}

/// Step 2: LaMa on the active PhotoCraft document's "Dust mask" layer mask, as it is now.
fn remove_dust(fill: &Fill, send: &dyn Fn(Msg)) -> Result<PathBuf, String> {
    let gpu = insane_inpaint::available();
    if !gpu && !dust::lama_available() {
        return Err(format!(
            "LaMa is not installed: download it on the Dust tab (it goes to {}), or install {}",
            insane_inpaint::model_path().display(),
            dust::lama_dir().join("lama_fill.py").display()
        ));
    }
    send(Msg::Stage("Reading the document from PhotoCraft".into()));
    let mut pc = PhotoCraft::connect_or_launch()?;
    let name = fill.document.clone();
    let stem = std::path::Path::new(&name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(name.clone());
    let file = format!("{stem}-insane-export.tif");
    let (export, k) = pc.export_for_fill_masks(&name, &fill.base, &fill.masks, MASK_LAYER, &file)?;
    send(Msg::Progress(0.2));
    send(Msg::Stage("Removing dust with LaMa".into()));
    let ex = exchange_dir();
    std::fs::create_dir_all(&ex).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let filled = ex.join(format!("{stem}-dust-removed-{stamp}.tif"));
    // Steps and tiles: the bar goes 0.2 → 0.85 over the tiles, with the time left.
    let mut bar = TileProgress::default();
    let mut on_progress = |done: u32, total: u32, text: &str| bar.update(done, total, text, send);
    let mut report = if gpu { fill_on_gpu(&export, k, &filled, &mut on_progress) } else { Err(String::new()) };
    if let Err(e) = &report {
        if gpu && !e.is_empty() && dust::lama_available() {
            send(Msg::Log(format!("LaMa on the GPU failed ({e}); using lama_fill.py")));
        }
        if !gpu || dust::lama_available() {
            report = dust::fill_from_channel_with(&export, k, &filled, |p| on_progress(p.done, p.total, &p.text));
        }
    }
    let _ = std::fs::remove_file(&export);
    send(Msg::Log(report?));
    send(Msg::Progress(0.85));
    send(Msg::Stage("Adding the result as a layer".into()));
    let wanted = fill.name.trim();
    let layer = pc.free_layer_name(&name, if wanted.is_empty() { DUST_LAYER } else { wanted })?;
    let new = pc.place_fill(&name, &filled, &layer, &fill.base, MASK_LAYER)?;
    let _ = std::fs::remove_file(&filled);
    if let (Some(p), Some(n)) = (&fill.pass, &new) {
        // In the pass's group, whatever the base: never left at the top over other passes.
        let inside = pc.fill_sources(&name)?.layers.iter().any(|l| &l.id == n && l.parent.as_ref() == Some(&p.group));
        if !inside {
            pc.move_layer(&name, n, &p.group, "into")?;
        }
    }
    match (&fill.into, new) {
        (Some(target), Some(new)) => {
            pc.apply_into(&name, &new, target, &fill.masks)?;
            let tname = pc.layers(&name)?.into_iter().find(|l| &l.0 == target).map(|l| l.1).unwrap_or_default();
            send(Msg::Log(format!("PhotoCraft: filled the dust into \"{tname}\" in \"{name}\" (inside the mask only; Undo there takes it back)")));
        }
        (Some(_), None) => return Err("the result layer could not be found to merge".into()),
        (None, _) => send(Msg::Log(format!("PhotoCraft: added \"{layer}\" to \"{name}\". Hide it to see the image before this pass."))),
    }
    if let Some(p) = &fill.pass {
        send(Msg::Stage("Saving the project".into()));
        save_document(&mut pc, &name, &p.document_file, send)?;
    }
    send(Msg::Progress(1.0));
    Ok(PathBuf::from(name))
}

/// The Dust tab's stage line and bar while LaMa runs: steps as they come, tiles with the time left
/// (from the tiles done so far, the first left out: it also compiles the GPU code).
#[derive(Default)]
struct TileProgress {
    first: Option<(std::time::Instant, u32)>,
}

impl TileProgress {
    fn update(&mut self, done: u32, total: u32, text: &str, send: &dyn Fn(Msg)) {
        if total == 0 {
            send(Msg::Stage(format!("LaMa: {text}")));
            return;
        }
        let now = std::time::Instant::now();
        let left = match self.first {
            Some((t0, d0)) if done > d0 && done < total => {
                let s = (now.duration_since(t0).as_secs_f32() / (done - d0) as f32 * (total - done) as f32).round() as u64;
                format!(", about {} left", if s >= 90 { format!("{} min", (s + 30) / 60) } else { format!("{s} s") })
            }
            Some(_) => String::new(),
            None => {
                if done > 0 {
                    self.first = Some((now, done));
                }
                String::new()
            }
        };
        send(Msg::Stage(format!("LaMa: {text}{left}")));
        send(Msg::Progress(0.2 + 0.65 * done as f32 / total as f32));
    }
}

/// LaMa on the GPU (crates/inpaint) on the exported TIFF `input`, the mask its sample `mask`
/// (hard at 50%, as lama_fill.py is run): writes `output`, a 16-bit RGB TIFF with the input's
/// profile in which only the masked pixels differ. Returns the report line.
pub fn fill_on_gpu(input: &std::path::Path, mask: usize, output: &std::path::Path, progress: &mut dyn FnMut(u32, u32, &str)) -> Result<String, String> {
    progress(0, 0, "Reading the image");
    let raw = tiff::read_raw16(input).map_err(|e| e.to_string())?;
    let (w, h, s) = (raw.width, raw.height, raw.samples);
    if mask >= s || s < 3 {
        return Err(format!("the exported image has {s} samples, no mask at {mask}"));
    }
    let n = w * h;
    let mut rgb8 = vec![0u8; n * 3];
    let mut hole = vec![0u8; n];
    for p in 0..n {
        for c in 0..3 {
            rgb8[p * 3 + c] = ((raw.data[p * s + c] as u32 * 255 + 32767) / 65535) as u8;
        }
        hole[p] = (raw.data[p * s + mask] >= 32768) as u8;
    }
    progress(0, 0, "Loading LaMa on the GPU");
    let lama = insane_inpaint::Lama::load()?;
    let filled = lama.fill(w, h, &rgb8, &hole, |p| match p {
        insane_inpaint::Progress::Step(t) => progress(0, 0, &t),
        insane_inpaint::Progress::Tiles { done: 0, total } => {
            progress(0, total as u32, &format!("{total} tiles and objects on the GPU (the first also compiles its code)"))
        }
        insane_inpaint::Progress::Tiles { done, total } => progress(done as u32, total as u32, &format!("Tile {done} of {total}")),
    })?;
    lama.release();
    progress(0, 0, "Writing the result");
    let plane = |c: usize| Plane {
        w,
        h,
        px: (0..n)
            .map(|p| {
                let (a, orig) = (filled.alpha[p], raw.data[p * s + c] as f32 / 65535.0);
                if a > 0.0 { orig * (1.0 - a) + filled.rgb[p * 3 + c] * a } else { orig }
            })
            .collect(),
    };
    let (r, g, b) = (plane(0), plane(1), plane(2));
    let img = tiff::Rgbi {
        red: &r,
        green: &g,
        blue: &b,
        extra: Vec::new(),
        icc: raw.icc.as_deref(),
        dpi: raw.dpi.unwrap_or(72.0),
        description: raw.description.clone(),
        meta: raw.meta.clone(),
    };
    tiff::write(output, &img).map_err(|e| e.to_string())?;
    Ok(format!("{}, {w}x{h}", filled.report))
}

/// A small 8-bit preview: auto levels per channel on the gamma-encoded colour.
fn preview(r: &Plane, g: &Plane, b: &Plane) -> (usize, usize, Vec<u8>) {
    let k = (r.w.max(r.h) / 900).max(1);
    let (w, h) = (r.w / k, r.h / k);
    let level = |p: &Plane| {
        let mut v: Vec<f32> = p.px.iter().step_by(97).copied().collect();
        v.sort_by(|a, b| a.total_cmp(b));
        (v[v.len() / 100], v[v.len() * 995 / 1000].max(v[v.len() / 100] + 1e-3))
    };
    let lv = [level(r), level(g), level(b)];
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            for (c, p) in [r, g, b].iter().enumerate() {
                let v = p.at(x * k, y * k);
                out.push((((v - lv[c].0) / (lv[c].1 - lv[c].0)).clamp(0.0, 1.0) * 255.0) as u8);
            }
            out.push(255);
        }
    }
    (w, h, out)
}

/// The scanners SANE finds: (device name, "vendor model").
pub fn spawn_devices(tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let r = Sane::init().and_then(|s| s.devices()).map(|d| {
            d.into_iter().filter(|d| !d.name.starts_with("v4l")).map(|d| (d.name.clone(), format!("{} {}", d.vendor, d.model))).collect()
        });
        let _ = tx.send(Msg::Devices(r.map_err(|e| e.to_string())));
        repaint();
    });
}

/// What a scanner can do, read from its SANE options.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caps {
    pub device: String,
    /// Resolutions offered (from the list, or a few steps of the range), ascending.
    pub resolutions: Vec<u32>,
    /// The source for the colour pass (film / transparency), and the infrared one if any.
    pub color_source: Option<String>,
    pub ir_source: Option<String>,
    pub sources: Vec<String>,
    pub depths: Vec<u32>,
    pub modes: Vec<String>,
    /// The exposure option's range, % (the patched genesys backend).
    pub exposure: Option<(u32, u32)>,
    /// The largest scan area, mm.
    pub area_mm: Option<(f64, f64)>,
}

impl Caps {
    pub fn deepest(&self) -> Option<u32> {
        self.depths.iter().copied().max()
    }

    /// A one-line summary for the Scan tab.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let (Some(a), Some(b)) = (self.resolutions.first(), self.resolutions.last()) {
            parts.push(if a == b { format!("{a} dpi") } else { format!("{a}–{b} dpi") });
        }
        if let Some(d) = self.deepest() {
            parts.push(format!("{d}-bit"));
        }
        parts.push(if self.ir_source.is_some() { "infrared".into() } else { "no infrared".into() });
        if self.exposure.is_some() {
            parts.push("exposure".into());
        }
        if let Some((w, h)) = self.area_mm {
            parts.push(format!("{w:.1} × {h:.1} mm"));
        }
        parts.join(" · ")
    }
}

/// Opens `device` (or the first OpticFilm) and reads what it can do.
pub fn spawn_caps(device: Option<String>, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let r = (|| -> Result<Caps, String> {
            let sane = Sane::init().map_err(|e| e.to_string())?;
            let name = pick_device(&sane, &device)?;
            let dev = sane.open(&name).map_err(|e| e.to_string())?;
            Ok(read_caps(&name, &dev))
        })();
        let _ = tx.send(Msg::Caps(r));
        repaint();
    });
}

fn read_caps(name: &str, dev: &insane_sane::Device) -> Caps {
    use insane_sane::Constraint;
    let mut c = Caps { device: name.to_string(), ..Default::default() };
    let strings = |o: &str| match dev.option(o).map(|o| o.constraint) {
        Ok(Constraint::Strings(v)) => v,
        _ => Vec::new(),
    };
    let numbers = |o: &str| -> Vec<f64> {
        match dev.option(o).map(|o| o.constraint) {
            Ok(Constraint::List(v)) => v,
            Ok(Constraint::Range(lo, hi, step)) => {
                // A range: the usual film-scanner steps within it, and its ends.
                let mut v: Vec<f64> = [lo, 300.0, 600.0, 900.0, 1200.0, 1800.0, 2400.0, 3600.0, 4800.0, 7200.0, hi]
                    .into_iter()
                    .filter(|x| *x >= lo && *x <= hi && (step <= 0.0 || ((x - lo) / step).fract().abs() < 1e-6))
                    .collect();
                v.dedup();
                v
            }
            _ => Vec::new(),
        }
    };
    let mut res: Vec<u32> = numbers("resolution").into_iter().map(|x| x.round() as u32).collect();
    res.sort_unstable();
    res.dedup();
    c.resolutions = res;
    c.sources = strings("source");
    let is_ir = |s: &String| s.to_ascii_lowercase().contains("infrared") || s.to_ascii_lowercase().contains(" ir");
    c.ir_source = c.sources.iter().find(|s| is_ir(s)).cloned();
    c.color_source = c
        .sources
        .iter()
        .find(|s| !is_ir(s) && (s.to_ascii_lowercase().contains("transparen") || s.to_ascii_lowercase().contains("film") || s.to_ascii_lowercase().contains("slide")))
        .or_else(|| c.sources.iter().find(|s| !is_ir(s)))
        .cloned();
    let mut depths: Vec<u32> = numbers("depth").into_iter().map(|x| x as u32).collect();
    depths.sort_unstable();
    c.depths = depths;
    c.modes = strings("mode");
    if let Ok(o) = dev.option("exposure") {
        if let Constraint::Range(lo, hi, _) = o.constraint {
            c.exposure = Some((lo as u32, hi as u32));
        }
    }
    let max_of = |o: &str| match dev.option(o).map(|o| o.constraint) {
        Ok(Constraint::Range(_, hi, _)) => Some(hi),
        _ => None,
    };
    if let (Some(w), Some(h)) = (max_of("br-x"), max_of("br-y")) {
        c.area_mm = Some((w, h));
    }
    c
}

/// The device to use: the chosen one, else the first OpticFilm (genesys) scanner.
fn pick_device(sane: &Sane, chosen: &Option<String>) -> Result<String, String> {
    let devs = sane.devices().map_err(|e| e.to_string())?;
    if let Some(c) = chosen {
        if let Some(d) = devs.iter().find(|d| &d.name == c) {
            return Ok(d.name.clone());
        }
        // USB addresses change when the scanner is replugged: same backend and model will do.
        let model = c.split(':').next().unwrap_or("");
        if let Some(d) = devs.iter().find(|d| d.name.starts_with(model)) {
            return Ok(d.name.clone());
        }
    }
    devs.into_iter()
        .find(|d| d.name.starts_with("genesys"))
        .map(|d| d.name)
        .ok_or_else(|| "No OpticFilm scanner found. Is it plugged in and switched on?".to_string())
}

/// Checks the developed colour inside `found` (the picture) and reports it: a message for the
/// Scan tab and a line in the log when it is too bright or has room to spare.
fn report_exposure(rgb: [&Plane; 3], found: Option<&frame::Frame>, at: u32, range: (u32, u32), send: &dyn Fn(Msg)) {
    let area = found.map(|f| {
        let (x, y, w, h, _) = f.crop_rect();
        (x.max(0) as usize, y.max(0) as usize, w.max(1) as usize, h.max(1) as usize)
    });
    let check = exposure::check(rgb[0], rgb[1], rgb[2], 2.2, area);
    let suggested = check.suggest(at, range.0, range.1);
    if check.too_bright() {
        send(Msg::Log(format!(
            "Exposure {at}%: {:.1}% of the picture clipped{}; try {suggested}%",
            check.clipped * 100.0,
            if check.overflow > 0.0002 { ", with green edges where the sensor overflowed" } else { "" }
        )));
    }
    send(Msg::Exposure { check, at, suggested });
}

/// A quick look: one colour pass at the lowest resolution, shown in the preview, and held (in the
/// scratch folder) for the next scan's project as its prescan. For checking framing,
/// orientation and exposure before the real scan.
pub fn spawn_quick(s: Settings, cancel: Arc<AtomicBool>, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let send = |m: Msg| {
            let _ = tx.send(m);
            repaint();
        };
        let r = (|| -> Result<(), String> {
            send(Msg::Stage("Quick scan".into()));
            let sane = Sane::init().map_err(|e| e.to_string())?;
            let dev = sane.open(&pick_device(&sane, &s.device)?).map_err(|e| e.to_string())?;
            let lowest = match dev.option("resolution").map(|o| o.constraint) {
                Ok(insane_sane::Constraint::List(l)) => l.into_iter().fold(f64::MAX, f64::min),
                Ok(insane_sane::Constraint::Range(lo, _, _)) => lo,
                _ => 900.0,
            };
            let set = |k: &str, v: Value| dev.set(k, v).map_err(|e| e.to_string());
            let caps = read_caps("", &dev);
            if let Some(src) = &caps.color_source {
                set("source", Value::Text(src.clone()))?;
            }
            set("mode", Value::Text("Color".into()))?;
            if let Some(d) = caps.deepest() {
                set("depth", Value::Number(d.min(16) as f64))?;
            }
            set("resolution", Value::Number(lowest))?;
            let at = caps.exposure.map(|(lo, hi)| s.exposure.clamp(lo, hi));
            if let Some(e) = at {
                set("exposure", Value::Number(e as f64))?;
            }
            let img = dev.scan(&cancel, |f| send(Msg::Progress(f.min(1.0) * 0.9))).map_err(|e| e.to_string())?;
            drop(dev);
            drop(sane);
            let d = pipeline::develop(
                &pipeline::Passes { width: img.width, height: img.height, color: img.data, infrared: None },
                &pipeline::Develop { orientation: develop_orientation(s.orientation), ..Default::default() },
            );
            let (pw, ph, rgba) = preview(&d.red, &d.green, &d.blue);
            let mut lum = Plane::new(d.red.w, d.red.h);
            for i in 0..lum.px.len() {
                lum.px[i] = (d.red.px[i] + d.green.px[i] + d.blue.px[i]) / 3.0;
            }
            let found = frame::detect(&lum);
            send(Msg::Preview { w: pw, h: ph, rgba, full_w: d.red.w, full_h: d.red.h, frame: found });
            if let (Some(at), Some(range)) = (at, caps.exposure) {
                report_exposure([&d.red, &d.green, &d.blue], found.as_ref(), at, range, &send);
            }
            // Held for the next scan's project.
            let tmp = insane_photocraft::exchange_dir();
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
            let file = tmp.join(format!("prescan-{stamp}.tif"));
            let icc = icc_of(&s)?;
            let kept = std::fs::create_dir_all(&tmp).map_err(|e| e.to_string()).and_then(|_| {
                write_pass(&file, &d.red, &d.green, &d.blue, None, None, icc.as_deref(), lowest, format!("Quick scan, {lowest:.0} dpi, exposure {}%", at.unwrap_or(s.exposure)), tiff::Meta { scanned: local_time("%Y:%m:%d %H:%M:%S"), ..Default::default() })
            });
            match kept {
                Ok(()) => {
                    send(Msg::Prescan(HeldPrescan {
                        file,
                        info: project::Prescan { file: project::PRESCAN.into(), dpi: lowest.round() as u32, exposure: at, orientation: s.orientation.into() },
                    }));
                    send(Msg::Log(format!("Quick scan at {lowest:.0} dpi: {} × {} px (kept for the next scan's project)", d.red.w, d.red.h)));
                }
                Err(e) => send(Msg::Log(format!("Quick scan at {lowest:.0} dpi: {} × {} px (not kept: {e})", d.red.w, d.red.h))),
            }
            Ok(())
        })();
        match r {
            Ok(()) => send(Msg::QuickDone),
            Err(e) => send(Msg::Failed(e)),
        }
    });
}

/// A maker's name as SANE gives it, made readable: "PLUSTEK" → "Plustek" (short ones such as
/// "HP" stay as they are).
fn maker_name(v: &str) -> String {
    let v = v.trim();
    if v.len() > 3 && v.chars().all(|c| !c.is_lowercase()) {
        let mut c = v.chars();
        c.next().map(|f| f.to_string() + &c.as_str().to_lowercase()).unwrap_or_default()
    } else {
        v.to_string()
    }
}

/// The local time in `date`'s format, or None.
fn local_time(format: &str) -> Option<String> {
    let o = std::process::Command::new("date").arg(format!("+{format}")).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// What a scan run brings back from the scanner: the passes as delivered, who made the scan and
/// when, what the scanner can do, and the exposure the colour pass was made at.
struct Scanned {
    raw: Vec<insane_sane::Image>,
    meta: tiff::Meta,
    caps: Caps,
    exposure: Option<u32>,
    device: String,
}

/// Scans the colour pass (and the infrared, if asked and offered) at the settings.
fn scan_passes(s: &Settings, cancel: &AtomicBool, send: &dyn Fn(Msg)) -> Result<Scanned, String> {
    send(Msg::Stage("Opening the scanner".into()));
    let sane = Sane::init().map_err(|e| e.to_string())?;
    let dev_name = pick_device(&sane, &s.device)?;
    // For the file: the scanner's maker and model as SANE names them, and when the scan began.
    let info = sane.devices().ok().and_then(|d| d.into_iter().find(|d| d.name == dev_name));
    let meta = tiff::Meta {
        make: info.as_ref().map(|i| maker_name(&i.vendor)).filter(|v| !v.is_empty()),
        model: info.as_ref().map(|i| i.model.trim().to_string()).filter(|v| !v.is_empty()),
        scanned: local_time("%Y:%m:%d %H:%M:%S"),
    };
    let dev = sane.open(&dev_name).map_err(|e| e.to_string())?;
    let caps = read_caps(&dev_name, &dev);
    let color_source = caps.color_source.clone();
    let mut passes: Vec<(&str, Option<String>)> = vec![("Colour", color_source.clone())];
    if s.infrared {
        match &caps.ir_source {
            Some(ir) => passes.push(("Infrared", Some(ir.clone()))),
            None => send(Msg::Log("This scanner has no infrared source: colour only".into())),
        }
    }
    let depth = caps.deepest().unwrap_or(16).min(16);
    if !caps.resolutions.is_empty() && !caps.resolutions.contains(&s.dpi) {
        return Err(format!("{} dpi is not offered by this scanner (it offers {:?})", s.dpi, caps.resolutions));
    }
    let mut raw = Vec::new();
    let n = passes.len() as f32;
    for (i, (label, source)) in passes.iter().enumerate() {
        send(Msg::Stage(format!("Scanning: {label} pass ({} of {})", i + 1, passes.len())));
        let set = |k: &str, v: Value| dev.set(k, v).map_err(|e| e.to_string());
        if let Some(src) = source {
            set("source", Value::Text(src.clone()))?;
        }
        set("mode", Value::Text("Color".into()))?;
        if !caps.depths.is_empty() {
            set("depth", Value::Number(depth as f64))?;
        }
        set("resolution", Value::Number(s.dpi as f64))?;
        if let Some((lo, hi)) = caps.exposure {
            // The infrared pass keeps the lowest: it only has to show dust.
            let e = if *label == "Colour" { s.exposure.clamp(lo, hi) } else { lo };
            set("exposure", Value::Number(e as f64))?;
        }
        let img = dev
            .scan(cancel, |f| send(Msg::Progress((i as f32 + f.min(1.0)) / n * 0.55)))
            .map_err(|e| e.to_string())?;
        send(Msg::Log(format!("{label}: {} × {} px", img.width, img.height)));
        raw.push(img);
    }
    drop(dev);
    drop(sane);
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    let exposure = caps.exposure.map(|(lo, hi)| s.exposure.clamp(lo, hi));
    Ok(Scanned { raw, meta, caps, exposure, device: dev_name })
}

/// Develops the passes (aligning the infrared, taking the picture out of it, the dust score),
/// turned and mirrored as `orientation` says (on top of the scanner's half turn).
fn develop_scanned(sc: &Scanned, s: &Settings, orientation: Orientation, send: &dyn Fn(Msg)) -> pipeline::Developed {
    send(Msg::Stage("Aligning and developing".into()));
    let raw = &sc.raw;
    let (w, h) = (raw[0].width, raw[0].height);
    let infrared = raw.get(1).map(|i| {
        let (iw, ih) = (i.width.min(w), i.height.min(h));
        // The passes can differ by a line; pad to the colour pass's size.
        let mut v = vec![0u16; w * h * 3];
        for y in 0..ih {
            v[y * w * 3..y * w * 3 + iw * 3].copy_from_slice(&i.data[y * i.width * 3..y * i.width * 3 + iw * 3]);
        }
        v
    });
    let d = pipeline::develop(
        &pipeline::Passes { width: w, height: h, color: raw[0].data.clone(), infrared },
        &pipeline::Develop { orientation: develop_orientation(orientation), ir_channels: s.ir_channels, picture_out: s.picture_out, dpi: s.dpi as f64, ..Default::default() },
    );
    if let Some(a) = &d.alignment {
        let (dx, dy) = a.transform.apply(w as f64 / 2.0, h as f64 / 2.0);
        send(Msg::Log(format!(
            "Infrared aligned: {:+.1}, {:+.1} px at the centre ({} of {} tiles, residual {:.2} px)",
            dx - w as f64 / 2.0,
            dy - h as f64 / 2.0,
            a.tiles_used,
            a.tiles_total,
            a.residual
        )));
    }
    if let Some(f) = d.picture_out {
        send(Msg::Log(format!("Picture taken out of the infrared (under the darkest parts {:.0}% of it came through)", f * 100.0)));
    }
    d
}

/// The suggested crop: from the infrared (the mount is black there, the film bright), else from
/// the brightness.
fn suggest_frame(r: &Plane, g: &Plane, b: &Plane, ir: Option<&Plane>) -> Option<frame::Frame> {
    match ir {
        Some(ir) => frame::detect(ir),
        None => {
            let mut lum = Plane::new(r.w, r.h);
            for i in 0..lum.px.len() {
                lum.px[i] = (r.px[i] + g.px[i] + b.px[i]) / 3.0;
            }
            frame::detect(&lum)
        }
    }
}

/// The description written into a pass's TIFF.
fn describe(s: &Settings, model: Option<&str>, orientation: Orientation, d: &pipeline::Developed) -> String {
    format!(
        "{}, {} dpi, exposure {}%, turned {}°{}; RGB gamma 2.2{}{}",
        model.unwrap_or("Film scanner"),
        s.dpi,
        s.exposure,
        90 * orientation.quarters as u32,
        if orientation.mirror { " and mirrored" } else { "" },
        if d.infrared.is_none() {
            String::new()
        } else if s.ir_channels.iter().all(|&c| c) || !s.ir_channels.iter().any(|&c| c) {
            "; Infrared linear, aligned to the colour pass".into()
        } else {
            let names: Vec<&str> = ["red", "green", "blue"].iter().zip(s.ir_channels).filter(|(_, c)| *c).map(|(n, _)| *n).collect();
            format!("; Infrared linear (from the pass's {}), aligned to the colour pass", names.join(" and "))
        },
        if d.dust_score.is_some() { "; picture taken out of the infrared; dust score" } else if d.picture_out.is_some() { "; picture taken out of the infrared" } else { "" }
    )
}

/// Writes developed planes as a pass's TIFF: RGB, the Infrared and Dust score channels (as the
/// file names them), the film profile, the resolution.
#[allow(clippy::too_many_arguments)]
fn write_pass(path: &std::path::Path, red: &Plane, green: &Plane, blue: &Plane, infrared: Option<&Plane>, score: Option<&Plane>, icc: Option<&[u8]>, dpi: f64, description: String, meta: tiff::Meta) -> Result<(), String> {
    let mut extra = Vec::new();
    if let Some(ir) = infrared {
        extra.push(("Infrared", ir));
    }
    if let Some(sc) = score {
        extra.push((DUST_SCORE, sc));
    }
    tiff::write(path, &tiff::Rgbi { red, green, blue, extra, icc, dpi, description: Some(description), meta }).map_err(|e| format!("{}: {e}", path.display()))
}

/// Where a scan goes: a new project (folder) named `name`, or another pass of the project in
/// `dir`.
#[derive(Clone, Debug)]
pub enum ScanTarget {
    New { name: String },
    Rescan { dir: PathBuf },
}

/// A quick scan kept until the next scan, which saves it into its project as prescan.tif.
#[derive(Clone, Debug)]
pub struct HeldPrescan {
    /// In the scratch folder.
    pub file: PathBuf,
    pub info: project::Prescan,
}

/// The pass the Mask and Dust tabs work on, in a project's document.
#[derive(Clone, Debug, PartialEq)]
pub struct PassCtx {
    /// The project folder and its document file.
    pub dir: PathBuf,
    pub document_file: PathBuf,
    pub number: u32,
    pub group: serde_json::Value,
    /// Its scan layer.
    pub scan: Option<serde_json::Value>,
    pub infrared: Option<String>,
    pub dust_score: Option<String>,
    /// The other passes' groups.
    pub others: Vec<serde_json::Value>,
}

/// The pass's colour (the Layers panel's label) for its group.
pub const PASS_COLOR: &str = "blue";

fn icc_of(s: &Settings) -> Result<Option<Vec<u8>>, String> {
    match &s.profile {
        Some(p) => std::fs::read(p).map(Some).map_err(|e| format!("{}: {e}", p.display())),
        None => Ok(None),
    }
}

fn run(s: &Settings, target: &ScanTarget, prescan: Option<HeldPrescan>, cancel: &AtomicBool, send: &dyn Fn(Msg)) -> Result<PathBuf, String> {
    // Check the target before the scanner runs.
    let dir = match target {
        ScanTarget::New { name } => {
            let name = name.trim();
            if name.is_empty() || name.contains('/') || name.starts_with('.') {
                return Err(format!("\"{name}\" cannot be a project's name"));
            }
            let dir = s.folder.join(name);
            if dir.exists() {
                return Err(format!("{} exists already: choose another name", dir.display()));
            }
            dir
        }
        ScanTarget::Rescan { dir } => {
            let p = Project::load(dir).map_err(|e| e.to_string())?;
            if p.passes.is_empty() {
                return Err(format!("{} has no first scan to add to", dir.display()));
            }
            if p.is_imported() {
                return Err(format!("{} is an imported image: there is no slide to rescan into it. New scan makes a project of a scan", p.name));
            }
            dir.clone()
        }
    };
    let sc = scan_passes(s, cancel, send)?;
    let src = Source { meta: sc.meta.clone(), exposure: sc.exposure, range: sc.caps.exposure, device: Some(sc.device.clone()) };
    match target {
        ScanTarget::New { name } => {
            let d = develop_scanned(&sc, s, s.orientation, send);
            new_project(s, &dir, name.trim(), &d, &src, prescan, send)
        }
        ScanTarget::Rescan { .. } => {
            let first = Project::load(&dir).map_err(|e| e.to_string())?.passes[0].orientation;
            let d = develop_scanned(&sc, s, first.into(), send);
            rescan(s, &dir, &d, &src, prescan, send)
        }
    }
}

/// Where developed planes came from: the scan's metadata, its exposure and the scanner's range,
/// the device.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub meta: tiff::Meta,
    pub exposure: Option<u32>,
    pub range: Option<(u32, u32)>,
    pub device: Option<String>,
}

/// Keeps the held quick scan as the project's prescan.
fn keep_prescan(dir: &std::path::Path, p: &mut Project, prescan: Option<HeldPrescan>, send: &dyn Fn(Msg)) {
    let Some(h) = prescan else { return };
    let to = dir.join(project::PRESCAN);
    match std::fs::rename(&h.file, &to).or_else(|_| std::fs::copy(&h.file, &to).map(|_| ()).and_then(|_| std::fs::remove_file(&h.file))) {
        Ok(()) => {
            p.prescan = Some(h.info);
            send(Msg::PrescanKept);
        }
        Err(e) => send(Msg::Log(format!("The quick scan was not kept: {e}"))),
    }
}

/// A new project in `dir` from developed planes (a scan's): pass 1's file, project.json, the
/// prescan, and the document in PhotoCraft.
pub fn new_project(s: &Settings, dir: &std::path::Path, name: &str, d: &pipeline::Developed, sc: &Source, prescan: Option<HeldPrescan>, send: &dyn Fn(Msg)) -> Result<PathBuf, String> {
    let (pw, ph, rgba) = preview(&d.red, &d.green, &d.blue);
    let found = suggest_frame(&d.red, &d.green, &d.blue, d.infrared.as_ref());
    send(Msg::Preview { w: pw, h: ph, rgba, full_w: d.red.w, full_h: d.red.h, frame: found });
    if let Some((lo, hi)) = sc.range {
        report_exposure([&d.red, &d.green, &d.blue], found.as_ref(), s.exposure.clamp(lo, hi), (lo, hi), send);
    }
    send(Msg::Progress(0.7));

    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut p = Project::new(name);
    let file = dir.join(p.pass_file(1));
    let icc = icc_of(s)?;
    let description = describe(s, sc.meta.model.as_deref(), s.orientation, d);
    write_pass(&file, &d.red, &d.green, &d.blue, d.infrared.as_ref(), d.dust_score.as_ref(), icc.as_deref(), s.dpi as f64, description, sc.meta.clone())?;
    send(Msg::Log(format!("Saved {}", file.display())));
    let (ir, score) = Project::channel_names(1);
    p.passes.push(project::Pass {
        number: 1,
        file: p.pass_file(1),
        dpi: s.dpi,
        exposure: sc.exposure,
        infrared: d.infrared.is_some(),
        ir_channels: s.ir_channels,
        picture_out: s.picture_out,
        profile: s.profile.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()),
        orientation: s.orientation.into(),
        size: [d.red.w, d.red.h],
        scanned: sc.meta.scanned.clone(),
        device: sc.device.clone(),
        group: None,
        layer: None,
        channels: project::Channels { infrared: d.infrared.is_some().then_some(ir), dust_score: d.dust_score.is_some().then_some(score) },
        placement: None,
        imported: None,
    });
    keep_prescan(dir, &mut p, prescan, send);
    let label = p.passes[0].label();
    p.note(local_time("%Y-%m-%d %H:%M"), format!("New scan: {label}"));
    p.save(dir).map_err(|e| e.to_string())?;
    send(Msg::Progress(0.85));
    if s.open_in_photocraft {
        send(Msg::Stage("Making the project's document in PhotoCraft".into()));
        let mut pc = PhotoCraft::connect_or_launch()?;
        let doc = build_document(&mut pc, dir, &mut p)?;
        p.save(dir).map_err(|e| e.to_string())?;
        send(Msg::Opened { name: doc, dpi: s.dpi });
    }
    send(Msg::Project(dir.to_path_buf(), p));
    send(Msg::Progress(1.0));
    Ok(dir.to_path_buf())
}

/// Makes the project's document from pass 1's file: the scan as the layer "Scan" in the group
/// "Pass 1 — …", saved as the project's .pcraft (closing a document of that name first, if one
/// is open and unchanged on disk). Records the ids. Returns the document's name.
fn build_document(pc: &mut PhotoCraft, dir: &std::path::Path, p: &mut Project) -> Result<String, String> {
    let first = p.passes.first().cloned().ok_or("the project has no scan")?;
    if pc.document_names()?.contains(&p.document()) {
        return Err(format!(
            "PhotoCraft has a document named {} open already (from a project folder that was moved or deleted?): close it there, then try again",
            p.document()
        ));
    }
    let layer_name = if first.imported.is_some() { IMAGE_LAYER } else { SCAN_LAYER };
    let doc = pc.open(&dir.join(&first.file))?;
    pc.name_background(&doc, layer_name)?;
    let scan = pc.layers(&doc)?.into_iter().find(|l| l.1 == layer_name).map(|l| l.0).ok_or("the scan layer is missing")?;
    let group = pc.group_layer(&doc, &scan, &first.label(), PASS_COLOR)?;
    let doc = pc.save_as(&doc, &dir.join(p.document()))?;
    if let Some(f) = p.pass_mut(1) {
        f.group = PhotoCraft::id_of(&group);
        f.layer = PhotoCraft::id_of(&scan);
    }
    Ok(doc)
}

/// The project's document open in PhotoCraft (switched to if it is open, opened if its file is
/// there, else made from pass 1). Returns its name.
fn project_document(pc: &mut PhotoCraft, dir: &std::path::Path, p: &mut Project, send: &dyn Fn(Msg)) -> Result<String, String> {
    let name = p.document();
    if pc.document_index(&name)?.is_some() {
        pc.activate(&name)?;
        return Ok(name);
    }
    let file = dir.join(&name);
    if file.exists() {
        return pc.open(&file);
    }
    if p.passes.len() > 1 {
        send(Msg::Log(format!("{} is missing: made again from pass 1 only (the rescans are in their files)", file.display())));
    }
    let doc = build_document(pc, dir, p)?;
    p.save(dir).map_err(|e| e.to_string())?;
    Ok(doc)
}

/// Checks the passes' group and layer ids against the document (a group renamed is fine; one
/// whose id is gone is looked for by its "Pass N" name) and saves the project if any changed.
fn refresh_ids(pc: &mut PhotoCraft, doc: &str, dir: &std::path::Path, p: &mut Project) -> Result<(), String> {
    let layers = pc.fill_sources(doc)?.layers;
    let mut changed = false;
    for pass in &mut p.passes {
        let has = |id: Option<u64>| id.is_some_and(|i| layers.iter().any(|l| PhotoCraft::id_of(&l.id) == Some(i)));
        if !has(pass.group) {
            let prefix = format!("Pass {} ", pass.number);
            let found = layers.iter().find(|l| l.group && (l.name.starts_with(&prefix) || l.name == format!("Pass {}", pass.number)));
            let id = found.and_then(|l| PhotoCraft::id_of(&l.id));
            if id != pass.group {
                pass.group = id;
                changed = true;
            }
        }
        if !has(pass.layer) {
            let g = pass.group;
            let found = layers.iter().find(|l| l.pixels && (l.name == SCAN_LAYER || l.name == IMAGE_LAYER) && l.parent.as_ref().and_then(PhotoCraft::id_of) == g);
            let id = found.and_then(|l| PhotoCraft::id_of(&l.id));
            if id != pass.layer {
                pass.layer = id;
                changed = true;
            }
        }
    }
    if changed {
        p.save(dir).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Saves the project's document (after one of inSANE's own steps).
pub fn save_document(pc: &mut PhotoCraft, doc: &str, file: &std::path::Path, send: &dyn Fn(Msg)) -> Result<(), String> {
    let t = std::time::Instant::now();
    pc.save_as(doc, file)?;
    send(Msg::Log(format!("Saved {} ({:.1} s)", file.display(), t.elapsed().as_secs_f32())));
    Ok(())
}

/// Adds a rescan to the project in `dir`: developed as pass 1 was (its turn and mirror), saved
/// as scanned, lined up with the document (see [`insane_core::rescan`]) and added as a new group
/// with its own channels.
pub fn rescan(s: &Settings, dir: &std::path::Path, d: &pipeline::Developed, sc: &Source, prescan: Option<HeldPrescan>, send: &dyn Fn(Msg)) -> Result<PathBuf, String> {
    let mut p = Project::load(dir).map_err(|e| e.to_string())?;
    let first = p.passes[0].clone();
    send(Msg::Progress(0.62));
    let n = p.next_pass();
    let file = dir.join(p.pass_file(n));
    let icc = icc_of(s)?;
    let description = describe(s, sc.meta.model.as_deref(), first.orientation.into(), d);
    write_pass(&file, &d.red, &d.green, &d.blue, d.infrared.as_ref(), d.dust_score.as_ref(), icc.as_deref(), s.dpi as f64, description.clone(), sc.meta.clone())?;
    send(Msg::Log(format!("Saved {} (as scanned)", file.display())));

    send(Msg::Stage("Lining the rescan up with the document".into()));
    let mut pc = PhotoCraft::connect_or_launch()?;
    let doc = project_document(&mut pc, dir, &mut p, send)?;
    refresh_ids(&mut pc, &doc, dir, &mut p)?;
    // The document's pass 1 (or the first pass still there) as it is now: the reference.
    let reference_layer = p
        .passes
        .iter()
        .find_map(|q| q.layer)
        .ok_or("none of the project's scan layers is in the document any more, so the rescan has nothing to line up with")?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let exported = pc.export_base(&doc, &Base::Layer(serde_json::json!(reference_layer)), MASK_LAYER, &format!("reference-{stamp}.tif"))?;
    let reference = tiff::read_raw16(&exported).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&exported);
    let reference = reference?.plane(0);
    send(Msg::Progress(0.7));
    // Where each document pixel lies in the rescan: back through the geometry to pass 1, then
    // scaled from pass 1's resolution to the rescan's.
    let k = s.dpi as f64 / first.dpi as f64;
    let guess = project::to_index(&project::compose(&insane_core::align::Affine([k, 0.0, 0.0, 0.0, k, 0.0]), &p.document_to_first()));
    let mut planes = vec![d.red.clone(), d.green.clone(), d.blue.clone()];
    planes.extend(d.infrared.iter().cloned());
    planes.extend(d.dust_score.iter().cloned());
    let placed = insane_core::rescan::place(&reference, &planes, guess)?;
    let pl = &placed.placement;
    send(Msg::Log(format!(
        "Rescan lined up: {} of {} areas matched, residual {:.2} px, similarity {:.3}{}",
        pl.tiles_used,
        pl.tiles_total,
        pl.residual,
        pl.match_score,
        if s.dpi != first.dpi { format!("; scaled from {} to {} dpi", s.dpi, first.dpi) } else { String::new() }
    )));
    send(Msg::Progress(0.8));
    // The placed pass, with its channels under the file's usual names, copied into the document.
    let tmp = insane_photocraft::exchange_dir();
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let placed_file = tmp.join(format!("{}-{n}-placed-{stamp}.tif", p.name));
    let pp = &placed.planes;
    let ir = d.infrared.as_ref().map(|_| &pp[3]);
    let score = d.dust_score.as_ref().map(|_| &pp[3 + d.infrared.is_some() as usize]);
    write_pass(&placed_file, &pp[0], &pp[1], &pp[2], ir, score, icc.as_deref(), first.dpi as f64, description, sc.meta.clone())?;
    let (ir_name, score_name) = Project::channel_names(n);
    let mut copy = Vec::new();
    if ir.is_some() {
        copy.push(("Infrared".to_string(), ir_name.clone()));
    }
    if score.is_some() {
        copy.push((DUST_SCORE.to_string(), score_name.clone()));
    }
    send(Msg::Stage("Adding the rescan to the document".into()));
    let added = pc.add_pass(&doc, &placed_file, SCAN_LAYER, &copy);
    let _ = std::fs::remove_file(&placed_file);
    let layer = added?;
    let mut pass = project::Pass {
        number: n,
        file: p.pass_file(n),
        dpi: s.dpi,
        exposure: sc.exposure,
        infrared: ir.is_some(),
        ir_channels: s.ir_channels,
        picture_out: s.picture_out,
        profile: s.profile.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()),
        orientation: first.orientation,
        size: [d.red.w, d.red.h],
        scanned: sc.meta.scanned.clone(),
        device: sc.device.clone(),
        group: None,
        layer: PhotoCraft::id_of(&layer),
        channels: project::Channels { infrared: ir.is_some().then_some(ir_name), dust_score: score.is_some().then_some(score_name) },
        placement: Some(placed.placement.clone()),
        imported: None,
    };
    let group = pc.group_layer(&doc, &layer, &pass.label(), PASS_COLOR)?;
    pass.group = PhotoCraft::id_of(&group);
    let label = pass.label();
    p.passes.push(pass);
    keep_prescan(dir, &mut p, prescan, send);
    p.note(local_time("%Y-%m-%d %H:%M"), format!("Rescan: {label}"));
    p.save(dir).map_err(|e| e.to_string())?;
    send(Msg::Progress(0.9));
    save_document(&mut pc, &doc, &dir.join(p.document()), send)?;
    let (pw, ph, rgba) = preview(&pp[0], &pp[1], &pp[2]);
    send(Msg::Preview { w: pw, h: ph, rgba, full_w: pp[0].w, full_h: pp[0].h, frame: None });
    if let Some((lo, hi)) = sc.range {
        report_exposure([&pp[0], &pp[1], &pp[2]], None, s.exposure.clamp(lo, hi), (lo, hi), send);
    }
    send(Msg::Opened { name: doc, dpi: first.dpi });
    send(Msg::Project(dir.to_path_buf(), p));
    send(Msg::Progress(1.0));
    Ok(file)
}
