//! The pixels of a `VideoFrame`, which copies of it share.

use super::color::ColorSpace;
use super::layout::{Format, Kind, Place, Rect};
use paint::Surface;
use std::sync::Arc;
use video::{Frame, Layout, Plane, Samples};

/// The pixels of a picture. Rows of planes follow each other at once.
pub struct Store {
    /// How the pixels lie in memory.
    pub format: Format,
    /// The size of what is there.
    size: (u32, u32),
    /// The planes with the bytes of a row.
    planes: Vec<(Vec<u8>, usize)>,
    /// Whether colours are multiplied by alpha.
    is_multiplied: bool,
}

impl Store {
    /// Takes a part of pixels of a program, whose planes are at some places. The
    /// bytes must be there.
    pub fn read(format: Format, bytes: &[u8], whole: &[Place], part: Rect) -> Store {
        let shapes = format.shapes();
        let planes = whole.iter().zip(shapes).map(|(place, shape)| {
            let width = part[2].div_ceil(shape.across) as usize * shape.size;
            let left = (part[0] / shape.across) as usize * shape.size;
            let top = (part[1] / shape.down) as usize;
            let rows = part[3].div_ceil(shape.down) as usize;
            let mut plane = Vec::with_capacity(width * rows);
            for row in top..top + rows {
                let start = place.offset + row * place.stride + left;
                plane.extend_from_slice(&bytes[start..start + width]);
            }
            (plane, width)
        });
        Store {
            format,
            size: (part[2], part[3]),
            planes: planes.collect(),
            is_multiplied: false,
        }
    }

    /// Takes the pixels of a surface.
    pub fn of_surface(surface: &Surface, has_alpha: bool) -> Store {
        let swapped = surface
            .pixels
            .iter()
            .flat_map(|[red, green, blue, alpha]| [*blue, *green, *red, *alpha]);
        Store {
            format: Format::packed(true, has_alpha),
            size: (surface.width, surface.height),
            planes: vec![(swapped.collect(), surface.width as usize * 4)],
            is_multiplied: true,
        }
    }

    /// Takes the pixels of a picture that was decoded, whose colours are not
    /// multiplied by alpha.
    pub fn of_bitmap(bitmap: &image::Bitmap) -> Store {
        let swapped = bitmap
            .pixels
            .iter()
            .flat_map(|[red, green, blue, alpha]| [*blue, *green, *red, *alpha]);
        Store {
            format: Format::packed(true, !bitmap.is_opaque()),
            size: (bitmap.width, bitmap.height),
            planes: vec![(swapped.collect(), bitmap.width as usize * 4)],
            is_multiplied: false,
        }
    }

    /// Takes the samples of a picture of a video. One without colours gets some
    /// that are gray.
    pub fn of_frame(frame: &Frame) -> Store {
        let layout = match frame.layout {
            Layout::Gray => Layout::Half,
            other => other,
        };
        let format = Format {
            kind: Kind::Apart(layout),
            depth: if frame.depth > 10 {
                12
            } else {
                frame.depth.max(8)
            },
            has_alpha: false,
        };
        let gray = (128u16 << (format.depth - 8)).to_le_bytes();
        let planes = format.shapes().into_iter().enumerate().map(|(at, shape)| {
            let count = frame.width.div_ceil(shape.across) as usize;
            let rows = frame.height.div_ceil(shape.down) as usize;
            let width = count * shape.size;
            let Some(plane) = frame.planes.get(at) else {
                let sample = &gray[..shape.size];
                return (sample.repeat(count * rows), width);
            };
            (rows_of(plane, count, rows, shape.size), width)
        });
        Store {
            planes: planes.collect(),
            format,
            size: (frame.width, frame.height),
            is_multiplied: false,
        }
    }

    /// Returns a row of a plane, or the last one if there are fewer.
    fn row(&self, plane: usize, row: usize) -> &[u8] {
        let (bytes, width) = &self.planes[plane];
        let last = (bytes.len() / (*width).max(1)).saturating_sub(1);
        let start = row.min(last) * width;
        bytes.get(start..start + width).unwrap_or_default()
    }

    /// Returns the bytes of a row of a plane from one on. Those behind the end
    /// are zero.
    pub fn part(&self, plane: usize, row: usize, left: usize, width: usize) -> Vec<u8> {
        let row = self.row(plane, row);
        let mut made = row.get(left.min(row.len())..).unwrap_or_default().to_vec();
        made.resize(width, 0);
        made
    }

