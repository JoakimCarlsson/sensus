//! Values of all properties of an element, and how they are worked out.

use crate::calc::Calc;
use crate::color::{self, Color, Exact, Rgba, Surroundings};
use crate::generated::{BOUNDS, GROUPS};
use crate::media::Device;
use crate::parse::{from_calc, is_integer, range_of};
use crate::property::{Flow, Property};
use crate::value::{Function, Measure, Unit, Value};
use crate::word::Word;
use dom::{Atom, FastMap};
use std::rc::Rc;

/// How many of the groups of values are for properties that are inherited.
const INHERITED: usize = 3;

/// Properties that say how a box is painted or changes, but neither its size nor
/// its place.
const PAINTED: [Property; 43] = [
    Property::COLOR,
    Property::CURSOR,
    Property::POINTER_EVENTS,
    Property::USER_SELECT,
    Property::TEXT_SHADOW,
    Property::TEXT_DECORATION_COLOR,
    Property::FILL,
    Property::STROKE,
    Property::Z_INDEX,
    Property::BORDER_TOP_COLOR,
    Property::BORDER_RIGHT_COLOR,
    Property::BORDER_BOTTOM_COLOR,
    Property::BORDER_LEFT_COLOR,
    Property::OUTLINE_COLOR,
    Property::BOX_SHADOW,
    Property::BACKGROUND_ATTACHMENT,
    Property::BACKGROUND_BLEND_MODE,
    Property::BACKGROUND_CLIP,
    Property::BACKGROUND_COLOR,
    Property::BACKGROUND_IMAGE,
    Property::BACKGROUND_ORIGIN,
    Property::BACKGROUND_POSITION_X,
    Property::BACKGROUND_POSITION_Y,
    Property::BACKGROUND_REPEAT_X,
    Property::BACKGROUND_REPEAT_Y,
    Property::BACKGROUND_SIZE,
    Property::ANIMATION_COMPOSITION,
    Property::ANIMATION_DELAY,
    Property::ANIMATION_DIRECTION,
    Property::ANIMATION_DURATION,
    Property::ANIMATION_FILL_MODE,
    Property::ANIMATION_ITERATION_COUNT,
    Property::ANIMATION_NAME,
    Property::ANIMATION_PLAY_STATE,
    Property::ANIMATION_RANGE_END,
    Property::ANIMATION_RANGE_START,
    Property::ANIMATION_TIMELINE,
    Property::ANIMATION_TIMING_FUNCTION,
    Property::TRANSITION_BEHAVIOR,
    Property::TRANSITION_DELAY,
    Property::TRANSITION_DURATION,
    Property::TRANSITION_PROPERTY,
    Property::TRANSITION_TIMING_FUNCTION,
];

/// Properties of the page with their values.
#[derive(Debug, Default)]
pub struct Custom {
    /// Those of the parent.
    pub parent: Option<Rc<Custom>>,
    /// Its own; nothing for those that have no value although the parent has
    /// one.
    pub own: FastMap<Atom, Option<Rc<str>>>,
}

impl Custom {
    /// Returns the value of a property.
    pub fn get(&self, name: Atom) -> Option<Rc<str>> {
        let mut at = Some(self);
        while let Some(custom) = at {
            if let Some(value) = custom.own.get(&name) {
                return value.clone();
            }
            at = custom.parent.as_deref();
        }
        None
    }

    /// Reports whether others are the same and come from the same elements.
    fn is_same(self: &Rc<Self>, other: &Rc<Custom>) -> bool {
        let (mut own, mut other) = (self, other);
        loop {
            if Rc::ptr_eq(own, other) {
                return true;
            }
            if own.own != other.own {
                return false;
            }
            match (&own.parent, &other.parent) {
                (None, None) => return true,
                (Some(above), Some(beside)) => (own, other) = (above, beside),
                _ => return false,
            }
        }
    }

    /// Returns the names of all properties that have a value.
    pub fn names(&self) -> Vec<Atom> {
        let mut names = Vec::new();
        let mut at = Some(self);
        while let Some(custom) = at {
            names.extend(custom.own.keys().copied());
            at = custom.parent.as_deref();
        }
        names.sort_by_key(|name| name.as_str());
        names.dedup();
        names.retain(|name| self.get(*name).is_some());
        names
    }
}

/// The values of all properties of an element.
#[derive(Clone, Debug)]
pub struct Style {
    /// The values by group; groups are shared by elements where they are the
    /// same.
    groups: [Rc<[Value]>; GROUPS],
    /// The properties of the page.
    pub custom: Rc<Custom>,
    /// `display` before it was changed because of `position` or `float`.
    pub original_display: Word,
    /// Whether it is a control the page gives a background or border, which is
    /// then not drawn as the browser likes.
    pub is_dressed: bool,
    /// How many times as large as written the lengths of the element are:
    /// its own `zoom` times those of the elements around it.
    pub zoom: f64,
    /// Whether the size of the font comes from a length rather than from a word,
    /// so that it is the same for letters of one width.
    pub has_fixed_size: bool,
    /// The styles the element would have with each rule of `@position-try`
    /// that `position-try-fallbacks` names, by name.
    pub tried: Option<Rc<[(Atom, Style)]>>,
}

/// The sizes of the letters of a font.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct FontSizes {
    /// The height of small letters.
    pub ex: f64,
    /// The width of `0`.
    pub ch: f64,
    /// The height of capitals.
    pub cap: f64,
    /// The width of `水`.
    pub ic: f64,
    /// The height of a line with `line-height: normal`.
    pub line: f64,
}

impl FontSizes {
    /// Returns the sizes made `by` times as large.
    pub fn times(self, by: f64) -> FontSizes {
        FontSizes {
            ex: self.ex * by,
            ch: self.ch * by,
            cap: self.cap * by,
            ic: self.ic * by,
            line: self.line * by,
        }
    }

    /// Guesses the sizes from that of the font.
    pub fn guess(size: f64) -> FontSizes {
        FontSizes {
            ex: size * 0.5,
            ch: size * 0.5,
            cap: size * 0.7,
            ic: size,
            line: size * 1.15,
        }
    }
}

