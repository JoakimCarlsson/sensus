//! What programs can ask of media elements.

use super::reel::Content;
use super::{
    Failure, HAVE_CURRENT_DATA, HAVE_NOTHING, Media, Ranges, can_play, is_ended, ranges, spans,
};
use crate::bind::{Class, both, call};
use crate::convert::shown_number;
use crate::form::attribute;
use crate::idl::Interface;
use crate::object::data;
use crate::reflect::enumerated;
use crate::web::Web;
use dom::{Atom, name};
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};

/// Returns the state of the element an object stands for.
fn state(web: &Web, this: Obj) -> Gc<Media> {
    web.media(web.node(this))
}

/// Returns the number of a property of a `TimeRanges` part.
fn part(web: &Web, this: Obj, index: Value, pick: fn((f64, f64)) -> f64) -> Result {
    let parts = &data::<Ranges>(&this).expect("the object is ranges").0;
    let index = index.as_number().unwrap_or(0.0) as usize;
    match parts.get(index) {
        Some(part) => Ok(Value::number(pick(*part))),
        None => {
            let (count, index) = (parts.len(), index as u32);
            let is_equal = if index as usize == count {
                "or equal to "
            } else {
                ""
            };
            let message = format!(
                "The index provided ({index}) is greater than {is_equal}the maximum bound ({count})."
            );
            Err(web.fail_dom("IndexSizeError", &message))
        }
    }
}

/// Changes the playback rate or the one to start with, which Chrome leaves as it
/// is if it is given one that cannot be had.
fn set_rate(web: &Web, this: Obj, value: Value, is_default: bool) -> Result {
    let node = web.node(this);
    let media = web.media(node);
    let rate = value.as_number().unwrap_or(1.0);
    if rate != 0.0 && !(0.0625..=16.0).contains(&rate) {
        if is_default {
            return Ok(Value::UNDEFINED);
        }
        let message = format!(
            "The provided playback rate ({}) is not in the supported playback range.",
            shown_number(rate)
        );
        return Err(web.fail_dom("NotSupportedError", &message));
    }
    if web.stream_of(node).is_some() {
        return Ok(Value::UNDEFINED);
    }
    if is_default {
        if media.default_rate.replace(rate) != rate {
            web.media_event(node, "ratechange");
        }
    } else if media.rate.get() != rate {
        media.stop_clock();
        media.rate.set(rate);
        web.restart_clock(node);
        web.media_event(node, "ratechange");
    }
    Ok(Value::UNDEFINED)
}

/// Sets what an element plays instead of a file.
fn set_object(web: &Web, this: Obj, value: Value) -> Result {
    if let Some(object) = value.as_object() {
        super::source::use_up(&object);
    }
    state(web, this).object.set(value);
    web.load_media(web.node(this));
    Ok(Value::UNDEFINED)
}

/// The data of a `VideoPlaybackQuality`.
struct Quality {
    /// When it was made.
    time: f64,
    /// How many pictures there were to show.
    total: u32,
    /// How many of them were not, since they were decoded too late.
    dropped: u32,
}

