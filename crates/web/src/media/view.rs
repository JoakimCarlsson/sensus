//! The pictures of videos: for pages, canvases and the programs that want to be
//! told about each.

use super::{HAVE_CURRENT_DATA, HAVE_METADATA, Media};
use crate::form::attribute;
use crate::pixels::Drawable;
use crate::web::Web;
use dom::{Atom, NodeRef, name};
use gc::List;
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::{Args, ErrorKind, NativeFn, Vm};
use layout::tree::Natural;
use paint::Surface;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// How long a picture is waited for that nothing can take the place of.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long a picture is waited for while an older one can be shown.
const HASTE: Duration = Duration::from_millis(60);

/// The members of videos the tables do not have: their names, how many
/// arguments they need, and what they do.
pub const EXTRAS: [(&str, u32, NativeFn); 2] = [
    ("requestVideoFrameCallback", 1, request),
    ("cancelVideoFrameCallback", 1, cancel),
];

/// Returns the video a function was called for.
///
/// # Errors
///
/// Fails if it was called for something else.
fn video_of(web: &Web, args: &Args) -> Result<NodeRef> {
    let node = web
        .as_node(args.this)
        .filter(|node| node.is_html(name::video));
    node.ok_or_else(|| web.fail(ErrorKind::Type, "Illegal invocation"))
}

