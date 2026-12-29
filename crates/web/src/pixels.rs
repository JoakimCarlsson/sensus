//! `ImageData`, `ImageBitmap` and what else pixels can be taken from.

use crate::bind::{Class, NEW, call};
use crate::canvas::Canvas;
use crate::codecs::frame::FrameData;
use crate::files::blob_of;
use crate::idl::Interface;
use crate::object::data;
use crate::picture::{Loaded, Progress, with_picture};
use crate::web::Web;
use gc::{Gc, Marker, Trace};
use js::buffer::{Element, ViewData, double_to_half, half_to_double};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use paint::{Pixel, Surface, premultiply, unpremultiply};
use std::cell::{Cell, RefCell};
use std::sync::Arc;

/// The data of an `ImageData`.
pub struct PixelData {
    /// Pixels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// The typed array.
    pub array: Obj,
    /// Whether colours are those of Display P3.
    pub is_wide: bool,
}

unsafe impl Trace for PixelData {
    fn trace(&self, marker: &mut Marker) {
        self.array.trace(marker);
    }
}

impl PixelData {
    /// Returns the view of the typed array.
    fn view(&self) -> &ViewData {
        self.array.data::<ViewData>().expect("it is a typed array")
    }

    /// Reports whether each part of a pixel is a number of 16 bits.
    pub fn is_deep(&self) -> bool {
        self.view().element == Element::Float16
    }

    /// Returns the pixels, whose parts are not multiplied by alpha. Nothing is
    /// there once the buffer was given away.
    pub fn pixels(&self) -> Option<Vec<[u8; 4]>> {
        let view = self.view();
        let count = (self.width as usize * self.height as usize).min(view.count()? / 4);
        let start = view.place(0).filter(|_| count > 0)?;
        let mut pixels = Vec::with_capacity(count);
        for at in 0..count {
            pixels.push(if self.is_deep() {
                let start = start.cast::<u16>();
                let part = |own: usize| {
                    let bits = unsafe { start.add(at * 4 + own).read_unaligned() };
                    (half_to_double(bits) * 255.0).round().clamp(0.0, 255.0) as u8
                };
                [part(0), part(1), part(2), part(3)]
            } else {
                unsafe { start.cast::<[u8; 4]>().add(at).read_unaligned() }
            });
        }
        if self.is_wide {
            pixels
                .iter_mut()
                .for_each(|pixel| *pixel = shift(*pixel, false));
        }
        Some(pixels)
    }

    /// Writes pixels, whose parts are not multiplied by alpha.
    fn fill(&self, pixels: impl Iterator<Item = [u8; 4]>) {
        let view = self.view();
        let Some(start) = view.place(0) else { return };
        for (at, pixel) in pixels.enumerate() {
            let pixel = if self.is_wide {
                shift(pixel, true)
            } else {
                pixel
            };
            if self.is_deep() {
                for (own, part) in pixel.iter().enumerate() {
                    let bits = double_to_half(f64::from(*part) / 255.0);
                    let start = start.cast::<u16>();
                    unsafe { start.add(at * 4 + own).write_unaligned(bits) };
                }
            } else {
                unsafe { start.cast::<[u8; 4]>().add(at).write_unaligned(pixel) };
            }
        }
    }
}

/// Changes a colour of sRGB to one of Display P3 or back.
pub fn shift(pixel: [u8; 4], to_wide: bool) -> [u8; 4] {
    use css::color::{Exact, Space};
    let spaces = if to_wide {
        (Space::Srgb, Space::DisplayP3)
    } else {
        (Space::DisplayP3, Space::Srgb)
    };
    let part = |at: usize| f64::from(pixel[at]) / 255.0;
    let own = Exact {
        space: spaces.0,
        parts: [part(0), part(1), part(2)],
        alpha: 1.0,
    };
    let made = own.to(spaces.1).parts;
    let part = |at: usize| (made[at] * 255.0).round().clamp(0.0, 255.0) as u8;
    [part(0), part(1), part(2), pixel[3]]
}

/// The data of an `ImageBitmap`.
pub struct BitmapData {
    /// The pixels, until it is closed.
    pub surface: RefCell<Option<Arc<Surface>>>,
    /// Whether programs may look at them.
    pub is_clean: Cell<bool>,
    /// Whether a texture gets them multiplied by alpha.
    pub is_multiplied: bool,
    /// The pixels without alpha in the colors, if that was asked for.
    pub raw: RefCell<Option<Vec<[u8; 4]>>>,
}

