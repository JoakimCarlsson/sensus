//! `VideoFrame`: a picture with a time.

use super::color::ColorSpace;
use super::layout::{Format, Rect, check_size, read_places, read_rect};
use super::store::{Pixels, Store};
use super::{Memory, fail_type, gifts, micros, shown_duration, take_gifts};
use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::pixels::Drawable;
use crate::web::Web;
use dom::name;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Thrown, Value};
use paint::Surface;
use std::cell::RefCell;
use std::sync::Arc;

/// How a picture is turned: first by quarters to the right, then left and right
/// may change places.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    /// The quarters, from 0 to 3.
    quarters: u8,
    /// Whether left and right change places.
    is_flipped: bool,
}

impl Turn {
    /// Reads the members of a dictionary.
    pub fn read(web: &Web, init: Value) -> Turn {
        let angle = web.field(init, "rotation").as_number().unwrap_or(0.0);
        Turn {
            quarters: (angle.rem_euclid(360.0) / 90.0 + 0.5).floor() as u8 % 4,
            is_flipped: web.flag(init, "flip"),
        }
    }

    /// Returns what EXIF numbers from 1 to 8.
    pub fn of_exif(number: u8) -> Turn {
        let (quarters, is_flipped) = match number {
            2 => (0, true),
            3 => (2, false),
            4 => (2, true),
            5 => (1, true),
            6 => (1, false),
            7 => (3, true),
            8 => (3, false),
            _ => (0, false),
        };
        Turn {
            quarters,
            is_flipped,
        }
    }

    /// Returns what comes out when another one follows.
    fn then(self, next: Turn) -> Turn {
        let quarters = match self.is_flipped {
            true => 4 + self.quarters - next.quarters,
            false => self.quarters + next.quarters,
        };
        Turn {
            quarters: quarters % 4,
            is_flipped: self.is_flipped != next.is_flipped,
        }
    }

    /// Returns a size after or before turning.
    fn sized(self, (width, height): (u32, u32)) -> (u32, u32) {
        match self.quarters % 2 {
            1 => (height, width),
            _ => (width, height),
        }
    }

    /// Turns pixels of some size.
    fn apply(self, (width, height): (u32, u32), pixels: Vec<[u8; 4]>) -> Surface {
        let (wide, high) = self.sized((width, height));
        let made = |pixels| Surface {
            width: wide,
            height: high,
            pixels,
            record: None,
        };
        if self == Turn::default() {
            return made(pixels);
        }
        let (width, height) = (width as usize, height as usize);
        let mut out = Vec::with_capacity(pixels.len());
        for y in 0..high as usize {
            for x in 0..wide as usize {
                let x = if self.is_flipped {
                    wide as usize - 1 - x
                } else {
                    x
                };
                let (from_x, from_y) = match self.quarters {
                    0 => (x, y),
                    1 => (y, height - 1 - x),
                    2 => (width - 1 - x, height - 1 - y),
                    _ => (width - 1 - y, x),
                };
                out.push(pixels[from_y * width + from_x]);
            }
        }
        made(out)
    }
}

/// A picture with a time.
#[derive(Clone)]
pub struct Shot {
    /// The pixels.
    store: Arc<Store>,
    /// Whether alpha counts.
    keeps_alpha: bool,
    /// The part that is shown.
    visible: Rect,
    /// The size it is shown at before it is turned.
    display: (u32, u32),
    /// How it is turned.
    turn: Turn,
    /// When it is shown, in microseconds.
    time: i64,
    /// For how long, in microseconds.
    duration: Option<u64>,
    /// What its numbers mean.
    color: ColorSpace,
}

impl Shot {
    /// Makes one that shows all of some pixels.
    pub fn new(store: Arc<Store>, color: ColorSpace, time: i64, duration: Option<u64>) -> Shot {
        let size = store.size();
        Shot {
            keeps_alpha: store.format.has_alpha,
            store,
            visible: [0, 0, size.0, size.1],
            display: size,
            turn: Turn::default(),
            time,
            duration,
            color,
        }
    }

