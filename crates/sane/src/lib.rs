//! A small safe wrapper over libsane: list devices, open one, read and set options by name, and
//! read a scan with progress and cancel. Blocking; run it on a worker thread. SANE allows one
//! `sane_init` per process, so [`Sane`] is a process-wide handle (create it once).
//!
//! libsane is opened at run time, not linked: without SANE installed the program still starts,
//! and [`Sane::init`] says SANE is missing ([`Error::Missing`]). It is either the system's or a
//! built-in one (genesys only, built by `tools/sane/build.sh`), chosen with [`set_choice`] and
//! switched between sessions.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

#[allow(dead_code)]
mod ffi {
    use std::ffi::{c_char, c_int, c_void};

    pub type Status = c_int;
    pub const STATUS_GOOD: Status = 0;
    pub const STATUS_CANCELLED: Status = 2;
    pub const STATUS_EOF: Status = 5;

    pub const TYPE_BOOL: c_int = 0;
    pub const TYPE_INT: c_int = 1;
    pub const TYPE_FIXED: c_int = 2;
    pub const TYPE_STRING: c_int = 3;
    pub const TYPE_BUTTON: c_int = 4;
    pub const TYPE_GROUP: c_int = 5;

    pub const CONSTRAINT_NONE: c_int = 0;
    pub const CONSTRAINT_RANGE: c_int = 1;
    pub const CONSTRAINT_WORD_LIST: c_int = 2;
    pub const CONSTRAINT_STRING_LIST: c_int = 3;

    pub const ACTION_GET: c_int = 0;
    pub const ACTION_SET: c_int = 1;

    pub const CAP_SOFT_SELECT: c_int = 1 << 0;
    pub const CAP_INACTIVE: c_int = 1 << 5;

    #[repr(C)]
    pub struct Device {
        pub name: *const c_char,
        pub vendor: *const c_char,
        pub model: *const c_char,
        pub kind: *const c_char,
    }

    #[repr(C)]
    pub struct Range {
        pub min: c_int,
        pub max: c_int,
        pub quant: c_int,
    }

    #[repr(C)]
    pub union Constraint {
        pub string_list: *const *const c_char,
        pub word_list: *const c_int,
        pub range: *const Range,
    }

