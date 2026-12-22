//! Image thumbnails: decoding on worker threads and the RGBA image atlas.
//!
//! [`Painter::image`](crate::paint::Painter::image) asks the [`ImageAtlas`]
//! for a thumbnail of a file at an exact pixel size. A miss is queued; the
//! app decodes it on a worker ([`thumbnails`]) and hands the pixels back with
//! [`ImageAtlas::insert`]. Decoded pixels are not kept on the CPU: an image
//! evicted from the atlas is decoded again when it scrolls back into view,
//! so memory stays bounded by the atlas.
//!
//! PNG, JPEG and WebP are decoded: the formats portraits are accepted in.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;

use crate::atlas::Shelves;
use crate::text::{ATLAS_SIZE, Upload, pad};

/// Largest file read for a thumbnail.
const MAX_FILE: u64 = 32 << 20;
/// Largest image decoded, in pixels (about 190 MB of RGBA).
const MAX_PIXELS: usize = 48_000_000;
/// Largest thumbnail side, in pixels.
const MAX_THUMB: u32 = 1024;

/// The thumbnail for a picture drawn `w` by `h` pixels: that size, or the
/// largest thumbnail of its shape when the picture is larger.
#[must_use]
pub fn thumb_size(w: f32, h: f32) -> (u32, u32) {
    let shrink = (MAX_THUMB as f32 / w.max(h)).min(1.0);
    ((w * shrink).round().max(1.0) as u32, (h * shrink).round().max(1.0) as u32)
}

/// A thumbnail: the file and its size, the one it is drawn at unless that
/// is past the largest (see [`thumb_size`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImageKey {
    /// Absolute path of the image file.
    pub path: String,
    /// Width in physical pixels.
    pub w: u32,
    /// Height in physical pixels.
    pub h: u32,
}

/// An image file, and the sizes wanted of it.
pub type Wanted = (String, Vec<(u32, u32)>);

/// What [`ImageAtlas::lookup`] found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lookup {
    /// In the atlas.
    Ready {
        /// Its texel rectangle.
        uv: [f32; 4],
        /// How far it has faded in, from 0 to 1: a picture that took a
        /// moment to decode settles in rather than popping up.
        seen: f32,
    },
    /// Being decoded (or queued).
    Loading,
    /// The file is not a readable image.
    Failed,
}

/// Seconds a decoded picture takes to fade in.
const FADE: f32 = 0.16;

/// A thumbnail in the atlas.
struct Placed {
    /// Its size, as asked for.
    size: (u32, u32),
    uv: [f32; 4],
    shelf: u16,
    /// When it was first drawn.
    since: Option<f32>,
}

/// CPU side of the image atlas.
pub struct ImageAtlas {
    /// The thumbnails of each file, by its path: a lookup allocates nothing.
    entries: HashMap<String, Vec<Placed>>,
    shelves: Shelves,
    /// Decodes in flight, and misses not yet handed to [`ImageAtlas::take_wanted`].
    pending: HashSet<ImageKey>,
    wanted: Vec<ImageKey>,
    /// Files that did not decode; not retried.
    failed: HashSet<String>,
    /// The time in seconds, set before each frame: what pictures fade in by.
    pub now: f32,
    /// A picture drawn this frame is still fading in: another frame is due.
    pub fading: bool,
    /// Thumbnails not yet copied to the GPU texture.
    pub uploads: Vec<Upload>,
}

impl Default for ImageAtlas {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            shelves: Shelves::new(ATLAS_SIZE),
            pending: HashSet::new(),
            wanted: Vec::new(),
            failed: HashSet::new(),
            now: 0.0,
            fading: false,
            uploads: Vec::new(),
        }
    }
}

impl ImageAtlas {
    /// Starts a frame, for least-recently-used eviction.
    pub fn next_frame(&mut self) {
        self.shelves.next_frame();
        self.fading = false;
    }

