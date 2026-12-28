//! Tells speech from music and both from silence, to choose how to encode sound.

/// How many samples at 48 kHz are looked at together.
const PART: usize = 960;

/// How many parts are remembered.
const PARTS: usize = 100;

/// The fewest parts that tell speech from music.
const ENOUGH: usize = 40;

/// What was heard so far.
#[derive(Clone, Debug)]
pub struct Listener {
    /// The energy of the part at hand and how many samples it has.
    part: (f32, usize),
    /// The energies of the last parts, in circles.
    energies: [f32; PARTS],
    /// How many parts there were.
    count: usize,
    /// The level of the background in dB.
    floor: f32,
    /// How many samples there were since the last sound that stands out.
    quiet: usize,
    /// How much the sound is like speech, from 0 to 1.
    speech: f32,
}

/// Returns a level in dB for the mean energy of samples.
fn level(energy: f32) -> f32 {
    10.0 * (energy + 1e-10).log10()
}

impl Listener {
    /// Starts without having heard anything.
    pub fn new() -> Self {
        Listener {
            part: (0.0, 0),
            energies: [0.0; PARTS],
            count: 0,
            floor: -60.0,
            quiet: 0,
            speech: 0.0,
        }
    }

    /// Reports whether samples are louder than the background.
    fn stands_out(&self, samples: &[f32]) -> bool {
        let energy: f32 = samples.iter().map(|x| x * x).sum();
        let loudness = level(energy / samples.len().max(1) as f32);
        loudness > (self.floor + 8.0).max(-70.0)
    }

    /// Listens to some samples.
    pub fn hear(&mut self, samples: &[f32]) {
        let energy: f32 = samples.iter().map(|x| x * x).sum();
        if self.stands_out(samples) {
            self.quiet = 0;
        } else {
            self.quiet = self.quiet.saturating_add(samples.len());
        }
        self.part.0 += energy;
        self.part.1 += samples.len();
        if self.part.1 >= PART {
            let mean = self.part.0 / self.part.1 as f32;
            self.part = (0.0, 0);
            self.learn(mean);
        }
    }

    /// Learns from the mean energy of a part.
    fn learn(&mut self, mean: f32) {
        let loudness = level(mean).max(-90.0);
        self.floor = if loudness < self.floor {
            0.5 * (self.floor + loudness)
        } else {
            (self.floor + 0.03).min(-38.0)
        };
        self.energies[self.count % PARTS] = mean;
        self.count += 1;
        let known = &self.energies[..self.count.min(PARTS)];
        if known.len() < ENOUGH {
            return;
        }
        let loud = known.iter().map(|x| x.sqrt()).sum::<f32>() / known.len() as f32;
        if loud < 1e-3 {
            return;
        }
        let is_low = |x: &&f32| x.sqrt() < 0.4 * loud;
        let low = known.iter().filter(is_low).count() as f32 / known.len() as f32;
        let own = ((low - 0.2) * 6.0).clamp(0.0, 1.0);
        self.speech += 0.05 * (own - self.speech);
    }

    /// Reports whether something stands out from the background.
    pub fn is_active(&self) -> bool {
        self.quiet < PART * 5
    }

    /// Reports whether nothing stood out for so long that nobody misses it, and
    /// nothing does in the next samples of any channel.
    pub fn is_pause(&self, next: &[impl AsRef<[f32]>]) -> bool {
        let is_loud = next.iter().any(|own| self.stands_out(own.as_ref()));
        self.quiet >= PART * 10 && !is_loud
    }

    /// Returns how much the sound is like speech, from 0 to 1.
    pub fn speech(&self) -> f32 {
        self.speech
    }
}
