//! Writes a film scan as a 16-bit RGB TIFF with optional extra channels (the infrared), an
//! embedded ICC profile and Photoshop channel names, the layout PhotoCraft opens as an RGB image
//! with named alpha channels:
//!
//! * 16-bit RGB, `ExtraSamples = 0` (unspecified) for each extra channel, so it is a channel and
//!   not transparency;
//! * the ICC profile in tag 34675;
//! * Photoshop image resources in tag 34377: 1006 (Pascal names) and 1045 (Unicode names) for the
//!   extra channels;
//! * Deflate with horizontal differencing (predictor 2), little-endian.

use std::io::Write;

use craft_tiff::{ByteOrder, IfdBuilder, ImageData, TiffWriter, Value, tags, writer::rational};
use flate2::{Compression, write::ZlibEncoder};
use rayon::prelude::*;

use crate::ops::Plane;

// EXIF tags craft-tiff has no names for.
const COLOR_SPACE: u16 = 40961;
const FILE_SOURCE: u16 = 41728;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("TIFF: {0}")]
    Tiff(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("channels differ in size")]
    Size,
}

pub struct Rgbi<'a> {
    pub red: &'a Plane,
    pub green: &'a Plane,
    pub blue: &'a Plane,
    /// Extra channels and their names, e.g. `[("Infrared", &ir)]`.
    pub extra: Vec<(&'a str, &'a Plane)>,
    pub icc: Option<&'a [u8]>,
    pub dpi: f64,
    pub description: Option<String>,
    pub meta: Meta,
}

/// Who made the scan and when: Make, Model and DateTime in the main directory, and an EXIF
/// block (File Source "film scanner", Date Time Digitized, Color Space) when any is given.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meta {
    /// The scanner's maker and model, e.g. "Plustek", "OpticFilm 8200i".
    pub make: Option<String>,
    pub model: Option<String>,
    /// When it was scanned, local time, as EXIF writes it: "2026:11:30 08:07:18".
    pub scanned: Option<String>,
}

fn photoshop_resource(id: u16, data: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(b"8BIM");
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&[0, 0]); // empty Pascal name, padded to even
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
}

/// Resources 1006 and 1045: the names of the extra (alpha) channels.
pub fn channel_name_resources(names: &[&str]) -> Vec<u8> {
    let mut pascal = Vec::new();
    for n in names {
        let b: Vec<u8> = n.bytes().filter(|c| c.is_ascii()).take(255).collect();
        pascal.push(b.len() as u8);
        pascal.extend_from_slice(&b);
    }
    let mut unicode = Vec::new();
    for n in names {
        let units: Vec<u16> = n.encode_utf16().chain(std::iter::once(0)).collect();
        unicode.extend_from_slice(&(units.len() as u32).to_be_bytes());
        for u in units {
            unicode.extend_from_slice(&u.to_be_bytes());
        }
    }
    let mut out = Vec::new();
    photoshop_resource(1006, &pascal, &mut out);
    photoshop_resource(1045, &unicode, &mut out);
    out
}

