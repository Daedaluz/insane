//! A scan project: one slide, in a folder of its own.
//!
//! ```text
//! scan-20261207-201550/
//!   project.json                  this file's model: the passes, the geometry, the history
//!   prescan.tif                   the quick look the slide was framed from
//!   scan-20261207-201550.tif      pass 1, as scanned (never changed)
//!   scan-20261207-201550-2.tif    pass 2 (a rescan), as scanned
//!   scan-20261207-201550.pcraft   the working document in PhotoCraft
//! ```
//!
//! In the document each pass is a layer group holding its own scan layer, mask layers and dust
//! fills; its infrared and dust score are the channels named by [`Pass::channels`]. The
//! geometry steps (turns, mirrors, crops made after pass 1) give the map from the document back
//! to pass 1's pixels, which places a rescan before it is aligned.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::align::Affine;
use crate::ops::Orientation;

pub const FILE: &str = "project.json";
pub const PRESCAN: &str = "prescan.tif";
pub const FORMAT: u32 = 1;

/// How a pass was turned and mirrored when it was developed (the user's setting, on top of the
/// scanner's half turn).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub quarters: u8,
    pub mirror: bool,
}

impl From<Orientation> for Turn {
    fn from(o: Orientation) -> Self {
        Turn { quarters: o.quarters % 4, mirror: o.mirror }
    }
}

impl From<Turn> for Orientation {
    fn from(t: Turn) -> Self {
        Orientation { quarters: t.quarters % 4, mirror: t.mirror }
    }
}

/// The names of a pass's channels in the document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channels {
    pub infrared: Option<String>,
    pub dust_score: Option<String>,
}

/// How a rescan was lined up with the document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    /// RMS residual of the fit, px.
    pub residual: f64,
    pub tiles_used: usize,
    pub tiles_total: usize,
    /// How well the aligned rescan matches the document (correlation of the binned pictures).
    pub match_score: f64,
    /// Where each document pixel (index coordinates) lies in the rescan as developed.
    pub transform: [f64; 6],
}

/// One scan of the slide.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pass {
    pub number: u32,
    /// The pass as scanned, in the project folder.
    pub file: String,
    pub dpi: u32,
    pub exposure: Option<u32>,
    pub infrared: bool,
    #[serde(default = "all_lines")]
    pub ir_channels: [bool; 3],
    #[serde(default = "yes")]
    pub picture_out: bool,
    /// The film profile's file name, if one was embedded.
    pub profile: Option<String>,
    /// The turn and mirror it was developed with.
    pub orientation: Turn,
    /// Its size as developed (the file's).
    pub size: [usize; 2],
    /// When it was scanned ("2026:12:07 20:15:50"), and with what.
    pub scanned: Option<String>,
    pub device: Option<String>,
    /// Its layer group and scan layer in the document (PhotoCraft's layer ids).
    pub group: Option<u64>,
    pub layer: Option<u64>,
    pub channels: Channels,
    /// For a rescan: how it was placed.
    pub placement: Option<Placement>,
    /// For an imported image (not scanned here): the original's file name in the project
    /// folder, kept as it came.
    #[serde(default)]
    pub imported: Option<String>,
}

fn all_lines() -> [bool; 3] {
    [true; 3]
}

fn yes() -> bool {
    true
}

impl Pass {
    /// "Pass 2 — 3600 dpi, 150%", or "Image — photo.jpg" for an imported image.
    pub fn label(&self) -> String {
        if let Some(name) = &self.imported {
            return format!("Image — {name}");
        }
        let mut t = format!("Pass {} — {} dpi", self.number, self.dpi);
        if let Some(e) = self.exposure {
            t += &format!(", {e}%");
        }
        if !self.infrared {
            t += ", no infrared";
        }
        t
    }
}

/// A geometry change made to the document after pass 1, with the size of the image it was made
/// on (width, height).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "lowercase")]
pub enum Step {
    /// Clockwise quarter turns.
    Rotate { quarters: u8, size: [usize; 2] },
    Flip { horizontal: bool, size: [usize; 2] },
    /// A turned box (centre, size, degrees clockwise), cropped and straightened.
    Crop { cx: f64, cy: f64, w: f64, h: f64, angle: f64, size: [usize; 2] },
}

