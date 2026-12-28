//! Reads the headers of sequences and frames.

use super::bits::Bits;
use super::store::Stored;
use crate::{Broken, Layout, Meaning};
use std::sync::Arc;

/// The reference frames that are kept.
pub(super) type Slots = [Option<Arc<Stored>>; 8];

/// The place of the frame before in lists of references.
pub(super) const LAST: usize = 1;
/// The place of the golden frame in lists of references.
pub(super) const GOLDEN: usize = 4;
/// The place of the first frame that is shown later in lists of references.
pub(super) const BACKWARD: usize = 5;
/// The place of the second frame that is shown later in lists of references.
pub(super) const ALTERNATE_2: usize = 6;
/// The place of the last frame that is shown later in lists of references.
pub(super) const ALTERNATE: usize = 7;

/// The numbers that say that a warp does nothing.
pub(super) const NO_WARP: [i32; 6] = [0, 0, 1 << 16, 0, 0, 1 << 16];

/// What holds for all frames of a sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Sequence {
    /// The profile.
    pub profile: u32,
    /// Whether headers are short as there is only one frame.
    pub is_reduced: bool,
    /// Whether frames say when they are shown, and with how many bits.
    pub time_bits: Option<u32>,
    /// The bits of the time at which frames leave the buffer.
    removal_bits: u32,
    /// The layers of each operating point, and whether it has a decoder model.
    points: Vec<(u32, bool)>,
    /// The bits of the width.
    width_bits: u32,
    /// The bits of the height.
    height_bits: u32,
    /// The largest width.
    pub width: u32,
    /// The largest height.
    pub height: u32,
    /// The bits of differences of frame numbers and of the numbers, if frames
    /// have numbers.
    id_bits: Option<(u32, u32)>,
    /// Whether superblocks have 128 pixels rather than 64.
    pub is_large: bool,
    /// Whether blocks may be filtered while they are predicted.
    pub has_filter_intra: bool,
    /// Whether edges are smoothed for prediction from them.
    pub has_edge_filter: bool,
    /// Whether prediction from edges and frames may be mixed.
    pub has_inter_intra: bool,
    /// Whether two predictions may be mixed by masks.
    pub has_masks: bool,
    /// Whether blocks may be warped.
    has_warp: bool,
    /// Whether filters may differ across and down.
    pub has_dual_filter: bool,
    /// Whether two predictions may be mixed by the distance of their frames.
    pub has_distance: bool,
    /// Whether motion of reference frames may be used.
    has_motion_field: bool,
    /// Whether tools for screen content are on, or nothing if frames say so.
    screen_tools: Option<bool>,
    /// Whether motion is in whole pixels, or nothing if frames say so.
    whole_motion: Option<bool>,
    /// The bits of the place in the order in which frames are shown.
    pub order_bits: u32,
    /// Whether frames may be stretched.
    has_stretch: bool,
    /// Whether the directional filter may be on.
    pub has_cdef: bool,
    /// Whether the restoration filter may be on.
    has_restoration: bool,
    /// The bits of samples.
    pub depth: u32,
    /// How many colour samples there are.
    pub layout: Layout,
    /// What samples mean.
    pub meaning: Meaning,
    /// Whether the quantizers of both colour planes may differ.
    has_colour_deltas: bool,
    /// Whether frames may have grain.
    has_grain: bool,
}

impl Sequence {
    /// Reads the header of a sequence.
    ///
    /// # Errors
    ///
    /// Fails when the header is broken.
    pub fn read(data: &[u8]) -> Result<Sequence, Broken> {
        let bits = &mut Bits::new(data);
        let profile = bits.number(3)?;
        if profile > 2 {
            return Err(Broken("the profile is not known"));
        }
        bits.bit()?;
        let is_reduced = bits.bit()?;
        let mut time_bits = None;
        let mut removal_bits = 0;
        let mut points = vec![(0, false)];
        if is_reduced {
            bits.number(5)?;
        } else {
            (time_bits, removal_bits, points) = Sequence::read_points(bits)?;
        }
        let width_bits = bits.number(4)? + 1;
        let height_bits = bits.number(4)? + 1;
        let width = bits.number(width_bits)? + 1;
        let height = bits.number(height_bits)? + 1;
        let id_bits = if !is_reduced && bits.bit()? {
            let delta = bits.number(4)? + 2;
            Some((delta, delta + bits.number(3)? + 1))
        } else {
            None
        };
        let mut own = Sequence {
            profile,
            is_reduced,
            time_bits,
            removal_bits,
            points,
            width_bits,
            height_bits,
            width,
            height,
            id_bits,
            is_large: bits.bit()?,
            has_filter_intra: bits.bit()?,
            has_edge_filter: bits.bit()?,
            has_inter_intra: false,
            has_masks: false,
            has_warp: false,
            has_dual_filter: false,
            has_distance: false,
            has_motion_field: false,
            screen_tools: None,
            whole_motion: None,
            order_bits: 0,
            has_stretch: false,
            has_cdef: false,
            has_restoration: false,
            depth: 8,
            layout: Layout::Half,
            meaning: Meaning::UNKNOWN,
            has_colour_deltas: false,
            has_grain: false,
        };
        if !is_reduced {
            own.read_tools(bits)?;
        }
        own.has_stretch = bits.bit()?;
        own.has_cdef = bits.bit()?;
        own.has_restoration = bits.bit()?;
        own.read_colour(bits)?;
        own.has_grain = bits.bit()?;
        Ok(own)
    }

