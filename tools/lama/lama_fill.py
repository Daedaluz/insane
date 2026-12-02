"""Fill a dust mask in a 16-bit RGB(I) film scan with LaMa (big-lama TorchScript) or OpenCV Telea.

usage: lama_fill.py in.tif MASK out.tif [--method lama|telea] [--device cpu|cuda]
                    [--sensitivity 70] [--size 12] [--grow 2] [--threshold 0.5] [--expand 1]

MASK, white (1) = dust, same width/height as the image:
  channel:N    take it from sample N of the image (0-based; 4 = the 2nd extra channel), e.g. an
               edited "Dust mask" channel
  ir           make it from the image's infrared channel (its 4th sample), with the
               dust-mask algorithm (--sensitivity, --size, --grow, as in the PhotoCraft plug-in)
  file.png/.tif  a grayscale image, e.g. a channel saved from PhotoCraft
               (Channels: Duplicate Channel..., Document: New, then save it)
  file.f32     raw little-endian float32
--threshold makes the mask hard (on/off) at that level (0 keeps it soft);
--expand grows it by that many pixels afterwards. LaMa works best on a hard mask.
Only masked pixels change: out = in * (1 - m) + filled * m, kept in 16 bits, and the infrared
channel, ICC profile and channel names of the input are carried over.
"""
import argparse, time
from pathlib import Path

import subprocess, tempfile

import numpy as np
import tifffile

MODEL = Path(__file__).with_name("big-lama.pt")
DUST_MASK = Path(__file__).with_name("dust_mask")  # run_raw from photocraft-dust-mask


def load_mask(spec, data, a):
    h, w = data.shape[:2]
    if spec == "ir":
        if data.ndim < 3 or data.shape[2] < 4:
            raise SystemExit("the image has no infrared channel (4th sample)")
        ir = data[..., 3].astype(np.float32) / (65535 if data.dtype == np.uint16 else 255)
        with tempfile.TemporaryDirectory() as d:
            src, dst = Path(d, "ir.f32"), Path(d, "mask.f32")
            ir.astype("<f4").tofile(src)
            subprocess.run([str(DUST_MASK), str(src), str(w), str(h), str(dst),
                            str(a.sensitivity), str(a.size), str(a.grow)], check=True)
            return np.fromfile(dst, dtype="<f4").reshape(h, w)
    if spec.startswith("channel:"):
        n = int(spec.split(":", 1)[1])
        if data.ndim < 3 or n >= data.shape[2]:
            raise SystemExit(f"the image has no sample {n}")
        return data[..., n].astype(np.float32) / (65535 if data.dtype == np.uint16 else 255 if data.dtype == np.uint8 else 1)
    if spec.lower().endswith(".f32"):
        return np.fromfile(spec, dtype="<f4").reshape(h, w)
    import cv2
    m = cv2.imread(spec, cv2.IMREAD_UNCHANGED)
    if m is None:
        raise SystemExit(f"cannot read mask {spec}")
    if m.ndim == 3:
        m = m[..., :3].mean(axis=2)
    m = m.astype(np.float32) / (65535 if m.dtype == np.uint16 else 255 if m.dtype == np.uint8 else 1)
    if m.shape != (h, w):
        raise SystemExit(f"mask is {m.shape[1]}x{m.shape[0]}, image is {w}x{h}")
    return m


_MODEL = {}
PROGRESS = False


def progress(done, total, text):
    """With --progress: a line "@progress DONE TOTAL TEXT" on stdout for the app to show."""
    if PROGRESS:
        print(f"@progress {done} {total} {text}", flush=True)


def _model(device):
    import torch
    if device not in _MODEL:
        _MODEL[device] = torch.jit.load(str(MODEL), map_location=device).eval()
    return _MODEL[device]


def _lama_one(rgb8, hole, device, size=None):
    """`size`: pad to that square (crops), so the GPU sees one shape and tunes its kernels once
    (on ROCm each new shape costs seconds); else to a multiple of 8."""
    import torch
    model = _model(device)
    h, w = hole.shape
    ph, pw = ((size - h, size - w) if size else ((-h) % 8, (-w) % 8))
    img = np.pad(rgb8, ((0, ph), (0, pw), (0, 0)), mode="symmetric")
    msk = np.pad(hole, ((0, ph), (0, pw)), mode="symmetric")
    t_img = torch.from_numpy(np.ascontiguousarray(img)).permute(2, 0, 1)[None].float().div(255).to(device)
    t_msk = torch.from_numpy(msk.astype(np.float32))[None, None].to(device)
    # TorchScript's optimizing pass (it profiles the 1st call and recompiles on the 2nd) costs
    # ~15 s on ROCm and gains nothing measurable here.
    with torch.inference_mode(), torch.jit.optimized_execution(False):
        out = model(t_img, t_msk)
    return out[0].permute(1, 2, 0).cpu().numpy()[:h, :w].clip(0, 1)


TILE = 1024     # crop size LaMa sees at full resolution
MARGIN = 160    # context kept around the holes in a crop


