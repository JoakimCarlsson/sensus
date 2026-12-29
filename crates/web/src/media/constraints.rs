//! What programs want tracks of `MediaStream`s to be like.

use crate::web::Web;
use js::object::Obj;
use js::value::Value;

/// How pictures come to another size: not at all, or by cutting and scaling.
pub const MODES: [&str; 2] = ["none", "crop-and-scale"];

/// What constraints make of the pictures of a track.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Format {
    /// The width and height.
    pub size: (u32, u32),
    /// How many there are in a second at most.
    pub rate: f64,
    /// Whether they have another size than those of the source may have.
    pub is_scaled: bool,
}

/// What a constraint says about a number.
#[derive(Clone, Copy, Debug, Default)]
struct Wish {
    /// The number it must be.
    exact: Option<f64>,
    /// The number it should be.
    ideal: Option<f64>,
    /// The smallest number it may be.
    min: Option<f64>,
    /// The largest number it may be.
    max: Option<f64>,
}

impl Wish {
    /// Reads one. In a set for which others are given up plain numbers must be
    /// met.
    fn read(web: &Web, set: Value, name: &str, is_strict: bool) -> Wish {
        let value = web.field(set, name);
        if let Some(number) = value.as_number() {
            return match is_strict {
                true => Wish {
                    exact: Some(number),
                    ..Wish::default()
                },
                false => Wish {
                    ideal: Some(number),
                    ..Wish::default()
                },
            };
        }
        let part = |part: &str| web.field(value, part).as_number();
        Wish {
            exact: part("exact"),
            ideal: part("ideal"),
            min: part("min"),
            max: part("max"),
        }
    }

    /// Reports whether nothing is wanted.
    fn is_empty(&self) -> bool {
        [self.exact, self.ideal, self.min, self.max]
            .iter()
            .all(Option::is_none)
    }

    /// Returns the smallest and largest number that can be had of those from
    /// `low` to `high`, if there are any.
    fn range(&self, low: f64, high: f64) -> Option<(f64, f64)> {
        let start = self.exact.or(self.min).map_or(low, |own| own.max(low));
        let end = self.exact.or(self.max).map_or(high, |own| own.min(high));
        (start <= end).then_some((start, end))
    }

    /// Returns the number that is wanted most.
    fn best(&self) -> Option<f64> {
        self.exact.or(self.ideal)
    }
}

/// Returns the words a constraint must have, if it must have some.
fn exact_words(web: &Web, set: Value, name: &str) -> Option<Vec<String>> {
    let exact = web.field(web.field(set, name), "exact");
    if let Some(text) = exact.as_string() {
        return Some(vec![text.to_string()]);
    }
    let list = exact.as_object()?;
    let words = list.dense().iter().filter_map(|own| own.as_string());
    Some(words.map(|own| own.to_string()).collect())
}