    /// Reads times and operating points. Returns the bits of the time of
    /// frames, if they have one, the bits of the time at which they leave the
    /// buffer, and the operating points.
    #[expect(clippy::type_complexity)]
    fn read_points(bits: &mut Bits) -> Result<(Option<u32>, u32, Vec<(u32, bool)>), Broken> {
        let mut time_bits = None;
        let mut removal_bits = 0;
        let mut delay_bits = 0;
        let mut has_model = false;
        if bits.bit()? {
            bits.number(32)?;
            bits.number(32)?;
            let is_steady = bits.bit()?;
            if is_steady {
                bits.skip_long()?;
            }
            has_model = bits.bit()?;
            if has_model {
                delay_bits = bits.number(5)? + 1;
                bits.number(32)?;
                removal_bits = bits.number(5)? + 1;
                let own = bits.number(5)? + 1;
                time_bits = (!is_steady).then_some(own);
            }
        }
        let has_delay = bits.bit()?;
        let count = bits.number(5)? + 1;
        let mut points = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let layers = bits.number(12)?;
            if bits.number(5)? > 7 {
                bits.bit()?;
            }
            let has_own = has_model && bits.bit()?;
            if has_own {
                bits.number(delay_bits)?;
                bits.number(delay_bits)?;
                bits.bit()?;
            }
            if has_delay && bits.bit()? {
                bits.number(4)?;
            }
            points.push((layers, has_own));
        }
        Ok((time_bits, removal_bits, points))
    }

    /// Reads which tools frames may use.
    fn read_tools(&mut self, bits: &mut Bits) -> Result<(), Broken> {
        self.has_inter_intra = bits.bit()?;
        self.has_masks = bits.bit()?;
        self.has_warp = bits.bit()?;
        self.has_dual_filter = bits.bit()?;
        let has_order = bits.bit()?;
        if has_order {
            self.has_distance = bits.bit()?;
            self.has_motion_field = bits.bit()?;
        }
        if !bits.bit()? {
            self.screen_tools = Some(bits.bit()?);
        }
        if self.screen_tools != Some(false) && !bits.bit()? {
            self.whole_motion = Some(bits.bit()?);
        }
        if has_order {
            self.order_bits = bits.number(3)? + 1;
        }
        Ok(())
    }

    /// Reads what samples are and mean.
    fn read_colour(&mut self, bits: &mut Bits) -> Result<(), Broken> {
        let is_deep = bits.bit()?;
        self.depth = if self.profile == 2 && is_deep {
            if bits.bit()? { 12 } else { 10 }
        } else if is_deep {
            10
        } else {
            8
        };
        let is_gray = self.profile != 1 && bits.bit()?;
        if bits.bit()? {
            self.meaning.primaries = bits.number(8)? as u8;
            self.meaning.transfer = bits.number(8)? as u8;
            self.meaning.matrix = bits.number(8)? as u8;
        }
        if is_gray {
            self.meaning.is_full = bits.bit()?;
            self.layout = Layout::Gray;
            return Ok(());
        }
        let Meaning {
            primaries,
            transfer,
            matrix,
            ..
        } = self.meaning;
        if (primaries, transfer, matrix) == (1, 13, 0) {
            self.meaning.is_full = true;
            self.layout = Layout::Full;
        } else {
            self.meaning.is_full = bits.bit()?;
            self.layout = match (self.profile, self.depth) {
                (0, _) => Layout::Half,
                (1, _) => Layout::Full,
                (_, 12) => match (bits.bit()?, ()) {
                    (false, ()) => Layout::Full,
                    (true, ()) if bits.bit()? => Layout::Half,
                    _ => Layout::HalfWide,
                },
                _ => Layout::HalfWide,
            };
            if self.layout == Layout::Half {
                bits.number(2)?;
            }
        }
        if matrix == 0 && self.layout != Layout::Full {
            return Err(Broken("red, green and blue need all their samples"));
        }
        self.has_colour_deltas = bits.bit()?;
        Ok(())
    }

    /// Returns the layers of an operating point as bits, or of the first one
    /// if there is none of that number.
    pub fn layers(&self, point: usize) -> u32 {
        self.points.get(point).unwrap_or(&self.points[0]).0
    }

    /// Returns the difference of two places in the order in which frames are
    /// shown.
    pub fn distance(&self, one: u32, other: u32) -> i32 {
        if self.order_bits == 0 {
            return 0;
        }
        let unused = 32 - self.order_bits;
        (one.wrapping_sub(other) << unused) as i32 >> unused
    }

    /// Returns how many planes there are.
    pub fn planes(&self) -> usize {
        if self.layout == Layout::Gray { 1 } else { 3 }
    }
}

/// How a frame is predicted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// From itself; decoding can start here.
    Key,
    /// From others.
    Inter,
    /// From itself, while others keep their references.
    Intra,
    /// From others; another stream can go on here.
    Switch,
}

impl Kind {
    /// Reports whether frames are predicted only from themselves.
    pub fn is_intra(self) -> bool {
        matches!(self, Kind::Key | Kind::Intra)
    }
}

/// The size of a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Size {
    /// The width before it is stretched.
    pub width: u32,
    /// The height.
    pub height: u32,
    /// The width after it is stretched.
    pub full_width: u32,
    /// The eighths the width is divided by before it is stretched.
    pub stretch: u32,
    /// The width a player should show.
    pub render_width: u32,
    /// The height a player should show.
    pub render_height: u32,
}

impl Size {
    /// Returns the width in blocks of 4 pixels, always an even number.
    pub fn columns(&self) -> usize {
        2 * self.width.div_ceil(8) as usize
    }

    /// Returns the height in blocks of 4 pixels, always an even number.
    pub fn rows(&self) -> usize {
        2 * self.height.div_ceil(8) as usize
    }
}

/// Where tiles start, in blocks of 4 pixels.
#[derive(Clone, Debug, Default)]
pub(super) struct Tiles {
    /// The columns where tiles start, and the end of the last.
    pub columns: Vec<usize>,
    /// The rows where tiles start, and the end of the last.
    pub rows: Vec<usize>,
    /// The bits of the number of a tile.
    pub bits: u32,
    /// The tile whose chances the next frames start with.
    pub kept: usize,
    /// The bytes of the size of a tile.
    pub size_bytes: usize,
}

impl Tiles {
    /// Returns how many tiles there are.
    pub fn count(&self) -> usize {
        (self.columns.len() - 1) * (self.rows.len() - 1)
    }
}

/// The quantizers of a frame.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Quantizers {
    /// The index of the quantizer of brightness.
    pub base: i32,
    /// What is added to the index for the first coefficient of each plane.
    pub first: [i32; 3],
    /// What is added to the index for other coefficients of each plane.
    pub other: [i32; 3],
    /// The matrices of all planes, if there are some.
    pub matrices: Option<[usize; 3]>,
}

/// What segments of a frame have of their own. The features are, in order,
/// the quantizer, four strengths of the loop filter, the reference, skipping
/// and the motion of the whole frame.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Segments {
    /// Whether there are segments.
    pub is_on: bool,
    /// Whether the frame says which blocks are in which segment.
    pub has_map: bool,
    /// Whether it does so by comparing with the frame before.
    pub is_temporal: bool,
    /// The values of the features of each segment, where they have some.
    pub features: [[Option<i32>; 8]; 8],
    /// Whether the segment of a block is known before it is known whether the
    /// block is skipped.
    pub is_early: bool,
    /// The last segment that has a feature.
    pub last: u32,
}