impl Step {
    /// The image's size after this step.
    pub fn size_after(&self) -> [usize; 2] {
        match *self {
            Step::Rotate { quarters, size: [w, h] } => {
                if quarters % 2 == 1 {
                    [h, w]
                } else {
                    [w, h]
                }
            }
            Step::Flip { size, .. } => size,
            Step::Crop { w, h, .. } => [w.round().max(1.0) as usize, h.round().max(1.0) as usize],
        }
    }

    /// Where a point of the image after this step lies in the image before it (continuous
    /// coordinates: a pixel's centre is at index + 0.5).
    pub fn back(&self) -> Affine {
        match *self {
            Step::Rotate { quarters, size: [w, h] } => {
                let (w, h) = (w as f64, h as f64);
                match quarters % 4 {
                    0 => Affine::IDENTITY,
                    // Turned clockwise: the output's top row is the input's left column, bottom up.
                    1 => Affine([0.0, 1.0, 0.0, -1.0, 0.0, h]),
                    2 => Affine([-1.0, 0.0, w, 0.0, -1.0, h]),
                    _ => Affine([0.0, -1.0, w, 1.0, 0.0, 0.0]),
                }
            }
            Step::Flip { horizontal: true, size: [w, _] } => Affine([-1.0, 0.0, w as f64, 0.0, 1.0, 0.0]),
            Step::Flip { horizontal: false, size: [_, h] } => Affine([1.0, 0.0, 0.0, 0.0, -1.0, h as f64]),
            Step::Crop { cx, cy, w, h, angle, .. } => {
                let (ow, oh) = (w.round().max(1.0), h.round().max(1.0));
                let (s, c) = angle.to_radians().sin_cos();
                // (u, v) = (x − ow/2, y − oh/2), turned onto the image about the box's centre.
                Affine([c, -s, cx - c * ow / 2.0 + s * oh / 2.0, s, c, cy - s * ow / 2.0 - c * oh / 2.0])
            }
        }
    }
}

/// `a` after `b`: first `b`, then `a`.
pub fn compose(a: &Affine, b: &Affine) -> Affine {
    let [a0, a1, a2, a3, a4, a5] = a.0;
    let [b0, b1, b2, b3, b4, b5] = b.0;
    Affine([a0 * b0 + a1 * b3, a0 * b1 + a1 * b4, a0 * b2 + a1 * b5 + a2, a3 * b0 + a4 * b3, a3 * b1 + a4 * b4, a3 * b2 + a4 * b5 + a5])
}

/// A map in continuous coordinates as one in pixel indices (what [`crate::align::warp`] takes).
pub fn to_index(m: &Affine) -> Affine {
    let shift = |d: f64| Affine([1.0, 0.0, d, 0.0, 1.0, d]);
    compose(&shift(-0.5), &compose(m, &shift(0.5)))
}

/// The quick look the slide was framed from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Prescan {
    pub file: String,
    pub dpi: u32,
    pub exposure: Option<u32>,
    pub orientation: Turn,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub format: u32,
    /// The folder's name, and the files' stem.
    pub name: String,
    pub prescan: Option<Prescan>,
    pub passes: Vec<Pass>,
    #[serde(default)]
    pub geometry: Vec<Step>,
    #[serde(default)]
    pub log: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("{0}: {1}")]
    Json(PathBuf, serde_json::Error),
    #[error("{0}: written by a newer inSANE (project format {1})")]
    Newer(PathBuf, u32),
}

impl Project {
    pub fn new(name: &str) -> Project {
        Project { format: FORMAT, name: name.to_string(), prescan: None, passes: Vec::new(), geometry: Vec::new(), log: Vec::new() }
    }

    /// The working document's file name.
    pub fn document(&self) -> String {
        format!("{}.pcraft", self.name)
    }

    /// The file name for pass `n`.
    pub fn pass_file(&self, n: u32) -> String {
        if n <= 1 { format!("{}.tif", self.name) } else { format!("{}-{n}.tif", self.name) }
    }

    /// The channel names for pass `n`: "Infrared", "Dust score" for the first, "Infrared 2", …
    pub fn channel_names(n: u32) -> (String, String) {
        if n <= 1 { ("Infrared".into(), "Dust score".into()) } else { (format!("Infrared {n}"), format!("Dust score {n}")) }
    }

    pub fn next_pass(&self) -> u32 {
        self.passes.iter().map(|p| p.number).max().unwrap_or(0) + 1
    }

    pub fn pass(&self, n: u32) -> Option<&Pass> {
        self.passes.iter().find(|p| p.number == n)
    }