    #[repr(C)]
    pub struct OptionDescriptor {
        pub name: *const c_char,
        pub title: *const c_char,
        pub desc: *const c_char,
        pub kind: c_int,
        pub unit: c_int,
        pub size: c_int,
        pub cap: c_int,
        pub constraint_type: c_int,
        pub constraint: Constraint,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy, Debug)]
    pub struct Parameters {
        pub format: c_int,
        pub last_frame: c_int,
        pub bytes_per_line: c_int,
        pub pixels_per_line: c_int,
        pub lines: c_int,
        pub depth: c_int,
    }

    pub type Handle = *mut c_void;

    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicPtr, Ordering};

    /// libsane's entry points, looked up once in a library opened at run time.
    pub struct Lib {
        init: unsafe extern "C" fn(*mut c_int, *const c_void) -> Status,
        exit: unsafe extern "C" fn(),
        get_devices: unsafe extern "C" fn(*mut *const *const Device, c_int) -> Status,
        open: unsafe extern "C" fn(*const c_char, *mut Handle) -> Status,
        close: unsafe extern "C" fn(Handle),
        get_option_descriptor: unsafe extern "C" fn(Handle, c_int) -> *const OptionDescriptor,
        control_option: unsafe extern "C" fn(Handle, c_int, c_int, *mut c_void, *mut c_int) -> Status,
        get_parameters: unsafe extern "C" fn(Handle, *mut Parameters) -> Status,
        start: unsafe extern "C" fn(Handle) -> Status,
        read: unsafe extern "C" fn(Handle, *mut u8, c_int, *mut c_int) -> Status,
        cancel: unsafe extern "C" fn(Handle),
        strstatus: unsafe extern "C" fn(Status) -> *const c_char,
        _lib: libloading::Library,
    }

    /// The names the system's libsane goes by.
    const NAMES: &[&str] = &["libsane.so.1", "libsane.so", "libsane.1.dylib", "libsane.dylib"];

    static SYSTEM: OnceLock<Result<&'static Lib, String>> = OnceLock::new();
    static BUILTIN: OnceLock<Result<&'static Lib, String>> = OnceLock::new();

    fn open(path: &std::ffi::OsStr) -> Result<&'static Lib, String> {
        // SAFETY: loading libsane runs only its initialisers, which have no preconditions. Each
        // library is opened privately (RTLD_LOCAL), so two of them do not mix their symbols.
        match unsafe { libloading::Library::new(path) } {
            Ok(lib) => symbols(lib).map(|l| &*Box::leak(Box::new(l))).map_err(|e| format!("{}: {e}", path.to_string_lossy())),
            Err(e) => Err(match std::error::Error::source(&e) {
                Some(detail) => format!("{e}: {detail}"),
                None => e.to_string(),
            }),
        }
    }

    /// The system's libsane (opened once).
    pub fn system() -> Result<&'static Lib, String> {
        SYSTEM
            .get_or_init(|| {
                let mut first = None;
                for &name in NAMES {
                    match open(name.as_ref()) {
                        Ok(l) => return Ok(l),
                        Err(e) => {
                            first.get_or_insert(e);
                        }
                    }
                }
                Err(first.unwrap_or_else(|| "libsane not found".into()))
            })
            .clone()
    }

    /// The built-in libsane (opened once), at [`crate::builtin_path`].
    pub fn builtin() -> Result<&'static Lib, String> {
        BUILTIN
            .get_or_init(|| {
                let p = crate::builtin_path();
                if !p.is_file() {
                    return Err(format!("not built ({} is missing; tools/sane/build.sh makes it)", p.display()));
                }
                open(p.as_os_str())
            })
            .clone()
    }

    fn symbols(lib: libloading::Library) -> Result<Lib, libloading::Error> {
        // SAFETY: the types are SANE's C API (sane.h), which these names have in every release.
        unsafe {
            Ok(Lib {
                init: *lib.get(b"sane_init\0")?,
                exit: *lib.get(b"sane_exit\0")?,
                get_devices: *lib.get(b"sane_get_devices\0")?,
                open: *lib.get(b"sane_open\0")?,
                close: *lib.get(b"sane_close\0")?,
                get_option_descriptor: *lib.get(b"sane_get_option_descriptor\0")?,
                control_option: *lib.get(b"sane_control_option\0")?,
                get_parameters: *lib.get(b"sane_get_parameters\0")?,
                start: *lib.get(b"sane_start\0")?,
                read: *lib.get(b"sane_read\0")?,
                cancel: *lib.get(b"sane_cancel\0")?,
                strstatus: *lib.get(b"sane_strstatus\0")?,
                _lib: lib,
            })
        }
    }

    /// The library the open sessions use (set by `Sane::init`).
    pub static CURRENT: AtomicPtr<Lib> = AtomicPtr::new(std::ptr::null_mut());

    fn lib() -> &'static Lib {
        let p = CURRENT.load(Ordering::Acquire);
        assert!(!p.is_null(), "libsane is used before Sane::init loaded it");
        // SAFETY: CURRENT only ever holds leaked, never-freed Libs.
        unsafe { &*p }
    }

    pub unsafe fn sane_init(version: *mut c_int, auth: *const c_void) -> Status {
        unsafe { (lib().init)(version, auth) }
    }
    pub unsafe fn sane_exit() {
        unsafe { (lib().exit)() }
    }
    pub unsafe fn sane_get_devices(list: *mut *const *const Device, local_only: c_int) -> Status {
        unsafe { (lib().get_devices)(list, local_only) }
    }
    pub unsafe fn sane_open(name: *const c_char, handle: *mut Handle) -> Status {
        unsafe { (lib().open)(name, handle) }
    }
    pub unsafe fn sane_close(handle: Handle) {
        unsafe { (lib().close)(handle) }
    }
    pub unsafe fn sane_get_option_descriptor(handle: Handle, option: c_int) -> *const OptionDescriptor {
        unsafe { (lib().get_option_descriptor)(handle, option) }
    }
    pub unsafe fn sane_control_option(handle: Handle, option: c_int, action: c_int, value: *mut c_void, info: *mut c_int) -> Status {
        unsafe { (lib().control_option)(handle, option, action, value, info) }
    }
    pub unsafe fn sane_get_parameters(handle: Handle, params: *mut Parameters) -> Status {
        unsafe { (lib().get_parameters)(handle, params) }
    }
    pub unsafe fn sane_start(handle: Handle) -> Status {
        unsafe { (lib().start)(handle) }
    }
    pub unsafe fn sane_read(handle: Handle, data: *mut u8, max: c_int, len: *mut c_int) -> Status {
        unsafe { (lib().read)(handle, data, max, len) }
    }
    pub unsafe fn sane_cancel(handle: Handle) {
        unsafe { (lib().cancel)(handle) }
    }
    pub unsafe fn sane_strstatus(status: Status) -> *const c_char {
        unsafe { (lib().strstatus)(status) }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// libsane could not be opened.
    #[error("SANE is not available ({0})")]
    Missing(String),
    #[error("SANE: {what}: {status}")]
    Status { what: String, status: String },
    #[error("no option named {0}")]
    NoOption(String),
    #[error("option {name}: {why}")]
    Option { name: String, why: String },
    #[error("scan cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, Error>;

fn check(status: ffi::Status, what: impl Into<String>) -> Result<()> {
    if status == ffi::STATUS_GOOD {
        return Ok(());
    }
    if status == ffi::STATUS_CANCELLED {
        return Err(Error::Cancelled);
    }
    // SAFETY: sane_strstatus returns a static string for any status.
    let text = unsafe { CStr::from_ptr(ffi::sane_strstatus(status)) }.to_string_lossy().into_owned();
    Err(Error::Status { what: what.into(), status: text })
}

fn text(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

/// Which SANE to use: the system's, inSANE's built-in one (see `tools/sane/build.sh`), or
/// the system's when it is installed and else the built-in one. Takes effect at the next
/// session ([`Sane::init`]); open sessions keep their library.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    #[default]
    Auto,
    System,
    Builtin,
}

/// Which library a session uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    System,
    Builtin,
}

