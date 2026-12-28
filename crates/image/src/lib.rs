//! Reads and writes pictures: PNG, JPEG, GIF, WebP, AVIF, BMP and ICO.

mod avif;
mod bmp;
mod gif;
mod jpeg;
mod jpeg_write;
mod measure;
mod png;
mod vp8;
mod vp8_write;
mod vp8l;
mod waves;
mod webp;
mod wide;

pub use wide::wide;

pub use jpeg_write::write_jpeg;
pub use measure::measure;
pub use png::write_png;
pub use webp::write_webp;

use std::sync::Arc;
use video::{Colours, Depths, finish_deep};

/// The most pixels a picture may have.
const MOST_PIXELS: u64 = 1 << 28;
/// The most pixels all frames of a picture may have together.
const MOST_FRAMES_PIXELS: u64 = 1 << 29;
/// The most pixels a picture with more than 8 bits may have.
const MOST_DEEP_PIXELS: u64 = MOST_PIXELS / 4;

/// A color with red, green, blue and alpha, where the others are not
/// multiplied by alpha.
pub type Pixel = [u8; 4];

/// Pixels in rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bitmap {
    /// Pixels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// The pixels.
    pub pixels: Vec<Pixel>,
}

impl Bitmap {
    /// Makes a bitmap that is all of one color.
    ///
    /// # Errors
    ///
    /// Fails when it would be too large or empty.
    pub fn new(width: u32, height: u32, pixel: Pixel) -> Result<Bitmap, Broken> {
        let count = u64::from(width) * u64::from(height);
        if count == 0 || count > MOST_PIXELS {
            return Err(Broken("the size is not possible"));
        }
        Ok(Bitmap {
            width,
            height,
            pixels: vec![pixel; count as usize],
        })
    }

    /// Returns a row.
    pub fn row(&self, y: u32) -> &[Pixel] {
        let from = y as usize * self.width as usize;
        &self.pixels[from..from + self.width as usize]
    }

    /// Reports whether no pixel lets anything through.
    pub fn is_opaque(&self) -> bool {
        are_opaque(&self.pixels)
    }
}

/// Reports whether no pixel lets anything shine through.
pub fn are_opaque(pixels: &[[u8; 4]]) -> bool {
    let mut parts = pixels.chunks(1024);
    parts.all(|part| {
        let least = part.iter().fold([255; 4], |least: [u8; 4], pixel| {
            std::array::from_fn(|at| least[at] & pixel[at])
        });
        least[3] == 255
    })
}

/// A frame of a picture, as it is shown.
#[derive(Clone, Debug)]
pub struct Frame {
    /// The whole picture at that time.
    pub bitmap: Arc<Bitmap>,
    /// How long it is shown, in milliseconds.
    pub duration: u32,
}

/// A picture.
#[derive(Clone, Debug)]
pub struct Picture {
    /// The frames. There is at least one.
    pub frames: Vec<Frame>,
    /// How often the frames are shown; 0 stands for forever.
    pub loops: u32,
    /// How the picture is turned, as EXIF numbers it from 1 to 8.
    pub orientation: u8,
}

impl Picture {
    /// Makes a picture that does not move.
    fn still(bitmap: Bitmap) -> Picture {
        Picture {
            frames: vec![Frame {
                bitmap: Arc::new(bitmap),
                duration: 0,
            }],
            loops: 1,
            orientation: 1,
        }
    }

    /// Returns the first frame.
    pub fn first(&self) -> &Arc<Bitmap> {
        &self.frames[0].bitmap
    }

    /// Takes the first frame.
    pub fn into_first(mut self) -> Bitmap {
        let first = self.frames.swap_remove(0).bitmap;
        Arc::try_unwrap(first).unwrap_or_else(|shared| (*shared).clone())
    }

    /// Returns the size.
    pub fn size(&self) -> (u32, u32) {
        (self.first().width, self.first().height)
    }

    /// Turns all frames the way the picture says, so that none is turned
    /// anymore.
    pub fn turn(&mut self) {
        let how = std::mem::replace(&mut self.orientation, 1);
        if !(2..=8).contains(&how) {
            return;
        }
        for frame in &mut self.frames {
            frame.bitmap = Arc::new(turned(&frame.bitmap, how));
        }
    }
}

/// Returns a bitmap that was turned as EXIF numbers it.
fn turned(bitmap: &Bitmap, how: u8) -> Bitmap {
    let (width, height) = (bitmap.width, bitmap.height);
    let (across, down) = if how >= 5 {
        (height, width)
    } else {
        (width, height)
    };
    let mut pixels = Vec::with_capacity(bitmap.pixels.len());
    for y in 0..down {
        for x in 0..across {
            let (from_x, from_y) = match how {
                2 => (width - 1 - x, y),
                3 => (width - 1 - x, height - 1 - y),
                4 => (x, height - 1 - y),
                5 => (y, x),
                6 => (y, height - 1 - x),
                7 => (width - 1 - y, height - 1 - x),
                _ => (width - 1 - y, x),
            };
            pixels.push(bitmap.pixels[from_y as usize * width as usize + from_x as usize]);
        }
    }
    Bitmap {
        width: across,
        height: down,
        pixels,
    }
}

/// Why a picture cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken(pub &'static str);