/// What values are worked out with.
#[derive(Clone, Copy, Debug)]
pub struct Basis<'a> {
    /// The size of the font, that of the parent for `font-size`.
    pub font_size: f64,
    /// The sizes of its letters.
    pub font: FontSizes,
    /// The height of a line.
    pub line_height: f64,
    /// The size of the font of the root element.
    pub root_size: f64,
    /// The sizes of its letters.
    pub root_font: FontSizes,
    /// The height of a line of the root element.
    pub root_line: f64,
    /// The size of the nearest containers.
    pub container: (f64, f64),
    /// What the page is shown on.
    pub device: &'a Device,
    /// Whether colours for dark pages are wanted.
    pub is_dark: bool,
    /// Whether lines are vertical.
    pub is_vertical: bool,
    /// How many times as large as written lengths are.
    pub zoom: f64,
}

thread_local! {
    static INITIAL: Rc<Style> = Rc::new(Style::make_initial());
}

impl Style {
    /// Returns the values without any declaration.
    pub fn initial() -> Rc<Style> {
        INITIAL.with(Rc::clone)
    }

    /// Works out the values without any declaration.
    fn make_initial() -> Style {
        let device = Device::default();
        let basis = Basis {
            font_size: 16.0,
            font: FontSizes::guess(16.0),
            line_height: 18.0,
            root_size: 16.0,
            root_font: FontSizes::guess(16.0),
            root_line: 18.0,
            container: (0.0, 0.0),
            device: &device,
            is_dark: false,
            is_vertical: false,
            zoom: 1.0,
        };
        let groups = std::array::from_fn(|group| {
            let numbers = BOUNDS[group]..BOUNDS[group + 1];
            let values = numbers.map(|number| {
                let property = Property(number as u16);
                let keeps_width = matches!(
                    property,
                    Property::WEBKIT_TEXT_STROKE_WIDTH
                        | Property::COLUMN_RULE_WIDTH
                        | Property::ROW_RULE_WIDTH
                );
                if is_line_width(property) && !keeps_width {
                    return Value::ZERO;
                }
                match property {
                    Property::FONT_SIZE => Value::px(16.0),
                    Property::FONT_WEIGHT => Value::Number(400.0),
                    Property::COLOR => Value::Rgba(Rgba::BLACK),
                    _ => compute(property, &property.initial(), &basis),
                }
            });
            values.collect()
        });
        Style {
            groups,
            custom: Rc::default(),
            original_display: Word::INLINE,
            is_dressed: false,
            zoom: 1.0,
            has_fixed_size: false,
            tried: None,
        }
    }

    /// Returns the value of a property.
    #[inline(always)]
    pub fn get(&self, property: Property) -> &Value {
        let (group, place) = property.place();
        &self.groups[group][place]
    }

    /// Returns the keyword of a property, `none` if it is something else.
    #[inline(always)]
    pub fn word(&self, property: Property) -> Word {
        self.get(property).word().unwrap_or(Word::NONE)
    }

    /// Returns the pixels of a property, or 0.
    #[inline(always)]
    pub fn px(&self, property: Property) -> f64 {
        self.get(property).resolve(0.0).unwrap_or(0.0)
    }

    /// Returns the number of a property, or 0.
    pub fn number(&self, property: Property) -> f64 {
        self.get(property).number().unwrap_or(0.0)
    }

    /// Changes the value of a property.
    pub fn set(&mut self, property: Property, value: Value) {
        let (group, place) = property.place();
        if self.groups[group][place] != value {
            Rc::make_mut(&mut self.groups[group])[place] = value;
        }
    }

    /// Returns the address of the group a property is in. Styles whose groups
    /// have the same address have the same values there.
    pub fn address(&self, property: Property) -> usize {
        let (group, _) = property.place();
        Rc::as_ptr(&self.groups[group]).cast::<Value>() as usize
    }

    /// Reports whether the properties of the page have the same values.
    pub fn has_same_custom(&self, other: &Style) -> bool {
        self.custom.is_same(&other.custom)
    }

    /// Reports whether everything is the same.
    pub fn is_same(&self, other: &Style) -> bool {
        self.has_same_values(other) && self.has_same_custom(other)
    }

    /// Reports whether everything but the properties of the page is the same, so
    /// that a box looks and is laid out as with the other one.
    pub fn has_same_values(&self, other: &Style) -> bool {
        let has_same_tried = match (&self.tried, &other.tried) {
            (None, None) => true,
            (Some(own), Some(other)) => {
                own.len() == other.len()
                    && own
                        .iter()
                        .zip(&**other)
                        .all(|(own, other)| own.0 == other.0 && own.1.is_same(&other.1))
            }
            _ => false,
        };
        let mut groups = self.groups.iter().zip(&other.groups);
        has_same_tried
            && self.original_display == other.original_display
            && self.is_dressed == other.is_dressed
            && self.has_fixed_size == other.has_fixed_size
            && self.zoom == other.zoom
            && groups.all(|(own, other)| Rc::ptr_eq(own, other) || own == other)
    }

    /// Reports whether a box with this style is laid out like one with another,
    /// even if it is painted in another way.
    pub fn is_laid_out_like(&self, other: &Style) -> bool {
        if std::ptr::eq(self, other) {
            return true;
        }
        let is_opaque = |style: &Style| style.number(Property::OPACITY) >= 1.0;
        let has_same_group = |group: usize| {
            let (own, other) = (&self.groups[group], &other.groups[group]);
            let is_painted = |place: usize| {
                let property = Property((BOUNDS[group] + place) as u16);
                property == Property::OPACITY || PAINTED.contains(&property)
            };
            let mut values = own.iter().zip(&**other).enumerate();
            Rc::ptr_eq(own, other)
                || values.all(|(place, (own, other))| own == other || is_painted(place))
        };
        self.tried.is_none()
            && other.tried.is_none()
            && self.original_display == other.original_display
            && self.is_dressed == other.is_dressed
            && self.zoom == other.zoom
            && is_opaque(self) == is_opaque(other)
            && (0..GROUPS).all(has_same_group)
    }

