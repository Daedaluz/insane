//! Infrared Dust Mask: a PhotoCraft filter plug-in (plug-in ABI v1, `docs/plugins.md`).
//!
//! Run it on the Infrared channel of a film scan (Channels panel: target "Infrared", then
//! Filter › Plug-ins › Infrared Dust Mask…). With `score`, run it on the "Dust score" channel
//! Film Scan saves instead: the specks are already found there (against the local noise, the
//! picture's lines left out), and the plug-in only applies the sensitivity and grows the marks. It replaces the channel's infrared transmission by a
//! dust mask, white where dust, hairs and scratches block the infrared. Load that channel as a
//! selection and fill it (Edit › Content-Aware Fill) to remove the dust from the picture.
//!
//! `no_std`, no imports; scratch memory comes from `memory.grow` (every band runs in a fresh
//! instance, so nothing is freed).
#![cfg_attr(target_arch = "wasm32", no_std)]

pub mod mask;

const MANIFEST: &str = r#"{
  "id": "se.daedaluz.photocraft.dust-mask",
  "name": "Infrared Dust Mask…",
  "version": "0.5.0",
  "kind": "filter",
  "author": "Tobias Assarsson",
  "description": "Turns a film scan's infrared channel into a dust mask (white = dust). Run it on the Infrared channel (or, with Score, on Film Scan's Dust score channel), then load the channel as a selection and fill it.",
  "params": {
    "sensitivity": {"type": "number", "min": 1, "max": 100, "default": 70},
    "size": {"type": "int", "min": 1, "max": 24, "default": 12, "unit": "px"},
    "grow": {"type": "int", "min": 0, "max": 16, "default": 2, "unit": "px"},
    "hard": {"type": "bool", "default": false},
    "expand": {"type": "int", "min": 0, "max": 8, "default": 1, "unit": "px"},
    "score": {"type": "bool", "default": false}
  },
  "overlap": 80,
  "area": "canvas"
}"#;

/// Sensitivity 1..100 to the darkening threshold: 100 finds specks that block 3% of the
/// infrared, 1 only those that block 40%; the default 70 is about 14%.
fn threshold(sensitivity: f32) -> f32 {
    let s = (sensitivity.clamp(1.0, 100.0) - 1.0) / 99.0;
    0.40 * (1.0 - s) + 0.03 * s
}

/// Parameters from the plug-in's own settings: sensitivity 1..100, size 1..24 px, grow 0..16 px;
/// with `hard`, a 0/1 mask grown by `expand` px (0..8).
pub fn params(sensitivity: f32, size: usize, grow: usize, hard: bool, expand: usize) -> mask::Params {
    let size = size.clamp(1, 24);
    mask::Params { size, threshold: threshold(sensitivity), grow: grow.min(16), floor: 0.25, hard, expand: expand.min(8), smooth: mask::smooth_for(size) }
}

/// Plug-in parameters from the host's JSON (`{"sensitivity": 60, "size": 12, "grow": 2, ...}`).
pub fn params_from_json(json: &[u8]) -> mask::Params {
    let sensitivity = number(json, b"\"sensitivity\"").unwrap_or(70.0);
    let size = number(json, b"\"size\"").unwrap_or(12.0).clamp(1.0, 24.0) as usize;
    let grow = number(json, b"\"grow\"").unwrap_or(2.0).clamp(0.0, 16.0) as usize;
    let hard = flag(json, b"\"hard\"").unwrap_or(false);
    let expand = number(json, b"\"expand\"").unwrap_or(1.0).clamp(0.0, 8.0) as usize;
    params(sensitivity, size, grow, hard, expand)
}

/// The boolean after `key` and a colon.
fn flag(json: &[u8], key: &[u8]) -> Option<bool> {
    let at = json.windows(key.len()).position(|w| w == key)? + key.len();
    let rest = &json[at..];
    let i = rest.iter().position(|&c| c != b' ' && c != b':')?;
    if rest[i..].starts_with(b"true") {
        Some(true)
    } else if rest[i..].starts_with(b"false") {
        Some(false)
    } else {
        None
    }
}

/// The number after `key` and a colon, for the flat objects the host sends.
fn number(json: &[u8], key: &[u8]) -> Option<f32> {
    let at = json.windows(key.len()).position(|w| w == key)? + key.len();
    let mut i = at;
    while i < json.len() && (json[i] == b' ' || json[i] == b':') {
        i += 1;
    }
    let start = i;
    while i < json.len() && matches!(json[i], b'0'..=b'9' | b'.' | b'-' | b'+' | b'e' | b'E') {
        i += 1;
    }
    let s = core::str::from_utf8(&json[start..i]).ok()?;
    s.parse::<f32>().ok()
}

#[cfg(target_arch = "wasm32")]
mod abi {
    use super::*;

    #[panic_handler]
    fn panic(_: &core::panic::PanicInfo) -> ! {
        core::arch::wasm32::unreachable()
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn pc_abi_version() -> u32 {
        1
    }

    /// `len << 32 | ptr` of the UTF-8 manifest JSON.
    #[unsafe(no_mangle)]
    pub extern "C" fn pc_manifest() -> u64 {
        ((MANIFEST.len() as u64) << 32) | MANIFEST.as_ptr() as u64
    }

    /// `size` bytes of fresh pages, or 0 when the host's memory cap is reached.
    #[unsafe(no_mangle)]
    pub extern "C" fn pc_alloc(size: u32) -> u32 {
        let pages = (size as usize).div_ceil(65536);
        let old = core::arch::wasm32::memory_grow(0, pages);
        if old == usize::MAX { 0 } else { (old * 65536) as u32 }
    }

    /// Error codes: 1 = not a single-channel target, 2 = out of memory.
    ///
    /// # Safety
    /// The host guarantees `buf` holds `len / 4` samples and `params` `params_len` bytes.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pc_filter(buf: *mut f32, len: u32, width: u32, height: u32, channels: u32, _format: u32, params: *const u8, params_len: u32) -> i32 {
        if channels != 1 {
            return 1;
        }
        let (w, h) = (width as usize, height as usize);
        // SAFETY: see the function's contract.
        let px = unsafe { core::slice::from_raw_parts_mut(buf, len as usize / 4) };
        let json = unsafe { core::slice::from_raw_parts(params, params_len as usize) };
        let p = params_from_json(json);
        if flag(json, b"\"score\"").unwrap_or(false) {
            // A Dust score channel: thresholds and growth only.
            let sensitivity = number(json, b"\"sensitivity\"").unwrap_or(90.0);
            let need = mask::score_scratch_len(w, h, p.grow, p.expand);
            let ptr = pc_alloc((need * 4) as u32);
            if ptr == 0 {
                return 2;
            }
            // SAFETY: fresh pages of `need` f32s, owned by this call.
            let scratch = unsafe { core::slice::from_raw_parts_mut(ptr as *mut f32, need) };
            mask::score_mask(px, w, h, mask::score_high(sensitivity), p.grow, p.expand, scratch);
            return 0;
        }
        let need = mask::scratch_len(w, h, &p);
        let ptr = pc_alloc((need * 4) as u32);
        if ptr == 0 {
            return 2;
        }
        // SAFETY: fresh pages of `need` f32s, owned by this call.
        let scratch = unsafe { core::slice::from_raw_parts_mut(ptr as *mut f32, need) };
        mask::dust_mask(px, w, h, &p, scratch);
        0
    }
}

/// The manifest, for tests and tools.
pub fn manifest() -> &'static str {
    MANIFEST
}