static CHOICE: std::sync::Mutex<Choice> = std::sync::Mutex::new(Choice::Auto);
/// The open sessions, and the library the last one used.
static SESSIONS: std::sync::Mutex<(usize, Option<Which>)> = std::sync::Mutex::new((0, None));

impl Choice {
    /// From `$INSANE_SANE` (auto, system or builtin), if set to one of those.
    pub fn from_env() -> Option<Self> {
        match std::env::var("INSANE_SANE").ok()?.to_ascii_lowercase().as_str() {
            "auto" => Some(Choice::Auto),
            "system" => Some(Choice::System),
            "builtin" | "built-in" => Some(Choice::Builtin),
            _ => None,
        }
    }
}

pub fn set_choice(c: Choice) {
    *CHOICE.lock().unwrap() = c;
}

pub fn choice() -> Choice {
    *CHOICE.lock().unwrap()
}

/// Where the packages install the built-in SANE (`tools/sane/build.sh` with this prefix).
pub const PACKAGED_SANE_DIR: &str = "/usr/lib/insane/sane";

/// The built-in libsane: `$INSANE_SANE_DIR/lib/libsane.so.1`; else the user's own build under
/// `~/.local/share/insane/sane` when there is one; else the one inside the AppImage
/// (`$APPDIR/usr/lib/insane/sane`); else the packaged one in [`PACKAGED_SANE_DIR`].
pub fn builtin_path() -> std::path::PathBuf {
    const LIB: &str = "lib/libsane.so.1";
    if let Some(d) = std::env::var_os("INSANE_SANE_DIR") {
        return std::path::PathBuf::from(d).join(LIB);
    }
    let own = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"))
        .join("insane/sane")
        .join(LIB);
    let bundled = std::env::var_os("APPDIR").map(|d| std::path::PathBuf::from(d).join("usr/lib/insane/sane").join(LIB));
    let packaged = std::path::Path::new(PACKAGED_SANE_DIR).join(LIB);
    [Some(own.clone()), bundled, Some(packaged)].into_iter().flatten().find(|p| p.exists()).unwrap_or(own)
}

