//! Pictures that move: when each began and which frame it shows now.
//!
//! A picture begins once it is seen for the first time. Nothing is decoded until
//! somebody paints it, and then only the frame that is due. To know when a
//! picture comes into view, pages with some that never were are looked at after
//! they changed, without decoding or coloring anything.

use crate::picture::Loaded;
use crate::web::Web;
use dom::NodeRef;
use image::Reel;
use paint::Surface;
use render::Shot;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};
use time::clock;

/// How long a frame is shown that says it is shown for less than
/// [`SHORTEST`], in milliseconds.
const USUAL: u64 = 100;
/// The least milliseconds a frame may ask for.
const SHORTEST: u32 = 11;
/// How many times longer than a look at the page took nobody looks again.
const REST: u32 = 20;
/// How deep documents made of shapes are looked for in each other.
const DEEPEST: u32 = 4;

/// The frames of a picture that moves.
pub struct Play {
    /// Reads them.
    reel: RefCell<Reel>,
    /// When each ends, in milliseconds since the first began.
    ends: Vec<u64>,
    /// The frame that was read last.
    last: RefCell<Option<(usize, Arc<Surface>)>>,
    /// Whether they are not turned as the file says.
    is_plain: bool,
}

impl Play {
    /// Finds the frames of a file. Returns nothing if it does not move. They are
    /// turned as the file says, unless they are `is_plain`.
    pub fn new(bytes: &[u8], is_plain: bool) -> Option<Play> {
        let reel = Reel::read(bytes).filter(|reel| reel.count() > 1)?;
        let mut end = 0;
        let ends = reel.durations().map(|duration| {
            end += match duration {
                ..SHORTEST => USUAL,
                own => own.into(),
            };
            end
        });
        Some(Play {
            ends: ends.collect(),
            reel: RefCell::new(reel),
            last: RefCell::default(),
            is_plain,
        })
    }

    /// Returns the number of the frame that is shown some time after the first
    /// was. A picture that is over keeps its last.
    fn at(&self, passed: Duration) -> usize {
        let whole = *self.ends.last().expect("there are frames");
        let passed = passed.as_millis() as u64;
        let loops = u64::from(self.reel.borrow().loops());
        if loops > 0 && passed / whole >= loops {
            return self.ends.len() - 1;
        }
        let passed = passed % whole;
        self.ends.partition_point(|end| *end <= passed)
    }

    /// Returns the pixels of a frame of a file. If it cannot be read, those of
    /// the last that could are returned.
    fn surface(&self, bytes: &[u8], at: usize) -> Option<Arc<Surface>> {
        let mut last = self.last.borrow_mut();
        if let Some((known, surface)) = &*last
            && *known == at
        {
            return Some(surface.clone());
        }
        let mut reel = self.reel.borrow_mut();
        if let Ok(mut picture) = reel.frame(bytes, at) {
            if !self.is_plain {
                picture.turn();
            }
            let surface = Arc::new(Surface::from_bitmap(picture.bitmap));
            *last = Some((reel.last(), surface));
        } else if let Some((known, _)) = &mut *last {
            *known = at;
        }
        last.as_ref().map(|own| own.1.clone())
    }
}

/// What is known of the pictures of all pages that move.
#[derive(Default)]
pub struct Plays {
    /// Those nobody saw yet.
    unseen: RefCell<Vec<Weak<Loaded>>>,
    /// Whether the pages are going to be looked at.
    is_due: Cell<bool>,
    /// Whether they are looked at now, so that no pixels are needed.
    is_looking: Cell<bool>,
    /// Whether every picture shows its first frame now.
    is_still: Cell<bool>,
    /// What the pages were when they were looked at last.
    stamp: Cell<u64>,
    /// When they may be looked at again.
    rest: Cell<Option<Instant>>,
}

impl Plays {
    /// Reports whether pages are only looked at, not painted.
    pub fn is_looking(&self) -> bool {
        self.is_looking.get()
    }
}

/// Changes a cell while a function runs.
fn while_set<R>(cell: &Cell<bool>, value: bool, run: impl FnOnce() -> R) -> R {
    let before = cell.replace(value);
    let made = run();
    cell.set(before);
    made
}

impl Web {
    /// Lets a picture begin once it is seen, again if it was before.
    pub fn let_move(&self, loaded: &Rc<Loaded>) {
        if !loaded.moves() {
            return;
        }
        loaded.begun.set(None);
        let mut unseen = self.plays.unseen.borrow_mut();
        if !unseen.iter().any(|own| own.as_ptr() == Rc::as_ptr(loaded)) {
            unseen.push(Rc::downgrade(loaded));
        }
        self.plays.stamp.set(0);
    }

    /// Notes that a picture is seen, and returns for how long it was.
    fn see_picture(&self, loaded: &Loaded) -> Duration {
        let now = clock::now();
        let begun = loaded.begun.get().unwrap_or(now);
        loaded.begun.set(Some(begun));
        now.saturating_duration_since(begun)
    }

