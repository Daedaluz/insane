# inSANE (LaMa)

Film scanning beside [PhotoCraft](https://github.com/storytold/photocraft), for the Plustek OpticFilm
8200i (and other SANE film scanners): colour and infrared passes, the infrared aligned to the
colour, a 16-bit RGBI TIFF with the film's ICC profile, dust masks from the infrared and dust
removal with LaMa, all handed to PhotoCraft over its control channel.

![The Scan tab](screenshots/insane-scan.png)

## What it does

- **Scan** — picks the scanner and reads what it offers (resolutions, infrared, exposure, depth,
  area) from SANE; a quick low-resolution look for framing; colour + infrared passes; aligns the
  infrared to the colour (measured on a binned copy, an affine fit; checked speck by speck);
  turns and mirrors; writes a 16-bit TIFF with an `Infrared` extra channel, the profile and
  channel names. Each slide is a **project** (below): New scan makes one, Rescan adds another
  pass to it, Open brings one back as it was left.
- **Crop** — suggests the picture's frame (found in the infrared: the mount is black there) as a
  turnable box over the preview; applies it in PhotoCraft (all layers and channels).
- **Mask** — a green mask layer in PhotoCraft whose layer mask is the dust found in the infrared,
  made in PhotoCraft by the bundled plug-in (`plugins/dust-mask`), in tiles; sensitivity, rebuild
  into any mask layer, only inside a selection, an infrared view layer, empty masks to paint.
  New scans take the picture out of the infrared and save a `Dust score` channel: each dip
  judged against its local noise, the picture's own lines and edges left out
  (`crates/core/src/detect.rs`); masks are made from it when a scan has it.
- **Dust removal** — LaMa (on the GPU through Vulkan, or PyTorch) fills the combined masks (mask layers, channels, the selection) of the
  visible image or one layer, onto a new layer or merged into a chosen layer.
- **Settings** — the projects folder and which SANE scans (the system's or the built-in one),
  kept in `~/.config/insane/settings.json`.

Large scans (7200 dpi) are turned, mirrored and cropped in a file rather than in PhotoCraft,
which does those on its main thread.

## Projects

A project is one slide, in a folder of its own in the projects folder (Settings; by default
`~/Pictures/Scans`):

```text
scan-20261207-201550/
  project.json                  the passes, the turns and crops made since, a history
  prescan.tif                   the quick scan the slide was framed from
  scan-20261207-201550.tif      pass 1, as scanned (never changed)
  scan-20261207-201550-2.tif    pass 2, a rescan, as scanned
  scan-20261207-201550.pcraft   the working document, PhotoCraft's own format
```

- **New scan** makes the folder, saves the pass and makes the document: the scan as the layer
  `Scan` in a group "Pass 1 — 1800 dpi, 100%", its `Infrared` and `Dust score` as channels.
- **Rescan** scans the slide again (another exposure, a higher resolution, after cleaning it) and
  adds it as the next pass: developed as pass 1 was, put through the turns and crops made since,
  lined up with the document (the infrared's alignment again, colour on colour: an affine fit
  over a grid of areas) and added as its own group with its own `Infrared 2` and `Dust score 2`.
  A slide that does not match is refused. Another resolution is scaled to the project's.
- **Quick scan** is kept: the next scan saves it into its project as `prescan.tif`.
- **Open** lists the projects, newest first, and opens the document as it was saved, with the
  preview and the suggested crop. A TIFF from before projects can still be opened as it is, or
  made a project (moved into a folder of its own as pass 1, its open document's layers kept).
- **The passes stay apart.** The Mask and Dust tabs work on one pass (the one whose layer is
  selected in PhotoCraft, or the one chosen): its mask is made from its own dust score, LaMa fills
  only its own scan and earlier fills (other passes are left out even when visible), and the
  result goes into its group, under its masks. Masks of another pass are refused. "The blend
  (all visible)" on the Dust tab is for work on passes blended together, outside the groups.
- **Saving**: inSANE saves the document after each of its own steps (a pass, a crop, a mask, a
  fill); your own edits in PhotoCraft are saved with Ctrl+S there, into the project.

### Repairing an image that was not scanned here

**Open an image…** (on the Scan tab, also without a scanner; or drop the file on the window, or
give it on the command line) opens a photo or a scan from elsewhere, in any format PhotoCraft
opens (JPEG, PNG, TIFF, WebP, HEIC, PSD, raw, …), as a project of its own named after the file:

- the original is copied into the folder as it came, and never changed;
- PhotoCraft decodes it; inSANE makes it 16-bit RGB (grey and 8-bit images included, layers
  flattened) as the project's pass file, and the document from that, in a group "Image — name";
- there is no infrared, so the damage is painted on the Mask tab (Create mask, Ready to paint)
  and filled with Remove dust, which works on the image's group as on a pass. An inSANE scan's
  TIFF keeps its `Infrared` and `Dust score`, so its mask can be built from them;
- Rescan is off for these projects (there is no slide behind them).

PhotoCraft may write only inside the projects folder (inSANE's scratch files go to its hidden
`.insane-tmp`). A PhotoCraft started for another folder (or by an older inSANE) has to be closed
before inSANE can save there; inSANE says so.

## The layers, step by step

A crop of a 1800 dpi slide, at full size (made with
`cargo run --release -p insane --example layers -- SCAN.tif OUT X Y W H`).

**Original**: the colour scan, dust and all.

![The original scan](case/signs/original.jpg)

**Infrared**: film dyes are clear to infrared, so only dust, hairs and scratches block it. The
picture that still shows through (the signs' letters) is taken out before the dust is judged.

![The infrared pass](case/signs/infrared.jpg)

**Dust score**: the saved `Dust score` channel, each dark speck in the infrared judged against
the noise around it (brighter = surer). The sensitivity picks the cut.

![The dust score](case/signs/score.png)

**Automatic mask + original**: the mask built from the score at the default sensitivity (90),
shown as the green mask layer over the scan.

![The automatic mask over the original](case/signs/mask.jpg)

**Result**: the mask filled by LaMa on the GPU.

![The result after dust removal](case/signs/result.jpg)

More cases, with hairs and a fibre loop at 3600 dpi: [case/](case/README.md).

## Layout

| Crate / plug-in | |
|---|---|
| `crates/app` | `insane`, the window (egui with craft-libs' app shell, PhotoCraft's look) |
| `crates/core` | develop (orientation, gamma), alignment, frame detection, TIFF read/write (craft-tiff), dust masks, projects (`project.json`) and placing rescans |
| `crates/sane` | a small safe wrapper over libsane, loaded at run time: the system's or the built-in one (`tools/sane`) |
| `crates/inpaint` | dust and object filling with LaMa on the GPU: big-lama in Burn (Vulkan, f16), its TorchScript weights read and downloaded, tiles, objects |
| `crates/photocraft` | PhotoCraft's control channel (craft-automation's client): documents, layers, masks, fills |
| `plugins/dust-mask` | the Infrared Dust Mask plug-in for PhotoCraft (WebAssembly), also used natively |

## Needs

- SANE, for scanning; opened at run time, so without it inSANE still starts (saved scans,
  masks and dust removal work). Either the system's or inSANE's built-in one, chosen on the
  Settings tab (or `INSANE_SANE=auto|system|builtin`): `tools/sane/build.sh` builds
  libsane with only the genesys backend, from the branch with the OpticFilm 8200i fixes
  ([daedaluz/sane-backends, `genesys-opticfilm-8200i-gray-exposure`](https://gitlab.com/daedaluz/sane-backends/-/tree/genesys-opticfilm-8200i-gray-exposure)), into
  `~/.local/share/insane/sane`. Stock SANE scans the 8200i in colour and infrared; the fixes
  (the `exposure` option, infrared dark shading, gray scans) add inSANE's exposure setting
  and a cleaner infrared. The scanner's USB permission still comes from a udev rule: see
  [Scanner access](#scanner-access-udev).
- PhotoCraft 0.23 or 0.24 (an AppImage in `~/.local/bin`, `photocraft` on `PATH`, or `PHOTOCRAFT_BIN`).
  inSANE starts its own PhotoCraft (control port 7879) and reuses it while it runs.
- For dust removal, LaMa: big-lama's weights (`big-lama.pt`, 206 MB, downloaded from the Dust tab
  into `~/.local/share/insane/lama`); then only the graphics driver with Vulkan is needed. The
  weights are the TorchScript `big-lama.pt` that lama-cleaner and IOPaint use, downloaded from
  <https://github.com/Sanster/models/releases/download/add_big_lama/big-lama.pt> and checked
  against their SHA-256 (`344c77bb…9ea9`, in `crates/inpaint/src/download.rs`). LaMa and its
  weights are Apache 2.0: [advimman/lama](https://github.com/advimman/lama). Or the
  Python fallback in `~/.local/opt/lama` (`lama_fill.py`, `big-lama.pt`, a venv with PyTorch).
  See [tools/lama](tools/lama/README.md).
- Film profiles (optional): `~/.local/share/color/icc/**/*.icc`, e.g. SilverFast's `SFprofT`.

## Build and run

```bash
./build.sh                      # the plug-in (wasm), then the app
target/release/insane [--tab scan|mask|dust|settings] [--no-photocraft] [PROJECT-FOLDER | SCAN.tif]
cargo test --release
```

The toolchain (`rust-toolchain.toml`) and the craft-libs, egui and winit revisions are the ones
PhotoCraft 0.23 builds with.

## Packages

The [releases](https://github.com/Daedaluz/insane/releases) have packages for Arch/CachyOS
(`.pkg.tar.zst`), Debian 13 trixie and Ubuntu 26.04 resolute (`.deb`), and an AppImage for
other x86_64 Linux systems with glibc 2.35 or newer (Debian 12, Ubuntu 22.04, Fedora, openSUSE
and later):

```bash
sudo pacman -U insane-0.1.0-2-x86_64.pkg.tar.zst          # Arch, CachyOS
sudo apt install ./insane_0.1.0-2.deb13_amd64.deb          # Debian 13
sudo apt install ./insane_0.1.0-2.ubuntu26.04_amd64.deb    # Ubuntu 26.04
chmod +x inSANE-0.1.0-x86_64.AppImage && ./inSANE-0.1.0-x86_64.AppImage   # anything else
```

The packages install `insane`, a desktop entry, and the built-in SANE with the 8200i fixes in
`/usr/lib/insane/sane` (used unless you build your own into `~/.local/share/insane/sane`). The
AppImage carries the same SANE (and libusb) inside and uses it from wherever it is mounted; it
needs FUSE (`libfuse2` or `fuse3`) to run, or `--appimage-extract-and-run`.

The distribution's SANE package (`sane`, `libsane1`, `sane-backends`) is still wanted for the
udev rules that let you open the scanner (or inSANE's own rule: see
[Scanner access](#scanner-access-udev)); PhotoCraft is installed separately (its AppImage in
`~/.local/bin` is found).

Building them: `packaging/build-packages.sh` makes the Arch package and the `.deb`s in `dist/`
(the `.deb`s in podman containers, so each links its own glibc); `packaging/appimage/build.sh`
makes the AppImage in an Ubuntu 22.04 container, with
[appimagetool](https://github.com/AppImage/appimagetool/releases) in `target/tools/appimagetool`
(or `APPIMAGETOOL`).

## Scanner access (udev)

Opening the scanner over USB needs a udev rule that gives the logged-in user the device. SANE
does not keep a ready rules file in its sources: `make` generates them (`tools/sane-desc -m udev`,
plus a hwdb file) from the
[backends' description files](https://gitlab.com/sane-project/backends/-/blob/master/doc/descriptions/genesys.desc),
where the 8200i is `usbid "0x07b3" "0x130d"` (the 8200i SE `0x1825`). The generated rules
mark it `libsane_matched=yes`, and systemd's `70-uaccess.rules` then grants the seat's user
access. The distributions ship them in their SANE package, so the easy way is to install that:

| System | Package | Rules |
|---|---|---|
| Arch, CachyOS | `sane` | `/usr/lib/udev/rules.d/65-sane.rules`, `hwdb.d/20-sane.hwdb` |
| Debian, Ubuntu | `libsane1` | `/usr/lib/udev/rules.d/60-libsane1.rules` |
| Fedora | `sane-backends` | `/usr/lib/udev/rules.d/65-sane-backends.rules`, `hwdb.d/20-sane-backends.hwdb` |
| openSUSE | `sane-backends` | `/usr/lib/udev/rules.d/55-libsane.rules` |

Without a SANE package (the AppImage on its own, say), install inSANE's own rule for the
8200i and 8200i SE, [packaging/udev/60-insane-opticfilm.rules](packaging/udev/60-insane-opticfilm.rules),
which does the same for just these two:

```bash
sudo tee /etc/udev/rules.d/60-insane-opticfilm.rules >/dev/null <<'RULES'
ACTION=="remove", GOTO="insane_opticfilm_end"
SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_device", ATTR{idVendor}=="07b3", ATTR{idProduct}=="130d|1825", ENV{libsane_matched}="yes", TAG+="uaccess"
LABEL="insane_opticfilm_end"
RULES
sudo udevadm control --reload
```

Then unplug and replug the scanner. `getfacl /dev/bus/usb/BUS/DEV` (from `lsusb`) should list
your user with `rw`.

## Installing on another computer

Linux only for now (x86_64; SANE is loaded as `libsane.so.1`). From source:

1. **Rust**: install [rustup](https://rustup.rs). The first `cargo` run in the repo fetches the
   pinned toolchain and the WebAssembly target itself; craft-libs, egui and winit come from
   their public Git repositories.
2. **Build**: clone this repo and run `./build.sh`. No other development packages are needed:
   the program links only libc and loads the window system, Vulkan and SANE when it runs.
   `target/release/insane` can also be copied as-is to another Linux with the same or a newer
   glibc.
3. **PhotoCraft 0.23 or 0.24**: set `PHOTOCRAFT_BIN`, put `photocraft` on `PATH`, or drop
   `photocraft*.AppImage` into `~/.local/bin` (the last name in sort order is used). Without it,
   start with `--no-photocraft`.
4. **Scanning**: SANE, either
   - the distribution's (`sane` on Arch, `libsane1` and `sane-utils` on Debian/Ubuntu): stock
     genesys, without the 8200i fixes; or
   - the built-in one, with the fixes: `tools/sane/build.sh` (clones the fork's branch). It
     needs a C/C++ compiler, autoconf, autoconf-archive, automake, libtool, gettext (autopoint),
     pkg-config, Python 3 and libusb-1.0 headers: on Arch `base-devel autoconf-archive python
     libusb`, on Debian/Ubuntu `build-essential autoconf autoconf-archive automake libtool gettext
     autopoint pkg-config python3 libusb-1.0-0-dev`.

   Either way the scanner's USB permission comes from a udev rule, which the built-in SANE
   does not install: see [Scanner access](#scanner-access-udev). `scanimage -L` (from the
   distribution's SANE package) should then list the scanner.
5. **Dust removal**: a Vulkan driver for the GPU (Mesa's RADV for AMD, or NVIDIA's driver);
   `vulkaninfo --summary` should show the card. Download the weights from the Dust tab. The
   first fills on a new machine are slower while the GPU kernels are tuned (then cached in
   `~/.cache/cubecl`).

## Licence

MIT OR Apache-2.0 ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)). The packages
also carry the Rust crates compiled in, the built-in SANE (GPL-2.0-or-later with SANE's
exception) and, in the AppImage, libusb (LGPL-2.1-or-later): their licences and sources are in
[licenses/](licenses/README.md), and are installed in `/usr/share/licenses/insane`.
