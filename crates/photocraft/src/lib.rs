//! PhotoCraft over its control channel (docs/control-protocol.md in PhotoCraft): newline JSON on
//! 127.0.0.1 with a token, through craft-libs' `ControlClient`.
//!
//! Connecting: the PhotoCraft this program started (its port and token) is used when it
//! answers; otherwise this starts PhotoCraft itself with its own port and token. Files are passed by path relative to the read root (the home
//! folder), so scans must live under it. PhotoCraft may write only inside the work folder (the
//! projects folder, [`set_work_folder`]): the projects' documents, and scratch files in its
//! hidden `.insane-tmp`.

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use craft_automation::client::ControlClient;
use serde_json::{Value, json};

pub const OWN_PORT: u16 = 7879;

/// The control port inSANE's PhotoCraft listens on: [`OWN_PORT`], or `$INSANE_PHOTOCRAFT_PORT`
/// (for running a second, separate one, e.g. for tests).
pub fn own_port() -> u16 {
    std::env::var("INSANE_PHOTOCRAFT_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(OWN_PORT)
}

/// The Infrared Dust Mask plug-in (photocraft-dust-mask), built for wasm32; installed into
/// PhotoCraft so the mask can be made there, in place.
/// Built by `./build.sh` (or `cargo build -p photocraft-dust-mask --profile wasm --target
/// wasm32-unknown-unknown`) before this crate.
pub const DUST_MASK_WASM: &[u8] = include_bytes!("../../../target/wasm32-unknown-unknown/wasm/photocraft_dust_mask.wasm");
pub const DUST_MASK_ID: &str = "se.daedaluz.photocraft.dust-mask";
pub const DUST_MASK_VERSION: &str = "0.5.0"; // the plug-in manifest's version
/// The view-only layer that shows the infrared channel.
pub const INFRARED_VIEW: &str = "Infrared (view)";

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// The projects folder: PhotoCraft's write root.
static WORK: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// The default projects folder.
pub fn default_work_folder() -> PathBuf {
    home().join("Pictures/Scans")
}

/// Sets the projects folder (PhotoCraft's write root). A PhotoCraft started for another folder
/// must be closed before inSANE can save there (see [`PhotoCraft::connect_or_launch`]).
pub fn set_work_folder(p: PathBuf) {
    *WORK.lock().unwrap_or_else(|e| e.into_inner()) = Some(p);
}

pub fn work_folder() -> PathBuf {
    WORK.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(default_work_folder)
}

/// The scratch folder's name inside the work folder.
pub const SCRATCH: &str = ".insane-tmp";

/// The write root a running PhotoCraft was started with by inSANE, as recorded at its start.
fn root_file() -> PathBuf {
    config_dir().join("photocraft-write-root")
}

fn same_folder(a: &Path, b: &Path) -> bool {
    let c = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    c(a) == c(b)
}

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config")).join("insane")
}

fn port_open(port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(300)).is_ok()
}

fn read_token(file: &Path) -> Option<String> {
    std::fs::read_to_string(file).ok().map(|t| t.trim().to_ascii_lowercase()).filter(|t| !t.is_empty())
}

/// The `photocraft` program: `PHOTOCRAFT_BIN`, `photocraft` on PATH, or an AppImage in ~/.local/bin.
pub fn find_photocraft() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("PHOTOCRAFT_BIN") {
        return Some(p.into());
    }
    for dir in std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default() {
        if dir.join("photocraft").is_file() {
            return Some(dir.join("photocraft"));
        }
    }
    let bin = home().join(".local/bin");
    let mut images: Vec<PathBuf> = std::fs::read_dir(&bin)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("photocraft") && n.ends_with(".AppImage")))
        .collect();
    images.sort();
    images.pop()
}

/// A layer as the fill choices show it.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerInfo {
    pub id: Value,
    pub name: String,
    pub visible: bool,
    pub has_mask: bool,
    /// A pixel layer.
    pub pixels: bool,
    /// The Layers panel's label colour ("none", "green", …).
    pub label: String,
    /// The group it is in, if any.
    pub parent: Option<Value>,
    /// A layer group.
    pub group: bool,
    /// Selected in the Layers panel.
    pub selected: bool,
}

impl LayerInfo {
    /// One of this program's green mask layers: tagged green (pixel layers since 0.2), or an
    /// older fill layer with a mask.
    pub fn is_mask_layer(&self) -> bool {
        self.has_mask && (self.label == MASK_LABEL || !self.pixels)
    }
}

/// The label colour that marks a mask layer.
pub const MASK_LABEL: &str = "green";

/// `layer.setProps` locks for the layers inSANE makes (the scan, masks, the infrared view):
/// their position is locked, as the Background's is, so a stray drag with the Move tool cannot
/// shift them off the Infrared channel. Painting, masks, turning, mirroring and cropping the
/// canvas still work.
fn position_lock() -> Value {
    json!({ "position": true })
}

/// Locks for the green mask layers: the position, and their pixels (the green), so that a
/// brush or Eraser meant for the mask cannot make a hole in the green when the layer itself is
/// targeted; strokes then are refused there instead, and the layer mask can still be painted.
fn mask_layer_locks() -> Value {
    json!({ "position": true, "pixels": true })
}

/// What a document offers to fill from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FillSources {
    pub document: String,
    /// Top first.
    pub layers: Vec<LayerInfo>,
    pub channels: Vec<String>,
    pub has_selection: bool,
}

/// What shows under the mask layer while its mask is painted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reference {
    /// The scan itself (the dust as it looks).
    #[default]
    Scan,
    /// The infrared view layer (the dust as the infrared sees it).
    Infrared,
}

/// The image a fill works on.
#[derive(Clone, Debug, PartialEq)]
pub enum Base {
    /// What is visible (the helper layers hidden).
    Merged,
    /// One layer alone (its id).
    Layer(Value),
    /// These layers together, and nothing else (a pass: its scan and its fills).
    Layers(Vec<Value>),
}

impl Base {
    /// The layers this base keeps visible, if it is not the merged view.
    pub fn kept(&self) -> Option<Vec<Value>> {
        match self {
            Base::Merged => None,
            Base::Layer(id) => Some(vec![id.clone()]),
            Base::Layers(ids) => Some(ids.clone()),
        }
    }
}

/// Where the fill's mask comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum MaskSource {
    /// A layer's layer mask (its id).
    LayerMask(Value),
    /// An alpha channel, by name.
    Channel(String),
    /// The current selection.
    Selection,
}

pub struct PhotoCraft {
    client: ControlClient,
    port: u16,
    token: String,
    /// Paths for app.open are relative to this.
    read_root: PathBuf,
    /// app.save writes here (paths relative to it).
    write_root: PathBuf,
    child: Option<Child>,
}

impl PhotoCraft {
    /// Attaches to a running PhotoCraft we can reach, else starts one.
    pub fn connect_or_launch() -> Result<Self, String> {
        let token_file = config_dir().join("control.token");
        if port_open(own_port()) {
            if let Some(t) = read_token(&token_file) {
                let work = work_folder();
                let started_for = std::fs::read_to_string(root_file()).ok().map(|s| PathBuf::from(s.trim()));
                if !started_for.as_deref().is_some_and(|r| same_folder(r, &work)) {
                    return Err(format!(
                        "PhotoCraft is running, started {} — inSANE now saves into {}. Save your work in PhotoCraft and close it; inSANE starts it again for this folder",
                        match &started_for {
                            Some(r) => format!("for another folder ({})", r.display()),
                            None => "by an older inSANE".into(),
                        },
                        work.display()
                    ));
                }
                return Self::attach(own_port(), t, home(), work);
            }
        }
        Self::launch(&token_file)
    }

    /// A running PhotoCraft this program can reach, without starting one.
    pub fn attach_if_running() -> Option<Self> {
        if port_open(own_port()) {
            if let Some(t) = read_token(&config_dir().join("control.token")) {
                return Self::attach(own_port(), t, home(), work_folder()).ok();
            }
        }
        None
    }

    fn attach(port: u16, token: String, read_root: PathBuf, write_root: PathBuf) -> Result<Self, String> {
        let client = ControlClient::connect(SocketAddr::from(([127, 0, 0, 1], port)), &token).map_err(|e| format!("PhotoCraft on port {port}: {e:?}"))?;
        Ok(PhotoCraft { client, port, token, read_root, write_root, child: None })
    }