    /// Returns the values an element starts with: those of its parent for
    /// inherited properties and the initial ones for others.
    pub fn child_of(parent: &Style) -> Style {
        let initial = Style::initial();
        Style {
            groups: std::array::from_fn(|group| {
                if group < INHERITED {
                    parent.groups[group].clone()
                } else {
                    initial.groups[group].clone()
                }
            }),
            custom: parent.custom.clone(),
            original_display: Word::INLINE,
            is_dressed: false,
            zoom: parent.zoom,
            has_fixed_size: parent.has_fixed_size,
            tried: None,
        }
    }

    /// Reports whether elements inside of one with this style would have other
    /// styles inside of one with another. `taken` are the properties they take
    /// from it although those are not inherited.
    pub fn passes_on_more_than(
        &self,
        other: &Style,
        mut taken: impl Iterator<Item = Property>,
    ) -> bool {
        const LOOKED_AT: [Property; 3] =
            [Property::DISPLAY, Property::JUSTIFY_ITEMS, Property::ZOOM];
        let is_other = |property: Property| self.get(property) != other.get(property);
        (0..INHERITED).any(|group| {
            let (own, other) = (&self.groups[group], &other.groups[group]);
            !Rc::ptr_eq(own, other) && own != other
        }) || self.zoom != other.zoom
            || self.has_fixed_size != other.has_fixed_size
            || LOOKED_AT.into_iter().any(is_other)
            || taken.any(is_other)
            || !self.has_same_custom(other)
    }

    /// Reports whether a group has the same values, without looking at each.
    pub fn shares_group(&self, other: &Style, property: Property) -> bool {
        let (group, _) = property.place();
        Rc::ptr_eq(&self.groups[group], &other.groups[group])
    }

    /// Returns how lines and letters run.
    pub fn flow(&self) -> Flow {
        let mode = self.word(Property::WRITING_MODE);
        let is_reversed = self.word(Property::DIRECTION) == Word::RTL;
        Flow {
            is_vertical: mode != Word::HORIZONTAL_TB,
            is_flipped: matches!(mode, Word::VERTICAL_RL | Word::SIDEWAYS_RL),
            is_reversed: is_reversed != (mode == Word::SIDEWAYS_LR),
        }
    }

    /// Returns the size of the font.
    #[inline(always)]
    pub fn font_size(&self) -> f64 {
        match self.get(Property::FONT_SIZE) {
            Value::Size(number, _) => *number,
            _ => 16.0,
        }
    }

    /// Returns the height of a line, or nothing for `normal`.
    pub fn line_height(&self) -> Option<f64> {
        match self.get(Property::LINE_HEIGHT) {
            Value::Number(number) => Some(number * self.font_size()),
            Value::Size(number, _) => Some(*number),
            _ => None,
        }
    }

    /// Reports whether the element names a colour scheme other than `normal`.
    pub fn has_color_scheme(&self) -> bool {
        let items = self.get(Property::COLOR_SCHEME).items();
        !items.iter().all(|item| item.is(Word::NORMAL))
    }

    /// Reports whether the element asks for colours for dark pages.
    pub fn is_dark(&self, device: &Device) -> bool {
        let items = self.get(Property::COLOR_SCHEME).items();
        let has = |word: Word| items.iter().any(|item| item.is(word));
        has(Word::DARK) && (device.is_dark || !has(Word::LIGHT))
    }

    /// Reports whether the element is shown dark, by its own style or because
    /// the page is and it asks for nothing else.
    pub fn shows_dark(&self, device: &Device) -> bool {
        self.is_dark(device) || !self.has_color_scheme() && crate::cascade::has_page_scheme(device)
    }

    /// Returns the colour of the text.
    pub fn color(&self) -> Exact {
        match self.get(Property::COLOR) {
            Value::Rgba(color) => (*color).into(),
            other => {
                let around = Surroundings {
                    basis: None,
                    current: Rgba::BLACK.into(),
                    is_dark: false,
                };
                color::resolve(other, &around).unwrap_or(Rgba::BLACK.into())
            }
        }
    }

    /// Returns the colour of a property.
    pub fn exact_color(&self, property: Property) -> Exact {
        let around = Surroundings {
            basis: None,
            current: self.color(),
            is_dark: false,
        };
        color::resolve(self.get(property), &around).unwrap_or(around.current)
    }

    /// Returns the colour of a property with 8 bits for each part.
    #[inline]
    pub fn rgba(&self, property: Property) -> Rgba {
        match self.get(property) {
            Value::Rgba(color) => *color,
            Value::Named(color) => color.rgba(),
            _ => self.exact_color(property).to_rgba(),
        }
    }

    /// Returns a colour written for this element, such as one of a list,
    /// with 8 bits for each part.
    pub fn rgba_of(&self, value: &Value) -> Rgba {
        let around = Surroundings {
            basis: None,
            current: self.color(),
            is_dark: false,
        };
        let exact = color::resolve(value, &around).unwrap_or(around.current);
        exact.to_rgba()
    }
}

/// Reports whether a property is the width of a line.
pub fn is_line_width(property: Property) -> bool {
    matches!(
        property,
        Property::BORDER_TOP_WIDTH
            | Property::BORDER_RIGHT_WIDTH
            | Property::BORDER_BOTTOM_WIDTH
            | Property::BORDER_LEFT_WIDTH
            | Property::BORDER_BLOCK_START_WIDTH
            | Property::BORDER_BLOCK_END_WIDTH
            | Property::BORDER_INLINE_START_WIDTH
            | Property::BORDER_INLINE_END_WIDTH
            | Property::OUTLINE_WIDTH
            | Property::WEBKIT_TEXT_STROKE_WIDTH
    )
}

