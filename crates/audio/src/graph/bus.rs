//! Samples on their way between nodes, and how numbers of channels are matched.

/// How many samples are computed at once if a program does not care.
pub const QUANTUM: usize = 128;
/// The most channels a connection can have.
pub const MOST_CHANNELS: usize = 32;
/// The square root of a half, by which channels count that go to two others.
const HALF_POWER: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// The samples of one channel.
pub type Block = Box<[f32]>;

/// What channels stand for when their number has to change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Meaning {
    /// Places of loudspeakers.
    #[default]
    Speakers,
    /// Nothing: those that are too many are dropped.
    Discrete,
}

/// The samples of some channels.
#[derive(Debug, Default)]
pub struct Bus {
    /// The channels, and some that are not used now.
    blocks: Vec<Block>,
    /// How many samples a channel has.
    size: usize,
    /// How many channels there are.
    count: usize,
    /// Whether all samples are zero.
    is_silent: bool,
    /// Whether what makes the samples does something at all.
    pub is_active: bool,
}

impl Bus {
    /// Makes a silent bus for quanta of a size.
    pub fn new(count: usize, size: usize) -> Bus {
        Bus {
            blocks: vec![vec![0.0; size].into(); count],
            size,
            count,
            is_silent: true,
            is_active: false,
        }
    }

    /// Returns how many samples a channel has.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Makes room for some channels.
    fn grow(&mut self, count: usize) {
        while self.blocks.len() < count {
            self.blocks.push(vec![0.0; self.size].into());
        }
        self.count = count;
    }

    /// Returns the number of channels.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Reports whether all samples are known to be zero.
    pub fn is_silent(&self) -> bool {
        self.is_silent
    }

    /// Returns the channels.
    pub fn channels(&self) -> &[Block] {
        &self.blocks[..self.count]
    }

    /// Returns a channel. Those that are missing repeat the first.
    pub fn channel(&self, at: usize) -> &Block {
        &self.blocks[if at < self.count { at } else { 0 }]
    }

    /// Replaces samples that are no finite numbers with silence.
    pub(super) fn mend(&mut self) {
        for block in &mut self.blocks[..self.count] {
            let is_whole = block.iter().map(|sample| sample * 0.0).sum::<f32>() == 0.0;
            if !is_whole {
                for sample in block.iter_mut().filter(|sample| !sample.is_finite()) {
                    *sample = 0.0;
                }
            }
        }
    }

    /// Makes the bus silent with some channels.
    pub fn clear(&mut self, count: usize) {
        if !self.is_silent {
            self.blocks.iter_mut().for_each(|own| own.fill(0.0));
        }
        self.grow(count);
        self.is_silent = true;
    }

    /// Returns some channels to be written. What was in them stays, so all of
    /// it must be replaced.
    pub fn open(&mut self, count: usize) -> &mut [Block] {
        self.grow(count);
        self.is_silent = false;
        &mut self.blocks[..count]
    }

    /// Takes the samples of another bus.
    pub fn copy(&mut self, from: &Bus) {
        if from.is_silent {
            return self.clear(from.count);
        }
        for (to, from) in self.open(from.count).iter_mut().zip(from.channels()) {
            to.copy_from_slice(from);
        }
    }

    /// Reports whether any sample can be heard.
    pub fn is_loud(&self) -> bool {
        !self.is_silent
            && self
                .channels()
                .iter()
                .any(|block| block.iter().any(|sample| sample.abs() > 1e-10))
    }

    /// Adds the samples of another bus to the channels that are there.
    pub fn mix(&mut self, from: &Bus, meaning: Meaning) {
        if from.is_silent {
            return;
        }
        if self.is_silent && self.count == from.count {
            return self.copy(from);
        }
        self.is_silent = false;
        let (to, from) = (&mut self.blocks[..self.count], from.channels());
        if to.len() != from.len() && meaning == Meaning::Speakers && mix_speakers(to, from) {
            return;
        }
        for (to, from) in to.iter_mut().zip(from) {
            add(to, from, 1.0);
        }
    }
}

/// Adds samples times a number to others.
#[inline]
fn add(to: &mut [f32], from: &[f32], scale: f32) {
    for (to, from) in to.iter_mut().zip(from) {
        *to += from * scale;
    }
}

/// Adds channels to another number of channels that stand for loudspeakers.
/// Returns whether there is a rule for these numbers.
fn mix_speakers(to: &mut [Block], from: &[Block]) -> bool {
    let rules: &[(usize, usize, f32)] = match (from.len(), to.len()) {
        (1, 2 | 4) => &[(0, 0, 1.0), (0, 1, 1.0)],
        (1, 6) => &[(0, 2, 1.0)],
        (2, 4 | 6) => &[(0, 0, 1.0), (1, 1, 1.0)],
        (4, 6) => &[(0, 0, 1.0), (1, 1, 1.0), (2, 4, 1.0), (3, 5, 1.0)],
        (2, 1) => &[(0, 0, 0.5), (1, 0, 0.5)],
        (4, 1) => &[(0, 0, 0.25), (1, 0, 0.25), (2, 0, 0.25), (3, 0, 0.25)],
        (6, 1) => &[
            (0, 0, HALF_POWER),
            (1, 0, HALF_POWER),
            (2, 0, 1.0),
            (4, 0, 0.5),
            (5, 0, 0.5),
        ],
        (4, 2) => &[(0, 0, 0.5), (1, 1, 0.5), (2, 0, 0.5), (3, 1, 0.5)],
        (6, 2) => &[
            (0, 0, 1.0),
            (1, 1, 1.0),
            (2, 0, HALF_POWER),
            (2, 1, HALF_POWER),
            (4, 0, HALF_POWER),
            (5, 1, HALF_POWER),
        ],
        (6, 4) => &[
            (0, 0, 1.0),
            (1, 1, 1.0),
            (2, 0, HALF_POWER),
            (2, 1, HALF_POWER),
            (4, 2, 1.0),
            (5, 3, 1.0),
        ],
        _ => return false,
    };
    for (source, target, scale) in rules {
        add(&mut to[*target], &from[*source], *scale);
    }
    true
}