/// The place of the quantizer in the features of segments.
pub(super) const SEGMENT_QUANTIZER: usize = 0;
/// The place of the first strength of the loop filter in the features of
/// segments.
pub(super) const SEGMENT_FILTER: usize = 1;
/// The place of the reference in the features of segments.
pub(super) const SEGMENT_REFERENCE: usize = 5;
/// The place of skipping in the features of segments.
pub(super) const SEGMENT_SKIP: usize = 6;
/// The place of the motion of the whole frame in the features of segments.
pub(super) const SEGMENT_GLOBAL: usize = 7;

/// How the loop filter depends on how blocks are predicted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FilterDeltas {
    /// What is added for each reference.
    pub references: [i32; 8],
    /// What is added for motion of the whole frame and other motion.
    pub modes: [i32; 2],
}

impl FilterDeltas {
    /// What holds where nothing is said.
    pub const USUAL: FilterDeltas = FilterDeltas {
        references: [1, 0, 0, 0, -1, 0, -1, -1],
        modes: [0, 0],
    };
}

/// The settings of the loop filter.
#[derive(Clone, Copy, Debug)]
pub(super) struct LoopFilter {
    /// The strengths for brightness across, brightness down and both colour
    /// planes.
    pub levels: [i32; 4],
    /// How sharp the picture should stay.
    pub sharpness: i32,
    /// Whether strengths depend on how blocks are predicted.
    pub has_deltas: bool,
    /// How they do.
    pub deltas: FilterDeltas,
}

/// Strengths of the directional filter, the first along edges and the second
/// beside them.
pub(super) type CdefStrengths = [i32; 2];

/// The settings of the directional filter.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Cdef {
    /// Whether the filter is on.
    pub is_on: bool,
    /// How much large differences are damped.
    pub damping: i32,
    /// The bits of the choice of strengths.
    pub bits: u32,
    /// The strengths for brightness.
    pub light: [CdefStrengths; 8],
    /// The strengths for colours.
    pub colour: [CdefStrengths; 8],
}

/// A filter that restores pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Restoration {
    /// None.
    #[default]
    None,
    /// A Wiener filter.
    Wiener,
    /// A filter guided by the picture itself.
    Guided,
    /// Each unit says which one.
    Any,
}

/// Which transform sizes blocks use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransformMode {
    /// Always 4 by 4.
    Small,
    /// The largest ones that fit.
    Largest,
    /// Blocks say so.
    Chosen,
}

/// How a warp of the whole frame moves pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum WarpKind {
    /// Not at all.
    #[default]
    None,
    /// By the same for all pixels.
    Move,
    /// With turning and zooming.
    Turn,
    /// In any way that keeps lines straight and side by side.
    Affine,
}

/// Up to 14 points of a line that says how strong grain is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Points {
    /// How many points there are.
    count: usize,
    /// Brightness and strength of each.
    all: [[u8; 2]; 15],
}

impl Points {
    /// Reads up to `most` points.
    fn read(bits: &mut Bits, most: usize) -> Result<Points, Broken> {
        let mut points = Points {
            count: bits.number(4)? as usize,
            all: [[0; 2]; 15],
        };
        if points.count > most {
            return Err(Broken("the grain has too many points"));
        }
        for at in 0..points.count {
            points.all[at] = [bits.number(8)? as u8, bits.number(8)? as u8];
            if at > 0 && points.all[at][0] <= points.all[at - 1][0] {
                return Err(Broken("the points of the grain are out of order"));
            }
        }
        Ok(points)
    }

    /// Returns the points.
    pub fn list(&self) -> &[[u8; 2]] {
        &self.all[..self.count]
    }
}

/// How the grain of a colour plane depends on brightness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct GrainMix {
    /// How much the colour itself counts.
    pub own: i32,
    /// How much brightness counts.
    pub light: i32,
    /// What is added.
    pub offset: i32,
}

/// The grain that is put on a frame when it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Grain {
    /// What random numbers start with.
    pub seed: u32,
    /// How strong grain is for each plane.
    pub points: [Points; 3],
    /// Whether the grain of colours is as strong as that of brightness.
    pub is_from_light: bool,
    /// By how many bits strengths are divided.
    pub strength_shift: u32,
    /// How far grain depends on that of neighbours.
    pub reach: usize,
    /// How it does so for each plane.
    pub weights: [[i32; 25]; 3],
    /// By how many bits the sums of weights are divided.
    pub weight_shift: u32,
    /// By how many further bits random numbers are divided.
    pub scale_shift: u32,
    /// How the grain of both colour planes depends on brightness.
    pub mixes: [GrainMix; 2],
    /// Whether blocks of grain are blended where they meet.
    pub has_overlap: bool,
    /// Whether samples stay in the restricted range.
    pub is_clipped: bool,
}