/// Points SANE at the built-in one's folders while it is in use, and back afterwards. Its
/// dispatcher looks for its drivers in `LD_LIBRARY_PATH` before the folder compiled in, and its
/// config in `SANE_CONFIG_DIR`, so the built-in SANE also works where it was moved (an AppImage
/// mounts at a new path each run). Called with no session open, before `sane_init`.
fn point_sane_at(which: Which) {
    use std::ffi::OsString;
    static ORIGINAL: std::sync::OnceLock<(Option<OsString>, Option<OsString>)> = std::sync::OnceLock::new();
    let (config, libs) = ORIGINAL.get_or_init(|| (std::env::var_os("SANE_CONFIG_DIR"), std::env::var_os("LD_LIBRARY_PATH")));
    // SAFETY: only here, under the SESSIONS lock; nothing else in this program changes these.
    unsafe {
        match which {
            Which::Builtin => {
                let dir = builtin_path().parent().and_then(|p| p.parent()).map(|p| p.to_path_buf()).unwrap_or_default();
                std::env::set_var("SANE_CONFIG_DIR", dir.join("etc/sane.d"));
                let mut paths = vec![dir.join("lib/sane")];
                paths.extend(libs.iter().flat_map(std::env::split_paths));
                if let Ok(v) = std::env::join_paths(paths) {
                    std::env::set_var("LD_LIBRARY_PATH", v);
                }
            }
            Which::System => {
                for (name, v) in [("SANE_CONFIG_DIR", config), ("LD_LIBRARY_PATH", libs)] {
                    match v {
                        Some(v) => std::env::set_var(name, v),
                        None => std::env::remove_var(name),
                    }
                }
            }
        }
    }
}

/// Whether each library can be opened, and why not.
pub fn system_available() -> std::result::Result<(), String> {
    ffi::system().map(|_| ())
}

pub fn builtin_available() -> std::result::Result<(), String> {
    ffi::builtin().map(|_| ())
}

/// The library `c` resolves to now, or why there is none.
fn resolve(c: Choice) -> std::result::Result<(Which, &'static ffi::Lib), String> {
    match c {
        Choice::System => ffi::system().map(|l| (Which::System, l)),
        Choice::Builtin => ffi::builtin().map(|l| (Which::Builtin, l)).map_err(|e| format!("built-in SANE {e}")),
        Choice::Auto => ffi::system()
            .map(|l| (Which::System, l))
            .or_else(|s| ffi::builtin().map(|l| (Which::Builtin, l)).map_err(|b| format!("{s}; built-in SANE {b}"))),
    }
}

/// Whether SANE can be used with the current choice (why not, if it cannot), and which.
pub fn available() -> std::result::Result<Which, String> {
    resolve(choice()).map(|(w, _)| w)
}

/// The library the last session used, if any.
pub fn in_use() -> Option<Which> {
    SESSIONS.lock().unwrap().1
}

/// The process's SANE session.
pub struct Sane(());