/// Returns the first constraint on a word that cannot be met by one of those
/// known.
fn wrong_word(web: &Web, set: Value, known: &[(&'static str, &[&str])]) -> Option<&'static str> {
    let is_wrong = |(name, own): &&(&'static str, &[&str])| {
        exact_words(web, set, name)
            .is_some_and(|words| !words.iter().any(|word| own.contains(&word.as_str())))
    };
    known.iter().find(is_wrong).map(|own| own.0)
}

/// Returns the word `resizeMode` is to be.
fn mode(web: &Web, set: Value) -> Option<String> {
    let own = web.field(set, "resizeMode");
    let text = |value: Value| value.as_string().map(|text| text.to_string());
    let part = |name: &str| text(web.field(own, name));
    text(own)
        .or_else(|| part("exact"))
        .or_else(|| part("ideal"))
}

/// Fits pictures of a size and rate to one set of constraints. Returns nothing
/// if it says nothing about pictures.
fn fit_set(
    web: &Web,
    set: Value,
    (width, height): (u32, u32),
    rate: f64,
    device: &str,
    is_strict: bool,
) -> Result<Option<Format>, &'static str> {
    let read = |name: &str| Wish::read(web, set, name, is_strict);
    let (wide, high) = (f64::from(width), f64::from(height));
    let known: [(&str, &[&str]); 4] = [
        ("deviceId", &[device]),
        ("facingMode", &[]),
        ("groupId", &[]),
        ("resizeMode", &MODES),
    ];
    if let Some(name) = wrong_word(web, set, &known) {
        return Err(name);
    }
    let own = [read("width"), read("height")];
    let (shape, pace) = (read("aspectRatio"), read("frameRate"));
    let widths = own[0].range(1.0, wide.max(1.0)).ok_or("width")?;
    let heights = own[1].range(1.0, high.max(1.0)).ok_or("height")?;
    let ratios = shape.range(1.0 / high.max(1.0), wide.max(1.0));
    let ratios = ratios.ok_or("aspectRatio")?;
    let rates = pace.range(0.0, rate).ok_or("frameRate")?;
    let mode = mode(web, set);
    let is_plain = [own[0], own[1], shape].iter().all(Wish::is_empty);
    if is_plain && pace.is_empty() && mode.is_none() {
        return Ok(None);
    }
    let rate = pace
        .best()
        .map_or(rates.1, |own| own.clamp(rates.0, rates.1));
    if mode.as_deref() == Some(MODES[0]) || is_plain {
        let is_other = |wish: Wish, own: f64| wish.exact.is_some_and(|exact| exact != own);
        if is_other(own[0], wide) {
            return Err("width");
        }
        if is_other(own[1], high) {
            return Err("height");
        }
        return Ok(Some(Format {
            size: (width, height),
            rate,
            is_scaled: mode.as_deref() == Some(MODES[1]),
        }));
    }
    let ratio = shape.best().unwrap_or(wide / high.max(1.0));
    let ratio = ratio.clamp(ratios.0, ratios.1);
    let best = [own[0].best(), own[1].best()];
    let (across, down) = match best {
        [Some(across), Some(down)] => (across, down),
        [Some(across), None] => (across, across / ratio),
        [None, Some(down)] => (down * ratio, down),
        [None, None] => {
            let across = widths.1.min(heights.1 * ratio);
            (across, across / ratio)
        }
    };
    let side = |own: f64, (low, high): (f64, f64)| own.round().clamp(low, high) as u32;
    Ok(Some(Format {
        size: (side(across, widths), side(down, heights)),
        rate,
        is_scaled: true,
    }))
}

/// Fits pictures of a size and rate to constraints. Returns nothing if they say
/// nothing about pictures.
///
/// # Errors
///
/// Returns the name of a constraint that cannot be met.
pub fn fit(
    web: &Web,
    given: Value,
    size: (u32, u32),
    rate: f64,
    device: &str,
) -> Result<Option<Format>, &'static str> {
    let mut found = fit_set(web, given, size, rate, device, false)?;
    let more = web.field(given, "advanced").as_object();
    let more = more.map_or_else(Vec::new, |list| list.dense().to_vec());
    for set in more {
        if let Ok(Some(own)) = fit_set(web, set, size, rate, device, true) {
            found = Some(own);
        }
    }
    Ok(found)
}

/// Looks whether sound can meet constraints.
///
/// # Errors
///
/// Returns the name of a constraint that cannot be met.
pub fn check_sound(web: &Web, given: Value, device: &str) -> Result<(), &'static str> {
    if let Some(name) = wrong_word(web, given, &[("deviceId", &[device]), ("groupId", &[])]) {
        return Err(name);
    }
    let known = [
        ("sampleRate", f64::NAN),
        ("sampleSize", 16.0),
        ("channelCount", f64::NAN),
        ("latency", f64::NAN),
    ];
    for (name, own) in known {
        let wish = Wish::read(web, given, name, false);
        let is_met = |wish: Option<f64>, is_good: fn(f64, f64) -> bool| {
            wish.is_none_or(|wish| is_good(own, wish))
        };
        let is_good = is_met(wish.exact, |own, wish| own == wish)
            && is_met(wish.min, |own, wish| own >= wish)
            && is_met(wish.max, |own, wish| own <= wish);
        if !is_good {
            return Err(name);
        }
    }
    let never = [
        "echoCancellation",
        "autoGainControl",
        "noiseSuppression",
        "voiceIsolation",
    ];
    let is_wanted = |name: &&str| web.flag(web.field(given, name), "exact");
    match never.into_iter().find(is_wanted) {
        Some(name) => Err(name),
        None => Ok(()),
    }
}

/// Returns constraints as programs read them: what should be something is that
/// alone.
pub fn show(web: &Web, given: Value) -> Value {
    let made = web.new_object();
    if let Some(given) = given.as_object() {
        copy(web, given, made);
    }
    made.into()
}

/// Copies the properties of constraints.
fn copy(web: &Web, from: Obj, to: Obj) {
    let keys = web
        .own_keys(from)
        .map_or_else(|_| Vec::new(), |own| own.to_vec());
    for key in keys {
        let Some(place) = from.find(key) else {
            continue;
        };
        let value = shown(web, from.load(place.slot));
        web.put(to, key, value, js::shape::Attributes::ALL);
    }
}

/// Returns a constraint as programs read it.
fn shown(web: &Web, value: Value) -> Value {
    let Some(object) = value.as_object() else {
        return value;
    };
    if object.kind() == js::value::Kind::Array {
        let all: Vec<Value> = object.dense().iter().map(|own| shown(web, *own)).collect();
        return web.new_array(&all).into();
    }
    let ideal = web.field(value, "ideal");
    let is_alone = ["exact", "min", "max"]
        .iter()
        .all(|name| web.field(value, name).is_undefined());
    if is_alone && !ideal.is_undefined() {
        return shown(web, ideal);
    }
    let made = web.new_object();
    copy(web, object, made);
    made.into()
}