/// What a frame says before its tiles.
#[derive(Clone, Debug)]
pub(super) struct Header {
    /// How the frame is predicted.
    pub kind: Kind,
    /// Whether the frame is shown at once.
    pub is_shown: bool,
    /// Whether it may be shown later.
    pub is_showable: bool,
    /// Whether errors in frames before do not matter.
    is_resilient: bool,
    /// Whether chances adapt within tiles.
    pub is_adaptive: bool,
    /// Whether palettes may be used.
    pub has_screen_tools: bool,
    /// Whether motion is in whole pixels.
    pub is_whole: bool,
    /// The place in the order in which frames are shown.
    pub order: u32,
    /// The reference whose chances and settings the frame starts with.
    pub primary: Option<usize>,
    /// The slots the frame is put into, as bits.
    pub refresh: u32,
    /// The size.
    pub size: Size,
    /// Whether blocks may be copied from the same frame.
    pub has_copy: bool,
    /// The slots of the references.
    pub slots: [usize; 7],
    /// The places of the references in the order in which frames are shown,
    /// where the first stands for the frame itself.
    pub orders: [u32; 8],
    /// Whether references are shown later than the frame.
    pub is_later: [bool; 8],
    /// Whether motion has eighths of pixels.
    pub is_fine: bool,
    /// The filter for parts of pixels, or nothing if blocks say so.
    pub filter: Option<u8>,
    /// Whether blocks may be warped or overlap.
    pub has_motion_modes: bool,
    /// Whether motion of the references is used.
    pub has_motion_field: bool,
    /// Whether the chances at the end are kept for other frames.
    pub keeps_chances: bool,
    /// Where tiles are.
    pub tiles: Tiles,
    /// The quantizers.
    pub quantizers: Quantizers,
    /// The segments.
    pub segments: Segments,
    /// The bits by which changes of quantizers are multiplied, if blocks
    /// change them.
    pub quantizer_shift: Option<u32>,
    /// The bits by which changes of the loop filter are multiplied, if blocks
    /// change it.
    pub filter_shift: Option<u32>,
    /// Whether these changes differ by plane and direction.
    pub has_filter_planes: bool,
    /// Whether segments are coded without loss.
    pub lossless: [bool; 8],
    /// Whether all segments are.
    pub is_lossless: bool,
    /// The loop filter.
    pub loop_filter: LoopFilter,
    /// The directional filter.
    pub cdef: Cdef,
    /// The restoration of each plane.
    pub restorations: [Restoration; 3],
    /// The bits of the size of units of restoration for each plane.
    pub unit_bits: [u32; 3],
    /// Which transform sizes there are.
    pub transform_mode: TransformMode,
    /// Whether blocks may use two references.
    pub has_pairs: bool,
    /// The references of blocks that skip everything, if such blocks may be.
    pub skip_pair: Option<[usize; 2]>,
    /// Whether blocks may be warped.
    pub has_warp: bool,
    /// Whether there are fewer kinds of transforms.
    pub has_few_transforms: bool,
    /// How each reference is warped.
    pub warp_kinds: [WarpKind; 8],
    /// The numbers of these warps.
    pub warps: [[i32; 6]; 8],
    /// The grain.
    pub grain: Option<Grain>,
}

/// What the header of a frame says.
pub(super) enum Said {
    /// To show the frame in a slot.
    Show(usize),
    /// A new frame.
    New(Box<Header>),
}

/// Reads the header of a frame.
struct Reader<'a, 'b> {
    /// The bits.
    bits: &'a mut Bits<'b>,
    /// The sequence.
    sequence: &'a Sequence,
    /// The references.
    slots: &'a Slots,
}

/// The error of frames that need others that are not there.
const NO_REFERENCE: Broken = Broken("a reference is missing");

/// The bits of the features of segments.
const FEATURE_BITS: [u32; 8] = [8, 6, 6, 6, 6, 3, 0, 0];
/// The largest values of the features of segments.
const FEATURE_MOST: [i32; 8] = [255, 63, 63, 63, 63, 7, 0, 0];

impl Header {
    /// Reads the header of a frame. `layers` are the temporal and spatial
    /// layer.
    ///
    /// # Errors
    ///
    /// Fails when the header is broken or needs references that are missing.
    pub fn read(
        bits: &mut Bits,
        sequence: &Sequence,
        slots: &Slots,
        layers: [u32; 2],
    ) -> Result<Said, Broken> {
        Reader {
            bits,
            sequence,
            slots,
        }
        .read(layers)
    }

    /// Reports whether the frame is predicted only from itself.
    pub fn is_intra(&self) -> bool {
        self.kind.is_intra()
    }

    /// Returns the index of the quantizer of a segment, given that of the
    /// frame or block.
    pub fn quantizer_of(&self, segment: usize, base: i32) -> i32 {
        let features = &self.segments.features[segment];
        match features[SEGMENT_QUANTIZER] {
            Some(delta) if self.segments.is_on => (base + delta).clamp(0, 255),
            _ => base,
        }
    }

    /// Returns a feature of a segment, if it has it.
    pub fn feature(&self, segment: usize, feature: usize) -> Option<i32> {
        self.segments.features[segment][feature].filter(|_| self.segments.is_on)
    }
}

impl Reader<'_, '_> {
    /// Returns the frame in a slot.
    fn slot(&self, at: usize) -> Result<&Stored, Broken> {
        self.slots[at].as_deref().ok_or(NO_REFERENCE)
    }

    /// Reads everything.
    fn read(mut self, layers: [u32; 2]) -> Result<Said, Broken> {
        let sequence = self.sequence;
        let mut kind = Kind::Key;
        let mut is_shown = true;
        let mut is_showable = false;
        let mut is_resilient = true;
        if !sequence.is_reduced {
            if self.bits.bit()? {
                let slot = self.bits.number(3)? as usize;
                if let Some(bits) = sequence.time_bits {
                    self.bits.number(bits)?;
                }
                if let Some((_, bits)) = sequence.id_bits {
                    self.bits.number(bits)?;
                }
                return Ok(Said::Show(slot));
            }
            kind = match self.bits.number(2)? {
                0 => Kind::Key,
                1 => Kind::Inter,
                2 => Kind::Intra,
                _ => Kind::Switch,
            };
            is_shown = self.bits.bit()?;
            if let (true, Some(bits)) = (is_shown, sequence.time_bits) {
                self.bits.number(bits)?;
            }
            is_showable = if is_shown {
                kind != Kind::Key
            } else {
                self.bits.bit()?
            };
            is_resilient =
                kind == Kind::Switch || (kind == Kind::Key && is_shown) || self.bits.bit()?;
        }
        let is_intra = matches!(kind, Kind::Key | Kind::Intra);
        let is_adaptive = !self.bits.bit()?;
        let has_screen_tools = match sequence.screen_tools {
            Some(has) => has,
            None => self.bits.bit()?,
        };
        let mut is_whole = false;
        if has_screen_tools {
            is_whole = match sequence.whole_motion {
                Some(is) => is,
                None => self.bits.bit()?,
            };
        }
        is_whole |= is_intra;
        if let Some((_, bits)) = sequence.id_bits {
            self.bits.number(bits)?;
        }
        let has_size = kind == Kind::Switch || (!sequence.is_reduced && self.bits.bit()?);
        let order = self.bits.number(sequence.order_bits)?;
        let primary = if is_intra || is_resilient {
            None
        } else {
            let own = self.bits.number(3)? as usize;
            (own != 7).then_some(own)
        };
        self.skip_removal(layers)?;
        let refresh = if kind == Kind::Switch || (kind == Kind::Key && is_shown) {
            0xff
        } else {
            self.bits.number(8)?
        };
        if (!is_intra || refresh != 0xff) && is_resilient && sequence.order_bits > 0 {
            for _ in 0..8 {
                self.bits.number(sequence.order_bits)?;
            }
        }
        let mut own = Header {
            kind,
            is_shown,
            is_showable,
            is_resilient,
            is_adaptive,
            has_screen_tools,
            is_whole,
            order,
            primary,
            refresh,
            size: Size::default(),
            has_copy: false,
            slots: [0; 7],
            orders: [order; 8],
            is_later: [false; 8],
            is_fine: false,
            filter: None,
            has_motion_modes: false,
            has_motion_field: false,
            keeps_chances: false,
            tiles: Tiles::default(),
            quantizers: Quantizers::default(),
            segments: Segments::default(),
            quantizer_shift: None,
            filter_shift: None,
            has_filter_planes: false,
            lossless: [false; 8],
            is_lossless: false,
            loop_filter: LoopFilter {
                levels: [0; 4],
                sharpness: 0,
                has_deltas: true,
                deltas: FilterDeltas::USUAL,
            },
            cdef: Cdef::default(),
            restorations: [Restoration::None; 3],
            unit_bits: [8; 3],
            transform_mode: TransformMode::Small,
            has_pairs: false,
            skip_pair: None,
            has_warp: false,
            has_few_transforms: false,
            warp_kinds: [WarpKind::None; 8],
            warps: [NO_WARP; 8],
            grain: None,
        };
        if is_intra {
            own.size = self.read_size(has_size)?;
            own.has_copy =
                has_screen_tools && own.size.full_width == own.size.width && self.bits.bit()?;
        } else {
            self.read_references(&mut own, has_size)?;
        }
        own.keeps_chances = !sequence.is_reduced && is_adaptive && !self.bits.bit()?;
        self.read_rest(&mut own)?;
        Ok(Said::New(Box::new(own)))
    }