/// Returns a length in pixels.
fn length(number: f64, unit: Unit, basis: &Basis) -> f64 {
    let device = basis.device;
    let (across, down) = if basis.is_vertical {
        (device.height, device.width)
    } else {
        (device.width, device.height)
    };
    let (inline, block) = if basis.is_vertical {
        (basis.container.1, basis.container.0)
    } else {
        basis.container
    };
    let factor = match unit {
        Unit::Px => return number * basis.zoom,
        Unit::Em => basis.font_size,
        Unit::Rem => basis.root_size,
        Unit::Ex => basis.font.ex,
        Unit::Rex => basis.root_font.ex,
        Unit::Ch => basis.font.ch,
        Unit::Rch => basis.root_font.ch,
        Unit::Cap => basis.font.cap,
        Unit::Rcap => basis.root_font.cap,
        Unit::Ic => basis.font.ic,
        Unit::Ric => basis.root_font.ic,
        Unit::Lh => basis.line_height,
        Unit::Rlh => basis.root_line,
        Unit::Vw | Unit::Svw | Unit::Lvw | Unit::Dvw => device.width / 100.0 * basis.zoom,
        Unit::Vh | Unit::Svh | Unit::Lvh | Unit::Dvh => device.height / 100.0 * basis.zoom,
        Unit::Vi | Unit::Svi | Unit::Lvi | Unit::Dvi => across / 100.0 * basis.zoom,
        Unit::Vb | Unit::Svb | Unit::Lvb | Unit::Dvb => down / 100.0 * basis.zoom,
        Unit::Vmin | Unit::Svmin | Unit::Lvmin | Unit::Dvmin => {
            device.width.min(device.height) / 100.0 * basis.zoom
        }
        Unit::Vmax | Unit::Svmax | Unit::Lvmax | Unit::Dvmax => {
            device.width.max(device.height) / 100.0 * basis.zoom
        }
        Unit::Cqw => basis.container.0 / 100.0,
        Unit::Cqh => basis.container.1 / 100.0,
        Unit::Cqi => inline / 100.0,
        Unit::Cqb => block / 100.0,
        Unit::Cqmin => basis.container.0.min(basis.container.1) / 100.0,
        Unit::Cqmax => basis.container.0.max(basis.container.1) / 100.0,
        other => other.factor() * basis.zoom,
    };
    number * factor
}

/// Makes the distances among the numbers of a `matrix()` or `matrix3d()`
/// `zoom` times as long, as written lengths are.
fn zoom_matrix(name: Word, items: Vec<Value>, zoom: f64) -> Vec<Value> {
    let (long, short): (&[usize], &[usize]) = match name {
        Word::MATRIX => (&[4, 5], &[]),
        Word::MATRIX3D => (&[12, 13, 14], &[3, 7, 11]),
        _ => return items,
    };
    let mut places = 0..;
    items
        .into_iter()
        .map(|item| {
            let Value::Number(number) = item else {
                return item;
            };
            let place = places.next().unwrap_or_default();
            if long.contains(&place) {
                Value::Number(number * zoom)
            } else if short.contains(&place) {
                Value::Number(number / zoom)
            } else {
                item
            }
        })
        .collect()
}

/// Works out a number, percentage or number with a unit.
pub(crate) fn leaf(value: &Value, basis: &Basis) -> Value {
    match value {
        Value::Size(number, unit) => {
            let measure = unit.measure();
            if measure == Measure::Length {
                Value::px(length(*number, *unit, basis))
            } else {
                Value::Size(number * unit.factor(), measure.unit())
            }
        }
        Value::Function(function) if matches!(function.name, Word::ANCHOR | Word::ANCHOR_SIZE) => {
            let items = function.items.iter().map(|item| generic(item, basis));
            Value::function(function.name, items.collect())
        }
        other => other.clone(),
    }
}

/// Works out a calculation as far as possible.
fn calculate(calc: &Calc, basis: &Basis) -> Value {
    from_calc(calc.map(&|value| leaf(value, basis)).simplify())
}

/// Works out a value without knowing what property it is for.
fn generic(value: &Value, basis: &Basis) -> Value {
    match value {
        Value::Size(..) => leaf(value, basis),
        Value::Named(color) => Value::Rgba(color.rgba()),
        Value::Calc(calc) => calculate(calc, basis),
        Value::Color(_) if !color::is_current(value) => absolute_color(value, basis),
        Value::List(items) => {
            let is_plain = items.iter().all(is_settled);
            if is_plain && basis.zoom == 1.0 {
                return value.clone();
            }
            Value::List(Rc::new(
                items.iter().map(|item| generic(item, basis)).collect(),
            ))
        }
        Value::Function(function) => {
            let is_gradient = function.name.name().ends_with("gradient");
            let is_plain = function.items.iter().all(is_settled);
            if !is_gradient && is_plain && basis.zoom == 1.0 {
                return value.clone();
            }
            let mut items = if is_gradient {
                compute_gradient(&function.items, basis)
            } else {
                let items = function.items.iter();
                items.map(|item| generic(item, basis)).collect()
            };
            if basis.zoom != 1.0 {
                items = zoom_matrix(function.name, items, basis.zoom);
            }
            Value::Function(Rc::new(Function {
                name: function.name,
                items,
            }))
        }
        _ => value.clone(),
    }
}

/// Reports whether nothing has to be worked out.
fn is_settled(value: &Value) -> bool {
    match value {
        Value::Size(_, unit) => *unit == unit.measure().unit(),
        Value::Calc(_) | Value::Color(_) | Value::Named(_) => false,
        Value::List(items) => items.iter().all(is_settled),
        Value::Function(function) => function.items.iter().all(is_settled),
        _ => true,
    }
}

/// Returns a computed value with its lengths made `by` times as long, as
/// those are that an element with `zoom` takes from its parent.
pub fn magnified(value: &Value, by: f64) -> Value {
    let each = |items: &[Value]| items.iter().map(|item| magnified(item, by)).collect();
    match value {
        Value::Size(number, Unit::Px) => Value::px(number * by),
        Value::List(items) => Value::List(Rc::new(each(items))),
        Value::Function(function) => Value::Function(Rc::new(Function {
            name: function.name,
            items: each(&function.items),
        })),
        Value::Calc(calc) => from_calc(calc.map(&|value| magnified(value, by)).simplify()),
        _ => value.clone(),
    }
}