pub fn encode(img: &Rgbi) -> Result<Vec<u8>, Error> {
    let mut planes: Vec<&Plane> = vec![img.red, img.green, img.blue];
    planes.extend(img.extra.iter().map(|(_, p)| *p));
    let (w, h) = (img.red.w, img.red.h);
    if planes.iter().any(|p| p.w != w || p.h != h) {
        return Err(Error::Size);
    }
    let n = planes.len();
    let rows_per_strip = 32usize;
    let strips: Vec<Vec<u8>> = (0..h.div_ceil(rows_per_strip))
        .into_par_iter()
        .map(|s| {
            let (y0, y1) = (s * rows_per_strip, ((s + 1) * rows_per_strip).min(h));
            let mut raw = Vec::with_capacity((y1 - y0) * w * n * 2);
            for y in y0..y1 {
                let mut prev = vec![0u16; n];
                for x in 0..w {
                    for (c, p) in planes.iter().enumerate() {
                        let v = (p.px[y * w + x].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
                        raw.extend_from_slice(&v.wrapping_sub(prev[c]).to_le_bytes());
                        prev[c] = v;
                    }
                }
            }
            let mut z = ZlibEncoder::new(Vec::new(), Compression::new(6));
            z.write_all(&raw).expect("in-memory write");
            z.finish().expect("in-memory write")
        })
        .collect();

    let mut ifd = IfdBuilder::new()
        .with(tags::IMAGE_WIDTH, Value::Long(vec![w as u32]))
        .with(tags::IMAGE_LENGTH, Value::Long(vec![h as u32]))
        .with(tags::BITS_PER_SAMPLE, Value::Short(vec![16; n]))
        .with(tags::COMPRESSION, Value::Short(vec![tags::compression::ADOBE_DEFLATE]))
        .with(tags::PHOTOMETRIC, Value::Short(vec![2]))
        .with(tags::SAMPLES_PER_PIXEL, Value::Short(vec![n as u16]))
        .with(tags::PLANAR_CONFIGURATION, Value::Short(vec![1]))
        .with(tags::PREDICTOR, Value::Short(vec![2]))
        .with(tags::X_RESOLUTION, Value::Rational(vec![rational(img.dpi)]))
        .with(tags::Y_RESOLUTION, Value::Rational(vec![rational(img.dpi)]))
        .with(tags::RESOLUTION_UNIT, Value::Short(vec![2]))
        .with(tags::SOFTWARE, Value::Ascii(format!("inSANE {}", env!("CARGO_PKG_VERSION"))));
    if !img.extra.is_empty() {
        ifd.set(tags::EXTRA_SAMPLES, Value::Short(vec![0; img.extra.len()]));
        let names: Vec<&str> = img.extra.iter().map(|(n, _)| *n).collect();
        ifd.set(tags::PHOTOSHOP_IMAGE_RESOURCES, Value::Undefined(channel_name_resources(&names)));
    }
    if let Some(icc) = img.icc {
        ifd.set(tags::ICC_PROFILE, Value::Undefined(icc.to_vec()));
    }
    if let Some(d) = &img.description {
        ifd.set(tags::IMAGE_DESCRIPTION, Value::Ascii(d.clone()));
    }
    let m = &img.meta;
    if let Some(v) = &m.make {
        ifd.set(tags::MAKE, Value::Ascii(v.clone()));
    }
    if let Some(v) = &m.model {
        ifd.set(tags::MODEL, Value::Ascii(v.clone()));
    }
    if let Some(v) = &m.scanned {
        ifd.set(tags::DATE_TIME, Value::Ascii(v.clone()));
    }
    if m.make.is_some() || m.model.is_some() || m.scanned.is_some() {
        let mut exif = IfdBuilder::new();
        exif.set(tags::EXIF_VERSION, Value::Undefined(b"0232".to_vec()));
        if let Some(v) = &m.scanned {
            exif.set(tags::DATE_TIME_DIGITIZED, Value::Ascii(v.clone()));
        }
        // 1: a film scanner (EXIF's File Source).
        exif.set(FILE_SOURCE, Value::Undefined(vec![1]));
        // Uncalibrated: the colours are described by the embedded profile, not sRGB.
        exif.set(COLOR_SPACE, Value::Short(vec![if img.icc.is_some() { 0xFFFF } else { 1 }]));
        exif.set(tags::PIXEL_X_DIMENSION, Value::Long(vec![w as u32]));
        exif.set(tags::PIXEL_Y_DIMENSION, Value::Long(vec![h as u32]));
        ifd.set_child(tags::EXIF_IFD, exif);
    }
    ifd.set_image(ImageData::Strips { rows_per_strip: rows_per_strip as u32, strips });
    TiffWriter::new(ByteOrder::Little, false).write(&[ifd]).map_err(|e| Error::Tiff(e.to_string()))
}

pub fn write(path: &std::path::Path, img: &Rgbi) -> Result<(), Error> {
    let bytes = encode(img)?;
    let tmp = path.with_extension("tif.part");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

/// An uncompressed, chunky 16-bit TIFF as PhotoCraft exports it (`tiffCompression: none`; 8-bit
/// and 32-bit float samples are scaled to 16 bits):
/// width, height, samples per pixel, the interleaved samples and the resolution (dpi), if set.
pub struct Raw16 {
    pub width: usize,
    pub height: usize,
    pub samples: usize,
    pub data: Vec<u16>,
    pub dpi: Option<f64>,
    /// The extra channels' names (Photoshop resource 1045), in order, if the file has them.
    pub extra_names: Vec<String>,
    /// The embedded ICC profile (tag 34675) and the description (270), if any.
    pub icc: Option<Vec<u8>>,
    pub description: Option<String>,
    /// Make, Model and DateTime, if the file has them.
    pub meta: Meta,
}

impl Raw16 {
    pub fn plane(&self, sample: usize) -> Plane {
        Plane {
            w: self.width,
            h: self.height,
            px: self.data.iter().skip(sample).step_by(self.samples).map(|&v| v as f32 / 65535.0).collect(),
        }
    }
}

/// Reads [`Raw16`]: classic TIFF, either byte order, 16-bit chunky strips, uncompressed or Deflate
/// (with or without horizontal differencing), the files this program and PhotoCraft write.
pub fn read_raw16(path: &std::path::Path) -> Result<Raw16, Error> {
    read_raw16_bytes(&std::fs::read(path)?, path)
}

fn read_raw16_bytes(b: &[u8], path: &std::path::Path) -> Result<Raw16, Error> {
    let b = b.to_vec();
    let bad = |m: &str| Error::Tiff(format!("{}: {m}", path.display()));
    if b.len() < 8 {
        return Err(bad("too short"));
    }
    let le = match &b[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return Err(bad("not a TIFF")),
    };
    let u16_at = |o: usize| -> Option<u16> { b.get(o..o + 2).map(|s| if le { u16::from_le_bytes([s[0], s[1]]) } else { u16::from_be_bytes([s[0], s[1]]) }) };
    let u32_at = |o: usize| -> Option<u32> {
        b.get(o..o + 4).map(|s| if le { u32::from_le_bytes([s[0], s[1], s[2], s[3]]) } else { u32::from_be_bytes([s[0], s[1], s[2], s[3]]) })
    };
    if u16_at(2) != Some(42) {
        return Err(bad("not a classic TIFF"));
    }
    let ifd = u32_at(4).ok_or_else(|| bad("no IFD"))? as usize;
    let n = u16_at(ifd).ok_or_else(|| bad("bad IFD"))? as usize;
    // tag -> list of values (SHORT/LONG as u32; RATIONAL as num/den pairs flattened)
    let mut tags: std::collections::HashMap<u16, Vec<u32>> = std::collections::HashMap::new();
    for i in 0..n {
        let e = ifd + 2 + i * 12;
        let (tag, typ, count) = (u16_at(e).unwrap_or(0), u16_at(e + 2).unwrap_or(0), u32_at(e + 4).unwrap_or(0) as usize);
        let size = match typ {
            3 => 2,
            4 => 4,
            5 => 8,
            _ => continue,
        };
        let at = if size * count <= 4 { e + 8 } else { u32_at(e + 8).unwrap_or(0) as usize };
        let vals: Vec<u32> = match typ {
            3 => (0..count).filter_map(|k| u16_at(at + 2 * k).map(u32::from)).collect(),
            4 => (0..count).filter_map(|k| u32_at(at + 4 * k)).collect(),
            _ => (0..count * 2).filter_map(|k| u32_at(at + 4 * k)).collect(),
        };
        tags.insert(tag, vals);
    }
    let one = |t: u16| tags.get(&t).and_then(|v| v.first().copied());
    let (w, h) = (one(256).ok_or_else(|| bad("no width"))? as usize, one(257).ok_or_else(|| bad("no height"))? as usize);
    let spp = one(277).unwrap_or(1) as usize;
    let compression = one(259).unwrap_or(1);
    if !matches!(compression, 1 | 8 | 32946) {
        return Err(bad(&format!("compression {compression} is not supported (only none and Deflate)")));
    }
    let predictor = one(317).unwrap_or(1);
    if !matches!(predictor, 1 | 2) {
        return Err(bad(&format!("predictor {predictor} is not supported")));
    }
    // 16-bit as is; 8-bit and 32-bit float (what PhotoCraft writes for other images) scaled to it.
    let bits = one(258).unwrap_or(1);
    if tags.get(&258).is_some_and(|v| v.iter().any(|&b| b != bits)) {
        return Err(bad("channels of different depths"));
    }
    let float = one(339).unwrap_or(1) == 3;
    if !matches!((bits, float), (8, false) | (16, false) | (32, true)) {
        return Err(bad(&format!("{bits}-bit{} samples are not supported (8, 16 and 32-bit float are)", if float { " float" } else { "" })));
    }
    if one(284).unwrap_or(1) != 1 {
        return Err(bad("planar layout is not supported"));
    }
    let (offs, counts) = (tags.get(&273).ok_or_else(|| bad("no strips"))?, tags.get(&279).ok_or_else(|| bad("no strip sizes"))?);
    let mut data = Vec::with_capacity(w * h * spp);
    for (&o, &c) in offs.iter().zip(counts) {
        let s = b.get(o as usize..(o + c) as usize).ok_or_else(|| bad("strip outside the file"))?;
        let raw;
        let s = if compression == 1 {
            s
        } else {
            let mut out = Vec::new();
            use std::io::Read as _;
            flate2::read::ZlibDecoder::new(s).read_to_end(&mut out).map_err(|e| bad(&format!("Deflate: {e}")))?;
            raw = out;
            &raw[..]
        };
        match bits {
            8 => {
                // Differencing works on the stored 8-bit values: undone per strip row below.
                data.extend(s.iter().map(|&v| v as u16));
            }
            32 => data.extend(s.chunks_exact(4).map(|p| {
                let f = if le { f32::from_le_bytes([p[0], p[1], p[2], p[3]]) } else { f32::from_be_bytes([p[0], p[1], p[2], p[3]]) };
                (f.clamp(0.0, 1.0) * 65535.0).round() as u16
            })),
            _ => data.extend(s.chunks_exact(2).map(|p| if le { u16::from_le_bytes([p[0], p[1]]) } else { u16::from_be_bytes([p[0], p[1]]) })),
        }
    }
    data.truncate(w * h * spp);
    if predictor == 2 && bits != 32 {
        // Horizontal differencing, per row and sample, in the stored width.
        for row in data.chunks_mut(w * spp) {
            for i in spp..row.len() {
                row[i] = if bits == 8 { (row[i] as u8).wrapping_add(row[i - spp] as u8) as u16 } else { row[i].wrapping_add(row[i - spp]) };
            }
        }
    }
    if bits == 8 {
        for v in &mut data {
            *v *= 257;
        }
    }
    if data.len() != w * h * spp {
        return Err(bad("short image data"));
    }
    let names = extra_names(&b, le);
    let dpi = tags.get(&282).filter(|v| v.len() >= 2 && v[1] != 0).map(|v| v[0] as f64 / v[1] as f64);
    let (icc, description) = (tag_bytes(&b, le, 34675), tag_bytes(&b, le, 270).map(|d| String::from_utf8_lossy(&d).trim_end_matches('\0').to_string()));
    let text = |tag: u16| tag_bytes(&b, le, tag).map(|d| String::from_utf8_lossy(&d).trim_end_matches('\0').to_string()).filter(|s| !s.is_empty());
    let meta = Meta { make: text(271), model: text(272), scanned: text(306) };
    Ok(Raw16 { width: w, height: h, samples: spp, data, dpi, extra_names: names, icc, description, meta })
}

/// The raw bytes of a BYTE/ASCII/UNDEFINED tag in the first IFD.
fn tag_bytes(b: &[u8], le: bool, tag: u16) -> Option<Vec<u8>> {
    let u16_at = |o: usize| b.get(o..o + 2).map(|s| if le { u16::from_le_bytes([s[0], s[1]]) } else { u16::from_be_bytes([s[0], s[1]]) });
    let u32_at = |o: usize| b.get(o..o + 4).map(|s| if le { u32::from_le_bytes([s[0], s[1], s[2], s[3]]) } else { u32::from_be_bytes([s[0], s[1], s[2], s[3]]) });
    let ifd = u32_at(4)? as usize;
    let n = u16_at(ifd)? as usize;
    for i in 0..n {
        let e = ifd + 2 + i * 12;
        if u16_at(e)? == tag {
            let count = u32_at(e + 4)? as usize;
            let at = if count <= 4 { e + 8 } else { u32_at(e + 8)? as usize };
            return b.get(at..at + count).map(|s| s.to_vec());
        }
    }
    None
}

/// The Unicode alpha channel names (Photoshop image resource 1045) in tag 34377, if present.
fn extra_names(b: &[u8], le: bool) -> Vec<String> {
    let u16_at = |o: usize| b.get(o..o + 2).map(|s| if le { u16::from_le_bytes([s[0], s[1]]) } else { u16::from_be_bytes([s[0], s[1]]) });
    let u32_at = |o: usize| b.get(o..o + 4).map(|s| if le { u32::from_le_bytes([s[0], s[1], s[2], s[3]]) } else { u32::from_be_bytes([s[0], s[1], s[2], s[3]]) });
    let (Some(ifd), true) = (u32_at(4), b.len() > 8) else { return Vec::new() };
    let ifd = ifd as usize;
    let n = u16_at(ifd).unwrap_or(0) as usize;
    let mut block: Option<&[u8]> = None;
    for i in 0..n {
        let e = ifd + 2 + i * 12;
        if u16_at(e) == Some(34377) {
            let count = u32_at(e + 4).unwrap_or(0) as usize;
            let at = if count <= 4 { e + 8 } else { u32_at(e + 8).unwrap_or(0) as usize };
            block = b.get(at..at + count);
        }
    }
    let Some(r) = block else { return Vec::new() };
    let be32 = |o: usize| r.get(o..o + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]));
    let mut o = 0;
    while o + 12 <= r.len() && &r[o..o + 4] == b"8BIM" {
        let id = u16::from_be_bytes([r[o + 4], r[o + 5]]);
        let nl = r[o + 6] as usize;
        let mut q = o + 7 + nl;
        if (nl + 1) % 2 == 1 {
            q += 1;
        }
        let Some(size) = be32(q) else { break };
        let data = q + 4;
        let size = size as usize;
        if id == 1045 {
            let mut names = Vec::new();
            let mut k = data;
            while k + 4 <= data + size {
                let Some(len) = be32(k) else { break };
                let len = len as usize;
                let units: Vec<u16> = (0..len).filter_map(|j| r.get(k + 4 + 2 * j..k + 6 + 2 * j).map(|s| u16::from_be_bytes([s[0], s[1]]))).collect();
                names.push(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string());
                k += 4 + 2 * len;
            }
            return names;
        }
        o = data + size + size % 2;
    }
    Vec::new()
}