unsafe impl Trace for BitmapData {
    fn trace(&self, _: &mut Marker) {}
}

/// Pixels that can be drawn.
pub struct Drawable {
    /// The pixels.
    pub surface: Arc<Surface>,
    /// The size in pixels of the page.
    pub size: (f64, f64),
    /// Whether programs may look at them.
    pub is_clean: bool,
}

impl Web {
    /// Makes an `ImageData`. Its pixels are transparent.
    ///
    /// # Errors
    ///
    /// Fails when it would be too large.
    pub fn new_image_data(
        &self,
        width: u32,
        height: u32,
        is_wide: bool,
        is_deep: bool,
    ) -> Result<Obj> {
        let count = (u64::from(width) * u64::from(height)).saturating_mul(4);
        if count > 1 << 32 {
            let message = "Out of memory at ImageData creation";
            return Err(self.fail(ErrorKind::Range, message));
        }
        let element = if is_deep {
            Element::Float16
        } else {
            Element::Uint8Clamped
        };
        let array = self.new_typed_of(element, count as usize, None)?;
        let made = PixelData {
            width,
            height,
            array,
            is_wide,
        };
        Ok(self.new_platform(Interface::named("ImageData"), made))
    }

    /// Makes an `ImageData` with a part of a surface.
    ///
    /// # Errors
    ///
    /// Fails when it would be too large.
    pub fn image_data_of(
        &self,
        surface: &Surface,
        [x, y, width, height]: [i32; 4],
        is_wide: bool,
        is_deep: bool,
    ) -> Result<Obj> {
        let made = self.new_image_data(width as u32, height as u32, is_wide, is_deep)?;
        let inner = data::<PixelData>(&made).expect("just made");
        let rows = (0..height).flat_map(|down| (0..width).map(move |across| (across, down)));
        inner.fill(rows.map(|(across, down)| {
            let place = (x.saturating_add(across), y.saturating_add(down));
            unpremultiply(surface.pixel(place.0, place.1))
        }));
        Ok(made)
    }

    /// Makes an `ImageData` around a typed array.
    pub fn image_data_around(&self, width: u32, height: u32, array: Obj, is_wide: bool) -> Obj {
        let made = PixelData {
            width,
            height,
            array,
            is_wide,
        };
        self.new_platform(Interface::named("ImageData"), made)
    }

    /// Makes an `ImageBitmap`.
    pub fn new_image_bitmap(&self, surface: Arc<Surface>, is_clean: bool) -> Obj {
        self.new_bitmap(surface, is_clean, true)
    }

    /// Makes an `ImageBitmap` that textures get multiplied by alpha or not.
    pub fn new_bitmap(&self, surface: Arc<Surface>, is_clean: bool, is_multiplied: bool) -> Obj {
        let made = BitmapData {
            surface: RefCell::new(Some(surface)),
            is_clean: Cell::new(is_clean),
            is_multiplied,
            raw: RefCell::default(),
        };
        self.new_platform(Interface::named("ImageBitmap"), made)
    }

    /// Returns pixels whose colors never were multiplied by alpha, for a canvas
    /// or a picture that has them and where that matters.
    pub fn plain_pixels(&self, object: Obj, surface: &Surface) -> Option<Vec<[u8; 4]>> {
        if let Some(bitmap) = data::<BitmapData>(&object) {
            return bitmap.raw.borrow().clone();
        }
        if let Some(frame) = data::<FrameData>(&object) {
            return frame.plain();
        }
        if let Some(canvas) = self.canvas_of(object) {
            return canvas.plain().map(|pixels| pixels.to_vec());
        }
        if image::are_opaque(&surface.pixels) {
            return None;
        }
        let node = self.as_node(object.into())?;
        let loaded = with_picture(node, |shown| shown.loaded.clone())??;
        let bitmap = loaded.bitmap()?;
        let fits = (bitmap.width, bitmap.height) == (surface.width, surface.height);
        fits.then_some(bitmap.pixels)
    }

    /// Returns the pixels of what programs may draw. Nothing is returned for
    /// what has none yet.
    ///
    /// # Errors
    ///
    /// Fails if it can never be drawn.
    pub fn drawable(&self, value: Value) -> Result<Option<Drawable>> {
        self.drawable_as(value, true)
    }

