//! Tells which MIME types can be played, as Chrome does on Linux.

use crate::mpeg::Frame;
use crate::{Codec, Sample, mp4, transport};

/// How sure it is that something can be played.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Answer {
    /// It cannot be played.
    No,
    /// Nobody knows before trying.
    Maybe,
    /// It can be played.
    Probably,
}

impl Answer {
    /// Returns what `canPlayType` says.
    pub fn text(self) -> &'static str {
        match self {
            Answer::No => "",
            Answer::Maybe => "maybe",
            Answer::Probably => "probably",
        }
    }
}

/// The container that a MIME type names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Container {
    /// WebM.
    Webm,
    /// Matroska with all that it may hold.
    Matroska,
    /// MP4.
    Mp4,
    /// What Apple and phones call MP4.
    Phone,
    /// Ogg.
    Ogg,
    /// WAVE.
    Wave,
    /// MPEG audio.
    Mpeg,
    /// The same under a name that takes no codecs and is not for Media Source.
    OtherMpeg,
    /// AAC without a container.
    Adts,
    /// FLAC.
    Flac,
    /// A list of other files.
    Playlist,
    /// MPEG transport streams.
    Transport,
}

/// How a codec was written, as far as containers care.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    /// `vp9` without its profile.
    Short,
    /// AAC under the numbers of MPEG-2.
    Second,
    /// Any other way.
    Usual,
}

/// A codec of a `codecs` parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Named {
    /// The codec.
    codec: Codec,
    /// How it was written.
    form: Form,
    /// Whether the variant is known to be played.
    answer: Answer,
    /// Whether Media Source knows the name.
    is_source: bool,
}

/// What a MIME type says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kind {
    /// The container, if it is known.
    pub(crate) container: Option<Container>,
    /// Whether the type is one of sound only.
    is_sound: bool,
    /// The codecs it names. Nothing stands for one that is not known.
    codecs: Vec<Option<Named>>,
    /// Whether it was found out from a part a playlist names.
    pub(crate) is_part: bool,
}

impl Kind {
    /// Reads a MIME type with its parameters.
    pub fn new(mime: &str) -> Kind {
        let (essence, rest) = mime.split_once(';').unwrap_or((mime, ""));
        let written = essence.trim();
        let essence = written.to_ascii_lowercase();
        let container = match essence.as_str() {
            "video/webm" | "audio/webm" => Some(Container::Webm),
            "video/x-matroska" | "audio/x-matroska" | "video/matroska" | "audio/matroska" => {
                Some(Container::Matroska)
            }
            "video/mp4" | "audio/mp4" => Some(Container::Mp4),
            "video/x-m4v" | "audio/x-m4a" | "video/3gpp" => Some(Container::Phone),
            "video/ogg" | "audio/ogg" | "application/ogg" => Some(Container::Ogg),
            "audio/wav" | "audio/x-wav" => Some(Container::Wave),
            "audio/mpeg" => Some(Container::Mpeg),
            "audio/mp3" | "audio/x-mp3" => Some(Container::OtherMpeg),
            "audio/aac" => Some(Container::Adts),
            "audio/flac" => Some(Container::Flac),
            "application/vnd.apple.mpegurl"
            | "application/x-mpegurl"
            | "audio/mpegurl"
            | "audio/x-mpegurl" => Some(Container::Playlist),
            _ if written == "video/mp2t" => Some(Container::Transport),
            _ => None,
        };
        let codecs = parameter(rest, "codecs").unwrap_or_default();
        let codecs = match codecs.trim() {
            "" => Vec::new(),
            names => names.split(',').map(|name| named(name.trim())).collect(),
        };
        Kind {
            container,
            is_sound: essence.starts_with("audio/") && container != Some(Container::Playlist),
            codecs,
            is_part: false,
        }
    }

    /// Returns the kind of a part of a stream that came by itself, from its first
    /// bytes, if it is one that can be played in parts.
    pub fn of_part(bytes: &[u8]) -> Option<Kind> {
        let mut rest = bytes;
        while rest.starts_with(b"ID3") {
            let size = rest.get(6..10)?.iter();
            let size = size.fold(0, |sum, byte| sum << 7 | usize::from(byte & 0x7f));
            rest = rest.get(10 + size..)?;
        }
        let container = match Frame::read(rest, None) {
            Some(Frame::Mpeg(_)) => Container::Mpeg,
            Some(Frame::Adts(_)) => Container::Adts,
            None if mp4::is_part(bytes) => Container::Mp4,
            None if (0..188).any(|at| bytes.get(at..).is_some_and(transport::is_part)) => {
                Container::Transport
            }
            None => return None,
        };
        Some(Kind {
            container: Some(container),
            is_sound: false,
            codecs: Vec::new(),
            is_part: true,
        })
    }