    /// Skips the times at which the frame leaves the buffer.
    fn skip_removal(&mut self, layers: [u32; 2]) -> Result<(), Broken> {
        if self.sequence.removal_bits == 0 || !self.bits.bit()? {
            return Ok(());
        }
        for (own, has_model) in &self.sequence.points {
            let is_in = own >> layers[0] & own >> (layers[1] + 8) & 1 == 1;
            if *has_model && (*own == 0 || is_in) {
                self.bits.number(self.sequence.removal_bits)?;
            }
        }
        Ok(())
    }

    /// Reads by how much the frame is stretched and returns the size.
    fn read_stretch(&mut self, mut size: Size) -> Result<Size, Broken> {
        size.stretch = 8;
        if self.sequence.has_stretch && self.bits.bit()? {
            size.stretch = self.bits.number(3)? + 9;
        }
        let width = (size.full_width * 8 + size.stretch / 2) / size.stretch;
        size.width = width.max(size.full_width.min(16));
        Ok(size)
    }

    /// Reads the size, which is that of the sequence if the frame has none of
    /// its own.
    fn read_size(&mut self, has_size: bool) -> Result<Size, Broken> {
        let (mut width, mut height) = (self.sequence.width, self.sequence.height);
        if has_size {
            width = self.bits.number(self.sequence.width_bits)? + 1;
            height = self.bits.number(self.sequence.height_bits)? + 1;
            if width > self.sequence.width || height > self.sequence.height {
                return Err(Broken("a frame is larger than the sequence says"));
            }
        }
        let mut size = self.read_stretch(Size {
            width,
            height,
            full_width: width,
            stretch: 8,
            render_width: width,
            render_height: height,
        })?;
        if self.bits.bit()? {
            size.render_width = self.bits.number(16)? + 1;
            size.render_height = self.bits.number(16)? + 1;
        }
        Ok(size)
    }

    /// Reads which references there are, and what depends on them.
    fn read_references(&mut self, own: &mut Header, has_size: bool) -> Result<(), Broken> {
        let sequence = self.sequence;
        let is_short = sequence.order_bits > 0 && self.bits.bit()?;
        if is_short {
            let last = self.bits.number(3)? as usize;
            let golden = self.bits.number(3)? as usize;
            own.slots = self.find_references(own.order, last, golden)?;
        }
        for slot in &mut own.slots {
            if !is_short {
                *slot = self.bits.number(3)? as usize;
            }
            if let Some((bits, _)) = sequence.id_bits {
                self.bits.number(bits)?;
            }
        }
        own.size = if has_size && !own.is_resilient {
            let mut found = None;
            for slot in own.slots {
                if self.bits.bit()? {
                    found = Some(self.slot(slot)?.size);
                    break;
                }
            }
            match found {
                Some(size) => self.read_stretch(size)?,
                None => self.read_size(true)?,
            }
        } else {
            self.read_size(has_size)?
        };
        own.is_fine = !own.is_whole && self.bits.bit()?;
        if !self.bits.bit()? {
            own.filter = Some(self.bits.number(2)? as u8);
        }
        own.has_motion_modes = self.bits.bit()?;
        own.has_motion_field = !own.is_resilient && sequence.has_motion_field && self.bits.bit()?;
        for (at, slot) in own.slots.into_iter().enumerate() {
            let stored = self.slot(slot)?;
            if (stored.depth, stored.layout) != (sequence.depth, sequence.layout) {
                return Err(Broken("a reference has other samples"));
            }
            let (size, from) = (own.size, stored.size);
            if 2 * size.width < from.full_width
                || 2 * size.height < from.height
                || size.width > 16 * from.full_width
                || size.height > 16 * from.height
            {
                return Err(Broken("a reference has a wrong size"));
            }
            own.orders[at + 1] = stored.order;
            own.is_later[at + 1] = sequence.distance(stored.order, own.order) > 0;
        }
        Ok(())
    }