unsafe impl Trace for Quality {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the data of a `VideoPlaybackQuality`.
fn quality(object: &Obj) -> &Quality {
    data::<Quality>(object).expect("the interface was checked")
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLMediaElement",
        &[
            call("error", |web, this, _| {
                let error = state(web, this).error.get();
                Ok(error.map_or(Value::NULL, Value::from))
            }),
            call("currentSrc", |web, this, _| {
                let url = state(web, this).url.borrow().clone();
                Ok(web.text(&url))
            }),
            both(
                "srcObject",
                |web, this, _| Ok(state(web, this).object.get()),
                |web, this, args| set_object(web, this, args[0]),
            ),
            call("networkState", |web, this, _| {
                Ok(u32::from(state(web, this).network.get()).into())
            }),
            call("readyState", |web, this, _| {
                Ok(u32::from(state(web, this).ready.get()).into())
            }),
            both(
                "preload",
                |web, this, _| {
                    let value = attribute(web.node(this), name::preload);
                    let shown = enumerated(this, "preload", value.as_deref()).flatten();
                    Ok(web.text(&shown.unwrap_or_default()))
                },
                |web, this, args| {
                    let value = web.string(args[0]);
                    web.set_attribute(web.node(this), name::preload, &value);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("buffered", |web, this, _| {
                let media = state(web, this);
                let supply = media.supply.borrow();
                let length = supply.as_ref().and_then(|own| own.length.get());
                let found = media.reel().filter(|_| media.ready.get() > HAVE_NOTHING);
                let found = found.map(|reel| reel.open().buffered(length));
                Ok(ranges(web, found.unwrap_or_default().seconds()))
            }),
            call("seekable", |web, this, _| {
                Ok(ranges(web, state(web, this).seekable()))
            }),
            call("played", |web, this, _| {
                let media = state(web, this);
                let mut parts = media.played.borrow().clone();
                let (from, now) = (media.from.get(), media.now());
                if media.since.get().is_some() && now > from {
                    parts.add(spans::micros(from), spans::micros(now), 1);
                }
                Ok(ranges(web, parts.seconds()))
            }),
            call("load", |web, this, _| {
                web.load_media(web.node(this));
                Ok(Value::UNDEFINED)
            }),
            call("canPlayType", |web, _, args| {
                Ok(web.text(can_play(&web.string(args[0]))))
            }),
            call("seeking", |web, this, _| {
                Ok(state(web, this).seeking.get().into())
            }),
            both(
                "currentTime",
                |web, this, _| {
                    let media = state(web, this);
                    web.notice_picture(web.node(this));
                    let time = match media.ready.get() {
                        HAVE_NOTHING => media.start.get(),
                        _ => media.now(),
                    };
                    Ok(Value::number(time))
                },
                |web, this, args| {
                    web.seek_media(web.node(this), args[0].as_number().unwrap_or(0.0));
                    Ok(Value::UNDEFINED)
                },
            ),
            call("duration", |web, this, _| {
                Ok(Value::number(state(web, this).length()))
            }),
            call("paused", |web, this, _| {
                Ok(state(web, this).paused.get().into())
            }),
            call("ended", |web, this, _| {
                let node = web.node(this);
                Ok(is_ended(node, &web.media(node)).into())
            }),
            both(
                "defaultPlaybackRate",
                |web, this, _| Ok(Value::number(state(web, this).default_rate.get())),
                |web, this, args| set_rate(web, this, args[0], true),
            ),
            both(
                "playbackRate",
                |web, this, _| Ok(Value::number(state(web, this).rate.get())),
                |web, this, args| set_rate(web, this, args[0], false),
            ),
            both(
                "preservesPitch",
                |web, this, _| Ok(state(web, this).preserves_pitch.get().into()),
                |web, this, args| {
                    state(web, this).preserves_pitch.set(args[0] == Value::TRUE);
                    web.tune_media(web.node(this));
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "volume",
                |web, this, _| Ok(Value::number(state(web, this).volume.get())),
                |web, this, args| {
                    let volume = args[0].as_number().unwrap_or(0.0);
                    if !(0.0..=1.0).contains(&volume) {
                        return Err(web.fail_range("IndexSizeError", "volume", volume, "[0, 1]"));
                    }
                    if state(web, this).volume.replace(volume) != volume {
                        web.tune_media(web.node(this));
                        web.media_event(web.node(this), "volumechange");
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "muted",
                |web, this, _| Ok(state(web, this).muted.get().into()),
                |web, this, args| {
                    let is_muted = args[0] == Value::TRUE;
                    state(web, this).is_muted_chosen.set(true);
                    if state(web, this).muted.replace(is_muted) != is_muted {
                        web.tune_media(web.node(this));
                        web.media_event(web.node(this), "volumechange");
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("play", |web, this, _| {
                Ok(web.play_media(web.node(this)).into())
            }),
            call("pause", |web, this, _| {
                web.pause_media(web.node(this));
                Ok(Value::UNDEFINED)
            }),
            call("controlsList", |web, this, _| {
                let local = Atom::new("controlslist");
                crate::tokens::list_for(web, this, "controlsList", local)
            }),
            call("textTracks", |web, this, _| {
                let node = web.node(this);
                web.sync_tracks(node);
                Ok(web.track_list(node).into())
            }),
            call("addTextTrack", |web, this, args| {
                let node = web.node(this);
                let kind = web.string(args[0]);
                let label = web.string(args[1]);
                let language = web.string(args[2]);
                Ok(web.add_text_track(node, kind, label, language).into())
            }),
        ],
    ),
    (
        "HTMLVideoElement",
        &[
            call("videoWidth", |web, this, _| {
                Ok(state(web, this).size.get().0.into())
            }),
            call("videoHeight", |web, this, _| {
                Ok(state(web, this).size.get().1.into())
            }),
            call("getVideoPlaybackQuality", |web, this, _| {
                let media = state(web, this);
                let is_shown = media.ready.get() >= HAVE_CURRENT_DATA;
                let running = match media.since.get() {
                    Some(_) => {
                        let part = spans::micros(media.from.get())..spans::micros(media.now());
                        let count = |reel: std::sync::Arc<super::Reel>| reel.open().count(part);
                        media.reel().map_or(0, count)
                    }
                    None => 0,
                };
                let first = usize::from(is_shown && media.pictures.get() + running == 0);
                let late = media
                    .projector
                    .borrow()
                    .as_ref()
                    .map_or(0, |own| own.late());
                let total = (media.pictures.get() + running + first) as u32;
                let made = Quality {
                    time: web.now(),
                    total,
                    dropped: late.min(total),
                };
                let interface = Interface::named("VideoPlaybackQuality");
                Ok(web.new_platform(interface, made).into())
            }),
        ],
    ),
    (
        "VideoPlaybackQuality",
        &[
            call("creationTime", |_, this, _| {
                Ok(Value::number(quality(&this).time))
            }),
            call("totalVideoFrames", |_, this, _| {
                Ok(quality(&this).total.into())
            }),
            call("droppedVideoFrames", |_, this, _| {
                Ok(quality(&this).dropped.into())
            }),
            call("corruptedVideoFrames", |_, _, _| Ok(0u32.into())),
        ],
    ),
    (
        "MediaError",
        &[
            call("code", |_, this, _| {
                let failure = data::<Failure>(&this).expect("the object is an error");
                Ok(u32::from(failure.code).into())
            }),
            call("message", |web, this, _| {
                let failure = data::<Failure>(&this).expect("the object is an error");
                Ok(web.text(&failure.message))
            }),
        ],
    ),
    (
        "TimeRanges",
        &[
            call("length", |_, this, _| {
                let parts = &data::<Ranges>(&this).expect("the object is ranges").0;
                Ok((parts.len() as u32).into())
            }),
            call("start", |web, this, args| {
                part(web, this, args[0], |part| part.0)
            }),
            call("end", |web, this, args| {
                part(web, this, args[0], |part| part.1)
            }),
        ],
    ),
];

impl Media {
    /// Returns the times playback can jump to, in seconds.
    pub(super) fn seekable(&self) -> Vec<(f64, f64)> {
        let Some(reel) = self.reel() else {
            return Vec::new();
        };
        if let Content::Stock(stock) = &*reel.open() {
            let is_unknown = self.is_show() && self.ready.get() == HAVE_NOTHING;
            return match is_unknown || self.is_live_show() {
                true => Vec::new(),
                false => stock.seekable(),
            };
        }
        if self.ready.get() == HAVE_NOTHING {
            return Vec::new();
        }
        let duration = self.duration.get();
        let can_jump = self
            .supply
            .borrow()
            .as_ref()
            .is_some_and(|own| own.can_jump());
        match duration > 0.0 && (duration.is_finite() || can_jump) {
            true if duration.is_finite() => vec![(0.0, duration)],
            _ => vec![(0.0, 0.0)],
        }
    }
}
