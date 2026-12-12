//! insane: scans slides on the Plustek OpticFilm 8200i (colour + infrared), aligns the passes,
//! writes a 16-bit RGBI TIFF with the film profile, removes dust with LaMa and hands the result to
//! PhotoCraft. Built on craft-libs' app shell, so it looks like PhotoCraft.

mod config;
mod crop_ui;
mod icons;
mod job;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use craft_behavior::placement::Defaults;
use craft_ui::runtime::env::RootEnv;
use craft_ui::runtime::frame::FrameInput;
use craft_ui::shell::app::{AppSpec, ShellApp};
use egui::{Context, TextureHandle, Ui};

use craft_host::Files as _;
use crop_ui::CropEdit;
use insane_core::frame::Frame;
use insane_core::project::{self, Project, Saved};
use job::{Msg, Settings};

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// The SilverFast profiles found in ~/.local/share/color/icc (any subfolder).
fn profiles() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let root = home().join(".local/share/color/icc");
    let mut stack = vec![root];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("icc") || x.eq_ignore_ascii_case("icm")) {
                let name = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
                let label = if name.starts_with("SFprofT") {
                    format!("Slide film (E-6) — {name}")
                } else if name.starts_with("SFprofK") {
                    format!("Kodachrome — {name}")
                } else {
                    name
                };
                out.push((label, p));
            }
        }
    }
    out.sort();
    out
}

/// Where a rebuilt dust mask goes.
#[derive(Clone, Debug, PartialEq)]
enum RemaskTarget {
    /// The layer called "Dust mask" if there is one, else a new mask layer.
    Auto,
    /// A new green mask layer.
    New,
    /// This layer's mask (its id).
    Layer(serde_json::Value),
}

/// The panel's tabs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tab {
    Scan,
    Mask,
    Dust,
    Settings,
}

/// No parent window for the file picker (the shell does not hand one out): it opens on its own.
struct NoWindow;

impl raw_window_handle::HasWindowHandle for NoWindow {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        Err(raw_window_handle::HandleError::Unavailable)
    }
}

impl raw_window_handle::HasDisplayHandle for NoWindow {
    fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        Err(raw_window_handle::HandleError::Unavailable)
    }
}

/// The image types Open an image offers (PhotoCraft opens more: "All files" takes them).
const IMAGE_TYPES: &[&str] = &["jpg", "jpeg", "png", "tif", "tiff", "webp", "heic", "heif", "avif", "bmp", "gif", "psd", "psb", "exr", "jxl", "dng", "cr2", "nef", "arw", "pcraft"];

/// Which pass of a project's document the Mask and Dust tabs work on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PassChoice {
    /// The pass of the layer selected in PhotoCraft (else the top pass).
    Auto,
    Pass(u32),
    /// Not a pass: the passes blended, everything visible (the Dust tab only).
    Blend,
}

struct App {
    tab: Tab,
    /// The scanners found (device name, label), or why not; None while looking.
    devices: Option<Result<Vec<(String, String)>, String>>,
    /// What the chosen scanner can do; None while it is being read.
    caps: Option<Result<job::Caps, String>>,
    caps_busy: bool,
    /// The preview is a quick scan: no document behind it.
    quick: bool,
    /// How the last scan's exposure fitted: the check, the exposure it was made at, the
    /// suggestion.
    exposure_check: Option<(insane_core::exposure::Check, u32, u32)>,
    settings: Settings,
    profiles: Vec<(String, PathBuf)>,
    profile_ix: Option<usize>,
    running: Option<(Arc<AtomicBool>, Receiver<Msg>)>,
    stage: String,
    progress: f32,
    log: Vec<String>,
    preview: Option<TextureHandle>,
    /// The last scan's small preview as it now looks (w, h, rgba).
    preview_src: Option<(usize, usize, Vec<u8>)>,
    /// The last scan's size in its current orientation (pixels), and the crop box being edited.
    full: Option<(usize, usize)>,
    crop: Option<CropEdit>,
    /// The project or loose scan chosen in Open.
    open_choice: Option<Saved>,
    /// The current project (its folder and project.json as last read).
    project: Option<(PathBuf, Project)>,
    /// A quick scan held for the next scan's project.
    prescan: Option<job::HeldPrescan>,
    pass_choice: PassChoice,
    /// The saved settings, and the Settings tab's folder field.
    config: config::Config,
    folder_edit: String,
    /// The native file picker, and the Open an image pick waiting for its answer.
    files: craft_dialogs::service::FileService,
    panels: craft_dialogs::service::FilePanels,
    pick: Option<craft_host::PickId>,
    /// The last scan's document in PhotoCraft and its resolution.
    last_doc: Option<String>,
    last_dpi: Option<u32>,
    /// Results of quick side jobs (turning the document in PhotoCraft).
    side: (Sender<Msg>, Receiver<Msg>),
    /// A dust-mask rebuild is running; `remask_pending` holds a newer sensitivity to rebuild with
    /// once it ends.
    remask_busy: bool,
    /// Which layer's mask a rebuild replaces.
    remask_target: RemaskTarget,
    /// The GPU LaMa's warm-up, once started.
    lama: Option<job::LamaState>,
    /// The name for a new mask layer (empty: "Dust mask").
    mask_name: String,
    /// Rebuild only inside PhotoCraft's selection.
    within_selection: bool,
    /// What the active PhotoCraft document offers to fill, the choices, and when it was last read.
    sources: Option<job::FillSources>,
    fill_base: job::Base,
    /// The masks that make up the final mask (combined), and where the result goes (None: a
    /// new layer; else merged into that layer).
    fill_masks: Vec<job::MaskSource>,
    fill_into: Option<serde_json::Value>,
    /// The name for a new result layer (empty: "Dust removed (LaMa)").
    fill_name: String,
    sources_at: Option<std::time::Instant>,
    sources_busy: bool,
    /// The (document, revision) the fill choices were read at.
    sources_key: Option<(String, u64)>,
    /// The infrared view layer is on (as far as this window switched it).
    show_infrared: bool,
    /// What shows under the mask when it is made ready to paint.
    paint_over: insane_photocraft::Reference,
    remask_pending: Option<f32>,
    /// The running job is Remove dust (keeps the scan's name).
    removing: bool,
    ctx: Context,
}

impl App {
    fn new(ctx: &Context) -> Self {
        let config = config::Config::load();
        let folder = config.projects_folder();
        insane_photocraft::set_work_folder(folder.clone());
        let profiles = profiles();
        let profile_ix = profiles.iter().position(|(l, _)| l.starts_with("Slide film"));
        let (side_tx, side_rx) = channel();
        let repaint = ctx.clone();
        job::spawn_devices(side_tx.clone(), move || repaint.request_repaint());
        let wake = ctx.clone();
        let (files, panels) = craft_dialogs::service::FileService::new(craft_host::Wake::new(move || wake.request_repaint()));
        App {
            tab: Tab::Scan,
            devices: None,
            caps: None,
            caps_busy: false,
            quick: false,
            exposure_check: None,
            settings: Settings {
                dpi: 1800,
                exposure: 100,
                infrared: true,
                ir_channels: [true; 3],
                picture_out: true,
                profile: profile_ix.map(|i| profiles[i].1.clone()),
                orientation: Default::default(),
                folder: folder.clone(),
                name: next_name(),
                device: None,
                sensitivity: 90.0,
                open_in_photocraft: true,
            },
            profiles,
            profile_ix,
            running: None,
            stage: String::new(),
            progress: 0.0,
            log: Vec::new(),
            preview: None,
            preview_src: None,
            full: None,
            crop: None,
            open_choice: None,
            project: None,
            prescan: None,
            pass_choice: PassChoice::Auto,
            folder_edit: folder.display().to_string(),
            config,
            files,
            panels,
            pick: None,
            last_doc: None,
            last_dpi: None,
            side: (side_tx, side_rx),
            remask_busy: false,
            remask_target: RemaskTarget::Auto,
            lama: None,
            mask_name: String::new(),
            within_selection: false,
            show_infrared: false,
            paint_over: Default::default(),
            sources: None,
            fill_base: job::Base::Merged,
            fill_masks: Vec::new(),
            fill_into: None,
            fill_name: String::new(),
            sources_at: None,
            sources_busy: false,
            sources_key: None,
            remask_pending: None,
            removing: false,
            ctx: ctx.clone(),
        }
    }

    /// Scans: into a new project (`rescan` false) or as another pass of the current one.
    fn start(&mut self, rescan: bool) {
        let target = if rescan {
            let Some((dir, _)) = &self.project else {
                self.log.push("Open a project to rescan into".into());
                return;
            };
            job::ScanTarget::Rescan { dir: dir.clone() }
        } else {
            job::ScanTarget::New { name: self.settings.name.trim().to_string() }
        };
        self.quick = false;
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.settings.profile = self.profile_ix.map(|i| self.profiles[i].1.clone());
        self.log.clear();
        self.progress = 0.0;
        self.removing = rescan; // a rescan keeps the next project's name
        job::spawn(self.settings.clone(), target, self.prescan.clone(), cancel.clone(), tx, move || ctx.request_repaint());
        self.running = Some((cancel, rx));
    }

    /// The pass the Mask and Dust tabs work on: in the current project's document, the chosen
    /// one, or the one holding the layer selected in PhotoCraft, or the top one.
    fn current_pass(&self) -> Option<job::PassCtx> {
        let (dir, p) = self.project.as_ref()?;
        let src = self.sources.as_ref()?;
        if src.document != p.document() {
            return None;
        }
        let n = match self.pass_choice {
            PassChoice::Blend => return None,
            PassChoice::Pass(n) => n,
            PassChoice::Auto => self.selected_pass().or_else(|| self.top_pass())?,
        };
        job::pass_ctx(dir, p, n)
    }