    /// Finds the references of a frame that names only two of them.
    fn find_references(
        &self,
        order: u32,
        last: usize,
        golden: usize,
    ) -> Result<[usize; 7], Broken> {
        let mut distances = [0; 8];
        for (at, distance) in distances.iter_mut().enumerate() {
            *distance = self.sequence.distance(self.slot(at)?.order, order);
        }
        if distances[last] >= 0 || distances[golden] >= 0 {
            return Err(Broken("a reference is out of order"));
        }
        let mut found = [None; 7];
        found[LAST - 1] = Some(last);
        found[GOLDEN - 1] = Some(golden);
        let mut is_used = [false; 8];
        is_used[last] = true;
        is_used[golden] = true;
        let latest = |is_used: &[bool; 8], is_later: bool| {
            (0..8)
                .filter(|at| !is_used[*at] && (distances[*at] >= 0) == is_later)
                .max_by_key(|at| distances[*at])
        };
        let earliest = |is_used: &[bool; 8]| {
            (0..8)
                .filter(|at| !is_used[*at] && distances[*at] >= 0)
                .min_by_key(|at| distances[*at])
        };
        found[ALTERNATE - 1] = latest(&is_used, true);
        for (place, is_first) in [(ALTERNATE, true), (BACKWARD, false), (ALTERNATE_2, false)] {
            if !is_first {
                found[place - 1] = earliest(&is_used);
            }
            if let Some(at) = found[place - 1] {
                is_used[at] = true;
            }
        }
        for place in [2, 3, BACKWARD, ALTERNATE_2, ALTERNATE] {
            if found[place - 1].is_none() {
                found[place - 1] = latest(&is_used, false);
                if let Some(at) = found[place - 1] {
                    is_used[at] = true;
                }
            }
        }
        let first = (0..8).min_by_key(|at| distances[*at]).unwrap_or(0);
        Ok(found.map(|at| at.unwrap_or(first)))
    }

    /// Reads all that comes behind the references.
    fn read_rest(&mut self, own: &mut Header) -> Result<(), Broken> {
        let primary = match own.primary {
            Some(at) => Some(self.slot(own.slots[at])?),
            None => None,
        };
        let mut warps = [NO_WARP; 8];
        if let Some(stored) = primary {
            warps = stored.warps;
            own.loop_filter.deltas = stored.filter_deltas;
            own.segments.features = stored.features;
        }
        self.read_tiles(own)?;
        self.read_quantizers(own)?;
        self.read_segments(own)?;
        if own.quantizers.base > 0 && self.bits.bit()? {
            own.quantizer_shift = Some(self.bits.number(2)?);
            if !own.has_copy && self.bits.bit()? {
                own.filter_shift = Some(self.bits.number(2)?);
                own.has_filter_planes = self.bits.bit()?;
            }
        }
        let has_deltas = own.quantizers.first != [0; 3] || own.quantizers.other != [0; 3];
        for segment in 0..8 {
            let index = own.quantizer_of(segment, own.quantizers.base);
            own.lossless[segment] = index == 0 && !has_deltas;
        }
        own.is_lossless = own.lossless == [true; 8];
        if own.is_lossless && own.quantizer_shift.is_some() {
            return Err(Broken("quantizers change without loss"));
        }
        self.read_loop_filter(own)?;
        self.read_cdef(own)?;
        self.read_restoration(own)?;
        own.transform_mode = if own.is_lossless {
            TransformMode::Small
        } else if self.bits.bit()? {
            TransformMode::Chosen
        } else {
            TransformMode::Largest
        };
        own.has_pairs = !own.is_intra() && self.bits.bit()?;
        if let Some(pair) = self.find_skip_pair(own)? {
            own.skip_pair = self.bits.bit()?.then_some(pair);
        }
        own.has_warp =
            !own.is_intra() && !own.is_resilient && self.sequence.has_warp && self.bits.bit()?;
        own.has_few_transforms = self.bits.bit()?;
        if !own.is_intra() {
            for (reference, warp) in warps.iter().enumerate().skip(LAST) {
                self.read_warp(own, reference, warp)?;
            }
        }
        if self.sequence.has_grain && (own.is_shown || own.is_showable) {
            own.grain = self.read_grain(own)?;
        }
        Ok(())
    }

    /// Reads where tiles are.
    fn read_tiles(&mut self, own: &mut Header) -> Result<(), Broken> {
        let bits = &mut *self.bits;
        let shift = if self.sequence.is_large { 5 } else { 4 };
        let (columns, rows) = (own.size.columns(), own.size.rows());
        let across = columns.div_ceil(1 << shift);
        let down = rows.div_ceil(1 << shift);
        let most_across = 4096 >> (shift + 2);
        let most_area = (4096 * 2304) >> (2 * (shift + 2));
        let log2 = |size: usize, target: usize| {
            let mut bits = 0;
            while size << bits < target {
                bits += 1;
            }
            bits
        };
        let least_columns = log2(most_across, across);
        let least: u32 = least_columns.max(log2(most_area, across * down));
        let tiles = &mut own.tiles;
        let starts = |count: usize, step: usize, end: usize| {
            let mut starts: Vec<usize> = (0..count).step_by(step).map(|at| at << shift).collect();
            starts.push(end);
            starts
        };
        let (column_bits, row_bits);
        if bits.bit()? {
            let mut own_bits = least_columns;
            while own_bits < log2(1, across.min(64)) && bits.bit()? {
                own_bits += 1;
            }
            let mut other_bits = least.saturating_sub(own_bits);
            while other_bits < log2(1, down.min(64)) && bits.bit()? {
                other_bits += 1;
            }
            tiles.columns = starts(across, across.div_ceil(1 << own_bits), columns);
            tiles.rows = starts(down, down.div_ceil(1 << other_bits), rows);
            (column_bits, row_bits) = (own_bits, other_bits);
        } else {
            let mut widest = 0;
            let mut start = 0;
            while start < across {
                tiles.columns.push(start << shift);
                let size = bits.below((across - start).min(most_across) as u32)? as usize + 1;
                widest = widest.max(size);
                start += size;
            }
            tiles.columns.push(columns);
            let area = if least > 0 {
                (across * down) >> (least + 1)
            } else {
                across * down
            };
            let most_down = (area / widest).max(1);
            start = 0;
            while start < down {
                tiles.rows.push(start << shift);
                start += bits.below((down - start).min(most_down) as u32)? as usize + 1;
            }
            tiles.rows.push(rows);
            column_bits = log2(1, tiles.columns.len() - 1);
            row_bits = log2(1, tiles.rows.len() - 1);
        }
        if tiles.columns.len() > 65 || tiles.rows.len() > 65 {
            return Err(Broken("there are too many tiles"));
        }
        tiles.bits = column_bits + row_bits;
        if tiles.bits > 0 {
            tiles.kept = bits.number(tiles.bits)? as usize;
            tiles.size_bytes = bits.number(2)? as usize + 1;
            if tiles.kept >= tiles.count() {
                return Err(Broken("a tile is missing"));
            }
        }
        Ok(())
    }