    /// Finds a thumbnail for drawing this frame, queueing a decode on a miss.
    pub fn lookup(&mut self, path: &str, (w, h): (u32, u32)) -> Lookup {
        let placed = self.entries.get_mut(path).and_then(|of| of.iter_mut().find(|p| p.size == (w, h)));
        if let Some(placed) = placed {
            self.shelves.touch(placed.shelf);
            let since = *placed.since.get_or_insert(self.now);
            let seen = ((self.now - since) / FADE).clamp(0.0, 1.0);
            self.fading |= seen < 1.0;
            return Lookup::Ready { uv: placed.uv, seen: 1.0 - (1.0 - seen) * (1.0 - seen) };
        }
        if self.failed.contains(path) || w == 0 || h == 0 || w > MAX_THUMB || h > MAX_THUMB {
            return Lookup::Failed;
        }
        let key = ImageKey { path: path.to_owned(), w, h };
        if !self.pending.contains(&key) {
            self.wanted.push(key.clone());
            self.pending.insert(key);
        }
        Lookup::Loading
    }

    /// Files to decode with the sizes wanted of each, handed out once.
    pub fn take_wanted(&mut self) -> Vec<Wanted> {
        let mut files: Vec<Wanted> = Vec::new();
        for ImageKey { path, w, h } in self.wanted.drain(..) {
            match files.iter_mut().find(|(of, _)| *of == path) {
                Some((_, sizes)) => sizes.push((w, h)),
                None => files.push((path, vec![(w, h)])),
            }
        }
        files
    }

    /// Stores a decoded thumbnail (`key.w`×`key.h` straight-alpha RGBA), or
    /// remembers that the file could not be decoded.
    pub fn insert(&mut self, key: ImageKey, pixels: Result<Vec<u8>, String>) {
        self.pending.remove(&key);
        let pixels = match pixels {
            Ok(pixels) if pixels.len() == key.w as usize * key.h as usize * 4 => pixels,
            Ok(_) => return,
            Err(e) => {
                crate::log::error(format!("no thumbnail for {}: {e}", key.path));
                self.failed.insert(key.path);
                return;
            }
        };
        // Everything on screen is in use; it is decoded again when drawn.
        let Some(slot) = self.shelves.alloc(key.w + 1, key.h + 1) else {
            return;
        };
        if let Some(shelf) = slot.evicted {
            self.entries.retain(|_, of| {
                of.retain(|placed| placed.shelf != shelf);
                !of.is_empty()
            });
        }
        self.uploads.push(Upload {
            x: slot.x,
            y: slot.y,
            w: key.w + 1,
            h: key.h + 1,
            data: pad(&pixels, key.w, key.h, 4),
        });
        let uv = [slot.x as f32, slot.y as f32, key.w as f32, key.h as f32];
        let placed = Placed { size: (key.w, key.h), uv, shelf: slot.shelf, since: None };
        self.entries.entry(key.path).or_default().push(placed);
    }
}

/// Decodes the image at `path` once, and hands `each` its thumbnails: the
/// picture scaled to cover each of `sizes`, the overflow cropped evenly (or
/// why there is none: unreadable, too large, or not a PNG, JPEG or WebP).
/// Slow: run it on a worker thread.
pub fn thumbnails((path, sizes): Wanted, mut each: impl FnMut(ImageKey, Result<Vec<u8>, String>)) {
    let decoded = read(&path).and_then(|bytes| decode(&bytes));
    for (w, h) in sizes {
        let pixels = decoded.as_ref().map_err(Clone::clone).map(|(rgba, sw, sh, orientation)| {
            // Orientations 5–8 swap the axes: scale for the transposed size.
            let (tw, th) = if *orientation >= 5 { (h, w) } else { (w, h) };
            orient(cover(rgba, *sw, *sh, tw, th), tw, th, *orientation)
        });
        each(ImageKey { path: path.clone(), w, h }, pixels);
    }
}

/// The bytes of the image file at `path`, unless it is too large.
fn read(path: impl AsRef<std::path::Path>) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    fs::File::open(path).and_then(|f| f.take(MAX_FILE + 1).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FILE { Err("the file is too large".into()) } else { Ok(bytes) }
}

/// Decodes a PNG, JPEG or WebP to straight-alpha RGBA, with its EXIF
/// orientation (1 when absent; only JPEG's is read).
fn decode(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32, u8), String> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let (rgba, w, h) = decode_png(bytes)?;
        Ok((rgba, w, h, 1))
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        decode_jpeg(bytes)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        let (rgba, w, h) = decode_webp(bytes)?;
        Ok((rgba, w, h, 1))
    } else {
        Err("not a PNG, JPEG or WebP image".into())
    }
}