    /// Makes one of what a page shows, at a time in microseconds.
    pub fn of_surface(surface: &Surface, time: i64) -> Shot {
        let has_alpha = surface.pixels.iter().any(|own| own[3] != 255);
        let store = Arc::new(Store::of_surface(surface, has_alpha));
        Shot::new(store, ColorSpace::SCREEN, time, None)
    }

    /// Returns when it is shown, in microseconds.
    pub fn time(&self) -> i64 {
        self.time
    }

    /// Returns its pixels, the part of them that is shown, and what their
    /// numbers mean.
    pub fn content(&self) -> (&Store, Rect, ColorSpace) {
        (&self.store, self.visible, self.color)
    }

    /// Returns when it is shown and for how long, in microseconds.
    pub fn times(&self) -> (i64, Option<u64>) {
        (self.time, self.duration)
    }

    /// Returns how it is turned: the degrees to the right, and whether left and
    /// right change places after that.
    pub fn turn(&self) -> (u32, bool) {
        (u32::from(self.turn.quarters) * 90, self.turn.is_flipped)
    }

    /// Turns it.
    pub fn turned(mut self, turn: Turn) -> Shot {
        self.turn = turn;
        self
    }

    /// Gives it another shape, as a width and height.
    pub fn shaped(mut self, (across, down): (u32, u32)) -> Shot {
        let (width, height) = (u64::from(self.visible[2]), u64::from(self.visible[3]));
        let (across, down) = (u64::from(across.max(1)), u64::from(down.max(1)));
        let side = |own: u64| own.clamp(1, 1 << 15) as u32;
        self.display = match width * down >= height * across {
            true => (side(width), side((width * down + across / 2) / across)),
            false => (side((height * across + down / 2) / down), side(height)),
        };
        self
    }

    /// Returns the pixel format.
    fn format(&self) -> Format {
        Format {
            has_alpha: self.keeps_alpha,
            ..self.store.format
        }
    }

    /// Returns the size of all its pixels.
    fn coded(&self) -> (u32, u32) {
        self.store.format.rounded(self.store.size())
    }

    /// Returns the pixels that are shown, turned, and whether they are
    /// multiplied by alpha.
    fn upright(&self) -> (Surface, bool) {
        let Pixels {
            list,
            is_multiplied,
        } = self
            .store
            .pixels(self.visible, &self.color, self.keeps_alpha);
        let size = (self.visible[2], self.visible[3]);
        (self.turn.apply(size, list), is_multiplied)
    }

    /// Returns what is drawn of it: pixels multiplied by alpha in the size they
    /// are shown at.
    fn surface(&self) -> Arc<Surface> {
        let (mut made, is_multiplied) = self.upright();
        if self.keeps_alpha && !is_multiplied {
            for pixel in &mut made.pixels {
                *pixel = paint::premultiply(*pixel);
            }
        }
        let made = Arc::new(made);
        let (width, height) = self.turn.sized(self.display);
        match (made.width, made.height) == (width, height) {
            true => made,
            false => Arc::new(crate::pixels::resized(&made, width, height, true)),
        }
    }

    /// Makes the object for programs.
    pub fn to_object(&self, web: &Web) -> Obj {
        let made = FrameData::new(self.clone());
        web.new_platform(Interface::named("VideoFrame"), made)
    }

    /// Changes what a dictionary for another picture says: the part, the size,
    /// how it is turned, and the times.
    fn adapt(mut self, web: &Web, init: Value) -> Result<Shot> {
        let fail = |message: String| fail_type(web, &message);
        self.turn = self.turn.then(Turn::read(web, init));
        let part = web.field(init, "visibleRect");
        if !part.is_undefined() {
            let part = read_rect(web, part, self.coded(), "visibleRect").map_err(fail)?;
            let format = self.format();
            format.check(part, "visibleRect").map_err(fail)?;
            let scaled = |own: u32, old: u32, shown: u32| {
                let made = f64::from(own) * f64::from(shown) / f64::from(old.max(1));
                made.round().clamp(1.0, 32768.0) as u32
            };
            self.display = (
                scaled(part[2], self.visible[2], self.display.0),
                scaled(part[3], self.visible[3], self.display.1),
            );
            self.visible = part;
        }
        if let Some(display) = read_display(web, init)? {
            self.display = display;
        }
        if web.string_field(init, "alpha").as_deref() == Some("discard") {
            self.keeps_alpha = false;
        }
        self.time = micros(web, init, "timestamp").unwrap_or(self.time);
        let duration = web.field(init, "duration").as_number();
        self.duration = duration.map(|own| own as u64).or(self.duration);
        Ok(self)
    }
}

