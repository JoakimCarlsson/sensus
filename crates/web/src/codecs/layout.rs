//! How the pixels of a picture lie in memory.

use crate::web::Web;
use js::value::Value;
use video::Layout;

/// A part of a picture: left, top, width and height.
pub type Rect = [u32; 4];

/// The most pixels a side may have.
const LONGEST: u32 = (1 << 15) - 1;
/// The most pixels a picture may have.
const MOST: u64 = 1 << 28;

/// The planes of a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Brightness, blue and red, each in a plane.
    Apart(Layout),
    /// Brightness in a plane, blue and red together in another one.
    Paired,
    /// Red, green and blue together, or blue first.
    Packed {
        /// Whether blue comes first.
        is_blue_first: bool,
    },
}

/// A pixel format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    /// The planes.
    pub kind: Kind,
    /// The bits of a sample.
    pub depth: u8,
    /// Whether it says how opaque pixels are.
    pub has_alpha: bool,
}

/// How a plane is made up.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    /// How many pixels in a row share a sample.
    pub across: u32,
    /// How many rows share samples.
    pub down: u32,
    /// How many bytes stand for those pixels.
    pub size: usize,
}

/// Where a plane is in memory.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    /// The first byte.
    pub offset: usize,
    /// How many bytes lie between the starts of two rows.
    pub stride: usize,
    /// How many rows there are.
    pub rows: usize,
    /// How many bytes of a row are used.
    pub width: usize,
    /// How many bytes of a row of the whole plane come before.
    pub left: usize,
    /// How many rows of the whole plane come before.
    pub top: usize,
}

impl Format {
    /// Returns the format of red, green and blue.
    pub fn packed(is_blue_first: bool, has_alpha: bool) -> Format {
        Format {
            kind: Kind::Packed { is_blue_first },
            depth: 8,
            has_alpha,
        }
    }

    /// Finds the format with a name.
    pub fn named(name: &str) -> Option<Format> {
        match name {
            "RGBA" | "RGBX" => return Some(Format::packed(false, name == "RGBA")),
            "BGRA" | "BGRX" => return Some(Format::packed(true, name == "BGRA")),
            "NV12" => {
                return Some(Format {
                    kind: Kind::Paired,
                    depth: 8,
                    has_alpha: false,
                });
            }
            _ => {}
        }
        let layout = match name.get(..4)? {
            "I420" => Layout::Half,
            "I422" => Layout::HalfWide,
            "I444" => Layout::Full,
            _ => return None,
        };
        let rest = &name[4..];
        let depth = match rest.trim_start_matches('A') {
            "" => 8,
            "P10" => 10,
            "P12" => 12,
            _ => return None,
        };
        Some(Format {
            kind: Kind::Apart(layout),
            depth,
            has_alpha: rest.starts_with('A'),
        })
    }

    /// Returns its name.
    pub fn name(self) -> String {
        let first = match self.kind {
            Kind::Paired => "NV12",
            Kind::Packed { is_blue_first } => {
                let names = [["RGBX", "RGBA"], ["BGRX", "BGRA"]];
                return names[usize::from(is_blue_first)][usize::from(self.has_alpha)].to_owned();
            }
            Kind::Apart(Layout::Full) => "I444",
            Kind::Apart(Layout::HalfWide) => "I422",
            Kind::Apart(_) => "I420",
        };
        let alpha = if self.has_alpha { "A" } else { "" };
        match self.depth {
            8 => format!("{first}{alpha}"),
            depth => format!("{first}{alpha}P{depth}"),
        }
    }

    /// Reports whether it is one of red, green and blue.
    pub fn is_packed(self) -> bool {
        matches!(self.kind, Kind::Packed { .. })
    }

    /// Returns its planes.
    pub fn shapes(self) -> Vec<Shape> {
        let size = if self.depth > 8 { 2 } else { 1 };
        let whole = Shape {
            across: 1,
            down: 1,
            size,
        };
        match self.kind {
            Kind::Packed { .. } => vec![Shape { size: 4, ..whole }],
            Kind::Paired => {
                let colors = Shape {
                    across: 2,
                    down: 2,
                    size: 2,
                };
                vec![whole, colors]
            }
            Kind::Apart(layout) => {
                let (across, down) = layout.shifts();
                let colors = Shape {
                    across: 1 << across,
                    down: 1 << down,
                    size,
                };
                let mut all = vec![whole, colors, colors];
                all.extend(self.has_alpha.then_some(whole));
                all
            }
        }
    }

    /// Returns a size that whole samples of all planes fill.
    pub fn rounded(self, (width, height): (u32, u32)) -> (u32, u32) {
        let shapes = self.shapes();
        let across = shapes.iter().map(|own| own.across).max().unwrap_or(1);
        let down = shapes.iter().map(|own| own.down).max().unwrap_or(1);
        (
            width.next_multiple_of(across),
            height.next_multiple_of(down),
        )
    }

