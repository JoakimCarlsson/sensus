//! `VideoColorSpace`: what the numbers of pictures mean.

use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::Value;
use video::Meaning;

/// Names of things that ISO/IEC 23091-2 gives numbers.
type Names = &'static [(&'static str, u8)];

/// The colours that are mixed.
const PRIMARIES: Names = &[
    ("bt709", 1),
    ("bt470bg", 5),
    ("smpte170m", 6),
    ("bt2020", 9),
    ("smpte432", 12),
];
/// How light grows with numbers.
const TRANSFERS: Names = &[
    ("bt709", 1),
    ("smpte170m", 6),
    ("linear", 8),
    ("iec61966-2-1", 13),
    ("pq", 16),
    ("hlg", 18),
];
/// How brightness and colour are made.
const MATRICES: Names = &[
    ("rgb", 0),
    ("bt709", 1),
    ("bt470bg", 5),
    ("smpte170m", 6),
    ("bt2020-ncl", 9),
];

/// What is known about the numbers of a picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ColorSpace {
    /// The number of the colours that are mixed.
    primaries: Option<u8>,
    /// The number of how light grows.
    transfer: Option<u8>,
    /// The number of how brightness and colour are made.
    matrix: Option<u8>,
    /// Whether samples use all their numbers.
    is_full: Option<bool>,
}

unsafe impl Trace for ColorSpace {
    fn trace(&self, _: &mut Marker) {}
}

impl ColorSpace {
    /// What pictures of red, green and blue have.
    pub const SCREEN: ColorSpace = ColorSpace {
        primaries: Some(1),
        transfer: Some(13),
        matrix: Some(0),
        is_full: Some(true),
    };
    /// What pictures of brightness and colour have if nothing is said.
    pub const VIDEO: ColorSpace = ColorSpace {
        primaries: Some(1),
        transfer: Some(1),
        matrix: Some(1),
        is_full: Some(false),
    };

    /// Reads a dictionary that was converted.
    pub fn read(web: &Web, init: Value) -> ColorSpace {
        let number = |name: &str, names: Names| {
            let given = web.string_field(init, name)?;
            let found = names.iter().find(|(known, _)| *known == given);
            found.map(|(_, number)| *number)
        };
        let full = web.field(init, "fullRange");
        ColorSpace {
            primaries: number("primaries", PRIMARIES),
            transfer: number("transfer", TRANSFERS),
            matrix: number("matrix", MATRICES),
            is_full: full.is_bool().then_some(full == Value::TRUE),
        }
    }

    /// Returns what a decoder says. If it knows nothing the usual is meant.
    pub fn of(meaning: Meaning) -> ColorSpace {
        let is_full = Some(meaning.is_full);
        if (meaning.primaries, meaning.transfer, meaning.matrix) == (2, 2, 2) {
            return ColorSpace {
                is_full,
                ..ColorSpace::VIDEO
            };
        }
        let known = |number: u8, names: Names| {
            let is_known = names.iter().any(|(_, known)| *known == number);
            is_known.then_some(number)
        };
        ColorSpace {
            primaries: known(meaning.primaries, PRIMARIES),
            transfer: known(meaning.transfer, TRANSFERS),
            matrix: known(meaning.matrix, MATRICES),
            is_full,
        }
    }

    /// Returns what is needed to compute pixels. What is not known is the usual.
    pub fn meaning(&self) -> Meaning {
        Meaning {
            primaries: self.primaries.unwrap_or(1),
            transfer: self.transfer.unwrap_or(1),
            matrix: self.matrix.unwrap_or(1),
            is_full: self.is_full.unwrap_or(false),
        }
    }

    /// Returns a property as programs see it.
    fn shown(web: &Web, number: Option<u8>, names: Names) -> Value {
        let found = names.iter().find(|(_, known)| Some(*known) == number);
        found.map_or(Value::NULL, |(name, _)| web.text(name))
    }

    /// Returns whether all numbers are used as programs see it.
    fn shown_range(&self) -> Value {
        self.is_full.map_or(Value::NULL, Value::from)
    }

    /// Returns a plain object that says the same.
    pub fn to_plain(self, web: &Web) -> Obj {
        web.object_with(&[
            ("fullRange", self.shown_range()),
            ("matrix", ColorSpace::shown(web, self.matrix, MATRICES)),
            (
                "primaries",
                ColorSpace::shown(web, self.primaries, PRIMARIES),
            ),
            ("transfer", ColorSpace::shown(web, self.transfer, TRANSFERS)),
        ])
    }

    /// Makes the object for programs.
    pub fn to_object(self, web: &Web) -> Obj {
        web.new_platform(Interface::named("VideoColorSpace"), self)
    }
}

/// Returns the data of a `VideoColorSpace`.
fn space(object: &Obj) -> &ColorSpace {
    data::<ColorSpace>(object).expect("the interface was checked")
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "VideoColorSpace",
    &[
        call(NEW, |web, proto, args| {
            let interface = Interface::named("VideoColorSpace");
            let made = ColorSpace::read(web, args[0]);
            Ok(web.new_platform_with(proto, interface, made).into())
        }),
        call("primaries", |web, this, _| {
            Ok(ColorSpace::shown(web, space(&this).primaries, PRIMARIES))
        }),
        call("transfer", |web, this, _| {
            Ok(ColorSpace::shown(web, space(&this).transfer, TRANSFERS))
        }),
        call("matrix", |web, this, _| {
            Ok(ColorSpace::shown(web, space(&this).matrix, MATRICES))
        }),
        call("fullRange", |_, this, _| Ok(space(&this).shown_range())),
        call("toJSON", |web, this, _| {
            Ok(space(&this).to_plain(web).into())
        }),
    ],
)];
