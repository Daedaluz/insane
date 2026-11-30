//! From the scanner's raw passes to the planes that go into the RGBI file.

use crate::align::{self, Alignment};
use crate::{crosstalk, detect, frame};
use crate::ops::{self, Orientation, Plane};

/// Raw passes as the scanner delivered them: interleaved 16-bit, 3 samples per pixel (the
/// infrared pass also comes as three channels).
pub struct Passes {
    pub width: usize,
    pub height: usize,
    pub color: Vec<u16>,
    pub infrared: Option<Vec<u16>>,
}

#[derive(Clone, Debug)]
pub struct Develop {
    /// Encode the colour with this power curve (2.2 for the SilverFast profiles); 1.0 = linear.
    pub gamma: f32,
    /// How the scan is turned and mirrored (colour and infrared alike). The 8200i delivers a
    /// frame upside down, so a half turn is upright for a slide put in the usual way.
    pub orientation: Orientation,
    /// Which of the infrared pass's channels make the infrared (red, green, blue: the sensor's
    /// three lines all see the infrared lamp): their average. None chosen counts as all.
    pub ir_channels: [bool; 3],
    /// Take the picture out of the infrared (see [`crosstalk`]), so dark parts of the picture
    /// are not taken for dust.
    pub picture_out: bool,
    /// The scan's resolution, dpi (for the distances the correction uses).
    pub dpi: f64,
}

impl Default for Develop {
    fn default() -> Self {
        Develop { gamma: 2.2, orientation: Orientation { quarters: 2, mirror: false }, ir_channels: [true; 3], picture_out: true, dpi: 1800.0 }
    }
}

pub struct Developed {
    pub red: Plane,
    pub green: Plane,
    pub blue: Plane,
    /// Linear, aligned to the colour.
    pub infrared: Option<Plane>,
    pub alignment: Option<Alignment>,
    /// When the picture was taken out of the infrared: the share of the clear film's infrared
    /// that came through under the darkest red.
    pub picture_out: Option<f32>,
    /// With the picture taken out: the dust found against the local noise, as the "Dust score"
    /// channel ([`detect::dust_score`]), aligned and turned like the rest.
    pub dust_score: Option<Plane>,
}

pub fn develop(p: &Passes, d: &Develop) -> Developed {
    let (w, h) = (p.width, p.height);
    let mut c = ops::planes_from_u16(w, h, 3, &p.color);
    let mut alignment = None;
    let mut picture_out = None;
    let mut dust_score = None;
    let mut infrared = p.infrared.as_ref().map(|raw| {
        let i = ops::planes_from_u16(w, h, 3, raw);
        let use_all = !d.ir_channels.iter().any(|&c| c);
        let chosen: Vec<&Plane> = i.iter().zip(d.ir_channels).filter(|(_, c)| *c || use_all).map(|(p, _)| p).collect();
        let n = chosen.len() as f32;
        let mut ir = Plane::new(w, h);
        for k in 0..w * h {
            ir.px[k] = chosen.iter().map(|p| p.px[k]).sum::<f32>() / n;
        }
        let a = align::measure(&c[0], &ir);
        let mut ir = align::apply(&ir, &a);
        alignment = Some(a);
        if d.picture_out {
            let scale = (d.dpi / 1800.0) as f32;
            // Inside the picture only (the mount, dark in both, stays too dark to judge).
            if let Some(f) = frame::detect(&ir) {
                let (x, y, fw, fh, _) = f.crop_rect();
                let inset = (8.0 * scale).round() as i64;
                let area = ((x + inset).max(0) as usize, (y + inset).max(0) as usize, (fw - 2 * inset).max(1) as usize, (fh - 2 * inset).max(1) as usize);
                dust_score = detect::dust_score(&ir, &c[0], area, scale);
                if let Some((fixed, curve)) = crosstalk::remove(&ir, &c[0], area, scale) {
                    ir = fixed;
                    picture_out = Some(curve.factor[0]);
                }
            }
        }
        ir
    });
    for p in c.iter_mut() {
        *p = p.oriented(d.orientation);
        if d.gamma != 1.0 {
            p.encode_gamma(d.gamma);
        }
    }
    if let Some(ir) = infrared.as_mut() {
        *ir = ir.oriented(d.orientation);
    }
    let dust_score = dust_score.map(|s| s.oriented(d.orientation));
    let [red, green, blue]: [Plane; 3] = c.try_into().ok().expect("three planes");
    Developed { red, green, blue, infrared, alignment, picture_out, dust_score }
}