    /// Returns where the planes of a part of a picture are in memory, and how
    /// many bytes they need. They follow each other unless a program says where
    /// they are, as the first byte and the bytes between rows of each.
    ///
    /// # Errors
    ///
    /// Tells why the program is wrong.
    pub fn arrange(
        self,
        [left, top, width, height]: Rect,
        given: Option<&[(u32, u32)]>,
    ) -> Result<(Vec<Place>, usize), String> {
        let shapes = self.shapes();
        if let Some(given) = given
            && given.len() != shapes.len()
        {
            return Err(format!(
                "Invalid layout. Expected {} planes, found {}.",
                shapes.len(),
                given.len()
            ));
        }
        let mut places: Vec<Place> = Vec::with_capacity(shapes.len());
        let mut size = 0;
        for (at, shape) in shapes.iter().enumerate() {
            let mut own = Place {
                offset: size,
                stride: width.div_ceil(shape.across) as usize * shape.size,
                rows: height.div_ceil(shape.down) as usize,
                width: width.div_ceil(shape.across) as usize * shape.size,
                left: (left / shape.across) as usize * shape.size,
                top: (top / shape.down) as usize,
            };
            if let Some(given) = given {
                let (offset, stride) = given[at];
                if (stride as usize) < own.width {
                    return Err(format!(
                        "Invalid layout. Expected plane {at} to have stride at least {}, found \
                         {stride}.",
                        own.width
                    ));
                }
                (own.offset, own.stride) = (offset as usize, stride as usize);
            }
            let end = own.offset + own.stride * own.rows;
            if end > u32::MAX as usize {
                return Err(format!(
                    "Invalid layout. Plane {at} with offset {} and stride {} exceeds \
                     implementation limit.",
                    own.offset, own.stride
                ));
            }
            let overlaps = |other: &Place| {
                own.offset < other.offset + other.stride * other.rows && other.offset < end
            };
            if let Some(other) = places.iter().position(overlaps) {
                return Err(format!(
                    "Invalid layout. Plane {at} overlaps with plane {other}."
                ));
            }
            size = size.max(end);
            places.push(own);
        }
        Ok((places, size))
    }

    /// Looks whether a part of a picture starts with whole samples.
    ///
    /// # Errors
    ///
    /// Tells where it does not. `what` is the name of the part.
    pub fn check(self, [left, top, ..]: Rect, what: &str) -> Result<(), String> {
        for (at, shape) in self.shapes().iter().enumerate() {
            for (name, own, share) in [("x", left, shape.across), ("y", top, shape.down)] {
                if !own.is_multiple_of(share) {
                    return Err(format!(
                        "Invalid {what}. {name} is not sample-aligned in plane {at}."
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Looks whether a picture can have a size.
///
/// # Errors
///
/// Tells why not.
pub fn check_size(width: u32, height: u32) -> Result<(), String> {
    for (name, own) in [("codedWidth", width), ("codedHeight", height)] {
        if own == 0 {
            return Err(format!("{name} must be nonzero."));
        }
    }
    let count = u64::from(width) * u64::from(height);
    match width > LONGEST || height > LONGEST || count > MOST {
        true => Err(format!(
            "Coded size {width} x {height} exceeds implementation limit."
        )),
        false => Ok(()),
    }
}

/// Reads a part of a picture of some size from a dictionary. Its name is
/// `what`.
///
/// # Errors
///
/// Tells why it is none.
pub fn read_rect(
    web: &Web,
    given: Value,
    (width, height): (u32, u32),
    what: &str,
) -> Result<Rect, String> {
    let mut made = [0; 4];
    for (own, name) in made.iter_mut().zip(["x", "y", "width", "height"]) {
        let number = web.field(given, name).as_number().unwrap_or(0.0);
        if !number.is_finite() {
            return Err(format!("Invalid {what}. {name} must be finite."));
        }
        if number < 0.0 {
            return Err(format!("Invalid {what}. {name} cannot be negative."));
        }
        *own = number as u32;
        if *own == 0 && name.len() > 1 {
            return Err(format!("Invalid {what}. {name} must be nonzero."));
        }
    }
    let ends = [
        ("right", made[0], made[2], "codedWidth", width),
        ("bottom", made[1], made[3], "codedHeight", height),
    ];
    for (name, start, size, side, most) in ends {
        let end = u64::from(start) + u64::from(size);
        if end > u64::from(most) {
            return Err(format!(
                "Invalid {what}. {name} {end} exceeds {side} {most}."
            ));
        }
    }
    Ok(made)
}

/// Reads where a program wants planes to be, if it says so.
pub fn read_places(web: &Web, options: Value) -> Option<Vec<(u32, u32)>> {
    let list = web.field(options, "layout").as_object()?;
    let number = |own: Value, name: &str| web.field(own, name).as_number().unwrap_or(0.0) as u32;
    let places = list.dense().iter();
    Some(
        places
            .map(|own| (number(*own, "offset"), number(*own, "stride")))
            .collect(),
    )
}
