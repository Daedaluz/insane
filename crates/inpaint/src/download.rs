//! Downloads big-lama's weights from upstream: the TorchScript `big-lama.pt` that lama-cleaner
//! and IOPaint use, from their author's GitHub releases. LaMa (and its weights) is Apache 2.0:
//! <https://github.com/advimman/lama>.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

pub const URL: &str = "https://github.com/Sanster/models/releases/download/add_big_lama/big-lama.pt";
/// The file's size and SHA-256, so a changed or broken download is refused.
pub const SIZE: u64 = 205_669_692;
pub const SHA256: &str = "344c77bbcb158f17dd143070d1e789f38a66c04202311ae3a258ef66667a9ea9";

/// Downloads [`URL`] to [`crate::model_path`] (through a `.part` file, checked before it takes
/// the name), calling `progress(bytes, total)` as it goes. `cancel` stops it.
pub fn download(cancel: &AtomicBool, mut progress: impl FnMut(u64, u64)) -> Result<PathBuf, String> {
    let dest = crate::model_path();
    let dir = dest.parent().ok_or("no folder for the weights")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let part = dest.with_extension("pt.part");
    let r = (|| -> Result<(), String> {
        let mut resp = ureq::get(URL).call().map_err(|e| format!("cannot download LaMa: {e}"))?;
        let total = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(SIZE);
        if total != SIZE {
            return Err(format!("the download is {total} bytes, not the {SIZE} expected: has the file upstream changed?"));
        }
        let mut body = resp.body_mut().with_config().limit(SIZE + 1).reader();
        let mut out = std::io::BufWriter::new(std::fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?);
        let mut hash = Sha256::new();
        let (mut done, mut buf, mut last) = (0u64, vec![0u8; 1 << 16], 0u64);
        progress(0, total);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("download cancelled".into());
            }
            let n = body.read(&mut buf).map_err(|e| format!("download broke off: {e}"))?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(|e| format!("{}: {e}", part.display()))?;
            done += n as u64;
            if done - last >= 1 << 20 || done == total {
                progress(done, total);
                last = done;
            }
        }
        out.flush().map_err(|e| e.to_string())?;
        let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if done != SIZE || got != SHA256 {
            return Err(format!("the download does not match big-lama.pt ({done} bytes, SHA-256 {got})"));
        }
        Ok(())
    })();
    match r {
        Ok(()) => {
            std::fs::rename(&part, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
            Ok(dest)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}