    /// Returns the pixels a page shows of a picture now. They may be fewer than
    /// it has, but not fewer than some size.
    pub fn shown_pixels(&self, loaded: &Loaded, size: (u32, u32)) -> Option<Arc<Surface>> {
        let play = loaded.play.as_ref().filter(|_| !self.plays.is_still.get());
        let passed = play.map(|_| self.see_picture(loaded));
        if self.plays.is_looking() {
            return None;
        }
        match play.zip(passed) {
            Some((play, passed)) => play.surface(&loaded.bytes, play.at(passed)),
            None => loaded.surface_for(size),
        }
    }

    /// Runs a function that paints pictures as if none had moved yet.
    pub fn with_still<R>(&self, run: impl FnOnce() -> R) -> R {
        while_set(&self.plays.is_still, true, run)
    }

    /// Notes that a document made of shapes is seen and returns a number that
    /// changes with the frames of the pictures in it.
    pub fn frames_in(&self, document: NodeRef) -> u64 {
        for own in &*self.plays.unseen.borrow() {
            if let Some(own) = own.upgrade().filter(|own| own.vector == Some(document)) {
                self.see_picture(&own);
            }
        }
        match self.plays.is_still.get() {
            true => u64::MAX,
            false => self.frames_down(document, DEEPEST),
        }
    }

    /// Returns a number that changes with the frames of the pictures in a
    /// document, and of those in the documents in it down to some depth.
    fn frames_down(&self, document: NodeRef, depth: u32) -> u64 {
        let Some(info) = crate::document::info(document) else {
            return 0;
        };
        info.album.all(|pictures| {
            pictures.fold(0, |moment, loaded| {
                let own = match (&loaded.play, loaded.vector) {
                    (Some(play), _) => loaded
                        .begun
                        .get()
                        .map_or(0, |begun| play.at(clock::since(begun)) as u64),
                    (None, Some(inner)) if depth > 0 => {
                        let version = crate::document::document_of(inner).version.get();
                        self.frames_down(inner, depth - 1).wrapping_mul(31) ^ version
                    }
                    _ => return moment,
                };
                (moment ^ own).wrapping_mul(0x0100_0000_01b3)
            })
        })
    }

    /// Looks at the pages soon if they changed and have pictures that nobody
    /// saw yet.
    pub fn notice_plays(&self) {
        let plays = &self.plays;
        if plays.unseen.borrow().is_empty()
            || plays.is_due.get()
            || plays.stamp.get() == self.sight_stamp()
        {
            return;
        }
        plays.is_due.set(true);
        let rest = plays.rest.get();
        let rest = rest.map_or(Duration::ZERO, |rest| {
            rest.saturating_duration_since(clock::now())
        });
        let wait = rest.max(self.until_frame());
        self.queue_timer(wait, crate::task::FRAME, Vec::new(), |web, _| {
            web.plays.is_due.set(false);
            web.look_for_plays();
        });
    }

    /// Looks at the pages, so that the pictures that are seen begin.
    fn look_for_plays(&self) {
        let start = Instant::now();
        while_set(&self.plays.is_looking, true, || {
            let globals = self.roots.globals.borrow().clone();
            for global in globals {
                let scope = self.scope_of(global);
                let scope = scope.filter(|own| own.window.is_some());
                if let Some(scope) = scope.filter(|_| self.parent_of(global).is_none()) {
                    let device = self.device_for(Some(global));
                    let shot = Shot {
                        area: [0.0, 0.0, device.width, device.height],
                        scale: 1.0,
                        base: [0; 4],
                    };
                    let _ = self.shoot(scope.document(), &shot);
                }
            }
        });
        let is_unseen =
            |own: &Weak<Loaded>| own.upgrade().is_some_and(|own| own.begun.get().is_none());
        self.plays.unseen.borrow_mut().retain(is_unseen);
        self.plays.stamp.set(self.sight_stamp());
        let rest = clock::now() + start.elapsed() * REST;
        self.plays.rest.set(Some(rest));
    }

    /// Paints with all pixels, even if pages are only looked at.
    pub fn with_pixels<R>(&self, run: impl FnOnce() -> R) -> R {
        while_set(&self.plays.is_looking, false, run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames follow each other in time, very short ones slowly, and the last
    /// one stays once all loops are over.
    #[test]
    fn keeps_time() {
        let mut file = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff".to_vec();
        file.extend(b"\x21\xff\x0bNETSCAPE2.0\x03\x01\x01\0\0");
        for duration in [1, 5] {
            file.extend([0x21, 0xf9, 4, 0, duration, 0, 0, 0]);
            file.extend([0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0]);
        }
        file.push(0x3b);
        let play = Play::new(&file, false).unwrap();
        let at = |passed| play.at(Duration::from_millis(passed));
        let end = 150 * u64::from(play.reel.borrow().loops());
        assert_eq!([0, 99, 100, 149, 150, 250].map(at), [0, 0, 1, 1, 0, 1]);
        assert_eq!([end - 51, end, end + 20].map(at), [0, 1, 1]);
    }
}