    /// The pass whose group holds the layer selected in PhotoCraft.
    fn selected_pass(&self) -> Option<u32> {
        let (_, p) = self.project.as_ref()?;
        let src = self.sources.as_ref()?;
        let mut at = src.layers.iter().find(|l| l.selected)?.clone();
        loop {
            if let Some(pass) = insane_photocraft::PhotoCraft::id_of(&at.id).and_then(|id| p.pass_of_group(id)) {
                return Some(pass.number);
            }
            let parent = at.parent.clone()?;
            at = src.layers.iter().find(|l| l.id == parent)?.clone();
        }
    }

    /// The pass whose group is highest in the document.
    fn top_pass(&self) -> Option<u32> {
        let (_, p) = self.project.as_ref()?;
        let src = self.sources.as_ref()?;
        src.layers.iter().filter(|l| l.group).find_map(|l| insane_photocraft::PhotoCraft::id_of(&l.id).and_then(|id| p.pass_of_group(id)).map(|q| q.number))
    }

    /// Whether the active document is the current project's.
    fn in_project_document(&self) -> bool {
        matches!((&self.project, &self.sources), (Some((_, p)), Some(src)) if src.document == p.document())
    }

    /// The Pass choice (shown when the active document is the current project's).
    fn pass_picker(&mut self, ui: &mut Ui, allow_blend: bool) {
        if !self.in_project_document() {
            return;
        }
        let Some((_, p)) = self.project.clone() else { return };
        if !allow_blend && self.pass_choice == PassChoice::Blend {
            self.pass_choice = PassChoice::Auto;
        }
        let now = self.current_pass().map(|c| c.number);
        let label = |c: PassChoice| match c {
            PassChoice::Auto => match now {
                Some(n) => format!("Pass {n} (the selected layer's)"),
                None => "The selected layer's".into(),
            },
            PassChoice::Pass(n) => p.pass(n).map(|q| q.label()).unwrap_or_else(|| format!("Pass {n}")),
            PassChoice::Blend => "The blend (all visible)".into(),
        };
        ui.horizontal(|ui| {
            ui.label("Pass");
            egui::ComboBox::from_id_salt(if allow_blend { "pass-dust" } else { "pass-mask" }).selected_text(label(self.pass_choice)).width(250.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.pass_choice, PassChoice::Auto, label(PassChoice::Auto))
                    .on_hover_text("Follows the layer selected in PhotoCraft's Layers panel");
                for q in &p.passes {
                    ui.selectable_value(&mut self.pass_choice, PassChoice::Pass(q.number), q.label());
                }
                if allow_blend {
                    ui.selectable_value(&mut self.pass_choice, PassChoice::Blend, label(PassChoice::Blend))
                        .on_hover_text("Not one pass: what is visible, with masks made outside the pass groups. The result goes at the top, outside the groups");
                }
            });
        });
        ui.add_space(4.0);
    }

    /// Reads what the chosen scanner can do (opens it briefly; only while nothing runs).
    fn read_caps(&mut self) {
        if self.running.is_some() {
            return;
        }
        if !matches!(&self.devices, Some(Ok(l)) if !l.is_empty()) {
            self.caps = Some(Err("no scanner".into()));
            return;
        }
        self.caps = None;
        self.caps_busy = true;
        let ctx = self.ctx.clone();
        job::spawn_caps(self.settings.device.clone(), self.side.0.clone(), move || ctx.request_repaint());
    }

    fn start_quick(&mut self) {
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.log.clear();
        self.progress = 0.0;
        self.removing = true; // keeps the next scan's name
        self.quick = true;
        job::spawn_quick(self.settings.clone(), cancel.clone(), tx, move || ctx.request_repaint());
        self.running = Some((cancel, rx));
    }

    /// Opens a project or a loose scan (`adopt`: a loose scan made a project first).
    fn start_open(&mut self, what: Saved, adopt: bool) {
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.settings.profile = self.profile_ix.map(|i| self.profiles[i].1.clone());
        self.log.clear();
        self.progress = 0.0;
        self.removing = true; // keeps the next scan's name
        self.quick = false;
        let repaint = move || ctx.request_repaint();
        match what {
            Saved::Project(dir) => job::spawn_open_project(dir, self.settings.clone(), tx, repaint),
            Saved::LooseScan(path) if adopt => job::spawn_adopt(path, self.settings.clone(), tx, repaint),
            Saved::LooseScan(path) => {
                // Not a project: the tabs work on the whole document.
                self.project = None;
                job::spawn_open(path, self.settings.clone(), tx, repaint)
            }
        }
        self.running = Some((Arc::new(AtomicBool::new(false)), rx));
    }

    /// Opens an image file (a photo, a scan from elsewhere) as a new project, to repair it.
    fn start_import(&mut self, file: PathBuf) {
        if self.running.is_some() {
            self.log.push(format!("Busy: open {} when this is done", file.display()));
            return;
        }
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.log.clear();
        self.progress = 0.0;
        self.removing = true; // keeps the next scan's name
        self.quick = false;
        job::spawn_import(file, self.settings.clone(), tx, move || ctx.request_repaint());
        self.running = Some((Arc::new(AtomicBool::new(false)), rx));
    }

    /// Files dropped on the window: a project folder opens; an image opens as a new project.
    fn take_dropped(&mut self) {
        let dropped: Vec<PathBuf> = self.ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        let Some(first) = dropped.into_iter().next() else { return };
        let dir = if first.is_dir() { Some(first.clone()) } else { first.parent().filter(|d| project::is_project(d)).map(|d| d.to_path_buf()) };
        match dir.filter(|d| project::is_project(d)) {
            Some(d) if self.running.is_none() => self.start_open(Saved::Project(d), false),
            Some(_) => self.log.push("Busy: open the project when this is done".into()),
            None if first.is_file() => self.start_import(first),
            None => self.log.push(format!("{} is not a project folder or an image", first.display())),
        }
    }

    /// The picker's answer, when it has come.
    fn take_pick(&mut self) {
        self.panels.pump(None::<&NoWindow>);
        let Some(id) = self.pick else { return };
        let Some(answer) = self.files.take_answer(id) else { return };
        self.pick = None;
        if let craft_host::Picked::Paths(paths) = answer {
            if let Some(p) = paths.into_iter().next() {
                self.start_import(p);
            }
        }
    }

    /// Open: a project (or a loose scan from before projects) from the projects folder.
    fn open_controls(&mut self, ui: &mut Ui) {
        let busy = self.running.is_some();
        ui.heading("Open");
        let saved = project::list(&self.settings.folder);
        ui.horizontal(|ui| {
            let text = self
                .open_choice
                .as_ref()
                .and_then(|c| c.path().file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Choose a project…".into());
            egui::ComboBox::from_id_salt("open-scan").selected_text(text).width(250.0).show_ui(ui, |ui| {
                if saved.is_empty() {
                    ui.label(format!("No projects in {}", self.settings.folder.display()));
                }
                for (item, t) in &saved {
                    let age = t.elapsed().map(|d| d.as_secs()).unwrap_or(0);
                    let when = match age {
                        a if a < 3600 => format!("{} min ago", a / 60),
                        a if a < 86400 => format!("{} h ago", a / 3600),
                        a => format!("{} days ago", a / 86400),
                    };
                    let name = item.path().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    let label = match item {
                        Saved::Project(_) => format!("{name}   ({when})"),
                        Saved::LooseScan(_) => format!("{name}   (a scan, not a project; {when})"),
                    };
                    ui.selectable_value(&mut self.open_choice, Some(item.clone()), label);
                }
            });
            let choice = self.open_choice.clone().filter(|c| c.path().exists());
            match &choice {
                Some(Saved::LooseScan(_)) => {
                    if ui
                        .add_enabled(!busy, egui::Button::new("Make it a project"))
                        .on_hover_text("Moves the scan into a folder of its own as pass 1 and saves its document there (with its layers, if it is open in PhotoCraft), so it can be reopened as it was left and rescanned into")
                        .clicked()
                    {
                        self.start_open(choice.clone().unwrap(), true);
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Open")).on_hover_text("Opens the scan as it is, outside any project (nothing is saved for you)").clicked() {
                        self.start_open(choice.clone().unwrap(), false);
                    }
                }
                _ => {
                    if ui
                        .add_enabled(!busy && choice.is_some(), egui::Button::new("Open"))
                        .on_hover_text("Opens the project's document in PhotoCraft as it was saved, and its preview with the suggested crop")
                        .clicked()
                    {
                        self.start_open(choice.clone().unwrap(), false);
                    }
                }
            }
        });
        ui.label(egui::RichText::new(format!("From the projects folder, {} (Settings)", self.settings.folder.display())).small());
        ui.add_space(8.0);
        if ui
            .add_enabled(!busy && self.pick.is_none(), egui::Button::new("Open an image…"))
            .on_hover_text("A photo or a scan from elsewhere, to repair: it becomes a project (the original copied in as it is), painted masks and Remove dust work on it. Or drop the file on this window")
            .clicked()
        {
            let request = craft_host::PickRequest::open("image")
                .title("Open an image to repair")
                .filter("Images", IMAGE_TYPES)
                .filter("All files", &["*"])
                .default_directory(home().join("Pictures"));
            self.pick = Some(self.files.pick(request));
        }
        ui.add_space(12.0);
    }

    fn start_removal(&mut self) {
        let Some(src) = &self.sources else {
            self.log.push("Open a scan in PhotoCraft first".into());
            return;
        };
        if self.fill_masks.is_empty() {
            self.log.push("Tick at least one mask".into());
            return;
        }
        let pass = self.current_pass();
        let base = match &pass {
            Some(p) => job::Base::Layers(self.pass_base(p)),
            None => self.fill_base.clone(),
        };
        if let Some(p) = &pass {
            // Only this pass's masks (and the selection and hand-made channels).
            let foreign: Vec<String> = self
                .fill_masks
                .iter()
                .filter_map(|m| match m {
                    job::MaskSource::LayerMask(id) => src.layers.iter().find(|l| &l.id == id).filter(|l| !self.layer_in(l, &p.group)).map(|l| l.name.clone()),
                    _ => None,
                })
                .collect();
            if !foreign.is_empty() {
                self.log.push(format!("Not removed: {} {} not in pass {}. Choose that pass, or this pass's own masks", foreign.join(", "), if foreign.len() == 1 { "is" } else { "are" }, p.number));
                return;
            }
        }
        let fill = job::Fill { document: src.document.clone(), base, masks: self.fill_masks.clone(), into: self.fill_into.clone(), name: self.fill_name.clone(), pass };
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.log.clear();
        self.progress = 0.0;
        self.removing = true;
        job::spawn_removal(fill, tx, move || ctx.request_repaint());
        self.running = Some((Arc::new(AtomicBool::new(false)), rx));
    }

    fn poll(&mut self) {
        let side: Vec<Msg> = self.side.1.try_iter().collect();
        for m in side {
            match m {
                Msg::Devices(d) => {
                    if let Ok(list) = &d {
                        let keep = self.settings.device.as_ref().is_some_and(|c| list.iter().any(|(n, _)| n == c));
                        if !keep {
                            self.settings.device = list.iter().find(|(n, _)| n.starts_with("genesys")).or(list.first()).map(|(n, _)| n.clone());
                        }
                    }
                    self.devices = Some(d);
                    self.read_caps();
                }
                Msg::Caps(c) => {
                    if let Ok(caps) = &c {
                        // Keep the settings within what the scanner offers.
                        if !caps.resolutions.is_empty() && !caps.resolutions.contains(&self.settings.dpi) {
                            let want = self.settings.dpi;
                            self.settings.dpi = *caps.resolutions.iter().min_by_key(|r| r.abs_diff(want)).unwrap();
                        }
                        if let Some((lo, hi)) = caps.exposure {
                            self.settings.exposure = self.settings.exposure.clamp(lo, hi);
                        }
                        if caps.ir_source.is_none() {
                            self.settings.infrared = false;
                        }
                    }
                    self.caps = Some(c);
                    self.caps_busy = false;
                }
                Msg::QuickDone => {}
                Msg::Lama(state) => self.lama = Some(state),
                Msg::Sources(src, key) => {
                    self.sources_busy = false;
                    self.sources_at = Some(std::time::Instant::now());
                    self.sources_key = key;
                    self.set_sources(src);
                }
                Msg::SourcesUnchanged => {
                    self.sources_busy = false;
                    self.sources_at = Some(std::time::Instant::now());
                }
                Msg::Log(l) => self.log.push(l),
                Msg::Cropped => {
                    self.crop = None;
                    self.log.push("The preview still shows the whole scan; the crop is in PhotoCraft".into());
                }
                Msg::Project(dir, p) => self.set_project(dir, p),
                Msg::Opened { name, dpi } => {
                    self.last_doc = Some(name);
                    self.last_dpi = Some(dpi);
                    self.sources_at = None;
                }
                Msg::RemaskDone(made) => {
                    self.remask_busy = false;
                    // A new layer was made: Into is that layer from now on.
                    if let Some(id) = made {
                        if self.remask_layer().is_none() {
                            self.remask_target = RemaskTarget::Layer(id);
                        }
                    }
                    self.sources_at = None;
                    if let Some(s) = self.remask_pending.take() {
                        self.remask(s);
                    }
                }
                _ => {}
            }
        }
        // The scanner's capabilities, once nothing else uses it.
        if self.caps.is_none() && !self.caps_busy && self.running.is_none() && self.devices.is_some() {
            self.read_caps();
        }
        // Keep the fill choices current: read the active document every few seconds while idle.
        // Only while this window is in front (PhotoCraft is left alone while you work there), and
        // cheap unless the document changed.
        let focused = self.ctx.input(|i| i.viewport().focused).unwrap_or(true);
        let stale = self.sources_at.is_none_or(|t| t.elapsed() > std::time::Duration::from_millis(2500));
        if focused && stale && !self.sources_busy && self.running.is_none() && !self.remask_busy {
            self.sources_busy = true;
            let ctx = self.ctx.clone();
            let known = if self.sources_at.is_none() { None } else { self.sources_key.clone() };
            job::spawn_sources(known, self.side.0.clone(), move || ctx.request_repaint());
        }
        self.ctx.request_repaint_after(std::time::Duration::from_millis(2600));
        let Some((_, rx)) = &self.running else { return };
        let msgs: Vec<Msg> = rx.try_iter().collect();
        let mut finished = false;
        for m in msgs {
            match m {
                Msg::Stage(s) => {
                    self.log.push(s.clone());
                    self.stage = s;
                }
                Msg::Progress(p) => self.progress = p,
                Msg::Log(l) => self.log.push(l),
                Msg::Opened { name, dpi } => {
                    self.last_doc = Some(name);
                    self.last_dpi = Some(dpi);
                    self.sources_at = None;
                }
                Msg::RemaskDone(_) | Msg::Lama(_) => {}
                Msg::Preview { w, h, rgba, full_w, full_h, frame } => {
                    // Made with the current orientation (the buttons are off while a job runs).
                    self.full = Some((full_w, full_h));
                    self.crop = frame.map(|f| CropEdit::new(f, full_w, full_h));
                    self.preview_src = Some((w, h, rgba));
                    self.refresh_preview();
                }
                Msg::Exposure { check, at, suggested } => self.exposure_check = Some((check, at, suggested)),
                Msg::Cropped => {}
                Msg::Project(dir, p) => self.set_project(dir, p),
                Msg::Prescan(h) => {
                    // The one held before is replaced (it is only in the scratch folder).
                    if let Some(old) = self.prescan.replace(h) {
                        let _ = std::fs::remove_file(old.file);
                    }
                }
                Msg::PrescanKept => self.prescan = None,
                Msg::Sources(..) | Msg::SourcesUnchanged | Msg::Devices(_) | Msg::Caps(_) => {}
                Msg::QuickDone => {
                    self.stage = "Quick scan done (kept for the next scan's project)".into();
                    finished = true;
                }
                Msg::Done(p) => {
                    self.stage = format!("Done: {}", p.display());
                    self.log.push(self.stage.clone());
                    if !self.removing {
                        self.settings.name = next_name();
                    }
                    // Remove dust hides the view layer; a new scan has none.
                    self.show_infrared = false;
                    finished = true;
                }
                Msg::Failed(e) => {
                    self.stage = format!("Stopped: {e}");
                    self.log.push(self.stage.clone());
                    finished = true;
                }
            }
        }
        if finished {
            self.running = None;
            self.removing = false;
        }
    }

    /// A project became current (or changed): its turn and resolution for the next scans.
    fn set_project(&mut self, dir: PathBuf, p: Project) {
        let new = self.project.as_ref().is_none_or(|(d, _)| d != &dir);
        if new {
            self.settings.orientation = p.orientation();
            if let Some(f) = p.passes.first() {
                self.settings.dpi = f.dpi;
            }
            self.pass_choice = PassChoice::Auto;
        }
        self.project = Some((dir, p));
    }

    /// Whether the layer `l` is inside the group `group` (at any depth).
    fn layer_in(&self, l: &insane_photocraft::LayerInfo, group: &serde_json::Value) -> bool {
        let Some(src) = &self.sources else { return false };
        let mut parent = l.parent.clone();
        while let Some(p) = parent {
            if &p == group {
                return true;
            }
            parent = src.layers.iter().find(|x| x.id == p).and_then(|x| x.parent.clone());
        }
        false
    }

    /// What a pass's dust is filled in: its scan and its fill results (its pixel layers, not the
    /// green masks or the infrared view).
    fn pass_base(&self, p: &job::PassCtx) -> Vec<serde_json::Value> {
        let Some(src) = &self.sources else { return Vec::new() };
        src.layers
            .iter()
            .filter(|l| l.pixels && !l.is_mask_layer() && !insane_photocraft::is_view_layer(&l.name) && self.layer_in(l, &p.group))
            .map(|l| l.id.clone())
            .collect()
    }

    /// The current project's folder when the document worked on is its document.
    fn project_dir_for(&self, doc: Option<&String>) -> Option<PathBuf> {
        let (dir, p) = self.project.as_ref()?;
        (doc.is_none_or(|d| *d == p.document())).then(|| dir.clone())
    }

    /// Uploads the preview.
    fn refresh_preview(&mut self) {
        let Some((w, h, rgba)) = &self.preview_src else { return };
        let img = egui::ColorImage::from_rgba_unmultiplied([*w, *h], rgba);
        self.preview = Some(self.ctx.load_texture("scan-preview", img, egui::TextureOptions::LINEAR));
    }

    /// The layer a rebuild goes into (None: a new one), from the choice and the document.
    fn remask_layer(&self) -> Option<serde_json::Value> {
        let layers = self.mask_layers();
        match &self.remask_target {
            RemaskTarget::New => None,
            RemaskTarget::Layer(id) => layers.iter().find(|l| &l.id == id).map(|l| l.id.clone()),
            RemaskTarget::Auto => layers.iter().find(|l| l.name == job::MASK_LAYER).map(|l| l.id.clone()),
        }
    }

    /// The green mask layers the Mask tab offers: the current pass's, or all of them outside a
    /// project.
    fn mask_layers(&self) -> Vec<insane_photocraft::LayerInfo> {
        let Some(src) = &self.sources else { return Vec::new() };
        let pass = self.current_pass();
        src.layers.iter().filter(|l| l.is_mask_layer() && pass.as_ref().is_none_or(|p| self.layer_in(l, &p.group))).cloned().collect()
    }

    /// The infrared channel the Mask tab works with: the current pass's, else "Infrared".
    fn infrared_channel(&self) -> Option<String> {
        let src = self.sources.as_ref()?;
        let name = match self.current_pass() {
            Some(p) => p.infrared?,
            None => "Infrared".to_string(),
        };
        src.channels.contains(&name).then_some(name)
    }

    fn remask_label(&self) -> String {
        match self.remask_layer() {
            None => "New mask layer".into(),
            Some(id) => self
                .sources
                .as_ref()
                .and_then(|s| s.layers.iter().find(|l| l.id == id))
                .map(|l| format!("{} (its mask)", l.name))
                .unwrap_or_else(|| "New mask layer".into()),
        }
    }

    /// Which mask layer the buttons work on (Into), a new one's name, and Create mask.
    fn mask_target_controls(&mut self, ui: &mut Ui, busy: bool) {
        egui::Grid::new("mask-into").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Into");
            let current = self.remask_label();
            let layers: Vec<(serde_json::Value, String)> = self.mask_layers().into_iter().map(|l| (l.id, l.name)).collect();
            egui::ComboBox::from_id_salt("remask-into").selected_text(current).width(240.0).show_ui(ui, |ui| {
                for (id, name) in layers {
                    ui.selectable_value(&mut self.remask_target, RemaskTarget::Layer(id), format!("{name} (its mask)"));
                }
                ui.selectable_value(&mut self.remask_target, RemaskTarget::New, "New mask layer");
            })
            .response
            .on_hover_text("The mask layer Build from IR, Create mask and Ready to paint work on");
            ui.end_row();
            if self.remask_layer().is_none() {
                ui.label("Name");
                ui.add(egui::TextEdit::singleline(&mut self.mask_name).hint_text(job::MASK_LAYER).desired_width(240.0))
                    .on_hover_text("The new mask layer's name; a name that is taken gets \" 2\", \" 3\", …");
                ui.end_row();
            }
        });
        let new = self.remask_layer().is_none();
        let doc = self.sources.as_ref().map(|s| s.document.clone());
        let b = ui
            .add_enabled(!busy && !self.remask_busy && doc.is_some(), egui::Button::new(if new { "Create mask" } else { "Empty its mask" }))
            .on_hover_text(if new {
                "A new green mask layer with an empty mask, to paint white over what to fill (hairs, scratches, things the infrared missed)"
            } else {
                "Empties this layer's mask to paint it again from scratch (Undo in PhotoCraft brings it back)"
            });
        if b.clicked() {
            if let Some(doc) = doc {
                self.remask_busy = true;
                let ctx = self.ctx.clone();
                job::spawn_empty_mask(doc, self.remask_layer(), self.mask_name.clone(), self.current_pass(), self.side.0.clone(), move || ctx.request_repaint());
            }
        }
    }

    /// The dust mask from the infrared: sensitivity with Build from IR, only inside the
    /// selection, the infrared view. Only with an infrared scan.
    fn infrared_controls(&mut self, ui: &mut Ui, busy: bool) {
        let has_ir = self.infrared_channel().is_some();
        if !has_ir {
            ui.label(
                egui::RichText::new(if self.sources.is_some() {
                    match self.current_pass() {
                        Some(p) => format!("Pass {} has no infrared (scanned without it): paint the mask by hand.", p.number),
                        None => "This document has no Infrared channel (scanned without infrared): paint the mask by hand.".to_string(),
                    }
                } else {
                    "Open a scan with infrared in PhotoCraft.".to_string()
                })
                .small()
                .italics(),
            );
            return;
        }
        ui.horizontal(|ui| {
            ui.label("Sensitivity");
            ui.add(egui::Slider::new(&mut self.settings.sensitivity, 1.0..=100.0).step_by(1.0))
                .on_hover_text("How faint a speck in the infrared still counts as dust. Also used when scanning.");
            let b = ui
                .add_enabled(!busy && !self.remask_busy, egui::Button::new("Build from IR"))
                .on_hover_text("Builds the mask in Into from the infrared at this sensitivity (replacing hand edits in it; Undo in PhotoCraft brings them back)");
            if b.clicked() {
                self.remask(self.settings.sensitivity);
            }
        });
        let has_sel = self.sources.as_ref().is_some_and(|s| s.has_selection);
        ui.checkbox(&mut self.within_selection, if has_sel { "Only inside the selection" } else { "Only inside the selection (none in PhotoCraft now)" })
            .on_hover_text("Select an area in PhotoCraft (lasso, marquee, …): specks are only looked for there, and the mask elsewhere stays as it is. The selection stays, so another sensitivity can be tried on the same area; select a little generously, specks right at its edge can be missed. Unticked, Build from IR searches the whole frame and drops the selection.");
        if ui
            .checkbox(&mut self.show_infrared, "Show the infrared under the mask")
            .on_hover_text("A view-only grey layer \"Infrared (view)\" below the mask layer; Remove dust hides it")
            .changed()
        {
            let ctx = self.ctx.clone();
            if let Some(src) = &self.sources {
                job::spawn_show_infrared(src.document.clone(), self.remask_layer(), self.show_infrared, self.current_pass(), self.side.0.clone(), move || ctx.request_repaint());
            }
        }
    }

    /// Takes a fresh reading of the document, keeping the choices that still exist.
    fn set_sources(&mut self, src: Option<job::FillSources>) {
        let Some(src) = src else {
            self.sources = None;
            return;
        };
        let same_doc = self.sources.as_ref().is_some_and(|o| o.document == src.document);
        if !same_doc {
            self.fill_base = job::Base::Merged;
            self.fill_masks.clear();
            self.fill_into = None;
        }
        if let Some(t) = &self.fill_into {
            if !src.layers.iter().any(|l| &l.id == t && l.pixels && !l.is_mask_layer()) {
                self.fill_into = None;
            }
        }
        if let job::Base::Layer(id) = &self.fill_base {
            if !src.layers.iter().any(|l| &l.id == id) {
                self.fill_base = job::Base::Merged;
            }
        }
        let valid = |m: &job::MaskSource| match m {
            job::MaskSource::LayerMask(id) => src.layers.iter().any(|l| &l.id == id && l.has_mask),
            job::MaskSource::Channel(c) => src.channels.contains(c),
            job::MaskSource::Selection => true,
        };
        self.fill_masks.retain(|m| valid(m));
        if self.fill_masks.is_empty() {
            if let Some(l) = src.layers.iter().find(|l| l.name == job::MASK_LAYER && l.has_mask) {
                self.fill_masks.push(job::MaskSource::LayerMask(l.id.clone()));
            }
        }
        self.sources = Some(src);
    }

    fn base_label(&self, b: &job::Base) -> String {
        match b {
            job::Base::Merged => "Everything visible".into(),
            job::Base::Layers(_) => "The pass".into(),
            job::Base::Layer(id) => self
                .sources
                .as_ref()
                .and_then(|s| s.layers.iter().find(|l| &l.id == id))
                .map(|l| format!("Layer: {}", l.name))
                .unwrap_or_else(|| "(gone)".into()),
        }
    }

    /// Dust removal: the masks that make up the final mask, the image to fill, where it goes.
    /// Which LaMa Remove dust will use, and whether it is ready; the download when it is
    /// missing.
    fn lama_status(&mut self, ui: &mut Ui) {
        let weak = |t: String| egui::RichText::new(t).small();
        if let Some(job::LamaState::Downloading(done, total)) = self.lama {
            let mb = |b: u64| b as f32 / 1e6;
            ui.label(weak(format!("LaMa: downloading, {:.0} of {:.0} MB", mb(done), mb(total))));
            ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).desired_width(320.0));
            return;
        }
        if insane_inpaint::available() {
            match &self.lama {
                Some(job::LamaState::Preparing) => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(12.0));
                        ui.label(weak("LaMa: preparing the GPU (compiling its code once; the first time after an update takes about 20 s)".into()));
                    });
                }
                Some(job::LamaState::Ready(s)) => {
                    ui.label(weak(format!("LaMa: on the GPU (Vulkan), ready ({s:.1} s to prepare)")));
                }
                Some(job::LamaState::Failed(e)) => {
                    ui.label(weak(format!(
                        "LaMa: the GPU could not be prepared ({e}){}",
                        if insane_core::dust::lama_available() { "; Remove dust uses Python instead" } else { "" }
                    )));
                }
                _ => {
                    ui.label(weak("LaMa: on the GPU (Vulkan)".into()));
                }
            }
            return;
        }
        if let Some(job::LamaState::Failed(e)) = &self.lama {
            ui.label(weak(format!("LaMa: {e}")));
        }
        ui.horizontal(|ui| {
            let size = insane_inpaint::download::SIZE as f32 / 1e6;
            if ui
                .button(format!("Download LaMa ({size:.0} MB)"))
                .on_hover_text(format!(
                    "big-lama's weights (Apache 2.0) from {}, into {}. Needed once; then dust removal runs on the GPU",
                    insane_inpaint::download::URL,
                    insane_inpaint::model_dir().display()
                ))
                .clicked()
            {
                self.lama = Some(job::LamaState::Downloading(0, insane_inpaint::download::SIZE));
                let ctx = self.ctx.clone();
                job::spawn_lama_download(self.side.0.clone(), move || ctx.request_repaint());
            }
            if insane_core::dust::lama_available() {
                ui.label(weak("Until then: Python (lama_fill.py)".into()));
            } else {
                ui.label(weak("LaMa is not installed".into()));
            }
        });
    }

    fn dust_tab(&mut self, ui: &mut Ui) {
        let busy = self.running.is_some();
        self.lama_status(ui);
        ui.add_space(4.0);
        let Some(src) = self.sources.clone() else {
            ui.label(egui::RichText::new("Open a scan in PhotoCraft (Scan tab) to remove dust from it.").small().italics());
            return;
        };
        ui.label(egui::RichText::new(format!("In \"{}\"", src.document)).small());
        self.pass_picker(ui, true);
        let pass = self.current_pass();
        let in_groups = self.in_project_document();
        let pass_groups: Vec<serde_json::Value> = match &self.project {
            Some((_, p)) if in_groups => p.passes.iter().filter_map(|q| q.group).map(|g| serde_json::json!(g)).collect(),
            _ => Vec::new(),
        };
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Final mask").strong());
        ui.label(
            egui::RichText::new(match &pass {
                Some(p) => format!("Pass {}'s masks, the selection and hand-made channels. Ticked ones are combined.", p.number),
                None if in_groups => "Masks made outside the pass groups, the selection and hand-made channels. Ticked ones are combined.".into(),
                None => "Tick the masks to fill; ticked ones are combined.".to_string(),
            })
            .small(),
        );
        let mut options: Vec<(job::MaskSource, String)> = src
            .layers
            .iter()
            .filter(|l| l.has_mask && !l.group)
            .filter(|l| match &pass {
                Some(p) => self.layer_in(l, &p.group),
                None => !pass_groups.iter().any(|g| self.layer_in(l, g)),
            })
            .map(|l| (job::MaskSource::LayerMask(l.id.clone()), format!("{} (layer mask)", l.name)))
            .collect();
        // The passes' infrared and dust score are data, not masks.
        let data = |c: &str| c == "Infrared" || c == job::DUST_SCORE || c.starts_with("Infrared ") || c.starts_with("Dust score ");
        options.extend(src.channels.iter().filter(|c| !data(c)).map(|c| (job::MaskSource::Channel(c.clone()), format!("Channel: {c}"))));
        options.push((job::MaskSource::Selection, if src.has_selection { "The selection".into() } else { "The selection (none now)".into() }));
        // What is not offered here (another pass's masks, after the pass changed) is not ticked;
        // with nothing ticked, this pass's Dust mask is.
        self.fill_masks.retain(|m| options.iter().any(|(o, _)| o == m));
        if self.fill_masks.is_empty() {
            if let Some(l) = src.layers.iter().find(|l| {
                l.name == job::MASK_LAYER
                    && l.has_mask
                    && match &pass {
                        Some(p) => self.layer_in(l, &p.group),
                        None => !pass_groups.iter().any(|g| self.layer_in(l, g)),
                    }
            }) {
                self.fill_masks.push(job::MaskSource::LayerMask(l.id.clone()));
            }
        }
        for (m, label) in options {
            let mut on = self.fill_masks.contains(&m);
            if ui.checkbox(&mut on, label).changed() {
                if on {
                    self.fill_masks.push(m);
                } else {
                    self.fill_masks.retain(|x| x != &m);
                }
            }
        }
        ui.add_space(8.0);
        let pixel_layers: Vec<(serde_json::Value, String)> = src
            .layers
            .iter()
            .filter(|l| l.pixels && !l.is_mask_layer() && !insane_photocraft::is_view_layer(&l.name))
            .filter(|l| match &pass {
                Some(p) => self.layer_in(l, &p.group),
                None => true,
            })
            .map(|l| (l.id.clone(), l.name.clone()))
            .collect();
        if self.fill_into.as_ref().is_some_and(|t| !pixel_layers.iter().any(|l| &l.0 == t)) {
            self.fill_into = None;
        }
        egui::Grid::new("fill").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Image to fill");
            match &pass {
                Some(p) => {
                    ui.label(format!("Pass {}: its scan and its fills", p.number)).on_hover_text("Only this pass's own pixels: other passes and layers outside its group are left out, even when visible");
                }
                None => {
                    let current = self.base_label(&self.fill_base);
                    egui::ComboBox::from_id_salt("fill-base").selected_text(current).width(220.0).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.fill_base, job::Base::Merged, if in_groups { "The blend (all visible)" } else { "Everything visible" })
                            .on_hover_text("What you see, without the green mask layers and the infrared view");
                        for (id, name) in &pixel_layers {
                            ui.selectable_value(&mut self.fill_base, job::Base::Layer(id.clone()), format!("Layer: {name}"));
                        }
                    });
                }
            }
            ui.end_row();
            ui.label("Apply to");
            let current = match &self.fill_into {
                None => "A new layer".to_string(),
                Some(id) => pixel_layers.iter().find(|l| &l.0 == id).map(|l| format!("Layer: {}", l.1)).unwrap_or_else(|| "A new layer".into()),
            };
            egui::ComboBox::from_id_salt("fill-into").selected_text(current).width(220.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.fill_into, None, "A new layer").on_hover_text(match &pass {
                    Some(p) => format!("In pass {}'s group, above its fills and under its masks. Named below; hide it to compare", p.number),
                    None => "Named below; hide it to compare".to_string(),
                });
                for (id, name) in &pixel_layers {
                    ui.selectable_value(&mut self.fill_into, Some(id.clone()), format!("Layer: {name}"))
                        .on_hover_text("Merged into this layer, inside the mask only (one undo step in PhotoCraft)");
                }
            });
            ui.end_row();
            if self.fill_into.is_none() {
                ui.label("Layer name");
                ui.add(egui::TextEdit::singleline(&mut self.fill_name).hint_text(job::DUST_LAYER).desired_width(220.0))
                    .on_hover_text("Empty: \"Dust removed (LaMa)\". A name that is taken gets \" 2\", \" 3\", …");
                ui.end_row();
            }
        });
        ui.add_space(8.0);
        if ui
            .add_enabled(!busy && !self.fill_masks.is_empty(), egui::Button::new("Remove dust").min_size([120.0, 30.0].into()))
            .on_hover_text("Fills the final mask in the chosen image with LaMa")
            .clicked()
        {
            self.start_removal();
        }
    }

    /// Turn and mirror: the preview, the crop box, the scan in PhotoCraft and the next scans.
    fn orientation_buttons(&mut self, ui: &mut Ui) {
        let busy = self.running.is_some();
        ui.add_enabled_ui(!busy, |ui| {
            if icons::button(ui, icons::Icon::TurnLeft).on_hover_text("Turn 90° left").clicked() {
                self.rotate_by(3);
            }
            if icons::button(ui, icons::Icon::TurnRight).on_hover_text("Turn 90° right").clicked() {
                self.rotate_by(1);
            }
            if icons::button(ui, icons::Icon::MirrorH).on_hover_text("Mirror left–right").clicked() {
                self.flip(true);
            }
            if icons::button(ui, icons::Icon::MirrorV).on_hover_text("Mirror top–bottom").clicked() {
                self.flip(false);
            }
        });
    }

    /// The row under the preview: the crop box's turn and size, Reset, Crop.
    fn crop_bar(&mut self, ui: &mut Ui) {
        let busy = self.running.is_some();
        match &mut self.crop {
            Some(c) => {
                ui.label("Crop:");
                ui.add(egui::DragValue::new(&mut c.frame.angle).speed(0.05).range(-45.0..=45.0).suffix("°").max_decimals(2))
                    .on_hover_text("Turn (straighten). Or drag the round handle, or drag outside the box; Shift: tenths of a degree");
                ui.label(format!("{:.0} × {:.0} px", c.frame.w, c.frame.h));
                if ui.button("Reset").on_hover_text("Back to the suggested box").clicked() {
                    c.reset();
                }
                if ui.button("Whole scan").clicked() {
                    c.frame = Frame::whole(c.w, c.h);
                }
                if ui.button("No crop").clicked() {
                    self.crop = None;
                    return;
                }
                let f = c.frame;
                let quick = self.quick;
                if ui
                    .add_enabled(!busy && !quick, egui::Button::new("Crop in PhotoCraft"))
                    .on_hover_text(if quick { "This is a quick scan: scan or open the scan to crop it" } else { "Crops and straightens the scan in PhotoCraft: every layer and channel, one undo step" })
                    .clicked()
                {
                    let ctx = self.ctx.clone();
                    let dpi = self.last_dpi.unwrap_or(self.settings.dpi);
                    let dir = self.project_dir_for(self.last_doc.as_ref());
                    job::spawn_geometry(self.last_doc.clone(), dir, insane_core::tiff::Geometry::Crop(f), self.settings.sensitivity, dpi, self.side.0.clone(), move || ctx.request_repaint());
                }
            }
            None => {
                if let Some((w, h)) = self.full {
                    if ui.button("Crop…").on_hover_text("Show a crop box over the preview").clicked() {
                        self.crop = Some(CropEdit::new(Frame::whole(w, h), w, h));
                    }
                }
            }
        }
    }

    /// Rebuilds the "Dust mask" channel of the scan in PhotoCraft at `sensitivity`; while one
    /// rebuild runs, the latest request waits for it.
    fn remask(&mut self, sensitivity: f32) {
        if self.remask_busy {
            self.remask_pending = Some(sensitivity);
            return;
        }
        let Some(src) = &self.sources else {
            self.log.push("Open a scan in PhotoCraft first".into());
            return;
        };
        if self.infrared_channel().is_none() {
            self.log.push(match self.current_pass() {
                Some(p) => format!("Pass {} has no infrared to find dust in", p.number),
                None => format!("\"{}\" has no Infrared channel to find dust in", src.document),
            });
            return;
        }
        let target = self.remask_layer();
        let within = self.within_selection;
        if within && !src.has_selection {
            self.log.push("Select the area to look in, in PhotoCraft, first (or untick \"Only inside the selection\")".into());
            return;
        }
        self.remask_busy = true;
        let ctx = self.ctx.clone();
        let dpi = self.last_dpi.unwrap_or(self.settings.dpi);
        let pass = self.current_pass();
        job::spawn_remask(src.document.clone(), target, self.mask_name.clone(), within, sensitivity, dpi, pass, self.side.0.clone(), move || ctx.request_repaint());
    }

    /// Turns the next scans, the preview and the last scan's document in PhotoCraft.
    fn rotate_by(&mut self, quarters: u8) {
        self.settings.orientation = self.settings.orientation.then_rotate(quarters);
        if let Some((w, h, px)) = self.preview_src.take() {
            self.preview_src = Some(rotate_rgba(w, h, &px, quarters));
        }
        self.refresh_preview();
        if let Some(c) = &mut self.crop {
            c.rotate(quarters);
        }
        if let Some((w, h)) = self.full {
            self.full = Some(if quarters % 2 == 1 { (h, w) } else { (w, h) });
        }
        if self.quick {
            return; // a quick scan has no document; the turn is for the next scan
        }
        let ctx = self.ctx.clone();
        let dpi = self.last_dpi.unwrap_or(self.settings.dpi);
        let dir = self.project_dir_for(self.last_doc.as_ref());
        job::spawn_geometry(self.last_doc.clone(), dir, insane_core::tiff::Geometry::Rotate(quarters), self.settings.sensitivity, dpi, self.side.0.clone(), move || ctx.request_repaint());
    }

    /// Mirrors the next scans, the preview, the crop box and the last scan's document.
    fn flip(&mut self, horizontal: bool) {
        let o = self.settings.orientation;
        self.settings.orientation = if horizontal { o.then_flip_h() } else { o.then_flip_v() };
        if let Some((w, h, px)) = self.preview_src.take() {
            self.preview_src = Some((w, h, flip_rgba(w, h, &px, horizontal)));
        }
        self.refresh_preview();
        if let Some(c) = &mut self.crop {
            c.flip(horizontal);
        }
        if self.quick {
            return;
        }
        let ctx = self.ctx.clone();
        let dpi = self.last_dpi.unwrap_or(self.settings.dpi);
        let dir = self.project_dir_for(self.last_doc.as_ref());
        job::spawn_geometry(self.last_doc.clone(), dir, insane_core::tiff::Geometry::Flip { horizontal }, self.settings.sensitivity, dpi, self.side.0.clone(), move || ctx.request_repaint());
    }

    fn controls(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Scan, "Scan");
            ui.selectable_value(&mut self.tab, Tab::Mask, "Mask");
            ui.selectable_value(&mut self.tab, Tab::Dust, "Dust removal");
            ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
        });
        ui.separator();
        match self.tab {
            Tab::Scan => self.scan_tab(ui),
            Tab::Mask => self.mask_tab(ui),
            Tab::Dust => self.dust_tab(ui),
            Tab::Settings => self.settings_tab(ui),
        }
        ui.add_space(12.0);
        ui.separator();
        let busy = self.running.is_some();
        if busy || self.progress > 0.0 {
            ui.add(egui::ProgressBar::new(self.progress).text(&self.stage));
        }
        ui.add_space(6.0);
        egui::ScrollArea::vertical().id_salt("log").stick_to_bottom(true).max_height(220.0).show(ui, |ui| {
            for l in &self.log {
                ui.label(egui::RichText::new(l).small());
            }
        });
    }

    /// Scan: the scanner, the scan settings, Quick scan and Scan; Open a saved scan.
    /// Which SANE scans: the system's, the built-in one, or the system's when installed.
    fn sane_picker(&mut self, ui: &mut Ui, busy: bool) {
        use insane_sane::{Choice, Which};
        let (sys, built) = (insane_sane::system_available(), insane_sane::builtin_available());
        let label = |c: Choice| match c {
            Choice::Auto => "Automatic",
            Choice::System => "System",
            Choice::Builtin => "Built-in",
        };
        let mut c = insane_sane::choice();
        ui.horizontal(|ui| {
            ui.label("SANE");
            ui.add_enabled_ui(!busy, |ui| {
                egui::ComboBox::from_id_salt("sane").selected_text(label(c)).width(120.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut c, Choice::Auto, label(Choice::Auto)).on_hover_text("The system's SANE when it is installed, else the built-in one");
                    ui.add_enabled_ui(sys.is_ok(), |ui| {
                        ui.selectable_value(&mut c, Choice::System, label(Choice::System))
                            .on_hover_text(sys.as_ref().err().cloned().unwrap_or_else(|| "The SANE installed on this computer".into()));
                    });
                    ui.add_enabled_ui(built.is_ok(), |ui| {
                        ui.selectable_value(&mut c, Choice::Builtin, label(Choice::Builtin)).on_hover_text(
                            built.as_ref().err().cloned().unwrap_or_else(|| format!("inSANE's own SANE with the OpticFilm 8200i fixes ({})", insane_sane::builtin_path().display())),
                        );
                    });
                });
            });
            let now = match insane_sane::available() {
                Ok(Which::System) => "using the system's".to_string(),
                Ok(Which::Builtin) => "using the built-in one".to_string(),
                Err(_) => "none available".to_string(),
            };
            ui.label(egui::RichText::new(now).small());
        });
        if c != insane_sane::choice() {
            insane_sane::set_choice(c);
            self.devices = None;
            self.caps = None;
            let ctx = self.ctx.clone();
            job::spawn_devices(self.side.0.clone(), move || ctx.request_repaint());
        }
    }

    /// The current project, in one line.
    fn project_line(&self, ui: &mut Ui) {
        let text = match &self.project {
            Some((_, p)) if p.is_imported() => format!("Project: {} — the image {}", p.name, p.passes[0].imported.clone().unwrap_or_default()),
            Some((_, p)) => format!(
                "Project: {} — {} pass{}{}",
                p.name,
                p.passes.len(),
                if p.passes.len() == 1 { "" } else { "es" },
                if p.prescan.is_some() { ", with its prescan" } else { "" }
            ),
            None => "No project open: New scan makes one".into(),
        };
        ui.label(egui::RichText::new(text).strong());
    }

    fn scan_tab(&mut self, ui: &mut Ui) {
        let busy = self.running.is_some();
        self.project_line(ui);
        ui.add_space(6.0);
        if let Err(e) = insane_sane::available() {
            ui.label(egui::RichText::new("No SANE to scan with, so scanning is off.").strong());
            ui.label(
                egui::RichText::new(format!(
                    "Install SANE (the sane package), or build inSANE's own with tools/sane/build.sh, and choose it in Settings. \
                     Projects and saved scans open as usual, and masks and dust removal work. ({e})"
                ))
                .small(),
            );
            ui.add_space(14.0);
            ui.add_enabled_ui(!busy, |ui| self.open_controls(ui));
            return;
        }
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                ui.label("Scanner");
                let text = match (&self.devices, &self.settings.device) {
                    (None, _) => "Looking…".to_string(),
                    (Some(Err(e)), _) => format!("Not found: {e}"),
                    (Some(Ok(list)), Some(d)) => list.iter().find(|(n, _)| n == d).map(|(_, l)| l.clone()).unwrap_or_else(|| d.clone()),
                    (Some(Ok(list)), None) if list.is_empty() => "No scanner found".into(),
                    (Some(Ok(_)), None) => "Choose…".into(),
                };
                let list = match &self.devices {
                    Some(Ok(l)) => l.clone(),
                    _ => Vec::new(),
                };
                let before = self.settings.device.clone();
                egui::ComboBox::from_id_salt("device").selected_text(text).width(220.0).show_ui(ui, |ui| {
                    for (name, label) in list {
                        ui.selectable_value(&mut self.settings.device, Some(name.clone()), label).on_hover_text(name);
                    }
                });
                if self.settings.device != before {
                    self.read_caps();
                }
                if icons::button(ui, icons::Icon::Refresh).on_hover_text("Look for scanners again").clicked() {
                    self.devices = None;
                    let ctx = self.ctx.clone();
                    job::spawn_devices(self.side.0.clone(), move || ctx.request_repaint());
                }
            });
            let caps = self.caps.as_ref().and_then(|c| c.as_ref().ok()).cloned();
            ui.label(
                egui::RichText::new(match &self.caps {
                    None => "Reading what the scanner can do…".to_string(),
                    Some(Ok(c)) => c.summary(),
                    Some(Err(e)) => format!("Could not read the scanner: {e}"),
                })
                .small(),
            );
            ui.add_space(8.0);
            egui::Grid::new("scan").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label("Resolution");
                let offered: Vec<u32> = match &caps {
                    Some(c) if !c.resolutions.is_empty() => c.resolutions.clone(),
                    _ => vec![900, 1800, 3600, 7200],
                };
                egui::ComboBox::from_id_salt("dpi").selected_text(format!("{} dpi", self.settings.dpi)).show_ui(ui, |ui| {
                    for d in offered {
                        ui.selectable_value(&mut self.settings.dpi, d, format!("{d} dpi"));
                    }
                });
                ui.end_row();
                ui.label("Exposure");
                match caps.as_ref().map(|c| c.exposure) {
                    Some(None) => {
                        ui.label(egui::RichText::new("not adjustable on this scanner").small());
                    }
                    other => {
                        let (lo, hi) = other.flatten().unwrap_or((100, 400));
                        ui.add(egui::Slider::new(&mut self.settings.exposure, lo..=hi).suffix(" %"));
                    }
                }
                ui.end_row();
                if let Some((check, at, suggested)) = self.exposure_check {
                    if let Some((text, warn)) = exposure_note(&check, at, suggested) {
                        ui.label("");
                        ui.vertical(|ui| {
                            let color = if warn { egui::Color32::from_rgb(240, 170, 60) } else { ui.visuals().weak_text_color() };
                            ui.label(egui::RichText::new(text).small().color(color));
                            // Only a step the right way: a scan opened from the folder may be from a
                            // higher exposure than the one now set.
                            let helps = if warn { self.settings.exposure > suggested } else { self.settings.exposure < suggested };
                            if helps
                                && ui.small_button(format!("Use {suggested}%")).on_hover_text("Sets the exposure; a quick scan checks it").clicked()
                            {
                                self.settings.exposure = suggested;
                            }
                        });
                        ui.end_row();
                    }
                }
                ui.label("Orientation");
                ui.horizontal(|ui| {
                    if icons::button(ui, icons::Icon::TurnLeft).on_hover_text("Turn 90° left").clicked() {
                        self.rotate_by(3);
                    }
                    if icons::button(ui, icons::Icon::TurnRight).on_hover_text("Turn 90° right").clicked() {
                        self.rotate_by(1);
                    }
                    if ui.button("180°").clicked() {
                        self.rotate_by(2);
                    }
                    if icons::button(ui, icons::Icon::MirrorH).on_hover_text("Mirror left–right").clicked() {
                        self.flip(true);
                    }
                    if icons::button(ui, icons::Icon::MirrorV).on_hover_text("Mirror top–bottom").clicked() {
                        self.flip(false);
                    }
                });
                ui.end_row();
                ui.label("");
                let o = self.settings.orientation;
                ui.label(
                    egui::RichText::new(match (o.quarters, o.mirror) {
                        (0, false) => "as loaded".to_string(),
                        (q, false) => format!("turned {}° right", 90 * q as u32),
                        (0, true) => "mirrored".to_string(),
                        (q, true) => format!("turned {}° right, mirrored", 90 * q as u32),
                    })
                    .small(),
                );
                ui.end_row();
                ui.label("Infrared");
                let has_ir = caps.as_ref().is_none_or(|c| c.ir_source.is_some());
                ui.add_enabled(has_ir, egui::Checkbox::new(&mut self.settings.infrared, if has_ir { "An infrared pass, for dust" } else { "An infrared pass (this scanner has none)" }));
                ui.end_row();
                ui.label("");
                ui.add_enabled_ui(has_ir && self.settings.infrared, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("From").small());
                        let on = self.settings.ir_channels.iter().filter(|&&c| c).count();
                        for (k, name) in ["Red", "Green", "Blue"].into_iter().enumerate() {
                            // The last one chosen stays: the infrared needs at least one.
                            let keep = on == 1 && self.settings.ir_channels[k];
                            ui.add_enabled(!keep, egui::Checkbox::new(&mut self.settings.ir_channels[k], name))
                                .on_hover_text("The infrared pass comes through the sensor's red, green and blue lines; the infrared is the average of those chosen. Leave out one that is noisy or shows the picture.");
                        }
                    });
                    ui.checkbox(&mut self.settings.picture_out, "Take the picture out of the infrared")
                        .on_hover_text("The film's dark parts show faintly in the infrared and get taken for dust (trees, corners, edges). This divides out what the colour predicts there, so mostly dust is left. Off: the infrared as scanned.");
                });
                ui.end_row();
                ui.label("Film profile");
                let text = self.profile_ix.map(|i| self.profiles[i].0.clone()).unwrap_or_else(|| "None".into());
                egui::ComboBox::from_id_salt("profile").selected_text(text).width(240.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.profile_ix, None, "None");
                    for (i, (l, _)) in self.profiles.iter().enumerate() {
                        ui.selectable_value(&mut self.profile_ix, Some(i), l);
                    }
                });
                ui.end_row();
                ui.label("New project");
                ui.text_edit_singleline(&mut self.settings.name)
                    .on_hover_text(format!("The next New scan's folder name, in {} (Settings)", self.settings.folder.display()));
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut self.settings.open_in_photocraft, "Open the scan in PhotoCraft");
                ui.end_row();
            });
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if busy && !self.removing || (busy && self.quick) {
                if ui.button("Cancel").clicked() {
                    if let Some((c, _)) = &self.running {
                        c.store(true, Ordering::Relaxed);
                    }
                }
            } else {
                if ui
                    .add_enabled(!busy, egui::Button::new("Quick scan").min_size([100.0, 30.0].into()))
                    .on_hover_text("A fast colour look at the lowest resolution, for framing, orientation and exposure. Kept as the prescan of the project the next scan goes into")
                    .clicked()
                {
                    self.start_quick();
                }
                if ui
                    .add_enabled(!busy, egui::Button::new("New scan").min_size([100.0, 30.0].into()))
                    .on_hover_text(format!("Scans into a new project folder, {}", self.settings.folder.join(self.settings.name.trim()).display()))
                    .clicked()
                {
                    self.start(false);
                }
                let rescan_note = match &self.project {
                    None => "Open a project first: a rescan is added to it".to_string(),
                    Some((_, p)) => {
                        let first = p.passes.first().map(|f| f.dpi).unwrap_or(self.settings.dpi);
                        let mut t = format!(
                            "Scans the slide again and adds it to {} as pass {}: lined up with the document, in its own group with its own infrared and dust score; nothing is replaced",
                            p.name,
                            p.next_pass()
                        );
                        if self.settings.dpi != first {
                            t += &format!(". At {} dpi it is scaled to the project's {first} dpi", self.settings.dpi);
                        }
                        t
                    }
                };
                let imported = self.project.as_ref().is_some_and(|(_, p)| p.is_imported());
                let rescan_note = if imported { "This project is an imported image: there is no slide to rescan into it".to_string() } else { rescan_note };
                if ui.add_enabled(!busy && self.project.is_some() && !imported, egui::Button::new("Rescan").min_size([100.0, 30.0].into())).on_hover_text(rescan_note).on_disabled_hover_text(if imported { "This project is an imported image: there is no slide to rescan into it" } else { "Open a project first: a rescan is added to it" }).clicked() {
                    self.start(true);
                }
            }
        });
        ui.add_space(14.0);
        ui.add_enabled_ui(!busy, |ui| self.open_controls(ui));
    }

    /// Settings: where projects go, and which SANE scans. Kept between runs.
    fn settings_tab(&mut self, ui: &mut Ui) {
        let busy = self.running.is_some();
        ui.label(egui::RichText::new("Projects folder").strong());
        ui.label(egui::RichText::new("New scans make their project folders here, and Open lists what is here. It must be inside your home folder.").small());
        let mut apply = false;
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.folder_edit).desired_width(260.0));
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                apply = true;
            }
            if ui.add_enabled(!busy, egui::Button::new("Use")).clicked() {
                apply = true;
            }
        });
        let default = insane_photocraft::default_work_folder();
        if self.settings.folder != default && ui.small_button(format!("Back to {}", default.display())).clicked() {
            self.folder_edit = default.display().to_string();
            apply = true;
        }
        if apply {
            let f = PathBuf::from(self.folder_edit.trim());
            match config::check_projects_folder(&f) {
                Err(e) => self.log.push(format!("Not changed: {e}")),
                Ok(()) if f == self.settings.folder => {}
                Ok(()) => {
                    self.settings.folder = f.clone();
                    insane_photocraft::set_work_folder(f.clone());
                    self.config.projects = (f != default).then_some(f.clone());
                    match self.config.save() {
                        Ok(()) => self.log.push(format!("Projects folder: {} (saved)", f.display())),
                        Err(e) => self.log.push(format!("Projects folder: {} (not saved: {e})", f.display())),
                    }
                    if insane_photocraft::PhotoCraft::attach_if_running().is_some() {
                        self.log.push("PhotoCraft is running for the old folder: save your work there and close it before the next scan or open; inSANE starts it again for this folder".into());
                    }
                }
            }
        }
        ui.label(egui::RichText::new(format!("Now: {}", self.settings.folder.display())).small());
        ui.add_space(14.0);
        ui.label(egui::RichText::new("SANE").strong());
        ui.label(egui::RichText::new("The scanner library. The built-in one has the OpticFilm 8200i fixes (exposure, cleaner infrared).").small());
        let before = insane_sane::choice();
        self.sane_picker(ui, busy);
        if insane_sane::choice() != before {
            self.config.set_sane_choice(insane_sane::choice());
            if let Err(e) = self.config.save() {
                self.log.push(format!("The SANE choice was not saved: {e}"));
            }
        }
        if insane_sane::Choice::from_env().is_some() {
            ui.label(egui::RichText::new("INSANE_SANE is set: it chooses at start, over this setting.").small().italics());
        }
    }

    /// Mask: which mask layer, building it from the infrared, correcting it by hand.
    fn mask_tab(&mut self, ui: &mut Ui) {
        let busy = self.running.is_some();
        match &self.sources {
            Some(src) => ui.label(egui::RichText::new(format!("In \"{}\"", src.document)).small()),
            None => ui.label(egui::RichText::new("Open a scan in PhotoCraft (Scan tab) to work on its masks.").small().italics()),
        };
        self.pass_picker(ui, false);
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Mask layer").strong());
        ui.label(
            egui::RichText::new(
                "A green layer in PhotoCraft whose layer mask marks what to fill (white = fill, black = keep). \
                 Remove dust fills the masks chosen there.",
            )
            .small(),
        );
        self.mask_target_controls(ui, busy);
        ui.add_space(10.0);
        ui.label(egui::RichText::new("From the infrared").strong());
        self.infrared_controls(ui, busy);
        ui.add_space(10.0);
        ui.label(egui::RichText::new("Manual corrections").strong());
        ui.label(
            egui::RichText::new(
                "Paint the mask in PhotoCraft: white adds what the infrared missed (hairs, scratches), black \
                 removes false marks. Ready to paint sets PhotoCraft up for it.",
            )
            .small(),
        );
        let has_ir = self.infrared_channel().is_some();
        ui.horizontal(|ui| {
            ui.label("Paint over");
            ui.selectable_value(&mut self.paint_over, insane_photocraft::Reference::Scan, "Scan")
                .on_hover_text("The scan as it is: the infrared view and the Dust removed layers are hidden, so the dust shows");
            ui.add_enabled_ui(has_ir, |ui| {
                ui.selectable_value(&mut self.paint_over, insane_photocraft::Reference::Infrared, "Infrared")
                    .on_hover_text("The infrared view, right under the mask: the dust as the infrared sees it");
            });
        });
        if !has_ir && self.paint_over == insane_photocraft::Reference::Infrared {
            self.paint_over = insane_photocraft::Reference::Scan;
        }
        let target = self.remask_layer();
        let doc = self.sources.as_ref().map(|s| s.document.clone()).or(self.last_doc.clone());
        if ui
            .add_enabled(!busy && doc.is_some() && target.is_some(), egui::Button::new("Ready to paint"))
            .on_hover_text(if target.is_some() {
                "The mask layer in Into shown and selected, its mask the paint target, no selection, white on black, the brush at full strength"
            } else {
                "Choose a mask layer in Into first (or Create mask)"
            })
            .clicked()
        {
            if let Some(doc) = doc {
                self.show_infrared = self.paint_over == insane_photocraft::Reference::Infrared;
                let ctx = self.ctx.clone();
                job::spawn_ready_to_paint(doc, target, self.paint_over, self.current_pass(), self.side.0.clone(), move || ctx.request_repaint());
            }
        }
    }
}