    /// Reports whether it is MPEG audio without a container, which Chrome does not
    /// play from playlists.
    pub fn is_mpeg(&self) -> bool {
        self.container == Some(Container::Mpeg)
    }

    /// Reports whether it is that of a part a playlist names.
    pub fn is_part(&self) -> bool {
        self.is_part
    }

    /// Reports whether it is a transport stream.
    pub fn is_transport(&self) -> bool {
        self.container == Some(Container::Transport)
    }

    /// Returns the codecs it names, without those that are not known.
    pub fn codecs(&self) -> impl Iterator<Item = Codec> {
        self.codecs.iter().flatten().map(|named| named.codec)
    }

    /// Returns what `canPlayType` answers.
    pub fn answer(&self) -> Answer {
        let playable = self.container.filter(|own| *own != Container::Transport);
        let Some(container) = playable else {
            return Answer::No;
        };
        let codecs = self.codecs.iter().map(|named| {
            named
                .filter(|named| self.holds(container, named))
                .map_or(Answer::No, |named| named.answer)
        });
        codecs.min().unwrap_or(match container {
            Container::Mpeg | Container::OtherMpeg | Container::Adts | Container::Flac => {
                Answer::Probably
            }
            _ => Answer::Maybe,
        })
    }

    /// Returns what `MediaSource.isTypeSupported` answers.
    pub fn is_source(&self) -> bool {
        match self.container {
            Some(Container::Mpeg | Container::Adts) => self.codecs.is_empty(),
            Some(Container::Transport) => self.codecs.iter().all(|named| {
                named.is_some_and(|named| {
                    let is_said = named.is_source || named.answer == Answer::Probably;
                    is_said && self.holds(Container::Transport, &named)
                })
            }),
            Some(container @ (Container::Webm | Container::Mp4)) => {
                !self.codecs.is_empty()
                    && self.codecs.iter().all(|named| {
                        named.is_some_and(|named| named.is_source && self.holds(container, &named))
                    })
            }
            _ => false,
        }
    }

    /// Reports whether a source buffer can be made of it, if [`Kind::is_source`].
    /// Transport streams need codecs for that.
    pub fn is_buffer(&self) -> bool {
        let is_made = |named: &Named| named.is_source || named.codec == Codec::Mp3;
        self.container != Some(Container::Transport)
            || (!self.codecs.is_empty() && self.codecs.iter().flatten().all(is_made))
    }

    /// Reports whether a source buffer can be changed to it, for which codecs
    /// need not be named.
    pub fn is_change(&self) -> bool {
        let is_known = matches!(self.container, Some(Container::Webm | Container::Mp4));
        (self.is_source() && self.is_buffer()) || (is_known && self.codecs.is_empty())
    }

    /// Reports whether Media Source makes up the times of what it holds, as it
    /// has none.
    pub fn is_timeless(&self) -> bool {
        matches!(self.container, Some(Container::Mpeg | Container::Adts))
    }

    /// Reports whether it is a type of MP4 files.
    pub fn is_mp4(&self) -> bool {
        self.container == Some(Container::Mp4)
    }

    /// Reports whether it is a type of sound only.
    pub fn is_sound(&self) -> bool {
        self.is_sound
    }

    /// Reports whether a container may hold a codec under the name it has.
    fn holds(&self, container: Container, named: &Named) -> bool {
        use Codec::*;
        let codec = named.codec;
        if self.is_sound && matches!(codec, Av1 | Vp9 | Vp8 | H264) {
            return false;
        }
        match container {
            Container::Webm => matches!(codec, Vp8 | Vp9 | Av1 | Opus | Vorbis),
            Container::Matroska => named.form != Form::Short,
            Container::Mp4 => named.form != Form::Short && !matches!(codec, Vp8 | Vorbis | Pcm(_)),
            Container::Phone => matches!(codec, H264 | Aac),
            Container::Ogg => matches!(codec, Vp8 | Opus | Vorbis | Flac),
            Container::Wave => matches!(codec, Pcm(_)),
            Container::Mpeg => codec == Mp3,
            Container::Playlist => named.form == Form::Usual && matches!(codec, H264 | Aac | Mp3),
            Container::Transport => matches!(codec, H264 | Aac | Mp3),
            Container::OtherMpeg | Container::Adts | Container::Flac => false,
        }
    }
}