    pub fn pass_mut(&mut self, n: u32) -> Option<&mut Pass> {
        self.passes.iter_mut().find(|p| p.number == n)
    }

    /// The pass whose group is `group` (a layer id).
    pub fn pass_of_group(&self, group: u64) -> Option<&Pass> {
        self.passes.iter().find(|p| p.group == Some(group))
    }

    /// An imported image's project (no slide to rescan).
    pub fn is_imported(&self) -> bool {
        self.passes.first().is_some_and(|p| p.imported.is_some())
    }

    /// The document's size now: pass 1's, through the geometry steps.
    pub fn document_size(&self) -> Option<[usize; 2]> {
        let first = self.passes.first()?.size;
        Some(self.geometry.last().map(|s| s.size_after()).unwrap_or(first))
    }

    /// How the document is turned now: pass 1's orientation, then the turns and mirrors since.
    pub fn orientation(&self) -> Orientation {
        let mut o: Orientation = self.passes.first().map(|p| p.orientation).unwrap_or_default().into();
        for s in &self.geometry {
            o = match *s {
                Step::Rotate { quarters, .. } => o.then_rotate(quarters),
                Step::Flip { horizontal: true, .. } => o.then_flip_h(),
                Step::Flip { horizontal: false, .. } => o.then_flip_v(),
                Step::Crop { .. } => o,
            };
        }
        o
    }

    /// Where a document point lies in pass 1 as developed (continuous coordinates).
    pub fn document_to_first(&self) -> Affine {
        // doc = s_k(…s_1(first)): first = back_1(…back_k(doc)), s_k's back map applied first.
        self.geometry.iter().fold(Affine::IDENTITY, |m, s| compose(&m, &s.back()))
    }

    /// Records a geometry step made on the document (whose size before it was `size`).
    pub fn push_step(&mut self, step: Step) {
        self.geometry.push(step);
    }

    pub fn note(&mut self, when: Option<String>, text: impl Into<String>) {
        let text = text.into();
        self.log.push(match when {
            Some(w) => format!("{w}  {text}"),
            None => text,
        });
    }

    pub fn load(dir: &Path) -> Result<Project, Error> {
        let path = dir.join(FILE);
        let text = std::fs::read_to_string(&path).map_err(|e| Error::Io(path.clone(), e))?;
        let p: Project = serde_json::from_str(&text).map_err(|e| Error::Json(path.clone(), e))?;
        if p.format > FORMAT {
            return Err(Error::Newer(path, p.format));
        }
        Ok(p)
    }