/// Mirrors an RGBA image left–right (`horizontal`) or top–bottom.
fn flip_rgba(w: usize, h: usize, px: &[u8], horizontal: bool) -> Vec<u8> {
    let mut out = vec![0u8; px.len()];
    for y in 0..h {
        for x in 0..w {
            let (sx, sy) = if horizontal { (w - 1 - x, y) } else { (x, h - 1 - y) };
            out[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&px[(sy * w + sx) * 4..(sy * w + sx) * 4 + 4]);
        }
    }
    out
}

/// Turns an RGBA image clockwise by `quarters` quarter turns.
fn rotate_rgba(w: usize, h: usize, px: &[u8], quarters: u8) -> (usize, usize, Vec<u8>) {
    let q = quarters % 4;
    let (w2, h2) = if q % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; px.len()];
    for y in 0..h2 {
        for x in 0..w2 {
            let (sx, sy) = match q {
                0 => (x, y),
                1 => (y, h - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (w - 1 - y, x),
            };
            out[(y * w2 + x) * 4..(y * w2 + x) * 4 + 4].copy_from_slice(&px[(sy * w + sx) * 4..(sy * w + sx) * 4 + 4]);
        }
    }
    (w2, h2, out)
}

fn next_name() -> String {
    let now = std::process::Command::new("date").arg("+%Y%m%d-%H%M%S").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    format!("scan-{}", now.unwrap_or_else(|| "new".into()))
}