#[cfg(test)]
mod tests {

    /// A classic little-endian TIFF, 2 × 1 px, 8-bit grey with an alpha sample, uncompressed.
    fn tiff8(pixels: &[u8], spp: u16) -> Vec<u8> {
        let mut b = b"II*\0".to_vec();
        b.extend_from_slice(&8u32.to_le_bytes());
        let tags: Vec<(u16, u16, u32, u32)> = vec![
            (256, 3, 1, 2),
            (257, 3, 1, 1),
            (258, 3, 1, 8),
            (259, 3, 1, 1),
            (262, 3, 1, 1),
            (273, 4, 1, 8 + 2 + 7 * 12 + 4),
            (277, 3, 1, spp as u32),
        ];
        let mut tags = tags;
        tags.push((279, 4, 1, pixels.len() as u32));
        b.truncate(8);
        b.extend_from_slice(&(tags.len() as u16).to_le_bytes());
        let data_at = 8 + 2 + tags.len() * 12 + 4;
        for (tag, typ, count, val) in &tags {
            b.extend_from_slice(&tag.to_le_bytes());
            b.extend_from_slice(&typ.to_le_bytes());
            b.extend_from_slice(&count.to_le_bytes());
            let v = if *tag == 273 { data_at as u32 } else { *val };
            if *typ == 3 {
                b.extend_from_slice(&(v as u16).to_le_bytes());
                b.extend_from_slice(&[0, 0]);
            } else {
                b.extend_from_slice(&v.to_le_bytes());
            }
        }
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(pixels);
        b
    }

