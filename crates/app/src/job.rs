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

use filmscan_core::{dust, exposure, frame, ops::Orientation, ops::Plane, pipeline, tiff};
use filmscan_photocraft::{PhotoCraft, exchange_dir};
use filmscan_sane::{Sane, Value};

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

/// Downloads LaMa's weights (see [`filmscan_inpaint::download`]), then readies it on the GPU.
pub fn spawn_lama_download(tx: Sender<Msg>, repaint: impl Fn() + Send + Clone + 'static) {
    std::thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        let r = filmscan_inpaint::download::download(&cancel, |done, total| {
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

/// Readies LaMa on the GPU in the background (see [`filmscan_inpaint::warm_up`]), when its
/// weights are installed.
pub fn spawn_lama_warm_up(tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    if !filmscan_inpaint::available() {
        return;
    }
    std::thread::spawn(move || {
        let _ = tx.send(Msg::Lama(LamaState::Preparing));
        repaint();
        let r = filmscan_inpaint::warm_up();
        let _ = tx.send(Msg::Lama(match r {
            Ok(s) => LamaState::Ready(s),
            Err(e) => LamaState::Failed(e),
        }));
        repaint();
    });
}

/// The name of the scan's own layer (instead of "Background").
pub const SCAN_LAYER: &str = "Scan";

/// The green fill layer whose layer mask is the dust.
pub const MASK_LAYER: &str = "Dust mask";
pub const DUST_LAYER: &str = "Dust removed (LaMa)";

/// The channel with the dust found against the local noise (new scans; see
/// `filmscan_core::detect`). Masks are made from it when a document has it, else from the
/// infrared.
pub const DUST_SCORE: &str = "Dust score";

/// Which channel to find dust in and the plug-in's parameters for it.
fn dust_source(pc: &mut PhotoCraft, document: &str, settings: &dust::MaskSettings) -> Result<(&'static str, String), String> {
    Ok(if pc.alpha_channels(document)?.iter().any(|c| c == DUST_SCORE) {
        (DUST_SCORE, settings.score_params(1))
    } else {
        ("Infrared", settings.plugin_params(1))
    })
}

pub fn spawn(s: Settings, cancel: Arc<AtomicBool>, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let send = |m: Msg| {
            let _ = tx.send(m);
            repaint();
        };
        match run(&s, &cancel, &send) {
            Ok(p) => send(Msg::Done(p)),
            Err(e) => send(Msg::Failed(e)),
        }
    });
}

pub use filmscan_photocraft::{Base, FillSources, MaskSource};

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
    // Film Scan's own scans say their exposure ("…, exposure 400%, …").
    let at = raw.description.as_deref().and_then(|d| d.split("exposure ").nth(1)).and_then(|t| t.split('%').next()).and_then(|n| n.trim().parse::<u32>().ok());
    if let Some(at) = at {
        report_exposure([&r, &g, &b], found.as_ref(), at, (100, 400), send);
    }
    if ir.is_some() && !raw.extra_names.iter().any(|n| n == DUST_SCORE) {
        send(Msg::Log(if raw.description.as_deref().is_some_and(|d| d.contains("picture taken out of the infrared")) {
            "This scan has no dust score (made before Film Scan judged dust against the noise): masks come from the infrared".into()
        } else {
            "This scan's infrared still shows the picture (made before Film Scan took it out): dark parts may be taken for dust; a sensitivity around 70 suits it".into()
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

/// The preview and suggested crop of `document` as PhotoCraft holds it now (Msg::Preview), from
/// a small copy. None for large documents: their turns, mirrors and crops are made in the file,
/// so it shows what PhotoCraft has.
fn preview_from_photocraft(pc: &mut PhotoCraft, document: &str) -> Result<Option<Msg>, String> {
    let (w, h) = pc.document_size(document)?;
    if w * h > LARGE_PIXELS {
        return Ok(None);
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let (file, _) = pc.preview_tiff(document, 1600, MASK_LAYER, &format!("filmscan-preview-{stamp}.tif"))?;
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

/// The scans in `folder` (TIFFs), newest first.
pub fn list_scans(folder: &std::path::Path) -> Vec<(PathBuf, std::time::SystemTime)> {
    let mut v: Vec<(PathBuf, std::time::SystemTime)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("tif") || x.eq_ignore_ascii_case("tiff")))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v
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
pub fn spawn_show_infrared(document: String, under: Option<serde_json::Value>, on: bool, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let r = (|| -> Result<String, String> {
            let mut pc = PhotoCraft::connect_or_launch()?;
            let doc = document;
            pc.show_channel_layer_under(&doc, "Infrared", filmscan_photocraft::INFRARED_VIEW, under.as_ref(), on)?;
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
pub fn spawn_ready_to_paint(document: String, mask: Option<serde_json::Value>, reference: filmscan_photocraft::Reference, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let r = (|| -> Result<String, String> {
            let mut pc = PhotoCraft::connect_or_launch()?;
            let notes = pc.ready_to_paint(&document, mask.as_ref(), reference, SCAN_LAYER, "Dust removed")?;
            let under = match reference {
                filmscan_photocraft::Reference::Scan => "the scan",
                filmscan_photocraft::Reference::Infrared => "the infrared",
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
fn rebuildable(l: &filmscan_photocraft::LayerInfo) -> bool {
    l.is_mask_layer() || l.name == SCAN_LAYER || l.name == "Background" || l.name == filmscan_photocraft::INFRARED_VIEW
}

/// Turns, mirrors or crops the scan open in PhotoCraft (every layer and channel). Large scans
/// are changed in their file, then reopened, with the Dust mask layer made again at
/// `sensitivity` if there was one. Ends with `Msg::Cropped` for a crop.
pub fn spawn_geometry(document: Option<String>, g: tiff::Geometry, sensitivity: f32, dpi: u32, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let r = (|| -> Result<String, String> {
            let mut pc = PhotoCraft::connect_or_launch()?;
            let doc = scan_document(&mut pc, document).map_err(|e| format!("{e}; it applies to the next scan"))?;
            let what = match g {
                tiff::Geometry::Rotate(q) => format!("turned {}° right", 90 * q as u32),
                tiff::Geometry::Flip { horizontal } => format!("mirrored {}", if horizontal { "left–right" } else { "top–bottom" }),
                tiff::Geometry::Crop(f) => format!("cropped to {:.0} × {:.0} px, straightened by {:+.2}°", f.w, f.h, f.angle),
            };
            let (w, h) = pc.document_size(&doc)?;
            if w * h <= LARGE_PIXELS {
                match g {
                    tiff::Geometry::Rotate(q) => pc.rotate(&doc, q)?,
                    tiff::Geometry::Flip { horizontal } => pc.flip(&doc, horizontal)?,
                    tiff::Geometry::Crop(f) => {
                        let (x, y, cw, ch, angle) = f.crop_rect();
                        pc.crop(&doc, x, y, cw, ch, angle)?;
                    }
                }
                return Ok(format!("PhotoCraft: {what} \"{doc}\" (not saved yet)"));
            }
            // Large: in the file.
            let path = pc
                .document_path(&doc)?
                .filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("tif") || x.eq_ignore_ascii_case("tiff")))
                .ok_or_else(|| format!("\"{doc}\" is too large to change inside PhotoCraft (it freezes), and it has no scan file to change instead"))?;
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
            let (nw, nh) = tiff::transform_file(&path, g).map_err(|e| e.to_string())?;
            pc.close_own(&doc)?;
            let doc = pc.open(&path)?;
            pc.name_background(&doc, SCAN_LAYER)?;
            if had_mask {
                let settings = dust::MaskSettings { sensitivity, ..dust::MaskSettings::for_dpi(dpi as f64) };
                let (source, params) = dust_source(&mut pc, &doc, &settings)?;
                pc.rebuild_mask_into(&doc, source, None, MASK_LAYER, &params)?;
            }
            Ok(format!(
                "Large scan: {what} in its file {} ({nw} × {nh} px, {:.0} s) and opened again in PhotoCraft{}",
                path.display(),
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

/// An empty mask to paint by hand (see [`PhotoCraft::empty_mask`]): `target`'s mask emptied, or
/// a new mask layer named `new_name` (empty: "Dust mask"). Ends with `Msg::RemaskDone`.
pub fn spawn_empty_mask(document: String, target: Option<serde_json::Value>, new_name: String, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let mut made = None;
        let r = (|| -> Result<String, String> {
            let mut pc = PhotoCraft::connect_or_launch()?;
            let wanted = if new_name.trim().is_empty() { MASK_LAYER } else { new_name.trim() };
            let (id, name) = pc.empty_mask(&document, target.as_ref(), wanted)?;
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
pub fn spawn_remask(document: String, target: Option<serde_json::Value>, new_name: String, within_selection: bool, sensitivity: f32, dpi: u32, tx: Sender<Msg>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let mut made = None;
        let r = (|| -> Result<String, String> {
            let mut pc = PhotoCraft::connect_or_launch()?;
            let settings = dust::MaskSettings { sensitivity, ..dust::MaskSettings::for_dpi(dpi as f64) };
            let (source, params) = dust_source(&mut pc, &document, &settings)?;
            let wanted = if new_name.trim().is_empty() { MASK_LAYER } else { new_name.trim() };
            let id = pc.rebuild_mask_in(&document, source, target.as_ref(), wanted, &params, within_selection)?;
            let name = pc.layers(&document)?.into_iter().find(|l| l.0 == id).map(|l| l.1).unwrap_or_default();
            made = Some(id);
            Ok(format!(
                "Dust mask {} at sensitivity {sensitivity:.0} into \"{name}\" in \"{document}\" (from the {})",
                if within_selection { "rebuilt inside the selection" } else { "rebuilt" },
                if source == DUST_SCORE { "dust score" } else { "infrared" }
            ))
        })();
        let _ = tx.send(Msg::Log(r.unwrap_or_else(|e| format!("Dust mask not rebuilt: {e}"))));
        let _ = tx.send(Msg::RemaskDone(made));
        repaint();
    });
}

/// Step 2: LaMa on the active PhotoCraft document's "Dust mask" layer mask, as it is now.
fn remove_dust(fill: &Fill, send: &dyn Fn(Msg)) -> Result<PathBuf, String> {
    let gpu = filmscan_inpaint::available();
    if !gpu && !dust::lama_available() {
        return Err(format!(
            "LaMa is not installed: download it on the Dust tab (it goes to {}), or install {}",
            filmscan_inpaint::model_path().display(),
            dust::lama_dir().join("lama_fill.py").display()
        ));
    }
    send(Msg::Stage("Reading the document from PhotoCraft".into()));
    let mut pc = PhotoCraft::connect_or_launch()?;
    let name = fill.document.clone();
    let stem = std::path::Path::new(&name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(name.clone());
    let file = format!("{stem}-filmscan-export.tif");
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
    match (&fill.into, new) {
        (Some(target), Some(new)) => {
            pc.apply_into(&name, &new, target, &fill.masks)?;
            let tname = pc.layers(&name)?.into_iter().find(|l| &l.0 == target).map(|l| l.1).unwrap_or_default();
            send(Msg::Log(format!("PhotoCraft: filled the dust into \"{tname}\" in \"{name}\" (inside the mask only; Undo there takes it back)")));
        }
        (Some(_), None) => return Err("the result layer could not be found to merge".into()),
        (None, _) => send(Msg::Log(format!("PhotoCraft: added \"{layer}\" to \"{name}\". Hide it to see the image before this pass."))),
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
    let lama = filmscan_inpaint::Lama::load()?;
    let filled = lama.fill(w, h, &rgb8, &hole, |p| match p {
        filmscan_inpaint::Progress::Step(t) => progress(0, 0, &t),
        filmscan_inpaint::Progress::Tiles { done: 0, total } => {
            progress(0, total as u32, &format!("{total} tiles and objects on the GPU (the first also compiles its code)"))
        }
        filmscan_inpaint::Progress::Tiles { done, total } => progress(done as u32, total as u32, &format!("Tile {done} of {total}")),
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

fn read_caps(name: &str, dev: &filmscan_sane::Device) -> Caps {
    use filmscan_sane::Constraint;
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

/// A quick look: one colour pass at the lowest resolution, shown in the preview only (nothing
/// is saved or opened). For checking framing and orientation before the real scan.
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
                Ok(filmscan_sane::Constraint::List(l)) => l.into_iter().fold(f64::MAX, f64::min),
                Ok(filmscan_sane::Constraint::Range(lo, _, _)) => lo,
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
            send(Msg::Log(format!("Quick scan at {lowest:.0} dpi: {} × {} px (not saved)", d.red.w, d.red.h)));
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

fn run(s: &Settings, cancel: &AtomicBool, send: &dyn Fn(Msg)) -> Result<PathBuf, String> {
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
            .scan(cancel, |f| send(Msg::Progress((i as f32 + f.min(1.0)) / n * 0.6)))
            .map_err(|e| e.to_string())?;
        send(Msg::Log(format!("{label}: {} × {} px", img.width, img.height)));
        raw.push(img);
    }
    drop(dev);
    drop(sane);
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }

    send(Msg::Stage("Aligning and developing".into()));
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
        // The scanner's frame is upside down: a half turn, then the user's turns and flips.
        &pipeline::Develop { orientation: develop_orientation(s.orientation), ir_channels: s.ir_channels, picture_out: s.picture_out, dpi: s.dpi as f64, ..Default::default() },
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
    let (pw, ph, rgba) = preview(&d.red, &d.green, &d.blue);
    // The suggested crop: from the infrared (the mount is black there, the film bright), else
    // from the brightness.
    let found = match &d.infrared {
        Some(ir) => frame::detect(ir),
        None => {
            let mut lum = Plane::new(d.red.w, d.red.h);
            for i in 0..lum.px.len() {
                lum.px[i] = (d.red.px[i] + d.green.px[i] + d.blue.px[i]) / 3.0;
            }
            frame::detect(&lum)
        }
    };
    send(Msg::Preview { w: pw, h: ph, rgba, full_w: d.red.w, full_h: d.red.h, frame: found });
    if let Some((lo, hi)) = caps.exposure {
        report_exposure([&d.red, &d.green, &d.blue], found.as_ref(), s.exposure.clamp(lo, hi), (lo, hi), send);
    }
    send(Msg::Progress(0.7));

    std::fs::create_dir_all(&s.folder).map_err(|e| e.to_string())?;
    let path = s.folder.join(format!("{}.tif", s.name));
    let icc = match &s.profile {
        Some(p) => Some(std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?),
        None => None,
    };
    let mut extra = Vec::new();
    if let Some(ir) = &d.infrared {
        extra.push(("Infrared", ir));
    }
    if let Some(s) = &d.dust_score {
        extra.push((DUST_SCORE, s));
    }
    tiff::write(
        &path,
        &tiff::Rgbi {
            red: &d.red,
            green: &d.green,
            blue: &d.blue,
            extra,
            icc: icc.as_deref(),
            dpi: s.dpi as f64,
            description: Some(format!(
                "{}, {} dpi, exposure {}%, turned {}°{}; RGB gamma 2.2{}{}",
                meta.model.as_deref().unwrap_or("Film scanner"),
                s.dpi,
                s.exposure,
                90 * s.orientation.quarters as u32,
                if s.orientation.mirror { " and mirrored" } else { "" },
                if !s.infrared {
                    String::new()
                } else if s.ir_channels.iter().all(|&c| c) || !s.ir_channels.iter().any(|&c| c) {
                    "; Infrared linear, aligned to the colour pass".into()
                } else {
                    let names: Vec<&str> = ["red", "green", "blue"].iter().zip(s.ir_channels).filter(|(_, c)| *c).map(|(n, _)| *n).collect();
                    format!("; Infrared linear (from the pass's {}), aligned to the colour pass", names.join(" and "))
                },
                if d.dust_score.is_some() { "; picture taken out of the infrared; dust score" } else if d.picture_out.is_some() { "; picture taken out of the infrared" } else { "" }
            )),
            meta,
        },
    )
    .map_err(|e| e.to_string())?;
    send(Msg::Log(format!("Saved {}", path.display())));
    send(Msg::Progress(0.9));

    if s.open_in_photocraft {
        send(Msg::Stage("Opening in PhotoCraft".into()));
        let mut pc = PhotoCraft::connect_or_launch()?;
        let doc = pc.open(&path)?;
        pc.name_background(&doc, SCAN_LAYER)?;
        send(Msg::Opened { name: doc.clone(), dpi: s.dpi });

    }
    send(Msg::Progress(1.0));
    Ok(path)
}