/// Reads the size a dictionary wants a picture to be shown at.
///
/// # Errors
///
/// Fails if only one side is given or one is zero.
fn read_display(web: &Web, init: Value) -> Result<Option<(u32, u32)>> {
    let side = |name: &str| web.field(init, name).as_number().map(|own| own as u32);
    let message = match (side("displayWidth"), side("displayHeight")) {
        (None, None) => return Ok(None),
        (Some(_), None) => "displayWidth specified without displayHeight.",
        (None, Some(_)) => "displayHeight specified without displayWidth.",
        (Some(0), _) => "displayWidth must be nonzero.",
        (_, Some(0)) => "displayHeight must be nonzero.",
        (Some(width), Some(height)) => {
            let most = 1 << 15;
            return Ok(Some((width.min(most), height.min(most))));
        }
    };
    Err(fail_type(web, message))
}

/// The data of a `VideoFrame`.
pub struct FrameData {
    /// The picture, until it is closed.
    shot: RefCell<Option<Shot>>,
    /// What is drawn of it, once somebody needed it.
    surface: RefCell<Option<Arc<Surface>>>,
    /// When it is shown.
    time: i64,
    /// For how long.
    duration: Option<u64>,
}

unsafe impl Trace for FrameData {
    fn trace(&self, _: &mut Marker) {}
}

impl FrameData {
    /// Makes the data.
    fn new(shot: Shot) -> FrameData {
        FrameData {
            time: shot.time,
            duration: shot.duration,
            shot: RefCell::new(Some(shot)),
            surface: RefCell::default(),
        }
    }

    /// Returns the picture, unless it is closed.
    pub fn shot(&self) -> Option<Shot> {
        self.shot.borrow().clone()
    }

    /// Takes the picture away, which closes it.
    pub fn take(&self) -> Option<Shot> {
        self.surface.take();
        self.shot.take()
    }

    /// Returns what programs draw, unless it is closed.
    pub fn drawable(&self) -> Option<Drawable> {
        let shot = self.shot.borrow();
        let shot = shot.as_ref()?;
        let mut known = self.surface.borrow_mut();
        let surface = known.get_or_insert_with(|| shot.surface()).clone();
        Some(Drawable {
            size: (surface.width.into(), surface.height.into()),
            surface,
            is_clean: true,
        })
    }

    /// Returns what is drawn where pictures are not to be turned, unless it is
    /// closed.
    pub fn unturned(&self) -> Option<Drawable> {
        FrameData::new(self.shot()?.turned(Turn::default())).drawable()
    }

    /// Returns pixels whose colours were never multiplied by alpha, if it has
    /// such and they have the size they are shown at.
    pub fn plain(&self) -> Option<Vec<[u8; 4]>> {
        let shot = self.shot().filter(|shot| shot.keeps_alpha)?;
        let is_same = shot.display == (shot.visible[2], shot.visible[3]);
        let (surface, is_multiplied) = shot.upright();
        (is_same && !is_multiplied).then_some(surface.pixels)
    }
}

/// Returns the data of a `VideoFrame`.
fn frame(object: &Obj) -> &FrameData {
    data::<FrameData>(object).expect("the interface was checked")
}

/// Returns the picture of a `VideoFrame`.
///
/// # Errors
///
/// Fails with a message if it is closed.
fn open(web: &Web, this: &Obj, message: &str) -> Result<Shot> {
    let shot = frame(this).shot();
    shot.ok_or_else(|| web.fail_dom("InvalidStateError", message))
}

