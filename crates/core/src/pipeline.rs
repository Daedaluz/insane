//! From the scanner's raw passes to the planes that go into the RGBI file.

use crate::align::{self, Alignment};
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
}

impl Default for Develop {
    fn default() -> Self {
        Develop { gamma: 2.2, orientation: Orientation { quarters: 2, mirror: false } }
    }
}

pub struct Developed {
    pub red: Plane,
    pub green: Plane,
    pub blue: Plane,
    /// Linear, aligned to the colour.
    pub infrared: Option<Plane>,
    pub alignment: Option<Alignment>,
}

pub fn develop(p: &Passes, d: &Develop) -> Developed {
    let (w, h) = (p.width, p.height);
    let mut c = ops::planes_from_u16(w, h, 3, &p.color);
    let mut alignment = None;
    let mut infrared = p.infrared.as_ref().map(|raw| {
        let i = ops::planes_from_u16(w, h, 3, raw);
        let mut ir = Plane::new(w, h);
        for k in 0..w * h {
            ir.px[k] = (i[0].px[k] + i[1].px[k] + i[2].px[k]) / 3.0;
        }
        let a = align::measure(&c[0], &ir);
        let ir = align::apply(&ir, &a);
        alignment = Some(a);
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
    let [red, green, blue]: [Plane; 3] = c.try_into().ok().expect("three planes");
    Developed { red, green, blue, infrared, alignment }
}