/// Decodes a WebP (the first frame, if animated) to straight-alpha RGBA.
fn decode_webp(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    decoder.set_memory_limit(MAX_PIXELS * 4);
    let (w, h) = decoder.dimensions();
    // Checked before allocating: a WebP header may claim 16383² pixels.
    if w as usize * h as usize > MAX_PIXELS {
        return Err("the image is too large".into());
    }
    let mut buf = vec![0; decoder.output_buffer_size().ok_or("the image is too large")?];
    decoder.read_image(&mut buf).map_err(|e| e.to_string())?;
    if decoder.has_alpha() {
        return Ok((buf, w, h));
    }
    Ok((buf.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(), w, h))
}

/// Decodes a PNG to straight-alpha RGBA.
pub fn decode_png(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(bytes), png::Limits { bytes: MAX_PIXELS * 4 });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let size = reader.output_buffer_size().ok_or("the image is too large")?;
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width, info.height);
    if w as usize * h as usize > MAX_PIXELS {
        return Err("the image is too large".into());
    }
    let rows = buf.chunks_exact(info.line_size).take(h as usize);
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    for row in rows {
        let row = &row[..(w as usize * info.color_type.samples()).min(row.len())];
        match info.color_type {
            png::ColorType::Rgba => rgba.extend_from_slice(row),
            png::ColorType::Rgb => {
                row.as_chunks::<3>().0.iter().for_each(|p| rgba.extend_from_slice(&[p[0], p[1], p[2], 255]));
            }
            png::ColorType::GrayscaleAlpha => {
                row.as_chunks::<2>().0.iter().for_each(|p| rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]]));
            }
            png::ColorType::Grayscale => row.iter().for_each(|&g| rgba.extend_from_slice(&[g, g, g, 255])),
            png::ColorType::Indexed => return Err("unexpanded palette image".into()),
        }
    }
    if rgba.len() != w as usize * h as usize * 4 {
        return Err("truncated image data".into());
    }
    Ok((rgba, w, h))
}

/// Decodes a JPEG to RGBA, with its EXIF orientation (1 when absent).
fn decode_jpeg(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32, u8), String> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let side = (MAX_PIXELS as f64).sqrt() as usize * 2;
    let options =
        DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA).set_max_width(side).set_max_height(side);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().map_err(|e| e.to_string())?;
    let info = decoder.info().ok_or("missing image header")?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    if w as usize * h as usize > MAX_PIXELS {
        return Err("the image is too large".into());
    }
    let orientation = decoder.exif().map_or(1, |exif| exif_orientation(exif));
    let len = w as usize * h as usize * 4;
    let mut rgba = vec![0; decoder.output_buffer_size().ok_or("missing image header")?.max(len)];
    decoder.decode_into(&mut rgba).map_err(|e| e.to_string())?;
    rgba.truncate(len);
    Ok((rgba, w, h, orientation))
}

/// The orientation tag (1–8) of EXIF data starting at its TIFF header; 1 if
/// absent or malformed.
fn exif_orientation(exif: &[u8]) -> u8 {
    let big = match exif.get(..4) {
        Some(b"MM\0*") => true,
        Some(b"II*\0") => false,
        _ => return 1,
    };
    let u16_at = |at: usize| {
        exif.get(at..)?.first_chunk().map(|b| if big { u16::from_be_bytes(*b) } else { u16::from_le_bytes(*b) })
    };
    let u32_at = |at: usize| {
        exif.get(at..)?.first_chunk().map(|b| if big { u32::from_be_bytes(*b) } else { u32::from_le_bytes(*b) })
    };
    let Some(ifd) = u32_at(4).map(|o| o as usize) else {
        return 1;
    };
    let count = u16_at(ifd).unwrap_or(0);
    for i in 0..usize::from(count) {
        let entry = ifd + 2 + i * 12;
        if u16_at(entry) == Some(0x0112) {
            return u16_at(entry + 8).filter(|o| (1..=8).contains(o)).map_or(1, |o| o as u8);
        }
    }
    1
}