/// Does what `requestVideoFrameCallback` does.
fn request(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let node = video_of(web, args)?;
    let function = args.get(0);
    if args.list.is_empty() {
        let message = "Failed to execute 'requestVideoFrameCallback' on 'HTMLVideoElement': \
                       1 argument required, but only 0 present.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    if !function.as_object().is_some_and(|own| own.is_callable()) {
        let message = "Failed to execute 'requestVideoFrameCallback' on 'HTMLVideoElement': \
                       parameter 1 is not of type 'Function'.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let media = web.media(node);
    let number = media.last_callback.get() + 1;
    media.last_callback.set(number);
    media.callbacks.borrow_mut().push((number, function));
    web.media_number(node);
    web.want_media_frame(node);
    Ok(number.into())
}

/// Does what `cancelVideoFrameCallback` does.
fn cancel(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let node = video_of(web, args)?;
    if args.list.is_empty() {
        let message = "Failed to execute 'cancelVideoFrameCallback' on 'HTMLVideoElement': \
                       1 argument required, but only 0 present.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let number = web.to_number(args.get(0))? as u32;
    let media = web.media(node);
    media.callbacks.borrow_mut().retain(|own| own.0 != number);
    Ok(Value::UNDEFINED)
}

/// Reports whether a name is that of one of [`EXTRAS`].
pub fn extra(name: &[u8]) -> Option<(&'static str, u32, NativeFn)> {
    EXTRAS.into_iter().find(|own| own.0.as_bytes() == name)
}

impl Web {
    /// Returns the pixels of the picture a video shows, unless it has none.
    pub fn video_surface(&self, node: NodeRef) -> Option<Arc<Surface>> {
        let media = self.media(node);
        if media.reel().is_none() && self.stream_of(node).is_some() {
            self.notice_picture(node);
            let still = media.still.borrow();
            return still.as_ref().map(|own| Arc::clone(&own.0));
        }
        if media.ready.get() < HAVE_CURRENT_DATA && media.shown.borrow().is_none() {
            return None;
        }
        if media.ready.get() >= HAVE_CURRENT_DATA && self.projector(node) {
            let is_hasty = media.since.get().is_some() && media.shown.borrow().is_some();
            let patience = if is_hasty { HASTE } else { PATIENCE };
            let projector = media.projector.borrow();
            let picture = projector.as_ref()?.picture(self.pace(&media), patience);
            if let Some(picture) = picture {
                let mut shown = media.shown.borrow_mut();
                let is_same = shown
                    .as_ref()
                    .is_some_and(|own| Arc::ptr_eq(&own.0, &picture));
                if !is_same {
                    let surface = Arc::new(picture.surface());
                    *shown = Some((picture, surface));
                }
            }
        }
        let shown = media.shown.borrow();
        shown.as_ref().map(|own| Arc::clone(&own.1))
    }

    /// Returns the samples of the picture of a file a video shows, as they were
    /// decoded, and by how many quarters it is turned to the right.
    pub fn video_samples(&self, node: NodeRef) -> Option<(video::Frame, u8)> {
        let media = self.media(node);
        media.reel()?;
        self.video_surface(node)?;
        media.shown.borrow().as_ref()?.0.samples()
    }

    /// Returns the position of a video in microseconds.
    pub fn video_time(&self, node: NodeRef) -> i64 {
        super::spans::micros(self.media(node).now())
    }

    /// Returns what a video shows to a program that draws it. Nothing is
    /// returned before there is a picture.
    pub fn drawable_video(&self, node: NodeRef) -> Option<Drawable> {
        let media = self.media(node);
        if media.ready.get() < HAVE_CURRENT_DATA {
            return None;
        }
        let (width, height) = media.size.get();
        Some(Drawable {
            surface: self.video_surface(node)?,
            size: (width.into(), height.into()),
            is_clean: media.is_clean(),
        })
    }

    /// Returns the picture a video shows before it plays.
    fn poster(&self, node: NodeRef) -> Option<Rc<crate::picture::Loaded>> {
        let text = attribute(node, Atom::new("poster")).filter(|text| !text.is_empty())?;
        let url = self.resolve_url(node.owner(), &text)?;
        self.style_picture(node.owner(), &url.to_string())
    }

    /// Returns the size a video has by itself, if it is known.
    pub fn video_natural(&self, node: NodeRef) -> Option<Natural> {
        let media = self.media(node);
        let is_early = media.has_poster.get() || media.ready.get() < HAVE_CURRENT_DATA;
        let poster = is_early.then(|| self.poster(node)).flatten();
        let (width, height) = media.size.get();
        if media.ready.get() >= HAVE_METADATA && width > 0 && height > 0 {
            return Some(Natural::sized(width.into(), height.into()));
        }
        Some(poster?.natural)
    }

    /// Returns what a video shows in a page, where it covers some pixels.
    /// `draw` makes the pixels of a poster that is a drawing.
    pub fn shown_video(
        &self,
        node: NodeRef,
        size: (u32, u32),
        draw: impl Fn(NodeRef) -> Arc<Surface>,
    ) -> Option<Arc<Surface>> {
        let media = self.media(node);
        let is_empty = media.ready.get() < HAVE_CURRENT_DATA && media.shown.borrow().is_none();
        let is_early = media.has_poster.get() || is_empty;
        let poster = is_early.then(|| self.poster(node)).flatten();
        let Some(poster) = poster else {
            return self.video_surface(node);
        };
        let (width, height) = media.size.get();
        let own = match poster.vector {
            Some(document) => draw(document),
            None => poster.surface_for(size)?,
        };
        let is_alike = {
            let (ours, theirs) = (width * own.height, height * own.width);
            ours.abs_diff(theirs) <= own.width.max(own.height).max(width)
        };
        if width == 0 || height == 0 || is_alike {
            return Some(own);
        }
        Some(Arc::new(framed(&own, size)))
    }

    /// Asks for a frame if a program waits for the next picture of a video.
    pub(super) fn want_media_frame(&self, node: NodeRef) {
        let media = self.media(node);
        if !media.callbacks.borrow().is_empty() && media.ready.get() >= HAVE_CURRENT_DATA {
            self.want_frame();
        }
    }

    /// Tells programs about the pictures of videos of a document that are new.
    pub fn tell_videos(&self, document: NodeRef) {
        let nodes = self.roots.players.nodes.borrow().clone();
        for (_, node) in nodes {
            if node.owner() == document {
                self.tell_video(node);
            }
        }
    }

    /// Tells programs about the picture of a video, if it is new.
    fn tell_video(&self, node: NodeRef) {
        let media = self.media(node);
        let is_ready = media.ready.get() >= HAVE_CURRENT_DATA && !media.seeking.get();
        let is_stream = media.reel().is_none();
        if media.callbacks.borrow().is_empty() || !is_ready {
            return;
        }
        if !is_stream && !self.projector(node) {
            return;
        }
        let is_playing = media.since.get().is_some();
        let patience = match is_playing {
            true => Duration::ZERO,
            false => PATIENCE,
        };
        let picture = if is_stream {
            self.notice_picture(node);
            let still = media.still.borrow();
            still.as_ref().map(|own| i64::from(own.1))
        } else {
            let projector = media.projector.borrow();
            projector
                .as_ref()
                .and_then(|own| own.picture(self.pace(&media), patience))
                .map(|own| own.time())
        };
        if is_playing {
            self.want_frame();
        }
        let Some(picture) = picture else {
            return;
        };
        if media.presented.replace(Some(picture)) == Some(picture) {
            return;
        }
        let time = match is_stream {
            true => super::spans::micros(media.now()),
            false => picture,
        };
        media.presentations.set(media.presentations.get() + 1);
        self.call_back(node, &media, time);
    }

    /// Calls the functions that wait for the next picture of a video, which is
    /// one of some time in microseconds.
    fn call_back(&self, node: NodeRef, media: &Media, time: i64) {
        let last = media.last_callback.get();
        let next = || {
            let mut calls = media.callbacks.borrow_mut();
            let at = calls.iter().position(|own| own.0 <= last)?;
            Some(List::from_vec(&self.heap, vec![calls.remove(at).1]))
        };
        let realm = self.realm_for(node);
        self.enter(realm, || {
            let now = self.clock(node.owner());
            let (width, height) = media.size.get();
            while let Some(function) = next() {
                let about: Obj = self.object_with(&[
                    ("presentationTime", now.into()),
                    ("expectedDisplayTime", now.into()),
                    ("width", width.into()),
                    ("height", height.into()),
                    ("mediaTime", Value::number(time as f64 / 1e6)),
                    ("presentedFrames", media.presentations.get().into()),
                    ("processingDuration", Value::number(0.0)),
                ]);
                let _ = self.enter(realm, || {
                    self.call_object(
                        function[0],
                        "",
                        Value::UNDEFINED,
                        &[now.into(), about.into()],
                    )
                });
            }
            Ok(())
        });
    }
}

/// Puts a picture in the middle of a surface of some size, as large as fits.
fn framed(picture: &Arc<Surface>, size: (u32, u32)) -> Surface {
    let scale = (f64::from(size.0) / f64::from(picture.width.max(1)))
        .min(f64::from(size.1) / f64::from(picture.height.max(1)));
    let side = |own: u32| ((f64::from(own) * scale).round() as u32).max(1);
    let own = crate::pixels::resized(
        picture,
        side(picture.width).min(size.0.max(1)),
        side(picture.height).min(size.1.max(1)),
        true,
    );
    let mut made = Surface::new(size.0.max(1), size.1.max(1));
    let left = ((made.width - own.width) / 2) as usize;
    let top = (made.height - own.height) / 2;
    let rows = own.pixels.chunks_exact(own.width as usize);
    for (down, row) in (0..).zip(rows) {
        made.row_mut(top + down)[left..left + row.len()].copy_from_slice(row);
    }
    made
}