/// Makes a picture of memory of a program.
fn of_bytes(web: &Web, bytes: Value, init: Value) -> Result<Shot> {
    let fail = |message: String| fail_type(web, &message);
    let side = |name: &str| web.field(init, name).as_number().unwrap_or(0.0) as u32;
    let gifts = gifts(web, init)?;
    let name = web.string_field(init, "format").unwrap_or_default();
    let Some(format) = Format::named(&name) else {
        return Err(web.fail_dom("NotSupportedError", "Unsupported format."));
    };
    let size = (side("codedWidth"), side("codedHeight"));
    check_size(size.0, size.1).map_err(fail)?;
    let given = web.field(init, "visibleRect");
    let whole = [0, 0, size.0, size.1];
    let visible = match given.is_undefined() {
        true => whole,
        false => {
            let rounded = format.rounded(size);
            let own = read_rect(web, given, rounded, "visibleRect").map_err(fail)?;
            format.check(own, "visibleRect").map_err(fail)?;
            own
        }
    };
    let display = read_display(web, init)?;
    let places = read_places(web, init);
    let (places, count) = format.arrange(whole, places.as_deref()).map_err(fail)?;
    let memory = Memory::of(web, bytes, "data")?;
    if memory.count < count {
        return Err(fail_type(web, "data is not large enough."));
    }
    let part = [
        visible[0],
        visible[1],
        visible[2].min(size.0 - visible[0].min(size.0 - 1)),
        visible[3].min(size.1 - visible[1].min(size.1 - 1)),
    ];
    let store = Store::read(format, &memory.to_vec(), &places, part);
    let color = web.field(init, "colorSpace");
    let color = match color.is_undefined() {
        true if format.is_packed() => ColorSpace::SCREEN,
        true => ColorSpace::VIDEO,
        false => ColorSpace::read(web, color),
    };
    let time = micros(web, init, "timestamp").unwrap_or(0);
    let duration = web.field(init, "duration").as_number();
    let turn = Turn::read(web, init);
    let duration = duration.map(|own| own as u64);
    let mut made = Shot::new(Arc::new(store), color, time, duration).turned(turn);
    if let Some(display) = display {
        made.display = display;
    }
    take_gifts(&gifts);
    Ok(made)
}

/// Makes a picture of something that can be drawn.
fn of_image(web: &Web, source: Value, init: Value) -> Result<Shot> {
    let object = source.as_object().expect("it was converted");
    if let Some(other) = data::<FrameData>(&object) {
        let shot = other.shot();
        let message = "The VideoFrame has been closed";
        let shot = shot.ok_or_else(|| web.fail_dom("InvalidStateError", message))?;
        return shot.adapt(web, init);
    }
    let node = web.as_node(source);
    let video = node.filter(|node| node.is_html(name::video));
    let has_time = !web.field(init, "timestamp").is_undefined();
    if !has_time && video.is_none() {
        return Err(fail_type(web, "VideoFrameInit must provide timestamp"));
    }
    let Some(found) = web.drawable(source)? else {
        return Err(web.fail_dom("InvalidStateError", "Invalid source state"));
    };
    if !found.is_clean {
        let message = "VideoFrames can't be created from tainted sources.";
        return Err(web.fail_dom("SecurityError", message));
    }
    if let Some(video) = video {
        let time = web.video_time(video);
        if let Some((frame, turns)) = web.video_samples(video) {
            let color = ColorSpace::of(frame.meaning);
            let turn = Turn {
                quarters: turns % 4,
                is_flipped: false,
            };
            let shot = Shot::new(super::store::shared(&frame), color, time, None);
            return shot.turned(turn).adapt(web, init);
        }
        let store = Arc::new(Store::of_surface(&found.surface, false));
        return Shot::new(store, ColorSpace::SCREEN, time, None).adapt(web, init);
    }
    let side = |side: f64| side.round().clamp(1.0, 32767.0) as u32;
    let (width, height) = (side(found.size.0), side(found.size.1));
    let surface = match (found.surface.width, found.surface.height) == (width, height) {
        true => found.surface,
        false => Arc::new(crate::pixels::resized(&found.surface, width, height, true)),
    };
    let is_image = node.is_some_and(|node| !node.is_html(name::canvas));
    let has_alpha = !is_image || !image::are_opaque(&surface.pixels);
    let store = Arc::new(Store::of_surface(&surface, has_alpha));
    Shot::new(store, ColorSpace::SCREEN, 0, None).adapt(web, init)
}