impl ShellApp for App {
    fn frame_input(&mut self) -> FrameInput {
        FrameInput::new(RootEnv::new())
    }

    fn logic(&mut self, _ctx: &Context) {
        self.take_dropped();
        self.take_pick();
        self.poll();
    }

    fn ui(&mut self, ui: &mut Ui) {
        egui::Panel::left("controls").resizable(true).default_size(360.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.controls(ui));
        });
        egui::CentralPanel::default().show(ui, |ui| {
            let Some(t) = self.preview.clone() else {
                ui.centered_and_justified(|ui| ui.label("Put a slide in the holder and press Scan."));
                return;
            };
            let all = ui.available_rect_before_wrap();
            let bar_h = 34.0;
            let area = egui::Rect::from_min_max(all.min, egui::pos2(all.max.x, all.max.y - bar_h));
            match &mut self.crop {
                Some(c) => {
                    c.show(ui, &t, area);
                }
                None => {
                    ui.put(area, egui::Image::new(&t).shrink_to_fit());
                }
            }
            let bar = egui::Rect::from_min_max(egui::pos2(all.min.x, all.max.y - bar_h), all.max);
            ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| {
                ui.horizontal_centered(|ui| {
                    self.orientation_buttons(ui);
                    ui.separator();
                    self.crop_bar(ui);
                });
            });
        });
    }
}