    /// Writes project.json (through a temporary file, so a crash never leaves half a file).
    pub fn save(&self, dir: &Path) -> Result<(), Error> {
        let path = dir.join(FILE);
        let tmp = dir.join(".project.json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(|e| Error::Json(path.clone(), e))?;
        std::fs::write(&tmp, text + "\n").map_err(|e| Error::Io(tmp.clone(), e))?;
        std::fs::rename(&tmp, &path).map_err(|e| Error::Io(path, e))
    }
}

/// Whether `dir` is a project folder.
pub fn is_project(dir: &Path) -> bool {
    dir.join(FILE).is_file()
}

/// What the Open list shows: a project folder, or a loose scan (a TIFF from before projects).
#[derive(Clone, Debug, PartialEq)]
pub enum Saved {
    Project(PathBuf),
    LooseScan(PathBuf),
}

impl Saved {
    pub fn path(&self) -> &Path {
        match self {
            Saved::Project(p) | Saved::LooseScan(p) => p,
        }
    }
}

/// The projects and loose scans in `folder`, newest first (by the time they last changed).
pub fn list(folder: &Path) -> Vec<(Saved, std::time::SystemTime)> {
    let mut v: Vec<(Saved, std::time::SystemTime)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_string_lossy().to_string();
            if name.starts_with('.') {
                return None;
            }
            if p.is_dir() && is_project(&p) {
                // The newest of the folder's files: saving the document counts as a change.
                let t = std::fs::read_dir(&p).ok()?.flatten().filter_map(|f| f.metadata().ok()?.modified().ok()).max()?;
                Some((Saved::Project(p), t))
            } else if p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("tif") || x.eq_ignore_ascii_case("tiff")) {
                Some((Saved::LooseScan(p.clone()), e.metadata().ok()?.modified().ok()?))
            } else {
                None
            }
        })
        .collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.1));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::align::warp_to;
    use crate::frame::{Frame, crop_upright};
    use crate::ops::Plane;

    fn pattern(w: usize, h: usize) -> Plane {
        let mut p = Plane::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let (xf, yf) = (x as f32, y as f32);
                p.px[y * w + x] = 0.5 + 0.25 * (xf * 0.21).sin() * (yf * 0.13).cos() + 0.2 * ((xf + 2.0 * yf) * 0.05).sin();
            }
        }
        p
    }

    fn close(a: &Plane, b: &Plane, margin: usize) -> f32 {
        assert_eq!((a.w, a.h), (b.w, b.h));
        let mut worst = 0.0f32;
        for y in margin..a.h - margin {
            for x in margin..a.w - margin {
                worst = worst.max((a.px[y * a.w + x] - b.px[y * b.w + x]).abs());
            }
        }
        worst
    }

    /// Each step's back map takes the stepped image back onto the original.
    #[test]
    fn steps_map_back() {
        let p = pattern(61, 40);
        let size = [p.w, p.h];
        let cases: Vec<(Step, Plane)> = vec![
            (Step::Rotate { quarters: 1, size }, p.rotate(1)),
            (Step::Rotate { quarters: 2, size }, p.rotate(2)),
            (Step::Rotate { quarters: 3, size }, p.rotate(3)),
            (Step::Flip { horizontal: true, size }, p.flip_h()),
            (Step::Flip { horizontal: false, size }, p.flip_v()),
            (Step::Crop { cx: 30.0, cy: 21.0, w: 36.0, h: 22.0, angle: 3.0, size }, crop_upright(&p, &Frame { cx: 30.0, cy: 21.0, w: 36.0, h: 22.0, angle: 3.0 })),
        ];
        for (step, stepped) in cases {
            assert_eq!(step.size_after(), [stepped.w, stepped.h], "{step:?}");
            let back = warp_to(&p, to_index(&step.back()), stepped.w, stepped.h);
            assert!(close(&back, &stepped, 2) < 1e-3, "{step:?}: {}", close(&back, &stepped, 2));
        }
    }

    /// A chain of steps maps the document back to pass 1.
    #[test]
    fn chain_maps_back() {
        let p = pattern(64, 48);
        let mut pr = Project::new("t");
        pr.passes.push(Pass {
            number: 1,
            file: "t.tif".into(),
            dpi: 1800,
            exposure: Some(100),
            infrared: true,
            ir_channels: [true; 3],
            picture_out: true,
            profile: None,
            orientation: Turn::default(),
            size: [64, 48],
            scanned: None,
            device: None,
            group: None,
            layer: None,
            channels: Channels::default(),
            placement: None,
            imported: None,
        });
        let f = Frame { cx: 30.0, cy: 25.0, w: 40.0, h: 30.0, angle: -2.0 };
        let c = crop_upright(&p, &f);
        pr.push_step(Step::Crop { cx: f.cx, cy: f.cy, w: f.w, h: f.h, angle: f.angle, size: [64, 48] });
        let r = c.rotate(1);
        pr.push_step(Step::Rotate { quarters: 1, size: [c.w, c.h] });
        let doc = r.flip_h();
        pr.push_step(Step::Flip { horizontal: true, size: [r.w, r.h] });
        assert_eq!(pr.document_size(), Some([doc.w, doc.h]));
        let back = warp_to(&p, to_index(&pr.document_to_first()), doc.w, doc.h);
        assert!(close(&back, &doc, 2) < 1e-3);
        assert_eq!(pr.orientation(), Orientation { quarters: 0, mirror: false }.then_rotate(1).then_flip_h());
    }

    #[test]
    fn json_round_trip() {
        let mut pr = Project::new("scan-1");
        pr.prescan = Some(Prescan { file: PRESCAN.into(), dpi: 900, exposure: Some(100), orientation: Turn::default() });
        pr.push_step(Step::Rotate { quarters: 1, size: [10, 20] });
        let dir = std::env::temp_dir().join(format!("insane-project-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        pr.save(&dir).unwrap();
        assert_eq!(Project::load(&dir).unwrap(), pr);
        assert!(is_project(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(pr.pass_file(1), "scan-1.tif");
        assert_eq!(pr.pass_file(2), "scan-1-2.tif");
        assert_eq!(pr.document(), "scan-1.pcraft");
        assert_eq!(Project::channel_names(2), ("Infrared 2".into(), "Dust score 2".into()));
    }
}