/// Makes a `VideoFrame` for a program.
fn construct(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let init = args.get(1).copied().unwrap_or(Value::UNDEFINED);
    let shot = match web.bytes_of(args[0]).is_some() {
        true => of_bytes(web, args[0], init)?,
        false => of_image(web, args[0], init)?,
    };
    let made = FrameData::new(shot);
    let interface = Interface::named("VideoFrame");
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// How a program wants to have the pixels of a picture.
struct Wish {
    /// The part it wants.
    part: Rect,
    /// The pixel format.
    format: Format,
    /// Where the planes are to be.
    places: Vec<super::layout::Place>,
    /// How many bytes that takes.
    count: usize,
    /// Whether colours are to be those of Display P3.
    is_wide: bool,
}

/// Fails as if the size of a copy had been asked for, as Chrome does.
fn fail_wish(web: &Web, name: &str, message: &str) -> Thrown {
    let message = format!("Failed to execute 'allocationSize' on 'VideoFrame': {message}");
    match name {
        "TypeError" => fail_type(web, &message),
        _ => web.fail_dom(name, &message),
    }
}

/// Reads how a program wants to have the pixels of a picture.
fn read_wish(web: &Web, shot: &Shot, options: Value) -> Result<Wish> {
    let fail = |message: String| fail_wish(web, "TypeError", &message);
    let own = shot.format();
    let format = web.string_field(options, "format");
    let format = match format.as_deref().map(Format::named) {
        None => own,
        Some(Some(format)) if format == own || format.is_packed() => format,
        Some(_) => {
            let message = "This pixel format conversion is not supported.";
            return Err(fail_wish(web, "NotSupportedError", message));
        }
    };
    let part = web.field(options, "rect");
    let part = match part.is_undefined() {
        true => shot.visible,
        false => read_rect(web, part, shot.coded(), "rect").map_err(fail)?,
    };
    own.check(part, "rect").map_err(fail)?;
    let places = read_places(web, options);
    let (places, count) = format.arrange(part, places.as_deref()).map_err(fail)?;
    Ok(Wish {
        part,
        format,
        places,
        count,
        is_wide: web.string_field(options, "colorSpace").as_deref() == Some("display-p3"),
    })
}

/// Copies pixels into memory of a program, and returns where the planes are.
fn copy_to(web: &Web, this: Obj, args: &[Value]) -> Result {
    let shot = open(web, &this, "Cannot copy closed VideoFrame.")?;
    let wish = read_wish(web, &shot, args[1])?;
    let to = Memory::of(web, args[0], "destination")?;
    if to.count < wish.count {
        return Err(fail_type(web, "destination is not large enough."));
    }
    if let super::layout::Kind::Packed { is_blue_first } = wish.format.kind {
        let place = wish.places[0];
        let pixels = shot.store.pixels(wish.part, &shot.color, shot.keeps_alpha);
        let rows = pixels.list.chunks_exact(wish.part[2] as usize);
        for (at, row) in rows.enumerate() {
            let row = row.iter().flat_map(|own| {
                let own = match wish.is_wide {
                    true => crate::pixels::shift(*own, true),
                    false => *own,
                };
                let alpha = if wish.format.has_alpha { own[3] } else { 255 };
                match is_blue_first {
                    true => [own[2], own[1], own[0], alpha],
                    false => [own[0], own[1], own[2], alpha],
                }
            });
            let row: Vec<u8> = row.collect();
            to.write(place.offset + at * place.stride, &row);
        }
    } else {
        for (plane, place) in wish.places.iter().enumerate() {
            for row in 0..place.rows {
                let bytes = shot
                    .store
                    .part(plane, place.top + row, place.left, place.width);
                to.write(place.offset + row * place.stride, &bytes);
            }
        }
    }
    let places = wish.places.iter().map(|place| {
        let numbers = [
            ("offset", Value::number(place.offset as f64)),
            ("stride", Value::number(place.stride as f64)),
        ];
        web.object_with(&numbers).into()
    });
    let places: Vec<Value> = places.collect();
    Ok(web.new_array(&places).into())
}

/// Returns a number of a picture, which is 0 once it is closed.
fn number(this: Obj, pick: fn(&Shot) -> u32) -> Result {
    Ok(frame(&this).shot.borrow().as_ref().map_or(0, pick).into())
}

/// Returns a rectangle of a picture, which is kept under a name.
fn rect(web: &Web, this: Obj, name: &'static str, pick: fn(&Shot) -> Rect) -> Result {
    let rect = frame(&this).shot.borrow().as_ref().map(pick);
    let Some(rect) = rect else {
        return Ok(Value::NULL);
    };
    let [x, y, width, height] = rect.map(f64::from);
    web.kept(this, name, || Ok(web.new_fixed_rect(x, y, width, height)))
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "VideoFrame",
    &[
        call(NEW, construct),
        call("format", |web, this, _| {
            let shot = frame(&this).shot.borrow();
            let name = shot.as_ref().map(|shot| shot.format().name());
            Ok(name.map_or(Value::NULL, |name| web.text(&name)))
        }),
        call("codedWidth", |_, this, _| {
            number(this, |shot| shot.coded().0)
        }),
        call("codedHeight", |_, this, _| {
            number(this, |shot| shot.coded().1)
        }),
        call("codedRect", |web, this, _| {
            rect(web, this, "codedRect", |shot| {
                let (width, height) = shot.coded();
                [0, 0, width, height]
            })
        }),
        call("visibleRect", |web, this, _| {
            rect(web, this, "visibleRect", |shot| shot.visible)
        }),
        call("rotation", |_, this, _| {
            number(this, |shot| u32::from(shot.turn.quarters) * 90)
        }),
        call("flip", |_, this, _| {
            let shot = frame(&this).shot.borrow();
            let is_flipped = shot.as_ref().is_some_and(|shot| shot.turn.is_flipped);
            Ok(is_flipped.into())
        }),
        call("displayWidth", |_, this, _| {
            number(this, |shot| shot.turn.sized(shot.display).0)
        }),
        call("displayHeight", |_, this, _| {
            number(this, |shot| shot.turn.sized(shot.display).1)
        }),
        call("duration", |_, this, _| {
            Ok(shown_duration(frame(&this).duration))
        }),
        call("timestamp", |_, this, _| {
            Ok(Value::number(frame(&this).time as f64))
        }),
        call("colorSpace", |web, this, _| {
            let color = frame(&this).shot.borrow().as_ref().map(|shot| shot.color);
            let name = match color.is_some() {
                true => "colorSpace",
                false => "noColorSpace",
            };
            web.kept(this, name, || Ok(color.unwrap_or_default().to_object(web)))
        }),
        call("metadata", |web, this, _| {
            open(web, &this, "VideoFrame is closed.")?;
            Ok(web.new_object().into())
        }),
        call("allocationSize", |web, this, args| {
            let shot = open(web, &this, "VideoFrame is closed.")?;
            let wish = read_wish(web, &shot, args[0])?;
            Ok(Value::number(wish.count as f64))
        }),
        call("copyTo", copy_to),
        call("clone", |web, this, _| {
            let shot = open(web, &this, "Cannot clone closed VideoFrame.")?;
            Ok(shot.to_object(web).into())
        }),
        call("close", |_, this, _| {
            frame(&this).take();
            Ok(Value::UNDEFINED)
        }),
    ],
)];