    /// Returns a plane of a part as samples.
    fn plane(&self, at: usize, part: Rect) -> Plane {
        let shape = self.format.shapes()[at];
        let width = part[2].div_ceil(shape.across) as usize * shape.size;
        let rows = part[3].div_ceil(shape.down) as usize;
        let left = (part[0] / shape.across) as usize * shape.size;
        let top = (part[1] / shape.down) as usize;
        let bytes = (top..top + rows).flat_map(|row| self.part(at, row, left, width));
        let bytes: Vec<u8> = bytes.collect();
        let is_deep = self.format.depth > 8;
        let most = (1u16 << self.format.depth.min(15)) - 1;
        let word = |own: &[u8; 2]| u16::from_le_bytes(*own).min(most);
        Plane {
            stride: width / if is_deep { 2 } else { 1 },
            samples: match is_deep {
                true => Samples::Words(bytes.as_chunks::<2>().0.iter().map(word).collect()),
                false => Samples::Bytes(bytes),
            },
        }
    }

    /// Returns the samples of a part of a picture of brightness and colour.
    fn frame(&self, part: Rect, color: &ColorSpace) -> Frame {
        let (layout, planes) = match self.format.kind {
            Kind::Apart(layout) => (layout, (0..3).map(|at| self.plane(at, part)).collect()),
            _ => {
                let pairs = self.plane(1, part);
                let Samples::Bytes(bytes) = &pairs.samples else {
                    unreachable!("it has 8 bits");
                };
                let every = |from: usize| Plane {
                    samples: Samples::Bytes(bytes.iter().skip(from).step_by(2).copied().collect()),
                    stride: pairs.stride / 2,
                };
                let planes = vec![self.plane(0, part), every(0), every(1)];
                (Layout::Half, planes)
            }
        };
        Frame {
            width: part[2],
            height: part[3],
            depth: self.format.depth,
            layout,
            meaning: color.meaning(),
            planes,
            time: 0,
        }
    }

    /// Returns the pixels of a part as red, green, blue and alpha, and whether
    /// colours are multiplied by that. Alpha can be left out.
    pub fn pixels(&self, part: Rect, color: &ColorSpace, keeps_alpha: bool) -> Pixels {
        let has_alpha = self.format.has_alpha && keeps_alpha;
        let [left, top, width, height] = part;
        if let Kind::Packed { is_blue_first } = self.format.kind {
            let mut pixels = Vec::with_capacity(width as usize * height as usize);
            let is_mixed = self.is_multiplied && !has_alpha;
            for row in top..top + height {
                let row = self.part(0, row as usize, left as usize * 4, width as usize * 4);
                pixels.extend(row.as_chunks::<4>().0.iter().map(|own| {
                    let own = if is_blue_first {
                        [own[2], own[1], own[0], own[3]]
                    } else {
                        *own
                    };
                    let own = if is_mixed && self.format.has_alpha {
                        paint::unpremultiply(own)
                    } else {
                        own
                    };
                    let alpha = if has_alpha { own[3] } else { 255 };
                    [own[0], own[1], own[2], alpha]
                }));
            }
            return Pixels {
                list: pixels,
                is_multiplied: self.is_multiplied && has_alpha,
            };
        }
        let mut pixels = self.frame(part, color).to_rgba();
        if has_alpha {
            let shift = self.format.depth - 8;
            let alpha = match self.plane(3, part).samples {
                Samples::Bytes(bytes) => bytes,
                Samples::Words(words) => words.iter().map(|own| (own >> shift) as u8).collect(),
            };
            for (pixel, alpha) in pixels.iter_mut().zip(alpha) {
                pixel[3] = alpha;
            }
        }
        Pixels {
            list: pixels,
            is_multiplied: false,
        }
    }

    /// Returns the size of what is there.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }
}

/// Pixels as red, green, blue and alpha.
pub struct Pixels {
    /// The pixels.
    pub list: Vec<[u8; 4]>,
    /// Whether colours are multiplied by alpha.
    pub is_multiplied: bool,
}

/// Returns the first samples of the rows of a plane as bytes.
fn rows_of(plane: &Plane, count: usize, rows: usize, size: usize) -> Vec<u8> {
    let mut made = Vec::with_capacity(count * rows * size);
    for row in 0..rows {
        let start = row * plane.stride;
        match &plane.samples {
            Samples::Bytes(bytes) => {
                let row = bytes.get(start..).unwrap_or_default();
                made.extend_from_slice(&row[..count.min(row.len())]);
            }
            Samples::Words(words) => {
                let row = words.get(start..).unwrap_or_default();
                let row = &row[..count.min(row.len())];
                made.extend(row.iter().flat_map(|own| own.to_le_bytes()));
            }
        }
        made.resize((row + 1) * count * size, 0);
    }
    made
}

/// Shares the samples of a decoded picture.
pub fn shared(frame: &Frame) -> Arc<Store> {
    Arc::new(Store::of_frame(frame))
}