    fn launch(token_file: &Path) -> Result<Self, String> {
        let bin = find_photocraft().ok_or("PhotoCraft was not found (set PHOTOCRAFT_BIN)")?;
        let work = work_folder();
        std::fs::create_dir_all(work.join(SCRATCH)).map_err(|e| format!("{}: {e}", work.display()))?;
        if let Some(d) = token_file.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let child = Command::new(&bin)
            .args(["--control", &own_port().to_string(), "--control-token-file"])
            .arg(token_file)
            .arg("--automation-read-root")
            .arg(home())
            .arg("--automation-write-root")
            .arg(&work)
            .env("PHOTOCRAFT_NO_DESKTOP_INTEGRATION", "1")
            .env_remove("PHOTOCRAFT_CONTROL_TOKEN")
            .env_remove("PHOTOCRAFT_CONTROL_PORT")
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", bin.display()))?;
        let _ = std::fs::write(root_file(), work.to_string_lossy().as_bytes());
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            if port_open(own_port()) {
                if let Some(t) = read_token(token_file) {
                    let mut pc = Self::attach(own_port(), t, home(), work.clone())?;
                    pc.child = Some(child);
                    return Ok(pc);
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Err("PhotoCraft did not open its control channel within a minute".into())
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// One call, reconnecting once if the idle connection was closed (never replays after a
    /// reply was lost mid-way: only when the socket was already broken before sending).
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        if self.client.is_broken() || !self.client.is_usable() {
            self.client = ControlClient::connect(SocketAddr::from(([127, 0, 0, 1], self.port)), &self.token).map_err(|e| format!("{e:?}"))?;
        }
        self.client.call(method, params)
    }

    /// An engine command. While a modal dialog is open in PhotoCraft (the user's, or one a
    /// command opened) commands are refused: wait for it to close, up to two minutes.
    pub fn run(&mut self, command: &str, params: Value) -> Result<Value, String> {
        let start = Instant::now();
        loop {
            match self.call("engine.execute", json!({ "command": command, "params": params })) {
                Err(e) if e.contains("modal dialog") && start.elapsed() < Duration::from_secs(120) => {
                    std::thread::sleep(Duration::from_millis(500));
                }
                Err(e) if e.contains("modal dialog") => return Err(format!("{command}: a dialog is open in PhotoCraft; close it and try again")),
                r => return r,
            }
        }
    }

    fn rel(&self, path: &Path) -> Result<String, String> {
        let p = path.canonicalize().map_err(|e| format!("{}: {e}", path.display()))?;
        let root = self.read_root.canonicalize().map_err(|e| e.to_string())?;
        p.strip_prefix(&root)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .map_err(|_| format!("{} is outside PhotoCraft's read folder {}", p.display(), root.display()))
    }

    pub fn session(&mut self) -> Result<Value, String> {
        Ok(self.call("ui.inspect", json!({}))?.get("session").cloned().unwrap_or(Value::Null))
    }

    /// Names of the open documents, by tab index.
    pub fn document_names(&mut self) -> Result<Vec<String>, String> {
        let s = self.session()?;
        Ok(s["documents"].as_array().map(|d| d.iter().map(|d| d["name"].as_str().unwrap_or("").to_string()).collect()).unwrap_or_default())
    }

    /// Index of the open document called `name`, if exactly one is open (None when there are
    /// none or several, so a command never lands on the wrong one).
    pub fn document_index(&mut self, name: &str) -> Result<Option<u64>, String> {
        let names = self.document_names()?;
        let hits: Vec<u64> = names.iter().enumerate().filter(|(_, n)| *n == name).map(|(i, _)| i as u64).collect();
        Ok((hits.len() == 1).then(|| hits[0]))
    }

    fn require(&mut self, name: &str) -> Result<u64, String> {
        self.document_index(name)?.ok_or_else(|| format!("\"{name}\" is not open in PhotoCraft (or is open twice)"))
    }

    pub fn active_index(&mut self) -> Result<u64, String> {
        self.session()?.get("active").and_then(Value::as_u64).ok_or_else(|| "no active document".into())
    }

    pub fn active_name(&mut self) -> Result<String, String> {
        let i = self.active_index()? as usize;
        self.document_names()?.get(i).cloned().ok_or_else(|| "no active document".into())
    }

    /// Opens a file as a document and returns its name (its file name), checked: the call fails
    /// unless exactly one document of that name is open afterwards.
    pub fn open(&mut self, path: &Path) -> Result<String, String> {
        let rel = self.rel(path)?;
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let start = Instant::now();
        loop {
            match self.call("app.open", json!({ "path": rel })) {
                Err(e) if e.contains("modal dialog") && start.elapsed() < Duration::from_secs(120) => std::thread::sleep(Duration::from_millis(500)),
                Err(e) => return Err(format!("opening {}: {e}", path.display())),
                Ok(_) => break,
            }
        }
        self.require(&name)?;
        Ok(name)
    }

    pub fn activate(&mut self, name: &str) -> Result<u64, String> {
        let i = self.require(name)?;
        self.run("document.activate", json!({ "document": i }))?;
        Ok(i)
    }

    /// Closes the document called `name` without saving. Only for documents this program opened
    /// or made itself; it refuses when the name is not unique.
    pub fn close_own(&mut self, name: &str) -> Result<(), String> {
        let i = self.require(name)?;
        self.run("file.close", json!({ "document": i, "save": false })).map(|_| ())
    }

    /// Names of the document's alpha channels, in order (the TIFF's extra samples follow it).
    pub fn alpha_channels(&mut self, name: &str) -> Result<Vec<String>, String> {
        let i = self.require(name)?;
        let d = self.run("document.inspect", json!({ "document": i }))?;
        Ok(d["channels"]["alpha"]
            .as_array()
            .map(|a| a.iter().filter_map(|c| c["name"].as_str().map(String::from)).collect())
            .unwrap_or_default())
    }

    pub fn layer_names(&mut self, name: &str) -> Result<Vec<String>, String> {
        let i = self.require(name)?;
        let d = self.run("document.inspect", json!({ "document": i }))?;
        Ok(d["layers"].as_array().map(|a| a.iter().filter_map(|l| l["name"].as_str().map(String::from)).collect()).unwrap_or_default())
    }

    /// Shows an alpha channel as a coloured overlay where it is white (Channel Options:
    /// Color Indicates Selected Areas), e.g. the dust mask over the photo.
    pub fn show_channel_as_overlay(&mut self, document: &str, channel: &str, color: &str, opacity: f64) -> Result<(), String> {
        self.activate(document)?;
        self.run("channel.options", json!({ "channel": channel, "indicates": "selected", "color": color, "opacity": opacity }))?;
        Ok(())
    }

    /// Writes `document` as it is now (the merged image with its alpha channels, 16-bit, as
    /// edited) to an uncompressed TIFF in the write folder, through a temporary merged copy so the
    /// document itself keeps its file. Returns the file's path.
    pub fn export_tiff(&mut self, document: &str, file_name: &str) -> Result<PathBuf, String> {
        self.activate(document)?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let copy = format!("insane export {stamp}");
        self.run("image.duplicate", json!({ "name": copy, "mergedOnly": true }))?;
        // The copy must be the one open and active before anything is saved or closed.
        let ci = self.require(&copy)?;
        if self.active_index()? != ci {
            self.run("document.activate", json!({ "document": ci }))?;
        }
        let (rel, path) = self.scratch(file_name);
        let _ = std::fs::remove_file(&path);
        let saved = self.call("app.save", json!({ "path": rel, "tiffCompression": "none", "tiffTransparency": false }));
        let closed = self.close_own(&copy);
        let _ = self.activate(document);
        saved?;
        closed?;
        let start = Instant::now();
        while !path.is_file() && start.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(100));
        }
        path.is_file().then_some(path.clone()).ok_or_else(|| format!("PhotoCraft did not write {}", path.display()))
    }