    /// Reads a change of the index of quantizers.
    fn read_delta(&mut self) -> Result<i32, Broken> {
        if self.bits.bit()? {
            self.bits.signed(7)
        } else {
            Ok(0)
        }
    }

    /// Reads the quantizers.
    fn read_quantizers(&mut self, own: &mut Header) -> Result<(), Broken> {
        let has_colour = self.sequence.planes() > 1;
        let has_deltas = self.sequence.has_colour_deltas;
        let mut all = Quantizers {
            base: self.bits.int(8)?,
            ..Quantizers::default()
        };
        all.first[0] = self.read_delta()?;
        if has_colour {
            let differs = has_deltas && self.bits.bit()?;
            all.first[1] = self.read_delta()?;
            all.other[1] = self.read_delta()?;
            all.first[2] = all.first[1];
            all.other[2] = all.other[1];
            if differs {
                all.first[2] = self.read_delta()?;
                all.other[2] = self.read_delta()?;
            }
        }
        if self.bits.bit()? {
            let light = self.bits.number(4)? as usize;
            let blue = self.bits.number(4)? as usize;
            let red = if has_deltas {
                self.bits.number(4)? as usize
            } else {
                blue
            };
            all.matrices = Some([light, blue, red]);
        }
        own.quantizers = all;
        Ok(())
    }

    /// Reads the segments.
    fn read_segments(&mut self, own: &mut Header) -> Result<(), Broken> {
        let segments = &mut own.segments;
        segments.is_on = self.bits.bit()?;
        if !segments.is_on {
            segments.features = Default::default();
            return Ok(());
        }
        let mut has_features = true;
        segments.has_map = true;
        if own.primary.is_some() {
            segments.has_map = self.bits.bit()?;
            segments.is_temporal = segments.has_map && self.bits.bit()?;
            has_features = self.bits.bit()?;
        }
        if has_features {
            for feature in segments
                .features
                .iter_mut()
                .flat_map(|own| own.iter_mut().enumerate())
            {
                let (place, value) = feature;
                *value = None;
                if self.bits.bit()? {
                    let (bits, most) = (FEATURE_BITS[place], FEATURE_MOST[place]);
                    *value = Some(if place < SEGMENT_REFERENCE {
                        self.bits.signed(1 + bits)?.clamp(-most, most)
                    } else {
                        self.bits.int(bits)?.clamp(0, most)
                    });
                }
            }
        }
        for (at, features) in segments.features.iter().enumerate() {
            if features.iter().any(Option::is_some) {
                segments.last = at as u32;
            }
            segments.is_early |= features[SEGMENT_REFERENCE..].iter().any(Option::is_some);
        }
        Ok(())
    }

    /// Reads the settings of the loop filter.
    fn read_loop_filter(&mut self, own: &mut Header) -> Result<(), Broken> {
        let filter = &mut own.loop_filter;
        if own.is_lossless || own.has_copy {
            filter.deltas = FilterDeltas::USUAL;
            return Ok(());
        }
        filter.levels[0] = self.bits.int(6)?;
        filter.levels[1] = self.bits.int(6)?;
        if self.sequence.planes() > 1 && (filter.levels[0] > 0 || filter.levels[1] > 0) {
            filter.levels[2] = self.bits.int(6)?;
            filter.levels[3] = self.bits.int(6)?;
        }
        filter.sharpness = self.bits.int(3)?;
        filter.has_deltas = self.bits.bit()?;
        if filter.has_deltas && self.bits.bit()? {
            let deltas = &mut filter.deltas;
            for delta in deltas.references.iter_mut().chain(&mut deltas.modes) {
                if self.bits.bit()? {
                    *delta = self.bits.signed(7)?;
                }
            }
        }
        Ok(())
    }

    /// Reads the settings of the directional filter.
    fn read_cdef(&mut self, own: &mut Header) -> Result<(), Broken> {
        if own.is_lossless || own.has_copy || !self.sequence.has_cdef {
            return Ok(());
        }
        let cdef = &mut own.cdef;
        cdef.is_on = true;
        cdef.damping = self.bits.int(2)? + 3;
        cdef.bits = self.bits.number(2)?;
        for at in 0..1 << cdef.bits {
            let planes = [&mut cdef.light[at], &mut cdef.colour[at]];
            for strengths in planes.into_iter().take(self.sequence.planes()) {
                let first = self.bits.int(4)?;
                let second = self.bits.int(2)?;
                *strengths = [first, second + i32::from(second == 3)];
            }
        }
        Ok(())
    }

    /// Reads the settings of the restoration.
    fn read_restoration(&mut self, own: &mut Header) -> Result<(), Broken> {
        let is_stretched = own.size.width != own.size.full_width;
        let is_whole = own.is_lossless && !is_stretched;
        if is_whole || own.has_copy || !self.sequence.has_restoration {
            return Ok(());
        }
        for own in own.restorations.iter_mut().take(self.sequence.planes()) {
            *own = match self.bits.number(2)? {
                0 => Restoration::None,
                1 => Restoration::Any,
                2 => Restoration::Wiener,
                _ => Restoration::Guided,
            };
        }
        if own.restorations == [Restoration::None; 3] {
            return Ok(());
        }
        let mut shift = self.bits.number(1)?;
        if self.sequence.is_large {
            shift += 1;
        } else if shift == 1 {
            shift += self.bits.number(1)?;
        }
        own.unit_bits = [6 + shift; 3];
        let has_colour = own.restorations[1..] != [Restoration::None; 2];
        if self.sequence.layout == Layout::Half && has_colour {
            let less = self.bits.number(1)?;
            own.unit_bits[1] -= less;
            own.unit_bits[2] -= less;
        }
        Ok(())
    }

