//! Reads and writes pictures: PNG, JPEG, GIF, WebP, AVIF, BMP and ICO.

mod avif;
mod bmp;
mod gif;
mod jpeg;
mod jpeg_write;
mod measure;
mod png;
mod reel;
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
pub use reel::Reel;
pub use webp::write_webp;

use video::{Colours, Depths, finish_deep};

/// The most pixels a picture may have.
const MOST_PIXELS: u64 = 1 << 28;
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

/// A picture, or the first frame of one that moves.
#[derive(Clone, Debug)]
pub struct Picture {
    /// The pixels.
    pub bitmap: Bitmap,
    /// How the picture is turned, as EXIF numbers it from 1 to 8.
    pub orientation: u8,
}

impl Picture {
    /// Makes a picture that is not turned.
    fn still(bitmap: Bitmap) -> Picture {
        Picture {
            bitmap,
            orientation: 1,
        }
    }

    /// Returns the size.
    pub fn size(&self) -> (u32, u32) {
        (self.bitmap.width, self.bitmap.height)
    }

    /// Turns the pixels the way the picture says, so that it is not turned
    /// anymore.
    pub fn turn(&mut self) {
        let how = std::mem::replace(&mut self.orientation, 1);
        if (2..=8).contains(&how) {
            self.bitmap = turned(&self.bitmap, how);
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

/// Reads a picture, of one that moves the first frame.
///
/// # Errors
///
/// Fails when the format is not known or nothing of the picture can be shown.
pub fn read(data: &[u8]) -> Result<Picture, Broken> {
    read_small(data, 0)
}

/// Reads the single picture of an AVIF file that may have frames beside it.
///
/// # Errors
///
/// Fails when there is none or it cannot be shown.
pub fn read_item(data: &[u8]) -> Result<Picture, Broken> {
    avif::read_item(data)
}

/// Reports whether nothing is missing at the end of a file with a single
/// picture, as far as its format says.
pub fn is_whole(data: &[u8]) -> bool {
    match Kind::of(data) {
        Some(Kind::Png) => png::is_whole(data),
        Some(Kind::Webp) => !webp::is_cut(data),
        _ => true,
    }
}

/// Reports whether an AVIF file has a single picture, maybe beside frames.
pub fn has_item(data: &[u8]) -> bool {
    avif::is_avif(data) && avif::has_item(data)
}

/// Returns the samples of the single picture of brightness and colour of a file,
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

/// Reads the first picture of a PNG file with its numbers as they are, whatever
/// the file says about its colours. Returns nothing if it says nothing or is
/// damaged.
pub fn read_plain(data: &[u8]) -> Option<Picture> {
    match Kind::of(data)? {
        Kind::Png => png::read(&png::without_colours(data)?).ok(),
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