    /// Writes a small copy of `document` as it is now in PhotoCraft (turned, mirrored, cropped,
    /// edited), at most `max_side` px on its long side, without the mask and view layers
    /// (`mask_layer` and its passes, the green layers, the infrared view), with the alpha
    /// channels. Through a temporary copy, so the document is not changed. For a preview that
    /// matches what PhotoCraft holds when it differs from the file. Returns the file and the
    /// document's full size.
    pub fn preview_tiff(&mut self, document: &str, max_side: u64, mask_layer: &str, file_name: &str) -> Result<(PathBuf, (u64, u64)), String> {
        self.activate(document)?;
        let (w, h) = self.document_size(document)?;
        let k = (max_side as f64 / w.max(h) as f64).min(1.0);
        let (pw, ph) = (((w as f64 * k).round() as u64).max(1), ((h as f64 * k).round() as u64).max(1));
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let copy = format!("insane preview {stamp}");
        self.run("image.duplicate", json!({ "name": copy }))?;
        let ci = self.require(&copy)?;
        if self.active_index()? != ci {
            self.run("document.activate", json!({ "document": ci }))?;
        }
        let (rel, path) = self.scratch(file_name);
        let _ = std::fs::remove_file(&path);
        let r = (|| -> Result<(), String> {
            self.hide_helper_layers(&copy, mask_layer)?;
            self.run("image.imageSize", json!({ "width": pw, "height": ph, "units": "px" }))?;
            self.run("layer.flattenImage", json!({}))?;
            self.call("app.save", json!({ "path": rel, "tiffCompression": "none", "tiffTransparency": false }))?;
            Ok(())
        })();
        let closed = self.close_own(&copy);
        let _ = self.activate(document);
        r?;
        closed?;
        let start = Instant::now();
        while !path.is_file() && start.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(100));
        }
        path.is_file().then_some((path.clone(), (w, h))).ok_or_else(|| format!("PhotoCraft did not write {}", path.display()))
    }

    /// Puts `image` (a file the size of `target`, with a name no open document has) on a new
    /// layer at the top of `target`, named `layer`.
    pub fn add_layer(&mut self, target: &str, image: &Path, layer: &str) -> Result<Option<Value>, String> {
        let scratch = self.open(image)?;
        if scratch == target {
            return Err("the layer's file has the same name as the document".into());
        }
        let si = self.require(&scratch)?;
        let layers = self.run("layer.list", json!({ "document": si }))?;
        let ids: Vec<Value> = layers
            .get("layers")
            .or(Some(&layers))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|l| l.get("id").cloned()).collect())
            .unwrap_or_default();
        let r = if ids.is_empty() {
            Err(format!("no layers in {}", image.display()))
        } else {
            let ti = self.activate(target)?;
            // The copy lands above the active layer; make sure there is one (the top layer).
            if let Some((top, _, _)) = self.layers(target)?.into_iter().next() {
                self.run("layer.select", json!({ "layer": top }))?;
            }
            let si = self.require(&scratch)?;
            self.run("layer.copyToDocument", json!({ "document": ti, "source": si, "layers": ids, "offset": [0, 0], "name": layer }))
                .map(|v| v["layers"].as_array().and_then(|l| l.first().cloned()))
        };
        let closed = self.close_own(&scratch);
        let _ = self.activate(target);
        let r = r?;
        closed?;
        Ok(r)
    }

    /// Replaces the alpha channel `channel` of `target` with the grey image `image` (white =
    /// 1; the file must be the target's size, with a name no open document has), through a
    /// selection: Load Selection from the image, Save Selection (replace) into the channel,
    /// Deselect. Creates the channel if it is missing. The target's own selection is dropped.
    pub fn replace_channel(&mut self, target: &str, channel: &str, image: &Path) -> Result<(), String> {
        let exists = self.alpha_channels(target)?.iter().any(|c| c == channel);
        let scratch = self.open(image)?;
        let r = (|| -> Result<(), String> {
            let ti = self.activate(target)?;
            let si = self.require(&scratch)?;
            self.run("select.loadSelection", json!({ "channel": "composite", "document": si, "operation": "new" }))?;
            let save = if exists {
                json!({ "channel": channel, "operation": "replace", "document": ti })
            } else {
                json!({ "channel": "new", "name": channel, "document": ti })
            };
            let saved = self.run("select.saveSelection", save);
            let _ = self.run("select.deselect", json!({}));
            saved.map(|_| ()).map_err(|e| if e.contains("selection") { "the new mask is empty (no dust found at this sensitivity)".into() } else { e })
        })();
        let closed = self.close_own(&scratch);
        let _ = self.activate(target);
        r.and(closed)
    }

    /// Installs the bundled dust-mask plug-in unless that version is installed already.
    pub fn ensure_dust_plugin(&mut self) -> Result<(), String> {
        let list = self.run("plugin.list", json!({}))?;
        let have = list["plugins"].as_array().is_some_and(|p| {
            p.iter().any(|p| p["id"].as_str() == Some(DUST_MASK_ID) && p["version"].as_str() == Some(DUST_MASK_VERSION))
        });
        if !have {
            use base64::Engine as _;
            let data = base64::engine::general_purpose::STANDARD.encode(DUST_MASK_WASM);
            self.run("plugin.install", json!({ "data": data, "replace": true }))?;
        }
        Ok(())
    }

    /// Rebuilds the alpha channel `mask` of `document` from its channel `source` with the
    /// dust-mask plug-in, inside PhotoCraft (no copies, no other documents): delete `mask`,
    /// duplicate `source` as `mask`, run the plug-in with `params` (JSON object) on it, and
    /// show it as a coloured overlay on the photo again.
    pub fn rebuild_mask(&mut self, document: &str, source: &str, mask: &str, params: &str) -> Result<(), String> {
        self.ensure_dust_plugin()?;
        let params: Value = serde_json::from_str(params).map_err(|e| e.to_string())?;
        self.activate(document)?;
        if self.alpha_channels(document)?.iter().any(|c| c == mask) {
            self.run("channel.delete", json!({ "channel": mask }))?;
        }
        if !self.alpha_channels(document)?.iter().any(|c| c == source) {
            return Err(format!("\"{document}\" has no {source} channel"));
        }
        self.run("channel.duplicate", json!({ "channel": source, "name": mask }))?;
        let index = self.alpha_channels(document)?.iter().position(|c| c == mask).ok_or("the copied channel is missing")?;
        self.run("plugin.run", json!({ "id": DUST_MASK_ID, "params": params, "target": { "channel": index } }))?;
        self.run("channel.options", json!({ "channel": mask, "indicates": "selected", "color": "#00ff00", "opacity": 70 }))?;
        self.run("channel.target", json!({ "channel": "composite" }))?;
        self.run("channel.setVisible", json!({ "channel": mask, "visible": true }))?;
        Ok(())
    }

    /// The document's layers, top first: (id, name, visible).
    pub fn layers(&mut self, document: &str) -> Result<Vec<(Value, String, bool)>, String> {
        let i = self.require(document)?;
        let l = self.run("layer.list", json!({ "document": i, "flat": true }))?;
        Ok(l["layers"]
            .as_array()
            .map(|a| a.iter().map(|l| (l["id"].clone(), l["name"].as_str().unwrap_or("").to_string(), l["visible"].as_bool().unwrap_or(true))).collect())
            .unwrap_or_default())
    }

    /// The first layer (top first) whose id is not in `before`: the one a command just made.
    fn newest(&mut self, document: &str, before: &[Value]) -> Result<Value, String> {
        self.layers(document)?.into_iter().map(|l| l.0).find(|id| !before.contains(id)).ok_or_else(|| "the new layer is missing".to_string())
    }

    fn layer_ids(&mut self, document: &str) -> Result<Vec<Value>, String> {
        Ok(self.layers(document)?.into_iter().map(|l| l.0).collect())
    }

    fn layer_id(&mut self, document: &str, name: &str) -> Result<Option<Value>, String> {
        Ok(self.layers(document)?.into_iter().find(|l| l.1 == name).map(|l| l.0))
    }

    fn has_selection(&mut self, document: &str) -> Result<bool, String> {
        let i = self.require(document)?;
        Ok(self.run("document.inspect", json!({ "document": i }))?["hasSelection"].as_bool().unwrap_or(false))
    }

    /// (Re)builds the dust-mask layer of `document`: a green fill layer named `layer` at the
    /// top, at 70% opacity, whose layer mask is the dust found in the channel `source` by the
    /// dust-mask plug-in with `params`. Done inside PhotoCraft with a temporary channel (no other
    /// documents). Replaces an existing layer of that name (and its hand edits; Undo there brings
    /// them back).
    pub fn rebuild_mask_layer(&mut self, document: &str, source: &str, layer: &str, params: &str) -> Result<(), String> {
        const TEMP: &str = "insane mask (temporary)";
        self.ensure_dust_plugin()?;
        let params: Value = serde_json::from_str(params).map_err(|e| e.to_string())?;
        self.activate(document)?;
        if !self.alpha_channels(document)?.iter().any(|c| c == source) {
            return Err(format!("\"{document}\" has no {source} channel"));
        }
        while let Some(id) = self.layer_id(document, layer)? {
            self.run("layer.delete", json!({ "layer": id }))?;
        }
        if self.alpha_channels(document)?.iter().any(|c| c == TEMP) {
            self.run("channel.delete", json!({ "channel": TEMP }))?;
        }
        self.run("channel.duplicate", json!({ "channel": source, "name": TEMP }))?;
        let r = (|| -> Result<(), String> {
            let index = self.alpha_channels(document)?.iter().position(|c| c == TEMP).ok_or("the temporary channel is missing")?;
            if let Some(px) = self.fill_sources(document)?.layers.into_iter().find(|l| l.pixels) {
                self.run("layer.select", json!({ "layer": px.id }))?;
            }
            self.run("plugin.run", json!({ "id": DUST_MASK_ID, "params": params, "target": { "channel": index } }))?;
            self.run("channel.target", json!({ "channel": "composite" }))?;
            self.run("select.loadSelection", json!({ "channel": TEMP, "operation": "new" }))?;
            let any = self.has_selection(document)?;
            if let Some((top, _, _)) = self.layers(document)?.into_iter().next() {
                self.run("layer.select", json!({ "layer": top }))?;
            }
            self.run("layer.newFillLayer.solidColor", json!({ "color": "#00ff00" }))?;
            let _ = self.run("select.deselect", json!({}));
            let id = self.layers(document)?.into_iter().next().map(|l| l.0).ok_or("the new layer is missing")?;
            if !any {
                self.run("layer.layerMask.hideAll", json!({ "layer": id }))?;
            }
            self.run("layer.setProps", json!({ "layer": id, "name": layer, "opacity": 0.7 }))?;
            Ok(())
        })();
        let _ = self.run("select.deselect", json!({}));
        let deleted = self.run("channel.delete", json!({ "channel": TEMP }));
        r.and(deleted.map(|_| ()))
    }

    /// The file `document` was opened from, if PhotoCraft knows it.
    pub fn document_path(&mut self, document: &str) -> Result<Option<PathBuf>, String> {
        let i = self.require(document)?;
        let s = self.session()?;
        Ok(s["documents"].as_array().and_then(|a| a.get(i as usize)).and_then(|d| d["path"].as_str()).filter(|p| !p.is_empty()).map(PathBuf::from))
    }

    /// Width and height of `document`, from the session (cheap).
    pub fn document_size(&mut self, document: &str) -> Result<(u64, u64), String> {
        let i = self.require(document)?;
        let s = self.session()?;
        let d = s["documents"].as_array().and_then(|a| a.get(i as usize)).cloned().unwrap_or(Value::Null);
        Ok((d["width"].as_u64().unwrap_or(0), d["height"].as_u64().unwrap_or(0)))
    }

    /// The selection's bounding box [x, y, w, h], if there is a selection.
    pub fn selection_bounds(&mut self, document: &str) -> Result<Option<[u64; 4]>, String> {
        let i = self.require(document)?;
        let d = self.run("document.inspect", json!({ "document": i }))?;
        if !d["hasSelection"].as_bool().unwrap_or(false) {
            return Ok(None);
        }
        let b: Vec<i64> = d["selectionBounds"].as_array().map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
        Ok((b.len() == 4).then(|| [b[0].max(0) as u64, b[1].max(0) as u64, b[2].max(0) as u64, b[3].max(0) as u64]))
    }

    /// Runs a plug-in (`plugin.run` params) over `area` [x, y, w, h] in tiles of rectangle
    /// selections, so each call is short: PhotoCraft runs plug-ins on its main thread, and one
    /// long run (a 7200 dpi frame takes about 30 s) freezes its window until the desktop drops
    /// it. The plug-in reads its context from the whole image, so the tiles join seamlessly.
    /// Replaces the selection; small areas run in one go without one.
    pub fn run_plugin_tiled(&mut self, document: &str, run: &Value, area: [u64; 4]) -> Result<(), String> {
        const TILE: u64 = 2048;
        let (dw, dh) = self.document_size(document)?;
        let [x0, y0, w, h] = area;
        let whole = x0 == 0 && y0 == 0 && w >= dw && h >= dh;
        if whole && dw * dh <= 6_000_000 {
            if self.has_selection(document)? {
                self.run("select.deselect", json!({}))?;
            }
            self.run("plugin.run", run.clone())?;
            return Ok(());
        }
        let mut y = y0;
        while y < y0 + h {
            let th = TILE.min(y0 + h - y);
            let mut x = x0;
            while x < x0 + w {
                let tw = TILE.min(x0 + w - x);
                self.run("select.rect", json!({ "x": x, "y": y, "width": tw, "height": th, "antiAlias": false }))?;
                self.run("plugin.run", run.clone())?;
                // Let PhotoCraft draw and take input between tiles.
                std::thread::sleep(Duration::from_millis(60));
                x += tw;
            }
            y += th;
        }
        self.run("select.deselect", json!({}))?;
        Ok(())
    }

    /// The layers, channels and selection of `document`, for the fill choices.
    pub fn fill_sources(&mut self, document: &str) -> Result<FillSources, String> {
        let i = self.require(document)?;
        let d = self.run("document.inspect", json!({ "document": i }))?;
        // Top first, a group's layers right after it (walked into).
        fn walk(list: &Value, parent: Option<&Value>, out: &mut Vec<LayerInfo>) {
            for l in list.as_array().into_iter().flatten() {
                let kind = l["kind"].as_str().unwrap_or("");
                out.push(LayerInfo {
                    id: l["id"].clone(),
                    name: l["name"].as_str().unwrap_or("").to_string(),
                    visible: l["visible"].as_bool().unwrap_or(true),
                    has_mask: l["hasMask"].as_bool().unwrap_or(false),
                    pixels: kind.eq_ignore_ascii_case("pixel") || kind.eq_ignore_ascii_case("background"),
                    label: l["labelColor"].as_str().unwrap_or("none").to_string(),
                    parent: parent.cloned(),
                    group: kind.eq_ignore_ascii_case("group"),
                    selected: l["selected"].as_bool().unwrap_or(false),
                });
                if let Some(children) = l.get("children") {
                    walk(children, Some(&l["id"]), out);
                }
            }
        }
        let mut layers = Vec::new();
        walk(&d["layers"], None, &mut layers);
        let channels = d["channels"]["alpha"].as_array().map(|a| a.iter().filter_map(|c| c["name"].as_str().map(String::from)).collect()).unwrap_or_default();
        Ok(FillSources { document: document.to_string(), layers, channels, has_selection: d["hasSelection"].as_bool().unwrap_or(false) })
    }

    /// Makes `masks` (combined: the union) the selection. The current selection, when it is one
    /// of them, is the starting point. False when they are empty.
    pub fn select_masks(&mut self, document: &str, masks: &[MaskSource]) -> Result<bool, String> {
        self.activate(document)?;
        let mut started = false;
        if masks.contains(&MaskSource::Selection) {
            if !self.has_selection(document)? {
                return Err("\"The selection\" is one of the masks, but nothing is selected in PhotoCraft".into());
            }
            started = true;
        }
        for m in masks {
            let op = if started { "add" } else { "new" };
            match m {
                MaskSource::Selection => continue,
                MaskSource::LayerMask(id) => self.run("select.loadSelection", json!({ "channel": "mask", "layer": id, "operation": op }))?,
                MaskSource::Channel(name) => self.run("select.loadSelection", json!({ "channel": name, "operation": op }))?,
            };
            started = true;
        }
        Ok(started && self.has_selection(document)?)
    }

    /// Exports `document` for a fill of `base` with `masks` combined: the mask goes into a
    /// temporary channel, the base is made the only thing visible (`Merged`: the helper layers
    /// hidden; `Layer`: that layer alone, the others' visibility restored afterwards), the TIFF is
    /// written and the channel removed. Returns the file and the mask's sample index.
    pub fn export_for_fill(&mut self, document: &str, base: &Base, mask: &MaskSource, helper_mask_layer: &str, file_name: &str) -> Result<(PathBuf, usize), String> {
        self.export_for_fill_masks(document, base, std::slice::from_ref(mask), helper_mask_layer, file_name)
    }

    /// [`export_for_fill`](Self::export_for_fill) with several masks, combined.
    pub fn export_for_fill_masks(&mut self, document: &str, base: &Base, masks: &[MaskSource], helper_mask_layer: &str, file_name: &str) -> Result<(PathBuf, usize), String> {
        const TEMP: &str = "insane fill mask (temporary)";
        if masks.is_empty() {
            return Err("no mask chosen".into());
        }
        self.activate(document)?;
        if self.alpha_channels(document)?.iter().any(|c| c == TEMP) {
            self.run("channel.delete", json!({ "channel": TEMP }))?;
        }
        let keep_selection = masks.contains(&MaskSource::Selection);
        if !self.select_masks(document, masks)? {
            return Err("the mask is empty: nothing to fill".into());
        }
        self.run("select.saveSelection", json!({ "channel": "new", "name": TEMP }))?;
        let _ = self.run("channel.setVisible", json!({ "channel": TEMP, "visible": false }));
        if !keep_selection {
            let _ = self.run("select.deselect", json!({}));
        }
        let before = self.layers(document)?;
        let r = (|| -> Result<(PathBuf, usize), String> {
            match base.kept() {
                None => self.hide_helper_layers(document, helper_mask_layer)?,
                Some(keep) => {
                    // The kept layers and the groups they are in show; everything else is hidden.
                    let all = self.fill_sources(document)?.layers;
                    let mut show: Vec<Value> = keep.clone();
                    let mut k = 0;
                    while k < show.len() {
                        if let Some(p) = all.iter().find(|l| l.id == show[k]).and_then(|l| l.parent.clone()) {
                            if !show.contains(&p) {
                                show.push(p);
                            }
                        }
                        k += 1;
                    }
                    for (id, _, visible) in &before {
                        let on = show.contains(id);
                        if on != *visible {
                            self.run("layer.setProps", json!({ "layer": id, "visible": on }))?;
                        }
                    }
                }
            }
            let k = self.alpha_channels(document)?.iter().position(|c| c == TEMP).ok_or("the temporary channel is missing")?;
            Ok((self.export_tiff(document, file_name)?, 3 + k))
        })();
        let _ = self.activate(document);
        if base.kept().is_some() {
            let now = self.layers(document).unwrap_or_default();
            for (id, _, visible) in &before {
                if now.iter().any(|l| &l.0 == id && l.2 != *visible) {
                    let _ = self.run("layer.setProps", json!({ "layer": id, "visible": visible }));
                }
            }
        }
        let deleted = self.run("channel.delete", json!({ "channel": TEMP }));
        let r = r?;
        deleted?;
        Ok(r)
    }

    /// Exports what `base` shows of `document` (the layers it keeps alone, or the merged view
    /// without the helper layers) as a TIFF in the scratch folder, putting the layers'
    /// visibility back afterwards. For reading a pass's pixels as the document has them now.
    pub fn export_base(&mut self, document: &str, base: &Base, helper_mask_layer: &str, file_name: &str) -> Result<PathBuf, String> {
        self.activate(document)?;
        let before = self.layers(document)?;
        let r = (|| -> Result<PathBuf, String> {
            match base.kept() {
                None => self.hide_helper_layers(document, helper_mask_layer)?,
                Some(keep) => {
                    let all = self.fill_sources(document)?.layers;
                    let mut show: Vec<Value> = keep.clone();
                    let mut k = 0;
                    while k < show.len() {
                        if let Some(p) = all.iter().find(|l| l.id == show[k]).and_then(|l| l.parent.clone()) {
                            if !show.contains(&p) {
                                show.push(p);
                            }
                        }
                        k += 1;
                    }
                    for (id, _, visible) in &before {
                        let on = show.contains(id);
                        if on != *visible {
                            self.run("layer.setProps", json!({ "layer": id, "visible": on }))?;
                        }
                    }
                }
            }
            self.export_tiff(document, file_name)
        })();
        let _ = self.activate(document);
        let now = self.layers(document).unwrap_or_default();
        for (id, _, visible) in &before {
            if now.iter().any(|l| &l.0 == id && l.2 != *visible) {
                let _ = self.run("layer.setProps", json!({ "layer": id, "visible": visible }));
            }
        }
        r
    }

    /// Selects every top-level layer of `document` and puts them into one new group `name`
    /// (labelled `color`); returns the group. For making an existing scan document a pass.
    pub fn group_all(&mut self, document: &str, name: &str, color: &str) -> Result<Value, String> {
        self.activate(document)?;
        let top: Vec<Value> = self.fill_sources(document)?.layers.into_iter().filter(|l| l.parent.is_none()).map(|l| l.id).collect();
        let first = top.first().cloned().ok_or("the document has no layers")?;
        self.run("layer.select", json!({ "layer": first }))?;
        for id in top.iter().skip(1) {
            self.run("layer.select", json!({ "layer": id, "mode": "add" }))?;
        }
        let r = self.run("layer.groupLayers", json!({ "name": name, "color": color }))?;
        let id = r["layer"].clone();
        if id.is_null() {
            return Err("PhotoCraft made no group".into());
        }
        Ok(id)
    }

    /// Merges the fill result layer `result` into the layer `target`, only inside `masks`
    /// (combined): the result gets them as its layer mask, goes right above `target`, and is
    /// merged down. `target` keeps its name; its pixels outside the masks are untouched.
    pub fn apply_into(&mut self, document: &str, result: &Value, target: &Value, masks: &[MaskSource]) -> Result<(), String> {
        self.activate(document)?;
        let keep_selection = masks.contains(&MaskSource::Selection);
        if !self.select_masks(document, masks)? {
            return Err("the mask is empty".into());
        }
        self.run("layer.layerMask.revealSelection", json!({ "layer": result }))?;
        if keep_selection {
            // Reveal Selection drops the selection; the user's comes back from the mask.
            let _ = self.run("select.loadSelection", json!({ "channel": "mask", "layer": result, "operation": "new" }));
        }
        self.run("layer.moveTo", json!({ "layer": result, "target": target, "position": "above" }))?;
        self.run("layer.setProps", json!({ "layer": target, "visible": true }))?;
        self.run("layer.select", json!({ "layer": result }))?;
        self.run("layer.mergeDown", json!({ "layer": result }))?;
        Ok(())
    }

    /// Adds a fill result `image` as the layer `name`: right above `base` when it is a layer,
    /// else just below the green mask layer `helper_mask_layer` (or at the top).
    pub fn place_fill(&mut self, document: &str, image: &Path, name: &str, base: &Base, helper_mask_layer: &str) -> Result<Option<Value>, String> {
        match base {
            Base::Merged => {
                let anchor = self.layer_id(document, helper_mask_layer)?;
                let new = self.add_layer(document, image, name)?;
                if let (Some(anchor), Some(n)) = (anchor, new.clone()) {
                    self.run("layer.moveTo", json!({ "layer": n, "target": anchor, "position": "below" }))?;
                }
                Ok(new)
            }
            Base::Layer(anchor) => {
                let new = self.add_layer(document, image, name)?;
                if let Some(n) = new.clone() {
                    self.run("layer.moveTo", json!({ "layer": n, "target": anchor, "position": "above" }))?;
                }
                Ok(new)
            }
            // A pass: above its top layer (its latest fill or its scan), so it sits in the group
            // under the green mask layers. The caller moves it within the group if needed.
            Base::Layers(ids) => {
                let order: Vec<Value> = self.layers(document)?.into_iter().map(|l| l.0).collect();
                let anchor = order.iter().find(|id| ids.contains(id)).cloned();
                let new = self.add_layer(document, image, name)?;
                if let (Some(anchor), Some(n)) = (anchor, new.clone()) {
                    self.run("layer.moveTo", json!({ "layer": n, "target": anchor, "position": "above" }))?;
                }
                Ok(new)
            }
        }
    }

    /// An empty mask to paint by hand: with `target`, that layer's mask emptied (all black; Undo
    /// in PhotoCraft brings it back); else a new green fill layer at the top named `new_name` (or
    /// the next free "`new_name` 2", …) with an all-black layer mask. Either way the layer is
    /// selected, its mask targeted, white on black, the brush at full strength. Returns the
    /// layer's id and name.
    pub fn empty_mask(&mut self, document: &str, target: Option<&Value>, new_name: &str) -> Result<(Value, String), String> {
        self.activate(document)?;
        let _ = self.run("select.deselect", json!({}));
        let id = match target {
            Some(t) => {
                if self.fill_sources(document)?.layers.iter().any(|l| &l.id == t && l.has_mask) {
                    self.run("layer.layerMask.delete", json!({ "layer": t.clone() }))?;
                }
                self.run("layer.layerMask.hideAll", json!({ "layer": t.clone() }))?;
                t.clone()
            }
            None => {
                let name = self.free_layer_name(document, new_name)?;
                if let Some((top, _, _)) = self.layers(document)?.into_iter().next() {
                    self.run("layer.select", json!({ "layer": top }))?;
                }
                let before = self.layer_ids(document)?;
                self.run("layer.newFillLayer.solidColor", json!({ "color": "#00ff00" }))?;
                let id = self.newest(document, &before)?;
                self.run("layer.rasterize.fillContent", json!({ "layer": id.clone() }))?;
                let id = self.newest(document, &before)?;
                if self.fill_sources(document)?.layers.iter().any(|l| l.id == id && l.has_mask) {
                    self.run("layer.layerMask.delete", json!({ "layer": id.clone() }))?;
                }
                self.run("layer.layerMask.hideAll", json!({ "layer": id.clone() }))?;
                self.run("layer.setProps", json!({ "layer": id.clone(), "name": name, "opacity": 0.7, "locks": mask_layer_locks() }))?;
                self.run("layer.setLabelColor", json!({ "layer": id.clone(), "color": MASK_LABEL }))?;
                id
            }
        };
        let _ = self.run("layer.setProps", json!({ "layer": id.clone(), "visible": true }));
        let _ = self.run("layer.layerMask.enabled", json!({ "layer": id.clone(), "enabled": true }));
        let _ = self.run("layer.select", json!({ "layer": id.clone() }));
        let _ = self.run("channel.target", json!({ "channel": "mask" }));
        let _ = self.run("tools.setColors", json!({ "foreground": "#ffffff", "background": "#000000" }));
        let _ = self.full_strength_brush();
        let name = self.layers(document)?.into_iter().find(|l| l.0 == id).map(|l| l.1).unwrap_or_default();
        Ok((id, name))
    }

    /// The brush at full opacity and flow in Normal mode, so a stroke on a mask marks it fully (a
    /// 10% brush, e.g. after pressing 1, leaves a faint green that LaMa ignores). Says what it
    /// changed, if anything.
    pub fn full_strength_brush(&mut self) -> Option<String> {
        let b = self.run("brush.get", json!({})).ok()?;
        let num = |k: &str| b.get(k).and_then(Value::as_f64).unwrap_or(1.0);
        let (opacity, flow) = (num("opacity"), num("flow"));
        let mode = b.get("mode").and_then(Value::as_str).unwrap_or("Normal").to_string();
        if opacity >= 0.999 && flow >= 0.999 && mode == "Normal" {
            return None;
        }
        self.run("tools.setBrush", json!({ "opacity": 1.0, "flow": 1.0, "mode": "Normal" })).ok()?;
        Some(format!(
            "the brush was at {:.0}% opacity, {:.0}% flow, {mode}: set to 100%, 100%, Normal, so strokes mark the mask fully",
            opacity * 100.0,
            flow * 100.0
        ))
    }

    /// Puts `document` into a state where painting changes the dust mask: the mask layer
    /// (`mask`, else the first green mask layer) shown, its green filled whole again and locked,
    /// selected, its mask on and the paint target, no selection clipping the brush, the alpha channels hidden, white on black.
    /// `reference` is what shows under the mask: the scan with the fill results
    /// (`results_prefix`…) and the infrared view hidden, or the infrared view right under the
    /// mask. Returns notes on what was changed that the user may not expect.
    /// `scan`: the scan layer to show under the mask (a pass's), else the layer named
    /// `scan_layer` or the bottom one; `infrared`: the channel the infrared view shows.
    #[allow(clippy::too_many_arguments)]
    pub fn ready_to_paint(&mut self, document: &str, mask: Option<&Value>, reference: Reference, scan: Option<&Value>, scan_layer: &str, infrared: &str, results_prefix: &str) -> Result<Vec<String>, String> {
        let i = self.activate(document)?;
        let src = self.fill_sources(document)?;
        let mask = match mask.and_then(|m| src.layers.iter().find(|l| &l.id == m)) {
            Some(l) => l.clone(),
            None => src.layers.iter().find(|l| l.is_mask_layer()).cloned().ok_or("there is no mask layer to paint: build a mask first")?,
        };
        let mut notes = Vec::new();
        if src.has_selection {
            self.run("select.deselect", json!({}))?;
            notes.push("dropped the selection (it limits the brush; Undo there brings it back)".into());
        }
        for c in self.alpha_channels(document)? {
            if c.starts_with("insane ") && c.ends_with("(temporary)") {
                // Left behind by an interrupted rebuild or export.
                let _ = self.run("channel.delete", json!({ "channel": c }));
                notes.push(format!("removed the leftover channel \"{c}\""));
            } else {
                let _ = self.run("channel.setVisible", json!({ "channel": c, "visible": false }));
            }
        }
        self.run("layer.setProps", json!({ "layer": mask.id, "visible": true }))?;
        let _ = self.run("layer.layerMask.enabled", json!({ "layer": mask.id, "enabled": true }));
        // The green itself whole again (strokes meant for the mask may have erased or painted
        // it), then locked; the layer mask stays as it is.
        if mask.pixels {
            // Setting locks changes only the ones named: the pixels must be unlocked by name.
            self.run("layer.setProps", json!({ "layer": mask.id, "locks": { "position": true, "pixels": false } }))?;
            self.run("layer.select", json!({ "layer": mask.id }))?;
            self.run("edit.fill", json!({ "contents": "color", "color": "#00ff00", "target": "pixels" }))?;
            self.run("layer.setProps", json!({ "layer": mask.id, "locks": mask_layer_locks() }))?;
        }
        match reference {
            Reference::Scan => {
                // The pass's scan layer, else the scan's layer by name, else the bottom layer (a
                // renamed or older scan).
                let base = scan
                    .and_then(|s| src.layers.iter().find(|l| &l.id == s))
                    .or_else(|| src.layers.iter().find(|l| l.name == scan_layer))
                    .or(src.layers.last())
                    .map(|l| l.id.clone());
                for l in &src.layers {
                    let hide = l.visible && (is_view_layer(&l.name) || l.name.starts_with(results_prefix));
                    let show = !l.visible && Some(&l.id) == base.as_ref();
                    if hide || show {
                        self.run("layer.setProps", json!({ "layer": l.id, "visible": show }))?;
                    }
                }
            }
            Reference::Infrared => self.show_channel_layer_under(document, infrared, &view_layer_name(infrared), Some(&mask.id), true)?,
        }
        self.run("layer.select", json!({ "layer": mask.id }))?;
        self.run("channel.target", json!({ "channel": "mask" }))?;
        let _ = self.run("tools.setColors", json!({ "foreground": "#ffffff", "background": "#000000" }));
        if let Some(n) = self.full_strength_brush() {
            notes.push(n);
        }
        let state = self.run("document.inspect", json!({ "document": i }))?;
        let target = &state["channels"]["target"]["kind"];
        if target != "layerMask" {
            return Err(format!("PhotoCraft did not make the mask the paint target (it is {target})"));
        }
        if !state["channels"]["quickMask"].is_null() {
            notes.push("Quick Mask is on: press Q in PhotoCraft to leave it".into());
        }
        Ok(notes)
    }

    /// Green mask layers and view layers must not reach the picture LaMa sees: hides every
    /// layer named `mask_layer` or "`mask_layer` (pass …)", and the infrared view.
    fn hide_helper_layers(&mut self, document: &str, mask_layer: &str) -> Result<(), String> {
        // Any fill layer with a layer mask is a mask layer (the green ones), whatever its name.
        let pass = format!("{mask_layer} (pass ");
        for l in self.fill_sources(document)?.layers {
            let helper = l.is_mask_layer() || l.name == mask_layer || l.name.starts_with(&pass) || is_view_layer(&l.name);
            if l.visible && helper {
                self.run("layer.setProps", json!({ "layer": l.id, "visible": false }))?;
            }
        }
        Ok(())
    }

    /// Exports `document` for a fill of its current selection: the selection goes into a
    /// temporary channel, the helper layers are hidden, the TIFF is written and the channel
    /// removed. The selection stays. Returns the file and the mask's sample index.
    pub fn export_with_selection(&mut self, document: &str, mask_layer: &str, file_name: &str) -> Result<(PathBuf, usize), String> {
        const TEMP: &str = "insane fill mask (temporary)";
        self.activate(document)?;
        if !self.has_selection(document)? {
            return Err("nothing is selected in PhotoCraft".into());
        }
        if self.alpha_channels(document)?.iter().any(|c| c == TEMP) {
            self.run("channel.delete", json!({ "channel": TEMP }))?;
        }
        self.run("select.saveSelection", json!({ "channel": "new", "name": TEMP }))?;
        let r = (|| -> Result<(PathBuf, usize), String> {
            self.hide_helper_layers(document, mask_layer)?;
            let k = self.alpha_channels(document)?.iter().position(|c| c == TEMP).ok_or("the temporary channel is missing")?;
            Ok((self.export_tiff(document, file_name)?, 3 + k))
        })();
        let _ = self.activate(document);
        let deleted = self.run("channel.delete", json!({ "channel": TEMP }));
        let r = r?;
        deleted?;
        Ok(r)
    }

    /// The first free name among `base`, "`base` 2", "`base` 3", …
    pub fn free_layer_name(&mut self, document: &str, base: &str) -> Result<String, String> {
        let names: Vec<String> = self.layers(document)?.into_iter().map(|l| l.1).collect();
        if !names.iter().any(|n| n == base) {
            return Ok(base.to_string());
        }
        Ok((2..).map(|i| format!("{base} {i}")).find(|n| !names.contains(n)).unwrap())
    }

    /// Makes the dust mask from the channel `source` with the dust-mask plug-in (`params`) and puts
    /// it into the layer mask of `target` (a layer id; its name, colour and place are kept), or,
    /// with `None`, into a new green fill layer at the top named `new_name` (or the next free
    /// "`new_name` 2", …). Done inside PhotoCraft with a temporary channel. Returns the layer's id.
    pub fn rebuild_mask_into(&mut self, document: &str, source: &str, target: Option<&Value>, new_name: &str, params: &str) -> Result<Value, String> {
        self.rebuild_mask_in(document, source, target, new_name, params, false)
    }

    /// [`rebuild_mask_into`](Self::rebuild_mask_into); with `within_selection`, specks are only
    /// looked for inside PhotoCraft's current selection, the target's mask outside it is kept as
    /// it was, and the selection stays (to try again at another sensitivity). Without it, a
    /// selection is dropped (the whole frame is searched).
    ///
    /// The specks are found on an untouched copy of the infrared (a temporary channel, hidden
    /// and deleted again), then the result goes into the layer's mask with Apply Image, which
    /// respects the selection. So a selection's soft edge only blends the result with the old
    /// mask; it never blends the infrared the plug-in looks at (which drew the selection's
    /// outline as specks).
    pub fn rebuild_mask_in(&mut self, document: &str, source: &str, target: Option<&Value>, new_name: &str, params: &str, within_selection: bool) -> Result<Value, String> {
        self.ensure_dust_plugin()?;
        let params: Value = serde_json::from_str(params).map_err(|e| e.to_string())?;
        self.activate(document)?;
        if !self.alpha_channels(document)?.iter().any(|c| c == source) {
            return Err(format!("\"{document}\" has no {source} channel, so there is nothing to find dust in"));
        }
        let has_selection = self.has_selection(document)?;
        if within_selection && !has_selection {
            return Err("nothing is selected in PhotoCraft: select the area to look in first".into());
        }
        if !within_selection && has_selection {
            self.run("select.deselect", json!({}))?;
        }
        let id = match target {
            Some(t) => {
                let info = self.fill_sources(document)?.layers.into_iter().find(|l| &l.id == t).ok_or("the chosen mask layer is not in the document any more")?;
                if !info.pixels {
                    // An older fill-layer mask: make it pixels (same look), keeping its mask.
                    self.run("layer.rasterize.fillContent", json!({ "layer": t }))?;
                }
                let info = self.fill_sources(document)?.layers.into_iter().find(|l| &l.id == t).ok_or("the mask layer is gone")?;
                if !info.has_mask {
                    self.run("layer.layerMask.hideAll", json!({ "layer": t }))?;
                }
                if info.label != MASK_LABEL {
                    self.run("layer.setLabelColor", json!({ "layer": t, "color": MASK_LABEL }))?;
                }
                let _ = self.run("layer.setProps", json!({ "layer": t, "locks": mask_layer_locks() }));
                t.clone()
            }
            None => {
                let name = self.free_layer_name(document, new_name)?;
                if let Some((top, _, _)) = self.layers(document)?.into_iter().next() {
                    self.run("layer.select", json!({ "layer": top }))?;
                }
                // A green layer: a fill layer made pixels. With a selection, its mask starts as
                // the selection (black outside it); then it is filled from the infrared inside.
                let before = self.layer_ids(document)?;
                self.run("layer.newFillLayer.solidColor", json!({ "color": "#00ff00" }))?;
                let id = self.newest(document, &before)?;
                self.run("layer.rasterize.fillContent", json!({ "layer": id.clone() }))?;
                let id = self.newest(document, &before)?;
                if !self.fill_sources(document)?.layers.iter().any(|l| l.id == id && l.has_mask) {
                    self.run("layer.layerMask.hideAll", json!({ "layer": id.clone() }))?;
                }
                self.run("layer.setProps", json!({ "layer": id.clone(), "name": name, "opacity": 0.7, "locks": mask_layer_locks() }))?;
                self.run("layer.setLabelColor", json!({ "layer": id.clone(), "color": MASK_LABEL }))?;
                id
            }
        };
        const TEMP: &str = "insane specks (temporary)";
        const AREA: &str = "insane area (temporary)";
        for c in [TEMP, AREA] {
            if self.alpha_channels(document)?.iter().any(|x| x == c) {
                self.run("channel.delete", json!({ "channel": c }))?;
            }
        }
        // Where to look: the selection's bounds, or the whole frame.
        let (dw, dh) = self.document_size(document)?;
        let bounds = if within_selection { self.selection_bounds(document)?.unwrap_or([0, 0, dw, dh]) } else { [0, 0, dw, dh] };
        if within_selection {
            // Kept aside while the plug-in runs tile by tile on rectangle selections.
            self.run("select.saveSelection", json!({ "channel": "new", "name": AREA }))?;
            let _ = self.run("channel.setVisible", json!({ "channel": AREA, "visible": false }));
        }
        // A copy of the infrared, kept out of view.
        self.run("channel.duplicate", json!({ "channel": source, "name": TEMP }))?;
        let r = (|| -> Result<(), String> {
            self.run("channel.target", json!({ "channel": "composite" }))?;
            let _ = self.run("channel.setVisible", json!({ "channel": TEMP, "visible": false }));
            let index = self.alpha_channels(document)?.iter().position(|c| c == TEMP).ok_or("the temporary channel is missing")?;
            self.run("layer.select", json!({ "layer": id.clone() }))?;
            // The plug-in reads the whole copy (never blended) and writes inside the selection.
            self.run_plugin_tiled(document, &json!({ "id": DUST_MASK_ID, "params": params, "target": { "channel": index } }), bounds)?;
            if within_selection {
                self.run("select.loadSelection", json!({ "channel": AREA, "operation": "new" }))?;
            } else if self.has_selection(document)? {
                self.run("select.deselect", json!({}))?;
            }
            self.run("channel.target", json!({ "channel": "mask" }))?;
            self.run("image.applyImage", json!({ "source": { "layer": "merged", "channel": TEMP }, "blending": "normal", "opacity": 100 }))?;
            Ok(())
        })();
        if r.is_err() && within_selection {
            let _ = self.run("select.loadSelection", json!({ "channel": AREA, "operation": "new" }));
        }
        let _ = self.run("channel.target", json!({ "channel": "composite" }));
        let mut deleted = Ok(Value::Null);
        for c in [TEMP, AREA] {
            if self.alpha_channels(document).unwrap_or_default().iter().any(|x| x == c) {
                let d = self.run("channel.delete", json!({ "channel": c }));
                if d.is_err() {
                    deleted = d;
                }
            }
        }
        r?;
        deleted?;
        Ok(id)
    }

    /// Exports `document` for the fill: hides the dust-mask layer `layer`, puts its layer mask in
    /// a temporary channel, writes the TIFF (`file_name` in the write folder) and removes the
    /// channel again. Returns the file and the mask's sample index in it.
    pub fn export_with_mask_layer(&mut self, document: &str, layer: &str, file_name: &str) -> Result<(PathBuf, usize), String> {
        const TEMP: &str = "insane fill mask (temporary)";
        let id = self.layer_id(document, layer)?.ok_or_else(|| format!("\"{document}\" has no \"{layer}\" layer"))?;
        self.activate(document)?;
        if self.alpha_channels(document)?.iter().any(|c| c == TEMP) {
            self.run("channel.delete", json!({ "channel": TEMP }))?;
        }
        self.run("select.loadSelection", json!({ "channel": "mask", "layer": id, "operation": "new" }))?;
        if !self.has_selection(document)? {
            return Err("the Dust mask layer's mask is empty: nothing to fill".into());
        }
        self.run("select.saveSelection", json!({ "channel": "new", "name": TEMP }))?;
        let _ = self.run("select.deselect", json!({}));
        let r = (|| -> Result<(PathBuf, usize), String> {
            self.run("layer.setProps", json!({ "layer": id, "visible": false }))?;
            self.hide_helper_layers(document, layer)?;
            let k = self.alpha_channels(document)?.iter().position(|c| c == TEMP).ok_or("the temporary channel is missing")?;
            Ok((self.export_tiff(document, file_name)?, 3 + k))
        })();
        let _ = self.activate(document);
        let deleted = self.run("channel.delete", json!({ "channel": TEMP }));
        let r = r?;
        deleted?;
        Ok(r)
    }

    /// Shows or hides `view`, a view-only grey layer holding the channel `source` (the
    /// infrared), placed just below the layer `above` (the dust-mask layer) or at the top. It
    /// is made on first use with Apply Image. The channel stays the data; the layer is only for
    /// looking, and is hidden again before anything is exported.
    pub fn show_channel_layer(&mut self, document: &str, source: &str, view: &str, above: &str, on: bool) -> Result<(), String> {
        let anchor = self.layer_id(document, above)?;
        self.show_channel_layer_under(document, source, view, anchor.as_ref(), on)
    }

    /// [`show_channel_layer`](Self::show_channel_layer) with the mask layer given by id.
    pub fn show_channel_layer_under(&mut self, document: &str, source: &str, view: &str, above: Option<&Value>, on: bool) -> Result<(), String> {
        self.activate(document)?;
        let above = above.filter(|a| self.layers(document).map(|l| l.iter().any(|l| &&l.0 == a)).unwrap_or(false));
        if on {
            // Looking at the infrared is for checking the mask: show the mask layer too.
            if let Some(id) = above {
                self.run("layer.setProps", json!({ "layer": id, "visible": true }))?;
            }
        }
        if let Some(id) = self.layer_id(document, view)? {
            if on {
                // Right under the mask layer, above any fill results, so it is what shows.
                if let Some(mask) = above {
                    self.run("layer.moveTo", json!({ "layer": id.clone(), "target": mask, "position": "below" }))?;
                }
            }
            self.run("layer.setProps", json!({ "layer": id, "visible": on }))?;
            return Ok(());
        }
        if !on {
            return Ok(());
        }
        let channels = self.alpha_channels(document)?;
        let k = channels.iter().position(|c| c == source).ok_or_else(|| format!("\"{document}\" has no {source} channel"))?;
        let layers = self.layers(document)?;
        let (anchor, position) = match above {
            Some(a) => (a.clone(), "below"),
            None => (layers.first().map(|l| l.0.clone()).ok_or("the document has no layers")?, "above"),
        };
        self.run("layer.select", json!({ "layer": anchor }))?;
        self.run("channel.target", json!({ "channel": "composite" }))?;
        self.run("layer.new.layer", json!({ "name": view, "position": position }))?;
        let id = self.layer_id(document, view)?.ok_or("the new layer is missing")?;
        self.run("layer.select", json!({ "layer": id }))?;
        // Apply Image: the channel, merged view, into the empty layer at full strength. Names
        // and indices of alpha channels are tried in turn (the reference forms differ by version).
        let mut last = String::new();
        for channel in [json!(source), json!(3 + k), json!(k)] {
            match self.run(
                "image.applyImage",
                json!({ "source": { "layer": "merged", "channel": channel }, "blending": "normal", "opacity": 100, "preserveTransparency": false }),
            ) {
                Ok(_) => {
                    last.clear();
                    break;
                }
                Err(e) => last = e,
            }
        }
        if !last.is_empty() {
            let _ = self.run("layer.delete", json!({ "layer": id }));
            return Err(format!("could not copy the {source} channel into a layer: {last}"));
        }
        let _ = self.run("layer.setProps", json!({ "layer": id, "locks": position_lock() }));
        Ok(())
    }

    /// Hides the layers named in `names` that exist, returning which were visible.
    pub fn hide_layers(&mut self, document: &str, names: &[&str]) -> Result<Vec<String>, String> {
        let mut hidden = Vec::new();
        for (id, name, visible) in self.layers(document)? {
            if visible && names.contains(&name.as_str()) {
                self.run("layer.setProps", json!({ "layer": id, "visible": false }))?;
                hidden.push(name);
            }
        }
        Ok(hidden)
    }

    /// Like [`add_layer`](Self::add_layer), placed just below the layer named `below`.
    pub fn add_layer_below(&mut self, target: &str, image: &Path, layer: &str, below: &str) -> Result<(), String> {
        let anchor = self.layer_id(target, below)?;
        let new = self.add_layer(target, image, layer)?;
        if let (Some(anchor), Some(new)) = (anchor, new) {
            self.run("layer.moveTo", json!({ "layer": new, "target": anchor, "position": "below" }))?;
        }
        Ok(())
    }

    /// Turns the document's locked Background layer into a normal layer named `name` (Layer › New
    /// › Layer from Background, then renamed). Nothing happens if there is no Background.
    pub fn name_background(&mut self, document: &str, name: &str) -> Result<(), String> {
        let layers = self.layers(document)?;
        let Some((bottom, bottom_name, _)) = layers.last().cloned() else { return Ok(()) };
        if bottom_name != "Background" {
            return Ok(());
        }
        self.activate(document)?;
        self.run("layer.new.layerFromBackground", json!({ "ifPresent": true, "select": false }))?;
        let id = self.layers(document)?.last().map(|l| l.0.clone()).unwrap_or(bottom);
        self.run("layer.setProps", json!({ "layer": id, "name": name, "locks": position_lock() }))?;
        Ok(())
    }

    /// Image › Image Rotation › Flip Canvas Horizontal / Vertical on `document`: every layer and
    /// channel, one undo step.
    pub fn flip(&mut self, document: &str, horizontal: bool) -> Result<(), String> {
        self.activate(document)?;
        let c = if horizontal { "image.imageRotation.flipCanvasHorizontal" } else { "image.imageRotation.flipCanvasVertical" };
        self.run(c, json!({})).map(|_| ())
    }

    /// Image › Image Rotation on `document`: `quarters` clockwise quarter turns (1, 2 or 3).
    /// Turns every layer and channel together; one undo step.
    pub fn rotate(&mut self, document: &str, quarters: u8) -> Result<(), String> {
        let command = match quarters % 4 {
            0 => return Ok(()),
            1 => "image.imageRotation.90cw",
            2 => "image.imageRotation.180",
            _ => "image.imageRotation.90ccw",
        };
        self.activate(document)?;
        self.run(command, json!({})).map(|_| ())
    }

    /// Crops `document` to the box (x, y, width, height) turned clockwise by `angle` degrees about
    /// its centre, which also straightens it: every layer and channel, one undo step.
    pub fn crop(&mut self, document: &str, x: i64, y: i64, width: i64, height: i64, angle: f64) -> Result<Value, String> {
        self.activate(document)?;
        let mut p = json!({ "x": x, "y": y, "width": width, "height": height, "deleteCroppedPixels": true });
        if angle.abs() > 1e-3 {
            p["angle"] = json!(angle);
        }
        self.run("image.crop", p)
    }

    /// A scratch file's path for app.save (relative to the write root) and on disk.
    fn scratch(&self, file_name: &str) -> (String, PathBuf) {
        let dir = self.write_root.join(SCRATCH);
        let _ = std::fs::create_dir_all(&dir);
        (format!("{SCRATCH}/{file_name}"), dir.join(file_name))
    }

    /// Saves `document` as `path` (a .pcraft in the work folder, so under the write root) and
    /// returns its name afterwards (PhotoCraft names it after the file it was saved as). Waits
    /// until the file is there.
    pub fn save_as(&mut self, document: &str, path: &Path) -> Result<String, String> {
        let root = self.write_root.canonicalize().map_err(|e| format!("{}: {e}", self.write_root.display()))?;
        let dir = path.parent().ok_or("no folder to save in")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let full = dir.canonicalize().map_err(|e| e.to_string())?.join(path.file_name().ok_or("no file name")?);
        let rel = full
            .strip_prefix(&root)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .map_err(|_| format!("{} is outside the folder PhotoCraft may save in ({})", full.display(), root.display()))?;
        let before = std::fs::metadata(&full).and_then(|m| m.modified()).ok();
        let names_before = self.document_names()?;
        self.activate(document)?;
        let r = self.call("app.save", json!({ "path": rel }))?;
        // Wait for the file (a large document takes a while).
        let start = Instant::now();
        loop {
            let now = std::fs::metadata(&full).and_then(|m| m.modified()).ok();
            if now.is_some() && now != before && !full.join("save.lock").exists() {
                break;
            }
            if start.elapsed() > Duration::from_secs(300) {
                return Err(format!("PhotoCraft did not write {} ({r})", full.display()));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let file = full.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let names = self.document_names()?;
        if names.iter().filter(|n| **n == file).count() == 1 {
            return Ok(file);
        }
        // Not renamed: the document keeps its name.
        if names.iter().any(|n| n == document) {
            return Ok(document.to_string());
        }
        Ok(names.into_iter().find(|n| !names_before.contains(n)).unwrap_or(file))
    }

    /// The id a layer reference resolves to (ids are numbers in PhotoCraft's replies).
    pub fn id_of(v: &Value) -> Option<u64> {
        v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    }

    /// Puts the layer `layer` into a new group named `name`, labelled `color`; returns the group.
    pub fn group_layer(&mut self, document: &str, layer: &Value, name: &str, color: &str) -> Result<Value, String> {
        self.activate(document)?;
        let r = self.run("layer.groupLayers", json!({ "layer": layer, "name": name, "color": color }))?;
        let id = r["layer"].clone();
        if id.is_null() {
            return Err("PhotoCraft made no group".into());
        }
        Ok(id)
    }

    /// Moves `layer` "above", "below" or "into" (the top of a group) `target`.
    pub fn move_layer(&mut self, document: &str, layer: &Value, target: &Value, position: &str) -> Result<(), String> {
        self.activate(document)?;
        self.run("layer.moveTo", json!({ "layer": layer, "target": target, "position": position })).map(|_| ())
    }

    pub fn rename_layer(&mut self, document: &str, layer: &Value, name: &str) -> Result<(), String> {
        self.activate(document)?;
        self.run("layer.setProps", json!({ "layer": layer, "name": name })).map(|_| ())
    }

    /// Adds a rescan to `target`: the file `image` (the document's size; RGB plus extra channels
    /// named in the file) becomes the layer `layer` at the top, and each of `channels`
    /// (the file's name, the name in the document) is copied in as an alpha channel, sample for
    /// sample. Returns the new layer's id.
    pub fn add_pass(&mut self, target: &str, image: &Path, layer: &str, channels: &[(String, String)]) -> Result<Value, String> {
        let scratch = self.open(image)?;
        if scratch == target {
            return Err("the rescan's file has the same name as the document".into());
        }
        let r = (|| -> Result<Value, String> {
            let ti = self.require(target)?;
            let si = self.activate(&scratch)?;
            let have = self.alpha_channels(&scratch)?;
            for (from, to) in channels {
                if !have.contains(from) {
                    return Err(format!("the rescan has no {from} channel"));
                }
                if self.alpha_channels(target)?.contains(to) {
                    self.activate(target)?;
                    self.run("channel.delete", json!({ "channel": to }))?;
                    self.activate(&scratch)?;
                }
                self.run("channel.duplicate", json!({ "channel": from, "name": to, "document": ti }))?;
            }
            let layers = self.run("layer.list", json!({ "document": si }))?;
            let ids: Vec<Value> = layers["layers"].as_array().map(|a| a.iter().filter_map(|l| l.get("id").cloned()).collect()).unwrap_or_default();
            if ids.is_empty() {
                return Err(format!("no layers in {}", image.display()));
            }
            self.activate(target)?;
            if let Some((top, _, _)) = self.layers(target)?.into_iter().next() {
                self.run("layer.select", json!({ "layer": top }))?;
            }
            let ti = self.require(target)?;
            let si = self.require(&scratch)?;
            let copied = self.run("layer.copyToDocument", json!({ "document": ti, "source": si, "layers": ids, "offset": [0, 0], "name": layer }))?;
            copied["layers"].as_array().and_then(|l| l.first().cloned()).ok_or_else(|| "the rescan's layer did not arrive".to_string())
        })();
        let closed = self.close_own(&scratch);
        let _ = self.activate(target);
        let id = r?;
        closed?;
        // A copy lands inside the top layer when that is an open group (another pass): move it
        // up beside the passes, at the top level.
        let layers = self.fill_sources(target)?.layers;
        if layers.iter().any(|l| l.id == id && l.parent.is_some()) {
            if let Some(top) = layers.iter().find(|l| l.parent.is_none()).map(|l| l.id.clone()) {
                self.run("layer.moveTo", json!({ "layer": id.clone(), "target": top, "position": "above" }))?;
            }
        }
        // The copied channels' overlays hidden, as a scan's own are.
        for (_, to) in channels {
            let _ = self.run("channel.setVisible", json!({ "channel": to, "visible": false }));
        }
        let _ = self.run("layer.setProps", json!({ "layer": id.clone(), "locks": position_lock() }));
        Ok(id)
    }

    /// Shows the group `keep` and hides the groups in `others` (one pass alone); returns the
    /// names of those it hid.
    pub fn solo_group(&mut self, document: &str, keep: &Value, others: &[Value]) -> Result<Vec<String>, String> {
        let layers = self.fill_sources(document)?.layers;
        let mut hidden = Vec::new();
        for l in &layers {
            if &l.id == keep && !l.visible {
                self.run("layer.setProps", json!({ "layer": l.id, "visible": true }))?;
            } else if others.contains(&l.id) && l.visible {
                self.run("layer.setProps", json!({ "layer": l.id, "visible": false }))?;
                hidden.push(l.name.clone());
            }
        }
        Ok(hidden)
    }

    /// File › Automate › Crop and Straighten Photos on the active document; returns the new
    /// documents' indices.
    pub fn crop_and_straighten(&mut self) -> Result<Vec<u64>, String> {
        let r = self.run("file.automate.cropAndStraightenPhotos", json!({}))?;
        Ok(r.get("photos").and_then(Value::as_array).map(|p| p.iter().filter_map(|p| p.get("document").and_then(Value::as_u64)).collect()).unwrap_or_default())
    }
}

/// Where scratch files for PhotoCraft go: `.insane-tmp` in the work folder (PhotoCraft may
/// write there, and read it: it is under the home folder).
pub fn exchange_dir() -> PathBuf {
    work_folder().join(SCRATCH)
}

/// The view-only layer showing the infrared channel `channel` ("Infrared (view)",
/// "Infrared 2 (view)").
pub fn view_layer_name(channel: &str) -> String {
    format!("{channel} (view)")
}

/// One of the view-only infrared layers.
pub fn is_view_layer(name: &str) -> bool {
    name.starts_with("Infrared") && name.ends_with("(view)")
}