fn main() {
    let spec = AppSpec::new("se.daedaluz.insane", "inSANE (LaMa)", Defaults::new([1100.0, 720.0], [760.0, 480.0]));
    // insane [--tab scan|mask|dust|settings] [--no-photocraft] [PROJECT-FOLDER | SCAN.tif | IMAGE]
    let mut tab = Tab::Scan;
    let mut photocraft = true;
    let mut open = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--tab" => {
                tab = match args.next().as_deref() {
                    Some("mask") => Tab::Mask,
                    Some("dust") => Tab::Dust,
                    Some("settings") => Tab::Settings,
                    _ => Tab::Scan,
                }
            }
            "--no-photocraft" => photocraft = false,
            "-h" | "--help" => {
                println!("usage: insane [--tab scan|mask|dust|settings] [--no-photocraft] [PROJECT-FOLDER | SCAN.tif | IMAGE]");
                return;
            }
            p => open = Some(PathBuf::from(p)),
        }
    }
    if let Err(e) = craft_ui::shell::app::run(spec, move |ctx| {
        let mut app = App::new(ctx);
        insane_sane::set_choice(insane_sane::Choice::from_env().unwrap_or(app.config.sane_choice()));
        {
            let ctx = ctx.clone();
            job::spawn_lama_warm_up(app.side.0.clone(), move || ctx.request_repaint());
        }
        app.tab = tab;
        app.settings.open_in_photocraft = photocraft;
        if let Some(p) = open {
            // A project folder (or its project.json or document), else a scan file.
            let dir = if p.is_dir() { Some(p.clone()) } else { p.parent().filter(|d| project::is_project(d)).map(|d| d.to_path_buf()) };
            let tiff = p.extension().is_some_and(|x| x.eq_ignore_ascii_case("tif") || x.eq_ignore_ascii_case("tiff"));
            match dir.filter(|d| project::is_project(d)) {
                Some(d) => {
                    app.open_choice = Some(Saved::Project(d.clone()));
                    app.start_open(Saved::Project(d), false);
                }
                // An inSANE scan from before projects opens as it is; any other image is a new project.
                None if tiff && insane_core::tiff::read_raw16(&p).is_ok_and(|r| r.samples >= 3) => {
                    app.open_choice = Some(Saved::LooseScan(p.clone()));
                    app.start_open(Saved::LooseScan(p), false);
                }
                None => app.start_import(p),
            }
        }
        app
    }) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

/// What the Scan tab says about the last scan's exposure (and whether it is a warning), or
/// nothing when it fitted.
fn exposure_note(c: &insane_core::exposure::Check, at: u32, suggested: u32) -> Option<(String, bool)> {
    if c.too_bright() {
        let mut t = format!("At {at}%, {:.1}% of the picture is clipped to white", c.clipped * 100.0);
        if c.overflow > 0.0002 {
            t += ", and the sensor overflowed: dark edges against the bright parts turn green";
        }
        t += &format!(". Try {suggested}%");
        if c.bright >= 0.995 {
            t += ", then a quick scan again to check";
        }
        Some((t + ".", true))
    } else if suggested >= at + 30 {
        Some((format!("At {at}% the brightest parts reach {:.0}%: up to {suggested}% would still fit.", c.bright * 100.0), false))
    } else {
        None
    }
}