/// Scales `src` (`sw`×`sh` RGBA) to cover `dw`×`dh`, cropping the overflow
/// evenly, by averaging every source pixel under each target pixel (with
/// alpha weighting, so transparent edges do not darken).
pub fn cover(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = vec![0; dw as usize * dh as usize * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return out;
    }
    // Source pixels per target pixel, the same on both axes.
    let step = f64::from(sw) / f64::from(dw);
    let step = step.min(f64::from(sh) / f64::from(dh));
    let x0 = (f64::from(sw) - step * f64::from(dw)) * 0.5;
    let y0 = (f64::from(sh) - step * f64::from(dh)) * 0.5;
    let span = |start: f64, i: u32, limit: u32| {
        let a = ((start + step * f64::from(i)) as u32).min(limit - 1);
        let b = ((start + step * f64::from(i + 1)) as u32).clamp(a + 1, limit);
        a..b
    };
    for ty in 0..dh {
        let rows = span(y0, ty, sh);
        for tx in 0..dw {
            let cols = span(x0, tx, sw);
            let mut sum = [0u64; 4];
            for y in rows.clone() {
                let row = y as usize * sw as usize;
                for x in cols.clone() {
                    let p = &src[(row + x as usize) * 4..][..4];
                    let a = u64::from(p[3]);
                    sum[0] += u64::from(p[0]) * a;
                    sum[1] += u64::from(p[1]) * a;
                    sum[2] += u64::from(p[2]) * a;
                    sum[3] += a;
                }
            }
            let n = u64::from(rows.end - rows.start) * u64::from(cols.end - cols.start);
            let o = &mut out[(ty as usize * dw as usize + tx as usize) * 4..][..4];
            for c in 0..3 {
                if let Some(v) = sum[c].checked_div(sum[3]) {
                    o[c] = v as u8;
                }
            }
            o[3] = (sum[3] / n) as u8;
        }
    }
    out
}