/// Works out a colour that does not depend on that of the text.
fn absolute_color(value: &Value, basis: &Basis) -> Value {
    let around = Surroundings {
        basis: Some(basis),
        current: Rgba::BLACK.into(),
        is_dark: basis.is_dark,
    };
    let value = color::pick(value, basis.is_dark);
    let is_system = matches!(value, Value::Color(color) if matches!(**color, Color::System(_)));
    match color::resolve(value, &around) {
        Some(exact) if is_system || !matches!(value, Value::Color(_)) => {
            Value::Rgba(exact.to_rgba())
        }
        Some(exact) => shown_color(value, exact),
        None => value.clone(),
    }
}

/// Returns an exact colour as a value; a plain one if it was picked from
/// plain ones.
pub fn shown_color(from: &Value, exact: Exact) -> Value {
    if let Value::Color(color) = from {
        match &**color {
            Color::Legacy(_) => return Value::Rgba(exact.to_rgba()),
            Color::Relative(space, None, _, is_legacy)
                if *is_legacy || matches!(space, color::Space::Hsl | color::Space::Hwb) =>
            {
                return Value::Rgba(exact.to_rgba());
            }
            _ => {}
        }
    }
    if let Value::Color(color) = from
        && matches!(**color, Color::LightDark(..) | Color::Contrast(_))
        && exact.space == color::Space::Srgb
        && !exact.parts.iter().any(|part| part.is_nan())
    {
        return Value::Rgba(exact.to_rgba());
    }
    Value::Color(Rc::new(Color::Exact(exact)))
}

/// Keeps a number in the range it can have.
pub(crate) fn limit(property: Property, value: Value) -> Value {
    let node = property.grammar();
    let clamp = |number: f64, value: &Value| {
        let number = if number.is_nan() { 0.0 } else { number };
        match range_of(node, value) {
            Some(range) => number.clamp(
                range.0.max(f64::from(f32::MIN)),
                range.1.min(f64::from(f32::MAX)),
            ),
            None => number,
        }
    };
    match &value {
        Value::Number(number) => {
            let number = clamp(*number, &value);
            Value::Number(if is_integer(node) {
                (number + 0.5).floor()
            } else {
                number
            })
        }
        Value::Size(number, unit) => Value::Size(clamp(*number, &value), *unit),
        Value::Percent(number) => Value::Percent(clamp(*number, &value)),
        _ => value,
    }
}

/// Returns the sizes of words for fonts, where `medium` is 1.
fn size_factor(word: Word) -> Option<f64> {
    Some(match word {
        Word::XX_SMALL => 9.0 / 16.0,
        Word::X_SMALL => 10.0 / 16.0,
        Word::SMALL => 13.0 / 16.0,
        Word::MEDIUM => 1.0,
        Word::LARGE => 18.0 / 16.0,
        Word::X_LARGE => 24.0 / 16.0,
        Word::XX_LARGE => 32.0 / 16.0,
        Word::XXX_LARGE => 48.0 / 16.0,
        _ => return None,
    })
}

/// Reports whether a `font-size` is the same whatever is around the element, or
/// returns nothing if that goes by the size it is relative to.
pub fn is_fixed_size(value: &Value) -> Option<bool> {
    match value {
        Value::Word(Word::INITIAL) => Some(false),
        Value::Word(word) => size_factor(*word).map(|_| false),
        Value::Size(_, unit) if unit.factor() != 0.0 => Some(true),
        _ => None,
    }
}

/// Works out the size of a font from that of the parent. `is_mono` tells
/// whether it only has letters of the same width, which are smaller.
pub fn compute_font_size(value: &Value, parent: f64, is_mono: bool, basis: &Basis) -> f64 {
    let size = match value {
        Value::Word(Word::LARGER) => parent * 1.2,
        Value::Word(Word::SMALLER) => parent / 1.2,
        Value::Word(word) => match size_factor(*word) {
            Some(factor) => factor * if is_mono { 13.0 } else { 16.0 } * basis.zoom,
            None => parent,
        },
        other => generic(other, basis).resolve(parent).unwrap_or(parent),
    };
    if size.is_nan() {
        0.0
    } else {
        size.clamp(0.0, 1e6)
    }
}

/// Returns the percentage a side of a position stands for.
fn side_percent(word: Word) -> Option<f64> {
    match word {
        Word::LEFT | Word::TOP | Word::X_START | Word::Y_START => Some(0.0),
        Word::CENTER => Some(50.0),
        Word::RIGHT | Word::BOTTOM | Word::X_END | Word::Y_END => Some(100.0),
        _ => None,
    }
}

/// Returns the items of what a gradient starts with, with the position after
/// `at` as computed and left out if it is the middle.
fn compute_gradient(items: &[Value], basis: &Basis) -> Vec<Value> {
    let first = items
        .iter()
        .position(|item| *item == Value::Mark(','))
        .unwrap_or(items.len());
    let worked =
        |items: &[Value]| -> Vec<Value> { items.iter().map(|item| generic(item, basis)).collect() };
    let Some(at) = items[..first].iter().position(|item| item.is(Word::AT)) else {
        return worked(items);
    };
    let end = items[at..first]
        .iter()
        .position(|item| item.is(Word::IN))
        .map_or(first, |found| at + found);
    let position = &items[at + 1..end];
    let made = match position.len() {
        2 => position
            .iter()
            .flat_map(|item| compute_position(std::slice::from_ref(item), basis))
            .collect(),
        _ => compute_position(position, basis),
    };
    let mut out = worked(&items[..at]);
    if made != [Value::Percent(50.0), Value::Percent(50.0)] {
        out.push(items[at].clone());
        out.extend(made);
    }
    out.extend(worked(&items[end..]));
    if out.first() == Some(&Value::Mark(',')) {
        out.remove(0);
    }
    out
}

