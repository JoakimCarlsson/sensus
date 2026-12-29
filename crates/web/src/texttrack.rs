//! Text tracks: `TextTrack`, their cues and lists, and the `track` element.
//! The media element decides which cues are active.

use crate::bind::{Class, NEW, both, call};
use crate::event;
use crate::exotic::Rules;
use crate::fetching::{Mode, Outcome};
use crate::form::attribute;
use crate::idl::Interface;
use crate::media::is_media;
use crate::object::data;
use crate::vtt;
use crate::web::Web;
use css::sheet::Sheet;
use dom::{NodeRef, name};
use gc::{AnyGc, Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The track is not used.
const DISABLED: u8 = 0;
/// Its cues are followed but not drawn.
const HIDDEN: u8 = 1;
/// Its cues are followed and drawn.
pub const SHOWING: u8 = 2;
/// The file of a `track` element was not asked for.
const NONE: u16 = 0;
/// It is on its way.
const LOADING: u16 = 1;
/// Its cues are there.
const LOADED: u16 = 2;
/// There is no file of cues.
const ERROR: u16 = 3;

/// The data of a `TextTrack`.
pub struct Track {
    /// The kind of a track a program added.
    kind: String,
    /// Its label.
    label: String,
    /// Its language.
    language: String,
    /// The `track` element it belongs to, if it has one.
    element: Option<NodeRef>,
    /// The media element it is a track of.
    pub media: Cell<Option<NodeRef>>,
    /// One of disabled, hidden and showing.
    pub mode: Cell<u8>,
    /// The cues in their order.
    pub cues: RefCell<Vec<Obj>>,
    /// The cues the current position is in.
    pub active: RefCell<Vec<Obj>>,
    /// The object `cues` returns.
    cue_list: Cell<Option<Obj>>,
    /// The object `activeCues` returns.
    active_list: Cell<Option<Obj>>,
    /// How far the file of the element is.
    pub ready: Cell<u16>,
    /// The address as written that was asked for last.
    source: RefCell<Option<String>>,
    /// The number of the last request.
    ticket: Cell<u32>,
    /// The style sheets in its file.
    pub sheets: RefCell<Vec<Rc<Sheet>>>,
}

unsafe impl Trace for Track {
    fn trace(&self, marker: &mut Marker) {
        self.element.trace(marker);
        self.media.trace(marker);
        self.cues.borrow().trace(marker);
        self.active.borrow().trace(marker);
        self.cue_list.trace(marker);
        self.active_list.trace(marker);
    }
}

impl Track {
    /// Returns the `track` element the track belongs to, if it has one.
    pub fn element(&self) -> Option<NodeRef> {
        self.element
    }
}

/// The data of a `VTTCue`.
pub struct CueData {
    /// The track it is in.
    pub track: Cell<Option<Obj>>,
    /// What it says.
    pub own: RefCell<vtt::Cue>,
}

unsafe impl Trace for CueData {
    fn trace(&self, marker: &mut Marker) {
        self.track.trace(marker);
    }
}

/// The data of a `TextTrackCueList`.
struct CueList {
    /// The track whose cues it lists.
    track: Obj,
    /// Whether only the active ones are listed.
    is_active: bool,
}

unsafe impl Trace for CueList {
    fn trace(&self, marker: &mut Marker) {
        self.track.trace(marker);
    }
}

/// The data of a `TextTrackList`.
struct TrackList {
    /// The media element.
    media: NodeRef,
}

unsafe impl Trace for TrackList {
    fn trace(&self, marker: &mut Marker) {
        self.media.trace(marker);
    }
}

/// Returns the data of a track.
pub fn track(object: &Obj) -> &Track {
    data::<Track>(object).expect("the object is a track")
}

/// Returns the data of a cue.
pub fn cue(object: &Obj) -> &CueData {
    data::<CueData>(object).expect("the object is a cue")
}

/// Returns the cues a list shows.
fn listed(object: &Obj) -> Vec<Obj> {
    let list = data::<CueList>(object).expect("the object is a list of cues");
    let track = track(&list.track);
    match list.is_active {
        true => track.active.borrow().clone(),
        false => track.cues.borrow().clone(),
    }
}

/// The properties of a `TextTrackCueList`.
static CUES: Rules = Rules {
    item: Some(|_, object, index| listed(&object).get(index as usize).map(|cue| (*cue).into())),
    count: Some(|_, object| listed(&object).len() as u32),
    ..Rules::NONE
};

/// Returns the tracks of a list.
fn tracks_in(web: &Web, object: Obj) -> Vec<Obj> {
    let list = data::<TrackList>(&object).expect("the object is a list of tracks");
    web.tracks_of(list.media)
}

/// The properties of a `TextTrackList`.
static TRACKS: Rules = Rules {
    item: Some(|web, object, index| {
        let found = tracks_in(web, object).get(index as usize).copied();
        found.map(Value::from)
    }),
    count: Some(|web, object| tracks_in(web, object).len() as u32),
    ..Rules::NONE
};

/// Returns an object as a value, or `null`.
fn value_of(object: Option<Obj>) -> Value {
    object.map_or(Value::NULL, Value::from)
}

/// Returns the kind of a track as programs see it.
fn kind_of(track: &Track) -> String {
    let Some(element) = track.element else {
        return track.kind.clone();
    };
    let Some(written) = attribute(element, name::kind) else {
        return "subtitles".to_owned();
    };
    let written = written.to_ascii_lowercase();
    const KNOWN: [&str; 5] = [
        "subtitles",
        "captions",
        "descriptions",
        "chapters",
        "metadata",
    ];
    match KNOWN.contains(&written.as_str()) {
        true => written,
        false => "metadata".to_owned(),
    }
}

/// Reports whether the cues of a track are drawn over videos.
pub fn is_caption(track: &Track) -> bool {
    matches!(kind_of(track).as_str(), "subtitles" | "captions")
}

/// Returns what a track is called in menus.
pub fn label_of(track: &Track) -> String {
    let read = |local| track.element.and_then(|element| attribute(element, local));
    let label = read(name::label).unwrap_or_else(|| track.label.clone());
    let language = read(name::srclang).unwrap_or_else(|| track.language.clone());
    let mut names = [label, language].into_iter();
    let known = names.find(|own| !own.is_empty());
    known.unwrap_or_else(|| "Unknown".to_owned())
}

/// Puts a cue into the cues of a track, which are ordered by their times.
fn place_cue(track: &Track, object: Obj) {
    let (start, end) = {
        let own = cue(&object).own.borrow();
        (own.start, own.end)
    };
    let mut cues = track.cues.borrow_mut();
    let at = cues.partition_point(|known| {
        let known = cue(known).own.borrow();
        known.start < start || known.start == start && known.end >= end
    });
    cues.insert(at, object);
}

/// Takes a cue out of the cues of a track. Returns whether it was there.
fn drop_cue(track: &Track, object: Obj) -> bool {
    let mut cues = track.cues.borrow_mut();
    let before = cues.len();
    cues.retain(|known| *known != object);
    track.active.borrow_mut().retain(|known| *known != object);
    cues.len() != before
}

impl Web {
    /// Makes a `TextTrack` in the current realm.
    fn new_track(
        &self,
        element: Option<NodeRef>,
        kind: String,
        label: String,
        language: String,
    ) -> Obj {
        let made = Track {
            kind,
            label,
            language,
            element,
            media: Cell::new(None),
            mode: Cell::new(if element.is_some() { DISABLED } else { HIDDEN }),
            cues: RefCell::default(),
            active: RefCell::default(),
            cue_list: Cell::new(None),
            active_list: Cell::new(None),
            ready: Cell::new(NONE),
            source: RefCell::new(None),
            ticket: Cell::new(0),
            sheets: RefCell::default(),
        };
        self.new_platform(Interface::named("TextTrack"), made)
    }

    /// Returns the track of a `track` element.
    pub fn track_of(&self, element: NodeRef) -> Obj {
        if let Some(known) = self.info(element).track.get() {
            return known;
        }
        let made = self.in_realm(self.realm_for(element), || {
            self.new_track(Some(element), String::new(), String::new(), String::new())
        });
        self.info(element).track.set(Some(made));
        made
    }

    /// Makes a `VTTCue` with a prototype.
    fn new_cue(&self, proto: Obj, own: vtt::Cue) -> Obj {
        let made = CueData {
            track: Cell::new(None),
            own: RefCell::new(own),
        };
        self.new_platform_with(proto, Interface::named("VTTCue"), made)
    }

    /// Adds a track a program asked for to a media element.
    pub fn add_text_track(
        &self,
        media: NodeRef,
        kind: String,
        label: String,
        language: String,
    ) -> Obj {
        let made = self.new_track(None, kind, label, language);
        track(&made).media.set(Some(media));
        self.media(media).own_tracks.borrow_mut().push(made);
        self.tell_tracks(media, "addtrack", made);
        made
    }

    /// Returns the `TextTrackList` of a media element.
    pub fn track_list(&self, media: NodeRef) -> Obj {
        if let Some(known) = self.media(media).list.get() {
            return known;
        }
        let made = self.in_realm(self.realm_for(media), || {
            self.new_exotic(
                Interface::named("TextTrackList"),
                &TRACKS,
                TrackList { media },
            )
        });
        self.media(media).list.set(Some(made));
        made
    }

    /// Tells the list of tracks of a media element about one that came or
    /// went.
    pub fn tell_tracks(&self, media: NodeRef, kind: &'static str, changed: Obj) {
        let held = vec![media.erase(), changed.erase()];
        self.queue_task(held, move |web, held| {
            let media: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let changed: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            let Some(list) = web.media(media).list.get() else {
                return;
            };
            web.in_realm(web.realm_for(media), || {
                let interface = Interface::named("TrackEvent");
                let fields = [("track", Value::from(changed))];
                let made = event::new_event(web, interface, kind, 0, &fields);
                event::dispatch(web, list, made);
            });
        });
    }

    /// Changes the mode of a track and does what follows from that.
    fn set_mode(&self, object: Obj, mode: u8) {
        let own = track(&object);
        if own.mode.replace(mode) == mode {
            return;
        }
        if mode == DISABLED {
            own.active.borrow_mut().clear();
        }
        let media = own
            .media
            .get()
            .or_else(|| own.element.and_then(|element| element.parent()))
            .filter(|parent| is_media(*parent));
        if let Some(media) = media {
            self.tracks_changed(media);
        }
        if mode != DISABLED
            && let Some(element) = own.element
        {
            self.schedule_track(element);
        }
        if let Some(media) = media {
            self.time_marches(media, false);
            self.sheets_changed(media.owner());
            self.media_looks_changed(media);
        }
    }

    /// Changes the mode of a track for the user.
    pub fn set_track_mode(&self, object: Obj, mode: u8) {
        self.set_mode(object, mode);
    }

    /// Says once that modes of tracks of a media element changed.
    fn tracks_changed(&self, media: NodeRef) {
        if self.media(media).is_change_waiting.replace(true) {
            return;
        }
        self.queue_task(vec![media.erase()], |web, held| {
            let media: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            web.media(media).is_change_waiting.set(false);
            if let Some(list) = web.media(media).list.get() {
                web.in_realm(web.realm_for(media), || {
                    event::fire(web, list, "change", 0);
                });
            }
        });
    }

    /// Chooses whether a `track` element is used and loads it, once the
    /// program that runs is over.
    pub fn schedule_track(&self, element: NodeRef) {
        if self.global_for(element.owner()).is_none() {
            return;
        }
        let realm = self.realm_for(element);
        let value = self.wrap(element);
        self.in_realm(realm, || {
            self.queue_microtask(
                |vm, args| {
                    let web = Web::of(vm);
                    let element = web.as_node(args.capture(0)).expect("it is an element");
                    web.choose_track(element);
                    web.load_track(element);
                    Ok(Value::UNDEFINED)
                },
                vec![value],
            );
        });
    }

    /// Turns on a track that has the attribute `default`, if no other one of
    /// its group is showing.
    fn choose_track(&self, element: NodeRef) {
        let Some(media) = element.parent().filter(|parent| is_media(*parent)) else {
            return;
        };
        let is_default = element
            .as_element()
            .is_some_and(|element| element.has_attribute(name::default));
        let object = self.track_of(element);
        if !is_default || track(&object).mode.get() != DISABLED {
            return;
        }
        let group = |kind: &str| match kind {
            "subtitles" | "captions" => 1,
            "descriptions" => 2,
            _ => 0,
        };
        let own = group(&kind_of(track(&object)));
        if own == 0 {
            return self.set_mode(object, HIDDEN);
        }
        let is_taken = self.tracks_of(media).iter().any(|other| {
            let other = track(other);
            other.mode.get() == SHOWING && group(&kind_of(other)) == own
        });
        if !is_taken {
            self.set_mode(object, SHOWING);
        }
    }

    /// Asks for the file of a `track` element that is used.
    fn load_track(&self, element: NodeRef) {
        let Some(media) = element.parent().filter(|parent| is_media(*parent)) else {
            return;
        };
        let object = self.track_of(element);
        let own = track(&object);
        if own.mode.get() == DISABLED {
            return;
        }
        let written = attribute(element, name::src);
        if own.ready.get() != NONE && *own.source.borrow() == written {
            return;
        }
        own.source.borrow_mut().clone_from(&written);
        own.ready.set(LOADING);
        let ticket = own.ticket.get() + 1;
        own.ticket.set(ticket);
        let document = element.owner();
        let url = written
            .filter(|written| !written.is_empty())
            .and_then(|written| self.resolve_url(document, &written));
        let Some(url) = url else {
            return self.fail_track(element, ticket);
        };
        let shared = attribute(media, name::crossorigin);
        let mut request = self
            .request(document, url, "track")
            .made_by("track")
            .shared_with(shared.as_deref());
        if shared.is_none() {
            request.mode = Mode::SameOrigin;
        }
        let held: Vec<AnyGc> = vec![element.erase()];
        self.fetch(request, held, move |web, held, outcome| {
            let element: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            web.finish_track(element, ticket, outcome);
        });
    }

    /// Says in a task that the file of a `track` element cannot be had.
    fn fail_track(&self, element: NodeRef, ticket: u32) {
        self.queue_task(vec![element.erase()], move |web, held| {
            let element: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let object = web.track_of(element);
            if track(&object).ticket.get() == ticket {
                track(&object).ready.set(ERROR);
                event::fire_at(web, element, "error", 0);
            }
        });
    }

    /// Reads the file of a `track` element that came.
    fn finish_track(&self, element: NodeRef, ticket: u32, outcome: Outcome) {
        let object = self.track_of(element);
        let own = track(&object);
        if own.ticket.get() != ticket {
            return;
        }
        let cues = outcome
            .ok()
            .filter(|response| response.is_ok())
            .and_then(|response| vtt::parse(&String::from_utf8_lossy(&response.body)));
        let Some(cues) = cues else {
            own.ready.set(ERROR);
            event::fire_at(self, element, "error", 0);
            return;
        };
        let sheets = cues.styles.into_iter().map(|text| {
            Sheet::parse(css::block::Source {
                text: vtt::without_addresses(&text),
                ..Default::default()
            })
        });
        *own.sheets.borrow_mut() = sheets.collect();
        if !own.sheets.borrow().is_empty() {
            self.sheets_changed(element.owner());
        }
        self.in_realm(self.realm_for(element), || {
            let proto = self.proto_of_interface(Interface::named("VTTCue"));
            for read in cues.cues {
                let made = self.new_cue(proto, read);
                cue(&made).track.set(Some(object));
                place_cue(own, made);
            }
        });
        own.ready.set(LOADED);
        if let Some(media) = own.media.get() {
            self.time_marches(media, false);
        }
        event::fire_at(self, element, "load", 0);
    }

    /// Follows a change of the attribute `src` of a `track` element.
    pub fn track_source_changed(&self, element: NodeRef) {
        let object = self.track_of(element);
        let own = track(&object);
        own.cues.borrow_mut().clear();
        own.sheets.borrow_mut().clear();
        own.active.borrow_mut().clear();
        let is_replaced = attribute(element, name::src).is_some_and(|src| !src.is_empty());
        if own.ready.replace(NONE) == LOADING && is_replaced {
            self.queue_task(vec![element.erase()], |web, held| {
                let element: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                event::fire_at(web, element, "error", 0);
            });
        }
        own.ticket.set(own.ticket.get() + 1);
        self.schedule_track(element);
    }

    /// Reports whether a media element waits for the file of a track.
    pub fn is_loading_tracks(&self, media: NodeRef) -> bool {
        self.tracks_of(media).iter().any(|object| {
            let own = track(object);
            own.mode.get() != DISABLED && own.ready.get() == LOADING
        })
    }
}

/// Returns the cue list of a track, or `null` if the track is disabled.
fn cue_list(web: &Web, this: Obj, is_active: bool) -> Value {
    let own = track(&this);
    if own.mode.get() == DISABLED {
        return Value::NULL;
    }
    let place = match is_active {
        true => &own.active_list,
        false => &own.cue_list,
    };
    if let Some(known) = place.get() {
        return known.into();
    }
    let made = web.new_exotic(
        Interface::named("TextTrackCueList"),
        &CUES,
        CueList {
            track: this,
            is_active,
        },
    );
    place.set(Some(made));
    made.into()
}

/// Adds a cue to a track.
fn add_cue(web: &Web, this: Obj, args: &[Value]) -> Result {
    let Some(object) = args[0]
        .as_object()
        .filter(|object| data::<CueData>(object).is_some())
    else {
        return Err(web.fail_argument("parameter 1 is not of type 'TextTrackCue'."));
    };
    let own = track(&this);
    if let Some(before) = cue(&object).track.get() {
        drop_cue(track(&before), object);
    }
    cue(&object).track.set(Some(this));
    place_cue(own, object);
    if let Some(media) = own.media.get() {
        web.time_marches(media, false);
    }
    Ok(Value::UNDEFINED)
}

/// Takes a cue from a track.
fn remove_cue(web: &Web, this: Obj, args: &[Value]) -> Result {
    let object = args[0]
        .as_object()
        .filter(|object| data::<CueData>(object).is_some());
    let was_there = object.is_some_and(|object| drop_cue(track(&this), object));
    let Some(object) = object.filter(|_| was_there) else {
        let message = "The specified cue is not listed in the TextTrack's list of cues.";
        return Err(web.fail_dom("NotFoundError", message));
    };
    cue(&object).track.set(None);
    Ok(Value::UNDEFINED)
}

/// Changes a time or another setting of a cue that orders it, and puts it in
/// its new place.
fn move_cue(web: &Web, this: Obj, change: impl FnOnce(&mut vtt::Cue)) -> Result {
    change(&mut cue(&this).own.borrow_mut());
    if let Some(object) = cue(&this).track.get() {
        let own = track(&object);
        own.cues.borrow_mut().retain(|known| *known != this);
        place_cue(own, this);
        if let Some(media) = own.media.get() {
            web.time_marches(media, false);
        }
    }
    Ok(Value::UNDEFINED)
}

/// Makes a `VTTCue` for a program.
fn construct_cue(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let start = args[0].as_number().unwrap_or(0.0);
    let end = args[1].as_number().unwrap_or(0.0);
    if end.is_nan() || end == f64::NEG_INFINITY {
        return Err(web.fail_argument("The provided double value is non-finite."));
    }
    let own = vtt::Cue::new(start, end, web.string(args[2]));
    Ok(web.new_cue(proto, own).into())
}

/// Returns a text of a cue.
fn read_text(web: &Web, this: Obj, pick: fn(&vtt::Cue) -> &String) -> Result {
    let text = pick(&cue(&this).own.borrow()).clone();
    Ok(web.text(&text))
}

/// Returns a number of a cue, or `auto`.
fn read_auto(web: &Web, this: Obj, pick: fn(&vtt::Cue) -> Option<f64>) -> Result {
    let found = pick(&cue(&this).own.borrow());
    Ok(found.map_or_else(|| web.text("auto"), Value::number))
}

/// Fails unless a number is a percentage.
fn check_percentage(web: &Web, number: f64) -> Result<f64> {
    match (0.0..=100.0).contains(&number) {
        true => Ok(number),
        false => Err(web.fail_range("IndexSizeError", "value", number, "[0, 100]")),
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "TextTrack",
        &[
            call("kind", |web, this, _| Ok(web.text(&kind_of(track(&this))))),
            call("label", |web, this, _| {
                let own = track(&this);
                Ok(match own.element {
                    Some(element) => web.text(&attribute(element, name::label).unwrap_or_default()),
                    None => web.text(&own.label),
                })
            }),
            call("language", |web, this, _| {
                let own = track(&this);
                Ok(match own.element {
                    Some(element) => {
                        web.text(&attribute(element, name::srclang).unwrap_or_default())
                    }
                    None => web.text(&own.language),
                })
            }),
            call("id", |web, this, _| {
                let id = track(&this)
                    .element
                    .and_then(|element| attribute(element, name::id));
                Ok(web.text(&id.unwrap_or_default()))
            }),
            call("inBandMetadataTrackDispatchType", |web, _, _| {
                Ok(web.text(""))
            }),
            both(
                "mode",
                |web, this, _| {
                    let mode = match track(&this).mode.get() {
                        SHOWING => "showing",
                        HIDDEN => "hidden",
                        _ => "disabled",
                    };
                    Ok(web.text(mode))
                },
                |web, this, args| {
                    let mode = match web.string(args[0]).as_str() {
                        "showing" => SHOWING,
                        "hidden" => HIDDEN,
                        "disabled" => DISABLED,
                        _ => return Ok(Value::UNDEFINED),
                    };
                    web.set_mode(this, mode);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("cues", |web, this, _| Ok(cue_list(web, this, false))),
            call("activeCues", |web, this, _| Ok(cue_list(web, this, true))),
            call("addCue", add_cue),
            call("removeCue", remove_cue),
        ],
    ),
    (
        "TextTrackList",
        &[
            call("length", |web, this, _| {
                Ok((tracks_in(web, this).len() as u32).into())
            }),
            call("getTrackById", |web, this, args| {
                let wanted = web.string(args[0]);
                let found = tracks_in(web, this).into_iter().find(|object| {
                    let id = track(object)
                        .element
                        .and_then(|element| attribute(element, name::id));
                    id.unwrap_or_default() == wanted
                });
                Ok(value_of(found))
            }),
        ],
    ),
    (
        "TextTrackCueList",
        &[
            call("length", |_, this, _| {
                Ok((listed(&this).len() as u32).into())
            }),
            call("getCueById", |web, this, args| {
                let wanted = web.string(args[0]);
                let found = listed(&this)
                    .into_iter()
                    .find(|object| !wanted.is_empty() && cue(object).own.borrow().id == wanted);
                Ok(value_of(found))
            }),
        ],
    ),
    (
        "TextTrackCue",
        &[
            call("track", |_, this, _| Ok(value_of(cue(&this).track.get()))),
            both(
                "id",
                |web, this, _| read_text(web, this, |own| &own.id),
                |web, this, args| {
                    cue(&this).own.borrow_mut().id = web.string(args[0]);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "startTime",
                |_, this, _| Ok(Value::number(cue(&this).own.borrow().start)),
                |web, this, args| {
                    let time = args[0].as_number().unwrap_or(0.0);
                    move_cue(web, this, |own| own.start = time)
                },
            ),
            both(
                "endTime",
                |_, this, _| Ok(Value::number(cue(&this).own.borrow().end)),
                |web, this, args| {
                    let time = args[0].as_number().unwrap_or(0.0);
                    if time.is_nan() || time == f64::NEG_INFINITY {
                        return Err(web.fail_argument("The provided double value is non-finite."));
                    }
                    move_cue(web, this, |own| own.end = time)
                },
            ),
            both(
                "pauseOnExit",
                |_, this, _| Ok(cue(&this).own.borrow().pause_on_exit.into()),
                |_, this, args| {
                    cue(&this).own.borrow_mut().pause_on_exit = args[0] == Value::TRUE;
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "VTTCue",
        &[
            call(NEW, construct_cue),
            both(
                "region",
                |_, _, _| Ok(Value::NULL),
                |_, _, _| Ok(Value::UNDEFINED),
            ),
            both(
                "vertical",
                |web, this, _| read_text(web, this, |own| &own.vertical),
                |web, this, args| {
                    cue(&this).own.borrow_mut().vertical = web.string(args[0]);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "snapToLines",
                |_, this, _| Ok(cue(&this).own.borrow().snap_to_lines.into()),
                |_, this, args| {
                    cue(&this).own.borrow_mut().snap_to_lines = args[0] == Value::TRUE;
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "line",
                |web, this, _| read_auto(web, this, |own| own.line),
                |_, this, args| {
                    cue(&this).own.borrow_mut().line = args[0].as_number();
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "lineAlign",
                |web, this, _| read_text(web, this, |own| &own.line_align),
                |web, this, args| {
                    cue(&this).own.borrow_mut().line_align = web.string(args[0]);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "position",
                |web, this, _| read_auto(web, this, |own| own.position),
                |web, this, args| {
                    let position = match args[0].as_number() {
                        Some(number) => Some(check_percentage(web, number)?),
                        None => None,
                    };
                    cue(&this).own.borrow_mut().position = position;
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "positionAlign",
                |web, this, _| read_text(web, this, |own| &own.position_align),
                |web, this, args| {
                    cue(&this).own.borrow_mut().position_align = web.string(args[0]);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "size",
                |_, this, _| Ok(Value::number(cue(&this).own.borrow().size)),
                |web, this, args| {
                    let size = check_percentage(web, args[0].as_number().unwrap_or(0.0))?;
                    cue(&this).own.borrow_mut().size = size;
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "align",
                |web, this, _| read_text(web, this, |own| &own.align),
                |web, this, args| {
                    cue(&this).own.borrow_mut().align = web.string(args[0]);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "text",
                |web, this, _| read_text(web, this, |own| &own.text),
                |web, this, args| {
                    cue(&this).own.borrow_mut().text = web.string(args[0]);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("getCueAsHTML", |web, this, _| {
                let text = cue(&this).own.borrow().text.clone();
                Ok(web.wrap(web.cue_fragment(web.document(), &text)))
            }),
        ],
    ),
    (
        "HTMLTrackElement",
        &[
            call("readyState", |web, this, _| {
                let object = web.track_of(web.node(this));
                Ok(u32::from(track(&object).ready.get()).into())
            }),
            call("track", |web, this, _| {
                Ok(web.track_of(web.node(this)).into())
            }),
        ],
    ),
];

/// Reports whether an element is a `track` element.
pub fn is_track(node: NodeRef) -> bool {
    node.is_html(name::track)
}