/// The image at `path` as PNG bytes, for a character card: a PNG as it is,
/// a JPEG (upright) or WebP decoded and encoded as PNG. Slow: run it on a
/// worker.
///
/// # Errors
/// A human-readable reason: unreadable, too large, or not a PNG, JPEG or
/// WebP.
pub fn png_bytes(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let bytes = read(path)?;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok(bytes);
    }
    let (rgba, w, h, orientation) = decode(&bytes).map_err(|e| format!("the portrait: {e}"))?;
    let rgba = orient(rgba, w, h, orientation);
    let (w, h) = if orientation >= 5 { (h, w) } else { (w, h) };
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().and_then(|mut writer| writer.write_image_data(&rgba)).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Applies EXIF `orientation` to `src` (`w`×`h` RGBA). Orientations 5–8
/// return an `h`×`w` image.
fn orient(src: Vec<u8>, w: u32, h: u32, orientation: u8) -> Vec<u8> {
    if !(2..=8).contains(&orientation) {
        return src;
    }
    let (w, h) = (w as usize, h as usize);
    let swap = orientation >= 5;
    let out_w = if swap { h } else { w };
    let mut out = vec![0; src.len()];
    for y in 0..h {
        for x in 0..w {
            // Where source pixel (x, y) lands in the output.
            let (ox, oy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                _ => (y, w - 1 - x),
            };
            let from = (y * w + x) * 4;
            let to = (oy * out_w + ox) * 4;
            out[to..to + 4].copy_from_slice(&src[from..from + 4]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, pixels: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().unwrap().write_image_data(pixels).unwrap();
        out
    }

    /// The one thumbnail of `key`.
    fn thumbnail(key: &ImageKey) -> Result<Vec<u8>, String> {
        let mut made = Err("nothing was made".to_owned());
        thumbnails((key.path.clone(), vec![(key.w, key.h)]), |_, pixels| made = pixels);
        made
    }

    #[test]
    fn decodes_crops_and_rejects() {
        let dir = std::env::temp_dir().join(format!("openrp-thumb-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        // 4×2: left half red, right half blue.
        let red_blue: Vec<u8> = (0..8).flat_map(|i| if i % 4 < 2 { [255, 0, 0] } else { [0, 0, 255] }).collect();
        let path = dir.join("a.png");
        fs::write(&path, png(4, 2, &red_blue)).unwrap();
        let key = |w, h| ImageKey { path: path.to_string_lossy().into_owned(), w, h };

        // Covering 2×2 keeps the middle: half red, half blue.
        let square = thumbnail(&key(2, 2)).unwrap();
        assert_eq!(&square[..4], [255, 0, 0, 255]);
        assert_eq!(&square[4..8], [0, 0, 255, 255]);
        // Upscaling repeats pixels.
        assert_eq!(thumbnail(&key(8, 4)).unwrap().len(), 8 * 4 * 4);

        fs::write(&path, b"\x89PNG\r\n\x1a\ngarbage").unwrap();
        assert!(thumbnail(&key(2, 2)).is_err());
        fs::write(&path, [0xFF, 0xD8, 0xFF, 0x00, 0x01]).unwrap();
        assert!(thumbnail(&key(2, 2)).is_err());
        fs::write(&path, b"GIF89a").unwrap();
        assert!(thumbnail(&key(2, 2)).is_err());
        fs::write(&path, b"RIFF\0\0\0\0WEBPgarbage").unwrap();
        assert!(thumbnail(&key(2, 2)).is_err());

        // A lossless WebP decodes like the PNG, and exports as a PNG.
        let mut webp = Vec::new();
        image_webp::WebPEncoder::new(&mut webp).encode(&red_blue, 4, 2, image_webp::ColorType::Rgb8).unwrap();
        fs::write(&path, &webp).unwrap();
        let square = thumbnail(&key(2, 2)).unwrap();
        assert_eq!(&square[..8], [255, 0, 0, 255, 0, 0, 255, 255]);
        assert!(png_bytes(&path).unwrap().starts_with(b"\x89PNG"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn transparent_pixels_do_not_darken() {
        // Top row opaque white, bottom row transparent black.
        let src = [[255u8; 8], [0; 8]].concat();
        assert_eq!(cover(&src, 2, 2, 1, 1), [255, 255, 255, 127]);
    }

    #[test]
    fn exif_orientation_is_bounded_and_applied() {
        // Little-endian TIFF header, IFD at 8 with one orientation entry = 6.
        let mut exif = b"II*\0\x08\0\0\0\x01\0".to_vec();
        exif.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0]);
        assert_eq!(exif_orientation(&exif), 6);
        assert_eq!(exif_orientation(&exif[..12]), 1, "truncated data is ignored");
        assert_eq!(exif_orientation(b"MM\0*\xFF\xFF\xFF\xFF"), 1);

        // A 2×1 image (A, B) rotated by 6 (90° clockwise) becomes 1×2: A over B.
        let (a, b) = ([1, 1, 1, 1], [2, 2, 2, 2]);
        let rotated = orient([a, b].concat(), 2, 1, 6);
        assert_eq!(rotated, [a, b].concat());
        // Orientation 8 (90° counter-clockwise): B over A.
        assert_eq!(orient([a, b].concat(), 2, 1, 8), [b, a].concat());
    }

    #[test]
    fn a_picture_past_the_largest_thumbnail_keeps_its_shape() {
        assert_eq!(thumb_size(300.0, 132.0), (300, 132), "drawn as it is");
        assert_eq!(thumb_size(0.0, 0.0), (1, 1));
        // The opening of a story at 300 %: 1140 by 636 pixels.
        let (w, h) = thumb_size(1140.0, 636.0);
        assert_eq!((w, h), (MAX_THUMB, 571));
        let mut atlas = ImageAtlas::default();
        assert_eq!(atlas.lookup("x", (w, h)), Lookup::Loading, "decoded, not refused");
    }

    #[test]
    fn atlas_queues_each_miss_once_and_fades_it_in() {
        let mut atlas = ImageAtlas::default();
        assert_eq!(atlas.lookup("x", (2, 2)), Lookup::Loading);
        assert_eq!(atlas.lookup("x", (2, 2)), Lookup::Loading);
        assert_eq!(atlas.lookup("x", (3, 3)), Lookup::Loading);
        assert_eq!(atlas.take_wanted(), [("x".to_owned(), vec![(2, 2), (3, 3)])], "one file, decoded once");
        assert!(atlas.take_wanted().is_empty());
        atlas.insert(ImageKey { path: "x".into(), w: 2, h: 2 }, Ok(vec![0; 16]));
        assert_eq!(atlas.uploads.len(), 1);
        // It fades in from the first frame that draws it, however late that is.
        atlas.now = 5.0;
        assert!(matches!(atlas.lookup("x", (2, 2)), Lookup::Ready { seen: 0.0, .. }) && atlas.fading);
        atlas.next_frame();
        atlas.now = 6.0;
        assert!(matches!(atlas.lookup("x", (2, 2)), Lookup::Ready { seen: 1.0, .. }) && !atlas.fading);
        atlas.insert(ImageKey { path: "y".into(), w: 2, h: 2 }, Err("bad".into()));
        assert_eq!(atlas.lookup("y", (2, 2)), Lookup::Failed);
    }
}