/// What can be played of something that names its codecs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Mix {
    /// Whether it has pictures.
    pub has_pictures: bool,
    /// Whether it has sound.
    pub has_sound: bool,
}

impl Mix {
    /// Both.
    pub const ALL: Mix = Mix {
        has_pictures: true,
        has_sound: true,
    };
    /// Only sound.
    pub const SOUND: Mix = Mix {
        has_pictures: false,
        has_sound: true,
    };

    /// Reads a list of codecs. Nothing can be played if one of them is known not
    /// to be, but names of other things do not matter.
    pub fn of(codecs: &str) -> Mix {
        const OTHERS: [&str; 20] = [
            "hvc1", "hev1", "dvh1", "dvhe", "dva1", "dvav", "avc1", "avc3", "vp08", "vp09", "av01",
            "vvc1", "vvi1", "mp4v", "ac-3", "ec-3", "ac-4", "mp4a", "dtsc", "alac",
        ];
        let mut mix = Mix::default();
        for name in codecs.split(',').map(str::trim) {
            match named(name).map(|own| own.codec) {
                Some(Codec::Av1 | Codec::Vp9 | Codec::Vp8 | Codec::H264) => mix.has_pictures = true,
                Some(_) => mix.has_sound = true,
                None if OTHERS.iter().any(|own| name.starts_with(own)) => return Mix::default(),
                None => {}
            }
        }
        mix
    }
}

/// Finds the first parameter of a name. Its quotes are taken off.
fn parameter(mut rest: &str, wanted: &str) -> Option<String> {
    while !rest.is_empty() {
        let mut is_quoted = false;
        let end = rest.find(|letter| {
            is_quoted ^= letter == '"';
            letter == ';' && !is_quoted
        });
        let (own, more) = match end {
            Some(end) => (&rest[..end], &rest[end + 1..]),
            None => (rest, ""),
        };
        let (name, value) = own.split_once('=').unwrap_or((own, ""));
        if name.trim().eq_ignore_ascii_case(wanted) {
            return Some(value.trim().replacen('"', "", 2));
        }
        rest = more;
    }
    None
}

/// Returns the codec a name stands for, unless it leaves open which variant is
/// meant.
pub fn codec_of(name: &str) -> Option<Codec> {
    let own = named(name)?;
    let is_short = own.form == Form::Short || !name.contains('.') && own.answer != Answer::Probably;
    let is_said = !is_short && !matches!(name, "1" | "vp8.0" | "mp4a.40");
    let level = name.get(name.len().saturating_sub(2)..).unwrap_or_default();
    let level = u32::from_str_radix(level, 16).unwrap_or(0);
    let is_known = own.codec != Codec::H264 || AVC_LEVELS.contains(&level);
    (is_said && is_known).then_some(own.codec)
}

/// The levels of H.264, ten times as large as they are called.
const AVC_LEVELS: [u32; 19] = [
    10, 11, 12, 13, 20, 21, 22, 30, 31, 32, 40, 41, 42, 50, 51, 52, 60, 61, 62,
];

/// Reads the name of a codec.
fn named(name: &str) -> Option<Named> {
    let make = |codec, form, answer, is_source| {
        Some(Named {
            codec,
            form,
            answer,
            is_source,
        })
    };
    let sure = |codec, is_source| make(codec, Form::Usual, Answer::Probably, is_source);
    match name {
        "vp8" => sure(Codec::Vp8, true),
        "vp8.0" => sure(Codec::Vp8, false),
        "vp9" => make(Codec::Vp9, Form::Short, Answer::Probably, true),
        "vp9.0" => make(Codec::Vp9, Form::Short, Answer::Probably, false),
        "opus" | "Opus" => sure(Codec::Opus, true),
        "vorbis" => sure(Codec::Vorbis, true),
        "flac" | "fLaC" => sure(Codec::Flac, true),
        "mp3" | "mp4a.69" | "mp4a.6B" => sure(Codec::Mp3, false),
        "mp4a.66" | "mp4a.68" => make(Codec::Aac, Form::Second, Answer::Probably, false),
        "mp4a.67" => make(Codec::Aac, Form::Second, Answer::Probably, true),
        "mp4a.40" => make(Codec::Aac, Form::Usual, Answer::Maybe, false),
        "mp4a.40.2" | "mp4a.40.02" | "mp4a.40.5" | "mp4a.40.05" | "mp4a.40.29" => {
            sure(Codec::Aac, true)
        }
        "avc1" | "avc3" => make(Codec::H264, Form::Usual, Answer::Maybe, false),
        "1" => sure(Codec::Pcm(Sample::I16), false),
        _ => {
            let (first, rest) = name.split_once('.')?;
            match first {
                "avc1" | "avc3" => make(Codec::H264, Form::Usual, h264(rest)?, true),
                "vp09" if is_vp9(rest)? => sure(Codec::Vp9, true),
                "av01" if is_av1(rest)? => sure(Codec::Av1, true),
                _ => None,
            }
        }
    }
}