impl Sane {
    /// Opens a session with the chosen library; while sessions are open, new ones share theirs.
    pub fn init() -> Result<Self> {
        let mut st = SESSIONS.lock().unwrap();
        if st.0 == 0 {
            let (which, lib) = resolve(choice()).map_err(Error::Missing)?;
            ffi::CURRENT.store(lib as *const ffi::Lib as *mut ffi::Lib, Ordering::Release);
            point_sane_at(which);
            st.1 = Some(which);
        }
        let mut version = 0;
        check(unsafe { ffi::sane_init(&mut version, ptr::null()) }, "init")?;
        st.0 += 1;
        Ok(Sane(()))
    }

    pub fn devices(&self) -> Result<Vec<DeviceInfo>> {
        let mut list: *const *const ffi::Device = ptr::null();
        check(unsafe { ffi::sane_get_devices(&mut list, 1) }, "list devices")?;
        let mut out = Vec::new();
        let mut i = 0;
        while !list.is_null() {
            let d = unsafe { *list.add(i) };
            if d.is_null() {
                break;
            }
            let d = unsafe { &*d };
            out.push(DeviceInfo { name: text(d.name), vendor: text(d.vendor), model: text(d.model), kind: text(d.kind) });
            i += 1;
        }
        Ok(out)
    }

    pub fn open(&self, name: &str) -> Result<Device<'_>> {
        let c = CString::new(name).map_err(|_| Error::NoOption(name.into()))?;
        let mut handle: ffi::Handle = ptr::null_mut();
        check(unsafe { ffi::sane_open(c.as_ptr(), &mut handle) }, format!("open {name}"))?;
        Ok(Device { handle, _sane: self })
    }
}

impl Drop for Sane {
    fn drop(&mut self) {
        let mut st = SESSIONS.lock().unwrap();
        unsafe { ffi::sane_exit() }
        st.0 -= 1;
    }
}

#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub name: String,
    pub vendor: String,
    pub model: String,
    pub kind: String,
}

/// What an option holds and what it accepts.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Bool,
    Int,
    Fixed,
    String,
    Button,
    Group,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Constraint {
    None,
    /// min, max, step (0 = any); fixed-point options are converted to f64.
    Range(f64, f64, f64),
    List(Vec<f64>),
    Strings(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct OptionInfo {
    pub index: i32,
    pub name: String,
    pub title: String,
    pub desc: String,
    pub kind: Kind,
    pub size: i32,
    pub settable: bool,
    pub active: bool,
    pub constraint: Constraint,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Number(f64),
    Text(String),
}

const FIXED_ONE: f64 = 65536.0;

/// An open scanner.
pub struct Device<'a> {
    handle: ffi::Handle,
    _sane: &'a Sane,
}

/// Frame layout of a scan, as `sane_get_parameters` reports it.
#[derive(Debug, Clone, Copy)]
pub struct Params {
    /// 0 gray, 1 RGB (interleaved), 2..4 single colour planes.
    pub format: i32,
    pub last_frame: bool,
    pub bytes_per_line: usize,
    pub pixels_per_line: usize,
    /// -1 when the backend does not know in advance.
    pub lines: i32,
    pub depth: u32,
}

impl Params {
    pub fn channels(&self) -> usize {
        if self.format == 1 { 3 } else { 1 }
    }
}

/// One frame of a finished scan: rows of `pixels_per_line × channels` samples, 16-bit samples
/// as native u16 (SANE delivers them in host byte order), 8-bit widened to u16 × 257.
#[derive(Debug, Clone)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub channels: usize,
    pub depth: u32,
    pub data: Vec<u16>,
}