/// A format of pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Portable Network Graphics.
    Png,
    /// JPEG.
    Jpeg,
    /// Graphics Interchange Format.
    Gif,
    /// WebP.
    Webp,
    /// AV1 Image File Format.
    Avif,
    /// Windows bitmap.
    Bmp,
    /// Windows icon or cursor.
    Ico,
}

impl Kind {
    /// Finds out the format by the first bytes.
    pub fn of(data: &[u8]) -> Option<Kind> {
        match data {
            [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some(Kind::Png),
            [0xff, 0xd8, 0xff, ..] => Some(Kind::Jpeg),
            [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some(Kind::Gif),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Kind::Webp),
            [b'B', b'M', ..] => Some(Kind::Bmp),
            [0, 0, 1 | 2, 0, ..] => Some(Kind::Ico),
            data if avif::is_avif(data) => Some(Kind::Avif),
            _ => None,
        }
    }

    /// Returns the type.
    pub fn mime(self) -> &'static str {
        match self {
            Kind::Png => "image/png",
            Kind::Jpeg => "image/jpeg",
            Kind::Gif => "image/gif",
            Kind::Webp => "image/webp",
            Kind::Avif => "image/avif",
            Kind::Bmp => "image/bmp",
            Kind::Ico => "image/x-icon",
        }
    }
}

/// Reads a picture.
///
/// # Errors
///
/// Fails when the format is not known or nothing of the picture can be shown.
pub fn read(data: &[u8]) -> Result<Picture, Broken> {
    read_small(data, 0)
}

/// Returns the samples of a file with a single picture of brightness and colour,
/// as they were stored, unless parts of it can be seen through. It is not turned.
pub fn samples(data: &[u8]) -> Option<video::Frame> {
    match Kind::of(data)? {
        Kind::Jpeg => jpeg::samples(data),
        Kind::Webp => webp::samples(data),
        Kind::Avif => avif::samples(data),
        _ => None,
    }
}

/// Which colours the numbers of a [`Deep`] picture are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    /// Those of the file, whatever they mean.
    Own,
    /// Those of sRGB.
    Srgb,
    /// Those of Display P3.
    DisplayP3,
}

/// A picture with more than 8 bits for each part of a pixel.
#[derive(Clone, Debug, PartialEq)]
pub struct Deep {
    /// Pixels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// Red, green, blue and alpha, where the others are not multiplied by
    /// alpha. Those from 0 to 1 are shown by common displays; brighter or
    /// stronger colours lie outside.
    pub pixels: Vec<[f32; 4]>,
}

impl Deep {
    /// Turns the pixels into those of some space.
    fn finish(&mut self, colours: Option<Colours>, space: Space) {
        let is_wide = space == Space::DisplayP3;
        let own = colours.filter(|_| space != Space::Own);
        let own = own.and_then(|colours| Depths::new(colours, is_wide));
        let depths = match own {
            None if is_wide => Depths::new(Colours::SRGB, true),
            own => own,
        };
        finish_deep(&mut self.pixels, depths.as_ref());
    }
}

/// Reads the first picture of a file with all its bits. Returns nothing if
/// it has no more than 8 of them, is damaged, or is of a kind that Chrome shows
/// with 8 bits only, such as pictures that are turned or gray PNG files.
pub fn read_deep(data: &[u8], space: Space) -> Option<Deep> {
    match Kind::of(data)? {
        Kind::Png => png::read_deep(data, space),
        Kind::Avif => avif::read_deep(data, space),
        _ => None,
    }
}

/// Reads a picture that is going to be shown at least `1 << shift` times
/// smaller than it is. It may come out that much smaller, each pixel an average, but only by
/// powers of two and only if that saves work.
///
/// # Errors
///
/// Fails when the format is not known or nothing of the picture can be shown.
pub fn read_small(data: &[u8], shift: u32) -> Result<Picture, Broken> {
    match Kind::of(data).ok_or(Broken("the format is not known"))? {
        Kind::Png => png::read(data),
        Kind::Jpeg => jpeg::read(data, shift),
        Kind::Gif => gif::read(data),
        Kind::Webp => webp::read(data),
        Kind::Avif => avif::read(data),
        Kind::Bmp => bmp::read(data),
        Kind::Ico => bmp::read_icon(data),
    }
}

/// Puts one color over another. Neither is multiplied by its alpha.
#[inline]
fn over(top: Pixel, below: Pixel) -> Pixel {
    if top[3] == 255 || below[3] == 0 {
        return top;
    }
    if top[3] == 0 {
        return below;
    }
    let (high, low) = (u32::from(top[3]), u32::from(below[3]));
    let rest = low * (255 - high);
    let alpha = high * 255 + rest;
    let mix = |at: usize| {
        let sum = u32::from(top[at]) * high * 255 + u32::from(below[at]) * rest;
        ((sum + alpha / 2) / alpha) as u8
    };
    [mix(0), mix(1), mix(2), ((alpha + 127) / 255) as u8]
}

/// Counts the pixels of all frames.
struct Budget(u64);

impl Budget {
    /// Takes the pixels of another frame.
    ///
    /// # Errors
    ///
    /// Fails when there are too many.
    fn take(&mut self, width: u32, height: u32) -> Result<(), Broken> {
        self.0 += u64::from(width) * u64::from(height);
        if self.0 > MOST_FRAMES_PIXELS {
            return Err(Broken("there are too many frames"));
        }
        Ok(())
    }
}