/// Reads the profile, constraints and level of H.264. Those that are defined
/// but not played for sure may work. The constraints can say that a stream is
/// also one of the simpler profiles, or of the extended one.
fn h264(text: &str) -> Option<Answer> {
    if text.len() != 6 || !text.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let packed = u32::from_str_radix(text, 16).ok()?;
    let (profile, constraints, level) = (packed >> 16, packed >> 8 & 0xff, packed & 0xff);
    if constraints & 3 != 0 {
        return None;
    }
    let is_compatible = constraints & 0xc0 != 0;
    let is_extended = constraints & 0x20 != 0;
    let is_sure = match profile {
        0x42 | 0x4d => true,
        0x64 | 0x6e => is_compatible || !is_extended,
        0x53 | 0x56 | 0x58 | 0x76 | 0x7a | 0x80 | 0xf4 => is_compatible,
        _ => return None,
    };
    Some(match is_sure && AVC_LEVELS.contains(&level) {
        true => Answer::Probably,
        false => Answer::Maybe,
    })
}

/// Reports whether the numbers for primaries that ISO/IEC 23091-2 defines hold
/// one, and in the same way for the transfer.
fn is_colour(primaries: i32, transfer: i32) -> bool {
    matches!(primaries, 1 | 2 | 4..=12 | 22) && matches!(transfer, 1 | 2 | 4..=18)
}

/// Reads what follows `vp09.` and reports whether that is defined.
fn is_vp9(text: &str) -> Option<bool> {
    const LEVELS: [i32; 14] = [10, 11, 20, 21, 30, 31, 40, 41, 50, 51, 52, 60, 61, 62];
    let parts: Option<Vec<i32>> = text.split('.').map(|part| part.parse().ok()).collect();
    let parts = parts?;
    let or = |index: usize, other: i32| parts.get(index).copied().unwrap_or(other);
    Some(
        (3..=8).contains(&parts.len())
            && (0..=3).contains(&parts[0])
            && LEVELS.contains(&parts[1])
            && matches!(parts[2], 8 | 10 | 12)
            && (0..=3).contains(&or(3, 1))
            && is_colour(or(4, 1), or(5, 1))
            && matches!(or(6, 1), 0..=2 | 4..=9 | 11)
            && (0..=1).contains(&or(7, 0)),
    )
}

/// Reads what follows `av01.` and reports whether that is defined.
fn is_av1(text: &str) -> Option<bool> {
    let parts: Vec<&str> = text.split('.').collect();
    let is_number = |text: &str, size: usize| {
        text.len() == size && text.bytes().all(|digit| digit.is_ascii_digit())
    };
    let number = |index: usize, size: usize, other: i32| match parts.get(index) {
        Some(text) if is_number(text, size) => text.parse().unwrap_or(-1),
        Some(_) => -1,
        None => other,
    };
    let level = parts.get(1)?;
    let is_level = level.strip_suffix(['M', 'H']).is_some_and(|level| {
        is_number(level, 2) && level.parse().is_ok_and(|level: u32| level <= 31)
    });
    let is_gray = number(3, 1, 0);
    Some(
        (3..=9).contains(&parts.len())
            && (0..=2).contains(&number(0, 1, 0))
            && is_level
            && matches!(number(2, 2, 0), 8 | 10 | 12)
            && (0..=1).contains(&is_gray)
            && !(is_gray == 1 && number(0, 1, 0) == 1)
            && matches!(number(4, 3, 110), 0 | 10 | 100 | 110..=113)
            && is_colour(number(5, 2, 1), number(6, 2, 1))
            && matches!(number(7, 2, 1), 0..=2 | 4..=9 | 11)
            && (0..=1).contains(&number(8, 1, 0)),
    )
}