/// Turns the sides of positions into percentages.
pub fn compute_position(items: &[Value], basis: &Basis) -> Vec<Value> {
    let mut out = Vec::with_capacity(items.len());
    let mut at = 0;
    while at < items.len() {
        let item = &items[at];
        at += 1;
        let Some(percent) = item.word().and_then(side_percent) else {
            out.push(generic(item, basis));
            continue;
        };
        let offset = items.get(at).filter(|next| {
            matches!(next, Value::Size(..) | Value::Percent(_) | Value::Calc(_))
                && !item.is(Word::CENTER)
                && (items.len() == 4
                    || items.len() == 2 && is_single_axis(items)
                    || items.len() == 3)
        });
        let Some(offset) = offset else {
            out.push(Value::Percent(percent));
            continue;
        };
        at += 1;
        let offset = generic(offset, basis);
        out.push(if percent == 0.0 {
            offset
        } else {
            let whole = Calc::Leaf(Value::Percent(100.0));
            let offset = match offset {
                Value::Calc(calc) => (*calc).clone(),
                other => Calc::Leaf(other),
            };
            from_calc(Calc::Sum(vec![whole, Calc::Negate(Box::new(offset))]).simplify())
        });
    }
    out
}

/// Reports whether two parts of a position are a side and the distance from
/// it, as in `background-position-x`.
fn is_single_axis(items: &[Value]) -> bool {
    items[0].word().is_some() && items[1].word().is_none()
}

/// Works out a basic shape, alone or with the box it is measured from:
/// `rect()` and `xywh()` become `inset()`, the position of a circle or ellipse
/// is given in lengths and percentages, and their radii are never negative.
fn compute_shape(value: &Value, basis: &Basis) -> Value {
    match value {
        Value::List(items) => Value::list(
            items
                .iter()
                .map(|item| compute_shape(item, basis))
                .collect(),
        ),
        Value::Function(shape) if matches!(shape.name, Word::CIRCLE | Word::ELLIPSE) => {
            let at = shape.items.iter().position(|item| item.is(Word::AT));
            let (radii, place) = shape.items.split_at(at.unwrap_or(shape.items.len()));
            let mut items: Vec<Value> = radii
                .iter()
                .map(|radius| match generic(radius, basis) {
                    Value::Size(length, unit) => Value::Size(length.max(0.0), unit),
                    other => other,
                })
                .collect();
            if let [at, position @ ..] = place {
                items.push(at.clone());
                items.extend(compute_position(position, basis));
            }
            Value::function(shape.name, items)
        }
        Value::Function(shape) if matches!(shape.name, Word::RECT | Word::XYWH) => {
            inset_of(shape, basis).unwrap_or_else(|| generic(value, basis))
        }
        other => generic(other, basis),
    }
}

/// Returns the `superellipse()` a keyword for the shape of a corner is computed
/// to, or nothing for a value that is no such keyword.
fn superellipse(value: &Value) -> Option<Value> {
    let power = match value.word()? {
        Word::ROUND => Value::Number(1.0),
        Word::SCOOP => Value::Number(-1.0),
        Word::BEVEL => Value::Number(0.0),
        Word::SQUIRCLE => Value::Number(2.0),
        Word::SQUARE => Word::INFINITY.into(),
        Word::NOTCH => Word::NEGATIVE_INFINITY.into(),
        _ => return None,
    };
    Some(Value::function(Word::SUPERELLIPSE, vec![power]))
}

/// Returns the `inset()` that covers what `rect()` or `xywh()` cover.
fn inset_of(shape: &Function, basis: &Basis) -> Option<Value> {
    let sides: Vec<Value> = shape
        .items
        .get(..4)?
        .iter()
        .map(|side| generic(side, basis))
        .collect();
    let rest = shape.items[4..].iter().map(|item| generic(item, basis));
    let from_whole = |parts: &[&Value]| {
        let mut sum = vec![Calc::Leaf(Value::Percent(100.0))];
        let given = parts.iter().filter(|part| ***part != Value::ZERO);
        sum.extend(given.map(|part| {
            let part = match part {
                Value::Calc(calc) => (**calc).clone(),
                other => Calc::Leaf((*other).clone()),
            };
            Calc::Negate(Box::new(part))
        }));
        match from_calc(Calc::Sum(sum).simplify()) {
            Value::Calc(calc) if matches!(&*calc, Calc::Sum(parts) if parts.iter().any(|part| *part == Calc::Leaf(Value::ZERO))) => {
                Value::Percent(100.0)
            }
            other => other,
        }
    };
    let or = |side: &Value, usual: Value| {
        if side.is(Word::AUTO) {
            usual
        } else {
            side.clone()
        }
    };
    let mut items = if shape.name == Word::RECT {
        let far = |side: &Value| {
            if side.is(Word::AUTO) {
                Value::Percent(0.0)
            } else {
                from_whole(&[side])
            }
        };
        vec![
            or(&sides[0], Value::Percent(0.0)),
            far(&sides[1]),
            far(&sides[2]),
            or(&sides[3], Value::Percent(0.0)),
        ]
    } else {
        vec![
            sides[1].clone(),
            from_whole(&[&sides[0], &sides[2]]),
            from_whole(&[&sides[1], &sides[3]]),
            sides[0].clone(),
        ]
    };
    crate::parse::shorten_sides(&mut items);
    items.extend(rest);
    Some(Value::function(Word::INSET, items))
}

/// Works out the width of a line in whole device pixels.
fn line_width(value: &Value, basis: &Basis) -> Value {
    let width = match value {
        Value::Word(Word::THIN) => basis.zoom,
        Value::Word(Word::MEDIUM) => 3.0 * basis.zoom,
        Value::Word(Word::THICK) => 5.0 * basis.zoom,
        other => generic(other, basis).resolve(0.0).unwrap_or(0.0).max(0.0),
    };
    Value::px(snap_line(width, basis.device.ratio))
}

/// Works out the widths of the lines in gaps: one, or a list of them with
/// repeaters, whose counts and commas stay.
fn rule_widths(value: &Value, basis: &Basis) -> Value {
    match value {
        Value::Mark(_) => value.clone(),
        Value::List(items) => {
            Value::list(items.iter().map(|item| rule_widths(item, basis)).collect())
        }
        Value::Function(function) if function.name == Word::REPEAT => {
            let mut items = function.items.clone();
            for item in items.iter_mut().skip(1) {
                *item = rule_widths(item, basis);
            }
            Value::function(Word::REPEAT, items)
        }
        other => line_width(other, basis),
    }
}