def lama(rgb8, hole, device):
    """LaMa at full resolution. Small images in one go; large ones in crops around the holes
    (each crop at most TILE square, the holes in it at least MARGIN px from its edge where the
    image allows), so a 7200 dpi frame is filled piece by piece in bounded memory and time."""
    h, w = hole.shape
    if h * w <= 6_000_000:
        progress(0, 1, f"Filling the whole image ({w}x{h}) on {device}")
        out = _lama_one(rgb8, hole, device)
        progress(1, 1, "Filled the whole image")
        return out
    out = rgb8.astype(np.float32) / 255
    core = TILE - 2 * MARGIN
    ys, xs = np.nonzero(hole)
    if len(ys) == 0:
        return out
    # Grid cells of `core` px that hold any hole; each gets a crop with MARGIN around it.
    cells = sorted(set(zip((ys // core).tolist(), (xs // core).tolist())))
    progress(0, len(cells), f"Filling {len(cells)} tiles on {device}")
    for n, (cy, cx) in enumerate(cells):
        y0, x0 = cy * core, cx * core
        y1, x1 = min(h, y0 + core), min(w, x0 + core)
        a0, b0 = max(0, y0 - MARGIN), max(0, x0 - MARGIN)
        a1, b1 = min(h, y1 + MARGIN), min(w, x1 + MARGIN)
        sub_hole = hole[a0:a1, b0:b1].copy()
        # Only this cell's holes are written back; holes in the margin are filled too (so they do
        # not leak dark dust into the context) but kept from their own cell's crop.
        filled = _lama_one(rgb8[a0:a1, b0:b1], sub_hole, device, TILE)
        cell = (slice(y0 - a0, y1 - a0), slice(x0 - b0, x1 - b0))
        m = hole[y0:y1, x0:x1]
        region = out[y0:y1, x0:x1]
        region[m] = filled[cell][m]
        progress(n + 1, len(cells), f"Tile {n + 1} of {len(cells)}")
        if not PROGRESS and (n + 1) % 10 == 0:
            print(f"  {n + 1}/{len(cells)} crops", flush=True)
    return out


def telea(rgb8, hole):
    import cv2
    out = cv2.inpaint(rgb8, hole.astype(np.uint8) * 255, 5, cv2.INPAINT_TELEA)
    return out.astype(np.float32) / 255


def _gpu():
    try:
        import torch
        return torch.cuda.is_available()
    except Exception:
        return False


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("input"); ap.add_argument("mask"); ap.add_argument("output")
    ap.add_argument("--method", default="lama", choices=["lama", "telea"])
    ap.add_argument("--device", default="cuda" if _gpu() else "cpu")
    ap.add_argument("--sensitivity", type=float, default=70)
    ap.add_argument("--size", type=int, default=12)
    ap.add_argument("--grow", type=int, default=2)
    ap.add_argument("--threshold", type=float, default=0.5)
    ap.add_argument("--expand", type=int, default=1)
    ap.add_argument("--save-mask", help="also write the mask used, as a PNG")
    ap.add_argument("--progress", action="store_true", help='"@progress DONE TOTAL TEXT" lines on stdout')
    a = ap.parse_args()
    global PROGRESS
    PROGRESS = a.progress
    progress(0, 0, "Reading the image")

    with tifffile.TiffFile(a.input) as tf:
        page = tf.pages[0]
        data = page.asarray()
        keep = {t: page.tags[t].value for t in (34675, 34377) if t in page.tags}
        res = page.tags.get("XResolution")
        desc = page.tags.get("ImageDescription")
    h, w = data.shape[:2]
    m = load_mask(a.mask, data, a).clip(0, 1)
    if a.threshold > 0:
        m = (m >= a.threshold).astype(np.float32)
    if a.expand > 0:
        import cv2
        k = cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (2 * a.expand + 1, 2 * a.expand + 1))
        m = cv2.dilate(m, k)
    if a.save_mask:
        import cv2
        cv2.imwrite(a.save_mask, (m * 255 + 0.5).astype(np.uint8))
    hole = m > 0.02

    rgb = data[..., :3].astype(np.float32) / 65535
    rgb8 = (rgb * 255 + 0.5).astype(np.uint8)
    if a.method == "lama":
        progress(0, 0, f"Loading LaMa on {a.device}")
        _model(a.device)
    t = time.time()
    filled = lama(rgb8, hole, a.device) if a.method == "lama" else telea(rgb8, hole)
    print(f"{a.method}: {w}x{h}, {100 * hole.mean():.2f}% masked, {time.time() - t:.1f} s")

    k = m[..., None]
    out = data.copy()
    out[..., :3] = ((rgb * (1 - k) + filled * k) * 65535 + 0.5).clip(0, 65535).astype(np.uint16)

    progress(0, 0, "Writing the result")
    extra = [(tag, "B", len(v), v, True) for tag, v in keep.items()]
    tifffile.imwrite(
        a.output, out, photometric="rgb", planarconfig="contig",
        extrasamples=[0] * (out.shape[2] - 3) if out.shape[2] > 3 else None,
        compression="zlib", extratags=extra,
        resolution=(res.value, res.value) if res else None, resolutionunit=2 if res else None,
        description=ascii_text(desc.value) if desc else None, metadata=None,
    )


def ascii_text(text):
    """TIFF descriptions are 7-bit ASCII (tifffile refuses others): "turned 90°" becomes
    "turned 90 deg", anything else outside ASCII a "?"."""
    if isinstance(text, bytes):
        text = text.decode("utf-8", "replace")
    return text.replace("°", " deg").encode("ascii", "replace").decode("ascii")


if __name__ == "__main__":
    main()