    /// Returns the pixels of what programs may draw, turned as its style says if
    /// that counts.
    ///
    /// # Errors
    ///
    /// Fails if it can never be drawn.
    fn drawable_as(&self, value: Value, is_styled: bool) -> Result<Option<Drawable>> {
        let fail = |message: &str| Err(self.fail_dom("InvalidStateError", message));
        let Some(object) = value.as_object() else {
            return Ok(None);
        };
        if let Some(bitmap) = data::<BitmapData>(&object) {
            let Some(surface) = bitmap.surface.borrow().clone() else {
                return fail("The image source is detached.");
            };
            return Ok(Some(Drawable {
                size: (surface.width.into(), surface.height.into()),
                surface,
                is_clean: bitmap.is_clean.get(),
            }));
        }
        if let Some(frame) = data::<FrameData>(&object) {
            return match frame.drawable() {
                None => fail("The VideoFrame has been closed"),
                found => Ok(found),
            };
        }
        if let Some(canvas) = self.canvas_of(object) {
            let (width, height) = canvas.size();
            if width == 0 || height == 0 {
                return fail("The image argument is a canvas element with a width or height of 0.");
            }
            if canvas.is_given.get() {
                return fail("The image source is detached.");
            }
            crate::canvas::check_layers(self, &canvas)?;
            return Ok(Some(Drawable {
                surface: canvas.snapshot(),
                size: (width.into(), height.into()),
                is_clean: canvas.is_clean.get(),
            }));
        }
        let Some(node) = self.as_node(value) else {
            return Ok(None);
        };
        if node.is_html(dom::name::video) {
            return Ok(self.drawable_video(node));
        }
        let shown = with_picture(node, |shown| {
            let loaded = shown.loaded.clone().map(|own| match is_styled {
                true => own.styled(|| self.style_of(node)),
                false => own,
            });
            let natural = loaded.as_ref().and_then(|own| shown.natural_of(own));
            let turned = natural.and_then(|own| own.width.zip(own.height));
            let size = match loaded.as_ref().is_some_and(|own| own.vector.is_none()) {
                true => turned,
                false => shown.size(),
            };
            (shown.progress, loaded, size)
        });
        let Some((progress, loaded, size)) = shown else {
            return Ok(None);
        };
        if progress == Progress::Broken {
            return fail("The HTMLImageElement provided is in the 'broken' state.");
        }
        let (Some(loaded), Some(size)) = (loaded, size) else {
            return Ok(None);
        };
        if size.0 <= 0.0 || size.1 <= 0.0 {
            return Ok(None);
        }
        if let Some(document) = loaded.vector {
            let side = |side: f64| side.round().clamp(1.0, 16384.0) as u32;
            return Ok(Some(Drawable {
                surface: self.draw_still(document, size, (side(size.0), side(size.1))),
                size,
                is_clean: loaded.is_clean,
            }));
        }
        Ok(loaded.surface().map(|surface| Drawable {
            surface,
            size,
            is_clean: loaded.is_clean,
        }))
    }
}

/// Reads the colour space and format programs ask for: whether it is wide and
/// whether it is deep.
fn settings(web: &Web, options: Value, usual: bool) -> (bool, bool) {
    let space = web.string_field(options, "colorSpace");
    let format = web.string_field(options, "pixelFormat");
    (
        space.map_or(usual, |space| space == "display-p3"),
        format.as_deref() == Some("rgba-float16"),
    )
}

/// Fails because a size is wrong.
fn fail_size(web: &Web, message: &str) -> js::value::Thrown {
    web.fail_dom("IndexSizeError", message)
}