/// Works out one function of `filter`: what was left out is filled in, and
/// amounts become numbers in the range they can have.
fn compute_filter(item: &Value, basis: &Basis) -> Value {
    let Some(function) = item.as_function() else {
        return generic(item, basis);
    };
    let first = function.items.first().map(|own| generic(own, basis));
    let share = || {
        first
            .as_ref()
            .and_then(Value::share)
            .unwrap_or(1.0)
            .max(0.0)
    };
    let made = match function.name {
        Word::DROP_SHADOW => {
            let items = Value::list(function.items.clone());
            let shadow = compute_shadow(Property::TEXT_SHADOW, &items, basis);
            return Value::function(function.name, shadow.items().to_vec());
        }
        Word::BLUR => {
            let length = first.as_ref().and_then(|own| own.resolve(0.0));
            Value::px(length.unwrap_or(0.0).max(0.0))
        }
        Word::HUE_ROTATE => first.unwrap_or(Value::Size(0.0, Unit::Deg)),
        Word::BRIGHTNESS | Word::CONTRAST | Word::SATURATE => Value::Number(share()),
        Word::GRAYSCALE | Word::INVERT | Word::OPACITY | Word::SEPIA => {
            Value::Number(share().min(1.0))
        }
        _ => return generic(item, basis),
    };
    Value::function(function.name, vec![made])
}

/// Works out the value of a property from what was declared.
pub fn compute(property: Property, value: &Value, basis: &Basis) -> Value {
    if is_line_width(property) {
        return line_width(value, basis);
    }
    match property {
        Property::SCROLL_MARKER_GROUP if value.is(Word::BEFORE) || value.is(Word::AFTER) => {
            Value::list(vec![value.clone(), Word::LINKS.into()])
        }
        Property::COLUMN_RULE_WIDTH | Property::ROW_RULE_WIDTH => rule_widths(value, basis),
        Property::FILTER | Property::BACKDROP_FILTER if value.word().is_none() => {
            let items = value.items().iter();
            Value::list(items.map(|item| compute_filter(item, basis)).collect())
        }
        Property::FONT_WEIGHT => match value.word() {
            Some(Word::NORMAL) => Value::Number(400.0),
            Some(Word::BOLD) => Value::Number(700.0),
            _ => limit(property, generic(value, basis)),
        },
        Property::FONT_WIDTH => {
            let percent = match value.word() {
                Some(Word::ULTRA_CONDENSED) => 50.0,
                Some(Word::EXTRA_CONDENSED) => 62.5,
                Some(Word::CONDENSED) => 75.0,
                Some(Word::SEMI_CONDENSED) => 87.5,
                Some(Word::NORMAL) => 100.0,
                Some(Word::SEMI_EXPANDED) => 112.5,
                Some(Word::EXPANDED) => 125.0,
                Some(Word::EXTRA_EXPANDED) => 150.0,
                Some(Word::ULTRA_EXPANDED) => 200.0,
                _ => return limit(property, generic(value, basis)),
            };
            Value::Percent(percent)
        }
        Property::FONT_STYLE => match value {
            Value::List(items) if items.len() == 2 => {
                let angle = generic(&items[1], basis);
                let is_usual = angle == Value::Size(14.0, Unit::Deg);
                if angle == Value::Size(0.0, Unit::Deg) {
                    return Word::NORMAL.into();
                }
                if is_usual {
                    return Word::OBLIQUE.into();
                }
                Value::list(vec![Word::OBLIQUE.into(), angle])
            }
            other => other.clone(),
        },
        Property::LINE_HEIGHT => match generic(value, basis) {
            Value::Percent(number) => Value::px(number * basis.font_size / 100.0),
            Value::Calc(calc) => match calc.resolve(basis.font_size) {
                Some(Value::Size(number, _)) => Value::px(number.max(0.0)),
                _ => Word::NORMAL.into(),
            },
            other => limit(property, other),
        },
        Property::BACKGROUND_POSITION_X
        | Property::BACKGROUND_POSITION_Y
        | Property::MASK_POSITION
        | Property::OBJECT_POSITION
        | Property::PERSPECTIVE_ORIGIN
        | Property::TRANSFORM_ORIGIN
        | Property::OFFSET_ANCHOR
        | Property::OFFSET_POSITION => {
            let is_axis = matches!(
                property,
                Property::BACKGROUND_POSITION_X | Property::BACKGROUND_POSITION_Y
            );
            let layers = value.layers().map(|layer| {
                let is_pair = layer.len() == 2 || property == Property::TRANSFORM_ORIGIN;
                if is_pair && !is_axis {
                    layer
                        .iter()
                        .flat_map(|item| compute_position(std::slice::from_ref(item), basis))
                        .collect()
                } else {
                    compute_position(layer, basis)
                }
            });
            let mut items = crate::parse::join_layers(layers.collect());
            if property == Property::TRANSFORM_ORIGIN && items.len() == 3 && items[2] == Value::ZERO
            {
                items.pop();
            }
            Value::list(items)
        }
        Property::ALIGN_CONTENT
        | Property::ALIGN_ITEMS
        | Property::ALIGN_SELF
        | Property::JUSTIFY_CONTENT
        | Property::JUSTIFY_ITEMS
        | Property::JUSTIFY_SELF => {
            let each = |item: &Value| match item.word() {
                Some(Word::FLOW_START) => Word::FLEX_START.into(),
                Some(Word::FLOW_END) => Word::FLEX_END.into(),
                _ => item.clone(),
            };
            match value {
                Value::List(items) => Value::list(items.iter().map(each).collect()),
                value => each(value),
            }
        }
        Property::CLIP_PATH
        | Property::SHAPE_OUTSIDE
        | Property::OBJECT_VIEW_BOX
        | Property::BORDER_SHAPE => compute_shape(value, basis),
        Property::BACKGROUND_SIZE | Property::MASK_SIZE => {
            let clamped = |item: &Value| match item {
                Value::Size(length, unit) => Value::Size(length.max(0.0), *unit),
                Value::Percent(share) => Value::Percent(share.max(0.0)),
                other => other.clone(),
            };
            match generic(value, basis) {
                Value::List(items) => Value::list(items.iter().map(clamped).collect()),
                one => clamped(&one),
            }
        }
        Property::CORNER_TOP_LEFT_SHAPE
        | Property::CORNER_TOP_RIGHT_SHAPE
        | Property::CORNER_BOTTOM_RIGHT_SHAPE
        | Property::CORNER_BOTTOM_LEFT_SHAPE
        | Property::CORNER_START_START_SHAPE
        | Property::CORNER_START_END_SHAPE
        | Property::CORNER_END_START_SHAPE
        | Property::CORNER_END_END_SHAPE => {
            superellipse(value).unwrap_or_else(|| generic(value, basis))
        }
        Property::CONTAIN => {
            let items = value.items();
            let has = |word: Word| items.iter().any(|item| item.is(word));
            let is_content = has(Word::LAYOUT) && has(Word::STYLE) && has(Word::PAINT);
            if items.len() == 4 && is_content && has(Word::SIZE) {
                Word::STRICT.into()
            } else if items.len() == 3 && is_content {
                Word::CONTENT.into()
            } else {
                value.clone()
            }
        }
        Property::POSITION_AREA => {
            let words: Vec<Word> = value.items().iter().filter_map(Value::word).collect();
            let words = crate::position_area::computed(&words);
            Value::list(words.into_iter().map(Value::Word).collect())
        }
        Property::ANIMATION_TIMING_FUNCTION | Property::TRANSITION_TIMING_FUNCTION => {
            crate::easing::settle(&generic(value, basis))
        }
        Property::OPACITY
        | Property::FILL_OPACITY
        | Property::STROKE_OPACITY
        | Property::STOP_OPACITY
        | Property::FLOOD_OPACITY
        | Property::SHAPE_IMAGE_THRESHOLD => {
            let share = generic(value, basis).share().unwrap_or(1.0);
            Value::Number(if share.is_nan() {
                0.0
            } else {
                share.clamp(0.0, 1.0)
            })
        }
        Property::BORDER_SPACING => {
            let mut items: Vec<Value> = value
                .items()
                .iter()
                .map(|item| generic(item, basis))
                .collect();
            if items.len() == 1 {
                items.push(items[0].clone());
            }
            Value::list(items)
        }
        Property::BOX_SHADOW | Property::TEXT_SHADOW => compute_shadow(property, value, basis),
        Property::LETTER_SPACING | Property::WORD_SPACING => match generic(value, basis) {
            Value::Word(_) if property == Property::WORD_SPACING => Value::ZERO,
            Value::ZERO if property == Property::LETTER_SPACING => Word::NORMAL.into(),
            other => other,
        },
        Property::HYPHENATE_LIMIT_CHARS => {
            let each = |item: &Value| match item {
                Value::Calc(_) => limit(property, generic(item, basis)),
                other => other.clone(),
            };
            Value::list(value.items().iter().map(each).collect())
        }
        Property::TEXT_FIT => {
            let items = value.items().iter();
            let kept = items.filter(|item| !item.is(Word::CONSISTENT));
            Value::list(kept.map(|item| generic(item, basis)).collect())
        }
        Property::BORDER_TOP_LEFT_RADIUS
        | Property::BORDER_TOP_RIGHT_RADIUS
        | Property::BORDER_BOTTOM_LEFT_RADIUS
        | Property::BORDER_BOTTOM_RIGHT_RADIUS => {
            let items = value.items().iter();
            Value::list(
                items
                    .map(|item| limit(property, generic(item, basis)))
                    .collect(),
            )
        }
        Property::ZOOM => {
            let share = generic(value, basis).share().unwrap_or(1.0);
            Value::Number(if share == 0.0 { 1.0 } else { share })
        }
        Property::OFFSET_ROTATE => {
            let made = generic(value, basis);
            if !made.items().iter().any(|item| item.is(Word::REVERSE)) {
                return made;
            }
            let angle = made.items().iter().find_map(Value::canonical);
            Value::list(vec![
                Word::AUTO.into(),
                Value::Size(angle.unwrap_or(0.0) + 180.0, Unit::Deg),
            ])
        }
        Property::MARGIN_TOP
        | Property::MARGIN_RIGHT
        | Property::MARGIN_BOTTOM
        | Property::MARGIN_LEFT
        | Property::TOP
        | Property::RIGHT
        | Property::BOTTOM
        | Property::LEFT => generic(value, basis),
        _ => match value {
            Value::Word(_) | Value::Name(_) | Value::Rgba(_) => value.clone(),
            Value::Calc(_) => limit(property, generic(value, basis)),
            Value::Number(_) | Value::Percent(_) => value.clone(),
            _ => generic(value, basis),
        },
    }
}