impl Device<'_> {
    pub fn options(&self) -> Vec<OptionInfo> {
        let mut out = Vec::new();
        let count = match self.get_raw_int(0) {
            Ok(n) => n,
            Err(_) => return out,
        };
        for i in 1..count {
            let d = unsafe { ffi::sane_get_option_descriptor(self.handle, i) };
            if d.is_null() {
                continue;
            }
            let d = unsafe { &*d };
            let kind = match d.kind {
                ffi::TYPE_BOOL => Kind::Bool,
                ffi::TYPE_INT => Kind::Int,
                ffi::TYPE_FIXED => Kind::Fixed,
                ffi::TYPE_STRING => Kind::String,
                ffi::TYPE_BUTTON => Kind::Button,
                _ => Kind::Group,
            };
            let scale = if kind == Kind::Fixed { FIXED_ONE } else { 1.0 };
            let constraint = unsafe {
                match d.constraint_type {
                    ffi::CONSTRAINT_RANGE if !d.constraint.range.is_null() => {
                        let r = &*d.constraint.range;
                        Constraint::Range(r.min as f64 / scale, r.max as f64 / scale, r.quant as f64 / scale)
                    }
                    ffi::CONSTRAINT_WORD_LIST if !d.constraint.word_list.is_null() => {
                        let n = *d.constraint.word_list as usize;
                        Constraint::List((1..=n).map(|k| *d.constraint.word_list.add(k) as f64 / scale).collect())
                    }
                    ffi::CONSTRAINT_STRING_LIST if !d.constraint.string_list.is_null() => {
                        let mut v = Vec::new();
                        let mut k = 0;
                        loop {
                            let s = *d.constraint.string_list.add(k);
                            if s.is_null() {
                                break;
                            }
                            v.push(text(s));
                            k += 1;
                        }
                        Constraint::Strings(v)
                    }
                    _ => Constraint::None,
                }
            };
            out.push(OptionInfo {
                index: i,
                name: text(d.name),
                title: text(d.title),
                desc: text(d.desc),
                kind,
                size: d.size,
                settable: d.cap & ffi::CAP_SOFT_SELECT != 0,
                active: d.cap & ffi::CAP_INACTIVE == 0,
                constraint,
            });
        }
        out
    }

    pub fn option(&self, name: &str) -> Result<OptionInfo> {
        self.options().into_iter().find(|o| o.name == name).ok_or_else(|| Error::NoOption(name.into()))
    }

    fn get_raw_int(&self, index: i32) -> Result<i32> {
        let mut v: c_int = 0;
        check(
            unsafe { ffi::sane_control_option(self.handle, index, ffi::ACTION_GET, &mut v as *mut c_int as *mut c_void, ptr::null_mut()) },
            "get option count",
        )?;
        Ok(v)
    }

    pub fn get(&self, name: &str) -> Result<Value> {
        let o = self.option(name)?;
        let mut buf = vec![0u8; o.size.max(4) as usize];
        check(
            unsafe { ffi::sane_control_option(self.handle, o.index, ffi::ACTION_GET, buf.as_mut_ptr() as *mut c_void, ptr::null_mut()) },
            format!("get {name}"),
        )?;
        let word = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
        Ok(match o.kind {
            Kind::Bool => Value::Bool(word != 0),
            Kind::Int => Value::Number(word as f64),
            Kind::Fixed => Value::Number(word as f64 / FIXED_ONE),
            Kind::String => Value::Text(text(buf.as_ptr() as *const c_char)),
            _ => return Err(Error::Option { name: name.into(), why: "has no value".into() }),
        })
    }

    /// Sets an option by name. Numbers go to int or fixed options (rounded for ints).
    pub fn set(&self, name: &str, value: Value) -> Result<()> {
        let o = self.option(name)?;
        if !o.active {
            return Err(Error::Option { name: name.into(), why: "is inactive".into() });
        }
        let mut buf = vec![0u8; o.size.max(4) as usize];
        match (&o.kind, value) {
            (Kind::Bool, Value::Bool(b)) => buf[..4].copy_from_slice(&(b as i32).to_ne_bytes()),
            (Kind::Int, Value::Number(n)) => buf[..4].copy_from_slice(&(n.round() as i32).to_ne_bytes()),
            (Kind::Fixed, Value::Number(n)) => buf[..4].copy_from_slice(&((n * FIXED_ONE).round() as i32).to_ne_bytes()),
            (Kind::String, Value::Text(s)) => {
                let b = s.as_bytes();
                if b.len() + 1 > buf.len() {
                    return Err(Error::Option { name: name.into(), why: "value too long".into() });
                }
                buf[..b.len()].copy_from_slice(b);
            }
            (k, v) => return Err(Error::Option { name: name.into(), why: format!("{v:?} does not fit a {k:?} option") }),
        }
        let mut info = 0;
        check(
            unsafe { ffi::sane_control_option(self.handle, o.index, ffi::ACTION_SET, buf.as_mut_ptr() as *mut c_void, &mut info) },
            format!("set {name}"),
        )
    }

    pub fn params(&self) -> Result<Params> {
        let mut p = ffi::Parameters::default();
        check(unsafe { ffi::sane_get_parameters(self.handle, &mut p) }, "get parameters")?;
        Ok(Params {
            format: p.format,
            last_frame: p.last_frame != 0,
            bytes_per_line: p.bytes_per_line as usize,
            pixels_per_line: p.pixels_per_line as usize,
            lines: p.lines,
            depth: p.depth as u32,
        })
    }

    /// Runs one scan (one frame; this scanner delivers RGB in one frame). `progress` gets the
    /// fraction done (0..1, or the bytes read when the size is unknown); setting `cancel` stops it.
    pub fn scan(&self, cancel: &AtomicBool, mut progress: impl FnMut(f32)) -> Result<Image> {
        check(unsafe { ffi::sane_start(self.handle) }, "start")?;
        let result = self.read_frame(cancel, &mut progress);
        unsafe { ffi::sane_cancel(self.handle) };
        result
    }

    fn read_frame(&self, cancel: &AtomicBool, progress: &mut dyn FnMut(f32)) -> Result<Image> {
        let p = self.params()?;
        let expected = if p.lines > 0 { p.bytes_per_line * p.lines as usize } else { 0 };
        let mut bytes = Vec::with_capacity(expected);
        let mut chunk = vec![0u8; 1 << 20];
        loop {
            if cancel.load(Ordering::Relaxed) {
                unsafe { ffi::sane_cancel(self.handle) };
                return Err(Error::Cancelled);
            }
            let mut len: c_int = 0;
            let st = unsafe { ffi::sane_read(self.handle, chunk.as_mut_ptr(), chunk.len() as c_int, &mut len) };
            if st == ffi::STATUS_EOF {
                break;
            }
            check(st, "read")?;
            bytes.extend_from_slice(&chunk[..len as usize]);
            progress(if expected > 0 { bytes.len() as f32 / expected as f32 } else { bytes.len() as f32 });
        }
        let channels = p.channels();
        let width = p.pixels_per_line;
        let height = bytes.len() / p.bytes_per_line.max(1);
        let data: Vec<u16> = match p.depth {
            16 => bytes[..height * p.bytes_per_line]
                .chunks_exact(p.bytes_per_line)
                .flat_map(|row| row[..width * channels * 2].chunks_exact(2).map(|b| u16::from_ne_bytes([b[0], b[1]])))
                .collect(),
            8 => bytes[..height * p.bytes_per_line]
                .chunks_exact(p.bytes_per_line)
                .flat_map(|row| row[..width * channels].iter().map(|&b| b as u16 * 257))
                .collect(),
            d => return Err(Error::Option { name: "depth".into(), why: format!("{d}-bit frames are not supported") }),
        };
        Ok(Image { width, height, channels, depth: p.depth, data })
    }
}

impl Drop for Device<'_> {
    fn drop(&mut self) {
        unsafe { ffi::sane_close(self.handle) }
    }
}

// The handle is only used from the thread that owns the Device; SANE backends are not
// thread-safe, so Device is deliberately !Sync (raw pointer) but may move to a worker thread.
unsafe impl Send for Device<'_> {}