/// Makes an `ImageData` for a program.
fn new_image_data(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let number = |at: usize| args[at].as_number().map(|number| number as u32);
    let interface = Interface::named("ImageData");
    let made = if let Some(width) = number(0) {
        let height = number(1).unwrap_or(0);
        if width == 0 || height == 0 {
            let message = "The source width or height is zero or not a number.";
            return Err(fail_size(web, message));
        }
        let (is_wide, is_deep) = settings(web, args[2], false);
        let object = web.new_image_data(width, height, is_wide, is_deep)?;
        let inner = data::<PixelData>(&object).expect("just made");
        PixelData {
            width,
            height,
            array: inner.array,
            is_wide,
        }
    } else {
        let array = args[0].as_object().expect("it was converted");
        let view = array.data::<ViewData>().expect("it was converted");
        let length = view.count().unwrap_or(0);
        if length == 0 || !length.is_multiple_of(4) {
            let message = "The input data length is not a multiple of 4.";
            return Err(web.fail_dom("InvalidStateError", message));
        }
        let (is_wide, is_deep) = settings(web, args[3], false);
        if is_deep != (view.element == Element::Float16) {
            let message = "The pixel format does not fit the type of the array.";
            return Err(web.fail_dom("InvalidStateError", message));
        }
        let width = number(1).unwrap_or(0);
        if width == 0 || !(length / 4).is_multiple_of(width as usize) {
            let message = "The input data length is not a multiple of (4 * width).";
            return Err(fail_size(web, message));
        }
        let height = (length / 4 / width as usize) as u32;
        if number(2).is_some_and(|given| given != height) {
            let message = "The input data length is not equal to (4 * width * height).";
            return Err(fail_size(web, message));
        }
        PixelData {
            width,
            height,
            array,
            is_wide,
        }
    };
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// How a bitmap is made from pixels.
#[derive(Clone, Copy)]
struct Making {
    /// The part that is used: left, top, width and height.
    part: Option<[i32; 4]>,
    /// The width and height it is given.
    size: (Option<u32>, Option<u32>),
    /// Whether it is upside down.
    is_flipped: bool,
    /// Whether pixels are mixed when the size changes.
    is_smooth: bool,
    /// Whether its pixels are multiplied by alpha.
    is_multiplied: bool,
}

impl Making {
    /// Makes the pixels of a bitmap without alpha in the colors, given those of
    /// the source, its size and the bitmap. Returns nothing if textures get
    /// colors that are multiplied, or if nothing would differ.
    fn apply_plain(
        &self,
        raw: Vec<[u8; 4]>,
        [width, height]: [u32; 2],
        made: &Surface,
    ) -> Option<Vec<[u8; 4]>> {
        if self.is_multiplied || image::are_opaque(&made.pixels) {
            return None;
        }
        let solid = |[red, green, blue, _]: [u8; 4]| [red, green, blue, 255];
        let colors = Surface {
            width,
            height,
            pixels: raw.into_iter().map(solid).collect(),
            record: None,
        };
        let fits = colors.pixels.len() == width as usize * height as usize;
        let colors = self.apply(fits.then(|| Arc::new(colors))?)?;
        let pairs = colors.pixels.iter().zip(&made.pixels);
        Some(
            pairs
                .map(|(own, other)| [own[0], own[1], own[2], other[3]])
                .collect(),
        )
    }

    /// Makes the pixels of a bitmap.
    fn apply(&self, surface: Arc<Surface>) -> Option<Arc<Surface>> {
        let whole = [0, 0, surface.width as i32, surface.height as i32];
        let [mut x, mut y, mut width, mut height] = self.part.unwrap_or(whole);
        if width < 0 {
            x += width;
            width = -width;
        }
        if height < 0 {
            y += height;
            height = -height;
        }
        let fits = |width: f64, height: f64| width * height <= f64::from(1 << 28);
        if !fits(width.into(), height.into()) {
            return None;
        }
        let mut made = surface;
        if [x, y, width, height] != whole {
            let mut part = Surface::new(width as u32, height as u32);
            for down in 0..height {
                let row = part.row_mut(down as u32);
                for (across, pixel) in row.iter_mut().enumerate() {
                    *pixel = made.pixel(x + across as i32, y + down);
                }
            }
            made = Arc::new(part);
        }
        let (own_width, own_height) = (f64::from(made.width), f64::from(made.height));
        let (new_width, new_height) = match self.size {
            (Some(width), Some(height)) => (width, height),
            (Some(width), None) => {
                let height = own_height * f64::from(width) / own_width;
                (width, height.ceil() as u32)
            }
            (None, Some(height)) => {
                let width = own_width * f64::from(height) / own_height;
                (width.ceil() as u32, height)
            }
            (None, None) => (made.width, made.height),
        };
        if !fits(new_width.into(), new_height.into()) {
            return None;
        }
        if (new_width, new_height) != (made.width, made.height) {
            made = Arc::new(resized(&made, new_width, new_height, self.is_smooth));
        }
        if self.is_flipped {
            let rows = made.pixels.chunks_exact(made.width as usize).rev();
            made = Arc::new(Surface {
                width: made.width,
                height: made.height,
                pixels: rows.flatten().copied().collect(),
                record: None,
            });
        }
        Some(made)
    }
}

/// Returns a surface with another size.
pub fn resized(surface: &Arc<Surface>, width: u32, height: u32, is_smooth: bool) -> Surface {
    use paint::{Blend, Clip, Matrix, Paint, Rule, Smoothing, Source, Tile};
    let mut made = Surface::new(width, height);
    let matrix = Matrix {
        xx: width as f32 / surface.width as f32,
        yy: height as f32 / surface.height as f32,
        ..Matrix::IDENTITY
    };
    let tile = Tile {
        surface: surface.clone(),
        part: [0.0, 0.0, surface.width as f32, surface.height as f32],
        projection: (&matrix).into(),
        repeats: (false, false),
        smoothing: if is_smooth {
            Smoothing::Smooth
        } else {
            Smoothing::Nearest
        },
    };
    let mut outline = paint::Outline::default();
    let whole = paint::Rect::new(0.0, 0.0, width as f32, height as f32);
    paint::add_rect(&mut outline, &whole);
    let mut paint = Paint::new(Source::Tile(tile));
    paint.blend = Blend::Copy;
    let clip = Clip::new(made.area());
    made.fill(&outline, &Matrix::IDENTITY, Rule::NonZero, &paint, &clip);
    made
}

/// Makes an `ImageBitmap` for a program.
fn create_bitmap(web: &Web, _: Obj, args: &[Value]) -> Result {
    let has_part = args.get(1).is_some_and(|value| value.is_number());
    let options = args.get(if has_part { 5 } else { 1 });
    let options = options.copied().unwrap_or(Value::UNDEFINED);
    let part =
        has_part.then(|| [1, 2, 3, 4].map(|at: usize| args[at].as_number().unwrap_or(0.0) as i32));
    if part.is_some_and(|part| part[2] == 0 || part[3] == 0) {
        let message = "The crop rect width or height is 0.";
        return Err(web.fail(ErrorKind::Range, message));
    }
    let side = |name: &str| {
        let side = web.field(options, name).as_number();
        side.map(|side| side as u32)
    };
    let size = (side("resizeWidth"), side("resizeHeight"));
    if size.0 == Some(0) || size.1 == Some(0) {
        let message = "The resize width or height is equal to 0.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let making = Making {
        part,
        size,
        is_flipped: web.string_field(options, "imageOrientation").as_deref() == Some("flipY"),
        is_smooth: web.string_field(options, "resizeQuality").as_deref() != Some("pixelated"),
        is_multiplied: web.string_field(options, "premultiplyAlpha").as_deref() != Some("none"),
    };
    let promise = web.new_promise();
    let source = args[0].as_object().expect("it was converted");
    if let Some(given) = blob_of(&source) {
        let bytes = given.blob.bytes().to_vec();
        finish_bitmap(
            web,
            promise,
            move || {
                let loaded = Loaded::new(bytes, true)?;
                let surface = loaded.surface()?;
                let raw = loaded.bitmap().map(|bitmap| bitmap.pixels);
                Some((surface, raw, true))
            },
            making,
        );
        return Ok(promise.into());
    }
    if let Some(pixels) = data::<PixelData>(&source) {
        let Some(list) = pixels.pixels() else {
            let message = "The source data has been detached.";
            return Err(web.fail_dom("InvalidStateError", message));
        };
        let raw = (!making.is_multiplied).then(|| list.clone());
        let surface = Surface {
            width: pixels.width,
            height: pixels.height,
            pixels: list.into_iter().map(premultiply).collect(),
            record: None,
        };
        finish_bitmap(
            web,
            promise,
            move || Some((Arc::new(surface), raw, true)),
            making,
        );
        return Ok(promise.into());
    }
    let Some(found) = web.drawable_as(args[0], false)? else {
        let message = "The provided element has not loaded data yet.";
        return Err(web.fail_dom("InvalidStateError", message));
    };
    let raw = if making.is_multiplied {
        None
    } else {
        web.plain_pixels(source, &found.surface)
    };
    finish_bitmap(
        web,
        promise,
        move || Some((found.surface, raw, found.is_clean)),
        making,
    );
    Ok(promise.into())
}

/// Pixels of a bitmap: the same without alpha in the colors, if they are known,
/// and whether programs may look at them.
type Read = (Arc<Surface>, Option<Vec<[u8; 4]>>, bool);

/// Reads pixels in a task and answers a promise with a bitmap of them.
fn finish_bitmap(
    web: &Web,
    promise: Obj,
    read: impl FnOnce() -> Option<Read> + 'static,
    making: Making,
) {
    let global = web.realm().global;
    let held = vec![global.erase(), promise.erase()];
    web.queue_task(held, move |web, held| {
        let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let promise: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let Some(scope) = web.scope_of(global) else {
            return;
        };
        web.enter(scope.realm(), || {
            let made = read().and_then(|(surface, raw, is_clean)| {
                let size = [surface.width, surface.height];
                let surface = making.apply(surface)?;
                let raw = raw.and_then(|raw| making.apply_plain(raw, size, &surface));
                let bitmap = web.new_bitmap(surface, is_clean, making.is_multiplied);
                if let Some(own) = data::<BitmapData>(&bitmap) {
                    *own.raw.borrow_mut() = raw;
                }
                Some(bitmap)
            });
            match made {
                Some(bitmap) => web.resolve_promise(promise, bitmap.into()),
                None => {
                    let message = "The source image could not be decoded.";
                    let _ = web.fail_dom("InvalidStateError", message);
                    web.reject_promise(promise, web.take_exception());
                }
            }
            Ok(())
        });
    });
}

/// Returns a side of a bitmap.
fn bitmap_side(this: Obj, pick: fn(&Surface) -> u32) -> Result {
    let bitmap = data::<BitmapData>(&this).expect("the interface was checked");
    let surface = bitmap.surface.borrow();
    Ok(surface.as_deref().map_or(0, pick).into())
}

/// Returns the data of an `ImageData`.
fn pixels(object: &Obj) -> &PixelData {
    data::<PixelData>(object).expect("the interface was checked")
}

/// Puts pixels of an `ImageData` into a canvas. The numbers are where it goes
/// and which part of it is used.
pub fn put(canvas: &Canvas, pixels: &PixelData, [dx, dy]: [i32; 2], part: [i64; 4]) {
    let Some(list) = pixels.pixels() else { return };
    let (width, height) = (i64::from(pixels.width), i64::from(pixels.height));
    let [mut x, mut y, mut across, mut down] = part;
    if across < 0 {
        x += across;
        across = -across;
    }
    if down < 0 {
        y += down;
        down = -down;
    }
    let (right, bottom) = ((x + across).min(width), (y + down).min(height));
    let (left, top) = (x.max(0), y.max(0));
    canvas.change(|surface| {
        let (most_x, most_y) = (i64::from(surface.width), i64::from(surface.height));
        for y in top..bottom {
            let to_y = y + i64::from(dy);
            if to_y < 0 || to_y >= most_y {
                continue;
            }
            let row = surface.row_mut(to_y as u32);
            for x in left..right {
                let to_x = x + i64::from(dx);
                if to_x >= 0 && to_x < most_x {
                    let pixel: Pixel = premultiply(list[(y * width + x) as usize]);
                    row[to_x as usize] = pixel;
                }
            }
        }
    });
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "ImageData",
        &[
            call(NEW, new_image_data),
            call("width", |_, this, _| Ok(pixels(&this).width.into())),
            call("height", |_, this, _| Ok(pixels(&this).height.into())),
            call("data", |_, this, _| Ok(pixels(&this).array.into())),
            call("colorSpace", |web, this, _| {
                Ok(web.text(if pixels(&this).is_wide {
                    "display-p3"
                } else {
                    "srgb"
                }))
            }),
            call("pixelFormat", |web, this, _| {
                Ok(web.text(if pixels(&this).is_deep() {
                    "rgba-float16"
                } else {
                    "rgba-unorm8"
                }))
            }),
        ],
    ),
    (
        "ImageBitmap",
        &[
            call("width", |_, this, _| {
                bitmap_side(this, |surface| surface.width)
            }),
            call("height", |_, this, _| {
                bitmap_side(this, |surface| surface.height)
            }),
            call("close", |_, this, _| {
                let bitmap = data::<BitmapData>(&this).expect("the interface was checked");
                bitmap.surface.borrow_mut().take();
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "Window WorkerGlobalScope",
        &[call("createImageBitmap", create_bitmap)],
    ),
];