    /// Finds the references of blocks that skip everything.
    fn find_skip_pair(&self, own: &Header) -> Result<Option<[usize; 2]>, Broken> {
        if own.is_intra() || !own.has_pairs || self.sequence.order_bits == 0 {
            return Ok(None);
        }
        let distance = |one: u32, other: u32| self.sequence.distance(one, other);
        let mut before: Option<(usize, u32)> = None;
        let mut after: Option<(usize, u32)> = None;
        for (at, order) in own.orders.into_iter().enumerate().skip(1) {
            let from_own = distance(order, own.order);
            if from_own < 0 && before.is_none_or(|best| distance(order, best.1) > 0) {
                before = Some((at, order));
            } else if from_own > 0 && after.is_none_or(|best| distance(order, best.1) < 0) {
                after = Some((at, order));
            }
        }
        let Some(before) = before else {
            return Ok(None);
        };
        if after.is_none() {
            for (at, order) in own.orders.into_iter().enumerate().skip(1) {
                if distance(order, before.1) < 0
                    && after.is_none_or(|best| distance(order, best.1) > 0)
                {
                    after = Some((at, order));
                }
            }
        }
        Ok(after.map(|after| [before.0.min(after.0), before.0.max(after.0)]))
    }

    /// Reads how a reference is warped, given how it was before.
    fn read_warp(
        &mut self,
        own: &mut Header,
        reference: usize,
        before: &[i32; 6],
    ) -> Result<(), Broken> {
        let kind = if !self.bits.bit()? {
            WarpKind::None
        } else if self.bits.bit()? {
            WarpKind::Turn
        } else if self.bits.bit()? {
            WarpKind::Move
        } else {
            WarpKind::Affine
        };
        own.warp_kinds[reference] = kind;
        let warp = &mut own.warps[reference];
        if kind >= WarpKind::Turn {
            warp[2] = self.read_warp_part(before, 2, 12, 15)?;
            warp[3] = self.read_warp_part(before, 3, 12, 15)?;
            if kind == WarpKind::Affine {
                warp[4] = self.read_warp_part(before, 4, 12, 15)?;
                warp[5] = self.read_warp_part(before, 5, 12, 15)?;
            } else {
                warp[4] = -warp[3];
                warp[5] = warp[2];
            }
        }
        if kind >= WarpKind::Move {
            let (size, precision) = if kind == WarpKind::Move {
                let less = u32::from(!own.is_fine);
                (9 - less, 3 - less)
            } else {
                (12, 6)
            };
            warp[0] = self.read_warp_part(before, 0, size, precision)?;
            warp[1] = self.read_warp_part(before, 1, size, precision)?;
        }
        Ok(())
    }

    /// Reads a number of a warp, given all numbers it had before.
    fn read_warp_part(
        &mut self,
        before: &[i32; 6],
        at: usize,
        size: u32,
        precision: u32,
    ) -> Result<i32, Broken> {
        let shift = 16 - precision;
        let is_factor = at % 3 == 2;
        let round = i32::from(is_factor) << 16;
        let sub = i32::from(is_factor) << precision;
        let most = 1 << size;
        let from = (before[at] >> shift) - sub;
        let count = 2 * most + 1;
        let value = self.read_grouped(count)?;
        let value = recentered(count, from + most, value) - most;
        Ok((value << shift) + round)
    }

    /// Reads a number below `count` that is likely small, called
    /// `decode_subexp` in the specification.
    fn read_grouped(&mut self, count: i32) -> Result<i32, Broken> {
        let mut start = 0;
        let mut bits = 3;
        let mut is_first = true;
        loop {
            let size = 1 << bits;
            if count <= start + 3 * size {
                return Ok(self.bits.below((count - start) as u32)? as i32 + start);
            }
            if !self.bits.bit()? {
                return Ok(self.bits.int(bits)? + start);
            }
            start += size;
            bits += u32::from(!is_first);
            is_first = false;
        }
    }

    /// Reads the grain.
    fn read_grain(&mut self, own: &Header) -> Result<Option<Grain>, Broken> {
        let bits = &mut *self.bits;
        if !bits.bit()? {
            return Ok(None);
        }
        let seed = bits.number(16)?;
        if own.kind == Kind::Inter && !bits.bit()? {
            let slot = bits.number(3)? as usize;
            if !own.slots.contains(&slot) {
                return Err(NO_REFERENCE);
            }
            let grain = self.slot(slot)?.grain;
            return Ok(grain.map(|grain| Grain { seed, ..grain }));
        }
        let is_gray = self.sequence.layout == Layout::Gray;
        let light = Points::read(bits, 14)?;
        let is_from_light = !is_gray && bits.bit()?;
        let mut points = [light, Points::default(), Points::default()];
        let is_dark = self.sequence.layout == Layout::Half && light.count == 0;
        if !is_gray && !is_from_light && !is_dark {
            points[1] = Points::read(bits, 10)?;
            points[2] = Points::read(bits, 10)?;
        }
        let strength_shift = bits.number(2)? + 8;
        let reach = bits.number(2)? as usize;
        let count = 2 * reach * (reach + 1);
        let mut weights = [[0; 25]; 3];
        for plane in 0..3 {
            let has_grain = points[plane].count > 0;
            if !has_grain && (plane == 0 || !is_from_light) {
                continue;
            }
            let count = count + usize::from(plane > 0 && light.count > 0);
            for weight in &mut weights[plane][..count] {
                *weight = bits.int(8)? - 128;
            }
        }
        let weight_shift = bits.number(2)? + 6;
        let scale_shift = bits.number(2)?;
        let mut mixes = [GrainMix::default(); 2];
        for (mix, points) in mixes.iter_mut().zip(&points[1..]) {
            if points.count > 0 {
                *mix = GrainMix {
                    own: bits.int(8)? - 128,
                    light: bits.int(8)? - 128,
                    offset: bits.int(9)? - 256,
                };
            }
        }
        Ok(Some(Grain {
            seed,
            points,
            is_from_light,
            strength_shift,
            reach,
            weights,
            weight_shift,
            scale_shift,
            mixes,
            has_overlap: bits.bit()?,
            is_clipped: bits.bit()?,
        }))
    }
}

/// Undoes that a number below `count` was written as its distance from
/// another, called `inverse_recenter` in the specification.
pub(super) fn recentered(count: i32, from: i32, value: i32) -> i32 {
    let undo = |from: i32| {
        if value > 2 * from {
            value
        } else if value & 1 == 1 {
            from - (value + 1) / 2
        } else {
            from + value / 2
        }
    };
    if from * 2 <= count {
        undo(from)
    } else {
        count - 1 - undo(count - 1 - from)
    }
}