    #[test]
    fn reads_8_bit_as_16() {
        let r = read_raw16_bytes(&tiff8(&[0, 255, 128, 64], 2), std::path::Path::new("t.tif")).unwrap();
        assert_eq!((r.width, r.height, r.samples), (2, 1, 2));
        assert_eq!(r.data, vec![0, 65535, 128 * 257, 64 * 257]);
    }
    #[test]
    fn meta_round_trip() {
        let p = Plane::new(8, 4);
        let meta = Meta { make: Some("Plustek".into()), model: Some("OpticFilm 8200i".into()), scanned: Some("2026:11:30 08:07:18".into()) };
        let bytes = encode(&Rgbi { red: &p, green: &p, blue: &p, extra: vec![], icc: None, dpi: 1800.0, description: None, meta: meta.clone() }).unwrap();
        let path = std::env::temp_dir().join(format!("insane-meta-{}.tif", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let r = read_raw16(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(r.meta, meta);
    }

    use super::*;

    #[test]
    fn writes_and_reads_back_rgbi() {
        let (w, h) = (37, 23);
        let mk = |k: f32| Plane { w, h, px: (0..w * h).map(|i| ((i as f32 * k) % 1.0)).collect() };
        let (r, g, b, ir) = (mk(0.013), mk(0.029), mk(0.041), mk(0.007));
        let bytes = encode(&Rgbi { red: &r, green: &g, blue: &b, extra: vec![("Infrared", &ir)], icc: None, dpi: 1800.0, description: None, meta: Default::default() }).unwrap();
        let back = read_raw16_bytes(&bytes, std::path::Path::new("x")).unwrap();
        assert_eq!((back.width, back.height, back.samples, back.dpi), (w, h, 4, Some(1800.0)));
        assert_eq!(back.extra_names, vec!["Infrared".to_string()]);
        for (c, p) in [&r, &g, &b, &ir].iter().enumerate() {
            let q = back.plane(c);
            assert!(p.px.iter().zip(&q.px).all(|(a, b)| (a - b).abs() < 1.0 / 65535.0 + 1e-6), "channel {c}");
        }
    }
}

/// A geometry change applied to a saved scan file, all channels alike.
#[derive(Clone, Copy, Debug)]
pub enum Geometry {
    Rotate(u8),
    Flip { horizontal: bool },
    Crop(crate::frame::Frame),
}

/// Rewrites the scan file at `path` with `g` applied (RGB and every extra channel, the profile,
/// names, resolution and description kept), through a temporary file. Returns the new size.
pub fn transform_file(path: &std::path::Path, g: Geometry) -> Result<(usize, usize), Error> {
    let r = read_raw16(path)?;
    let planes: Vec<Plane> = (0..r.samples).map(|c| r.plane(c)).collect();
    let apply = |p: &Plane| match g {
        Geometry::Rotate(q) => p.rotate(q),
        Geometry::Flip { horizontal: true } => p.flip_h(),
        Geometry::Flip { horizontal: false } => p.flip_v(),
        Geometry::Crop(f) => crate::frame::crop_upright(p, &f),
    };
    let out: Vec<Plane> = planes.par_iter().map(apply).collect();
    let names: Vec<String> = (0..r.samples.saturating_sub(3)).map(|i| r.extra_names.get(i).cloned().unwrap_or_else(|| format!("Alpha {}", i + 1))).collect();
    let extra: Vec<(&str, &Plane)> = names.iter().map(String::as_str).zip(out[3..].iter()).collect();
    let what = match g {
        Geometry::Rotate(q) => format!("turned {}° right", 90 * q as u32),
        Geometry::Flip { horizontal } => format!("mirrored {}", if horizontal { "left–right" } else { "top–bottom" }),
        Geometry::Crop(f) => format!("cropped to {:.0} × {:.0}, straightened {:+.2}°", f.w, f.h, f.angle),
    };
    let description = Some(match &r.description {
        Some(d) if !d.is_empty() => format!("{d}; {what}"),
        _ => what,
    });
    write(path, &Rgbi { red: &out[0], green: &out[1], blue: &out[2], extra, icc: r.icc.as_deref(), dpi: r.dpi.unwrap_or(0.0).max(1.0), description, meta: r.meta.clone() })?;
    Ok((out[0].w, out[0].h))
}