/// Rounds the width of a line to whole dots, but not to nothing.
fn snap_line(width: f64, ratio: f64) -> f64 {
    let dots = width * ratio;
    if dots > 0.0 && dots < 1.0 {
        1.0 / ratio
    } else {
        dots.floor() / ratio
    }
}

/// Works out shadows, with all their lengths.
fn compute_shadow(property: Property, value: &Value, basis: &Basis) -> Value {
    if value.word().is_some() {
        return value.clone();
    }
    let count = if property == Property::BOX_SHADOW {
        4
    } else {
        3
    };
    let layers = value.layers().map(|layer| {
        let mut color = Value::Word(Word::CURRENTCOLOR);
        let mut lengths = Vec::with_capacity(4);
        let mut inset = None;
        for item in layer {
            match item {
                Value::Word(Word::INSET) => inset = Some(item.clone()),
                Value::Size(..) | Value::Calc(_) => {
                    let length = generic(item, basis).resolve(0.0).unwrap_or(0.0);
                    let is_blur = lengths.len() == 2;
                    lengths.push(Value::px(if is_blur { length.max(0.0) } else { length }));
                }
                other => color = generic(other, basis),
            }
        }
        lengths.resize(count, Value::ZERO);
        let mut items = vec![color];
        items.extend(lengths);
        items.extend(inset);
        items
    });
    Value::list(crate::parse::join_layers(layers.collect()))
}
