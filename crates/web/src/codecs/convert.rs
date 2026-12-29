//! Samples of sound in the ways programs can have them.

/// How a sample is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    /// A number from 0 to 255 around 128.
    U8,
    /// A number of 16 bits.
    S16,
    /// A number of 32 bits.
    S32,
    /// A fraction of 32 bits.
    F32,
}

/// The names of all formats, with whether each channel has a plane of its own.
const NAMES: [(&str, Sample, bool); 8] = [
    ("u8", Sample::U8, false),
    ("s16", Sample::S16, false),
    ("s32", Sample::S32, false),
    ("f32", Sample::F32, false),
    ("u8-planar", Sample::U8, true),
    ("s16-planar", Sample::S16, true),
    ("s32-planar", Sample::S32, true),
    ("f32-planar", Sample::F32, true),
];

/// How sound is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    /// How a sample is.
    pub sample: Sample,
    /// Whether each channel has a plane of its own.
    pub is_planar: bool,
}

impl Format {
    /// Finds the format with a name.
    pub fn named(name: &str) -> Option<Format> {
        let found = NAMES.iter().find(|own| own.0 == name)?;
        Some(Format {
            sample: found.1,
            is_planar: found.2,
        })
    }

    /// Returns its name.
    pub fn name(self) -> &'static str {
        let is_own = |own: &&(&str, Sample, bool)| (own.1, own.2) == (self.sample, self.is_planar);
        NAMES.iter().find(is_own).map_or("", |own| own.0)
    }
}

impl Sample {
    /// Returns how many bytes a sample has.
    pub fn size(self) -> usize {
        match self {
            Sample::U8 => 1,
            Sample::S16 => 2,
            Sample::S32 | Sample::F32 => 4,
        }
    }

    /// Reads a sample as a fraction, given its bytes.
    pub fn read(self, bytes: &[u8]) -> f32 {
        let scaled = |own: f32, most: f32| match own < 0.0 {
            true => own / (most + 1.0),
            false => own / most,
        };
        match (self, bytes) {
            (Sample::U8, [own, ..]) => scaled(f32::from(*own) - 128.0, 127.0),
            (Sample::S16, [a, b, ..]) => scaled(i16::from_ne_bytes([*a, *b]).into(), 32767.0),
            (Sample::S32, [a, b, c, d, ..]) => {
                let own = f64::from(i32::from_ne_bytes([*a, *b, *c, *d]));
                (own / if own < 0.0 {
                    2_147_483_648.0
                } else {
                    2_147_483_647.0
                }) as f32
            }
            (Sample::F32, [a, b, c, d, ..]) => f32::from_ne_bytes([*a, *b, *c, *d]),
            _ => 0.0,
        }
    }

    /// Adds a fraction as a sample to some bytes.
    pub fn write(self, own: f32, out: &mut Vec<u8>) {
        let scaled = |most: f32| {
            let own = own.clamp(-1.0, 1.0);
            own * if own < 0.0 { most + 1.0 } else { most }
        };
        match self {
            Sample::U8 => out.push((scaled(127.0) + 128.0) as u8),
            Sample::S16 => out.extend((scaled(32767.0) as i16).to_ne_bytes()),
            Sample::S32 => out.extend((scaled(2_147_483_647.0) as i32).to_ne_bytes()),
            Sample::F32 => out.extend(own.to_ne_bytes()),
        }
    }
}
