//! Chooses how coarse pictures are, so that they need about as many bits as were
//! asked for, and which of them others come from.

use super::{Rate, Settings};

/// For how many seconds a debt is paid back if pictures are done soon.
const LIVE_WINDOW: f64 = 0.5;
/// For how many seconds a debt is paid back else.
const WINDOW: f64 = 1.5;
/// After how many pictures of the lowest layer the golden one is replaced.
const GOLDEN: u32 = 8;
/// How much of a second's bits a key frame may take.
const KEY_SHARE: f64 = 0.35;
/// The finest and the coarsest step.
const STEPS: (f64, f64) = (4.0, 1828.0);

/// What a picture is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Plan {
    /// Whether it needs no others.
    pub is_key: bool,
    /// The layer of time it belongs to.
    pub layer: u8,
    /// Which of the kept pictures it may come from: the last one, the one of the
    /// middle layer and the golden one. At least one of them is there unless
    /// it is a key frame.
    pub reads: [bool; 3],
    /// Which of them it replaces. A key frame replaces all.
    pub saves: [bool; 3],
    /// How coarse it is next to others.
    pub weight: f64,
}

/// Plans pictures one after the other.
#[derive(Clone, Debug)]
pub(crate) struct Planner {
    /// How many layers of time there are.
    layers: u8,
    /// How many pictures followed the last key frame.
    count: u32,
    /// Whether there was one.
    is_started: bool,
}

impl Planner {
    /// Makes one for so many layers.
    pub fn new(layers: u8) -> Planner {
        Planner {
            layers: layers.clamp(1, 3),
            count: 0,
            is_started: false,
        }
    }

    /// Plans the next picture.
    pub fn next(&mut self, is_key: bool) -> Plan {
        if is_key || !self.is_started {
            (self.is_started, self.count) = (true, 0);
            return Plan {
                is_key: true,
                layer: 0,
                reads: [false; 3],
                saves: [true; 3],
                weight: 0.7,
            };
        }
        self.count = self.count.wrapping_add(1);
        let period = 1 << (self.layers - 1);
        let (at, turn) = (self.count % period, self.count / period);
        let plan = Plan {
            is_key: false,
            layer: 0,
            reads: [true, false, true],
            saves: [false; 3],
            weight: 1.0,
        };
        match (self.layers, at) {
            (_, 0) => {
                let is_golden = turn % GOLDEN == 0;
                let is_better = self.layers > 1 || turn % 4 == 0;
                Plan {
                    saves: [true, false, is_golden],
                    weight: match (is_golden, is_better) {
                        (true, _) => 0.72,
                        (_, true) => 0.85,
                        _ => 1.0,
                    },
                    ..plan
                }
            }
            (2, _) => Plan {
                layer: 1,
                weight: 1.15,
                ..plan
            },
            (_, 2) => Plan {
                layer: 1,
                saves: [false, true, false],
                weight: 1.05,
                ..plan
            },
            (_, at) => Plan {
                layer: 2,
                reads: [true, at == 3, true],
                weight: 1.2,
                ..plan
            },
        }
    }
}

/// Follows how many bits are used and chooses steps.
///
/// Steps are those of coefficients whose size is eight times that of a
/// transform that keeps lengths, for samples of 8 bits: what AC coefficients of
/// VP9 and AV1 are multiplied with, and eight times the size of a step of H.264.
/// Steps of VP8 are half as large.
#[derive(Clone, Debug)]
pub(crate) struct Pace {
    /// Bits a second, unless each picture is given its quantizer.
    speed: Option<f64>,
    /// How long a picture is shown in seconds, or 0 if times tell.
    pause: f64,
    /// For how many seconds a debt is paid back.
    window: f64,
    /// How many bits were used too many.
    debt: f64,
    /// How many bits there are for a picture now.
    share: f64,
    /// The time of the last picture, in microseconds.
    time: Option<i64>,
    /// The step of a picture of the weight 1.
    base: f64,
    /// How many bits a unit of difference needs at a step of one, for key frames
    /// and by layer.
    needs: [f64; 4],
    /// Which of these were measured.
    is_known: [bool; 4],
    /// How many pixels there are.
    pixels: f64,
}

/// Returns the place of what is known about pictures like one.
fn kind(plan: &Plan) -> usize {
    if plan.is_key {
        0
    } else {
        1 + usize::from(plan.layer.min(2))
    }
}

impl Pace {
    /// Makes one.
    pub fn new(settings: &Settings) -> Pace {
        let speed = match settings.rate {
            Rate::Even(bits) | Rate::Varied(bits) => Some(bits.max(1000) as f64),
            Rate::Quantizer => None,
        };
        let is_even = matches!(settings.rate, Rate::Even(_)) || settings.is_live;
        let pause = if settings.frames > 0.0 {
            1.0 / settings.frames.clamp(0.1, 1000.0)
        } else {
            0.0
        };
        Pace {
            speed,
            pause,
            window: if is_even { LIVE_WINDOW } else { WINDOW },
            debt: 0.0,
            share: 0.0,
            time: None,
            base: 0.0,
            needs: [220.0, 110.0, 110.0, 110.0],
            is_known: [false; 4],
            pixels: f64::from(settings.width) * f64::from(settings.height),
        }
    }

    /// Takes other settings and keeps what was learned about the pictures.
    pub fn retune(&mut self, settings: &Settings) {
        *self = Pace {
            time: self.time,
            base: self.base,
            needs: self.needs,
            is_known: self.is_known,
            ..Pace::new(settings)
        };
    }

    /// Returns what a picture differs by, with what noise adds.
    fn detail(&self, detail: u64) -> f64 {
        detail as f64 + self.pixels / 128.0
    }

    /// Chooses the step of a picture that is shown at some time. `detail` tells
    /// how much there is to encode: [`super::search::detail`] for key frames and
    /// [`super::search::Field::rest`] for others.
    pub fn step(&mut self, plan: &Plan, detail: u64, time: i64) -> f64 {
        let Some(speed) = self.speed else {
            return 128.0;
        };
        let passed = match self.time.replace(time) {
            _ if self.pause > 0.0 => self.pause,
            Some(last) => (time.saturating_sub(last) as f64 / 1e6).clamp(0.001, 1.0),
            None => 1.0 / 30.0,
        };
        self.share = speed * passed;
        let detail = self.detail(detail);
        let own = kind(plan);
        let rest = self.debt / (self.window / passed).max(1.0);
        let goal = if plan.is_key {
            let most = (speed * KEY_SHARE).max(self.share);
            (most - self.debt.max(0.0) / 2.0).max(self.share)
        } else {
            (self.share - rest).clamp(self.share / 8.0, self.share * 4.0)
        };
        let need = self.needs[own] * detail;
        let mut base = if plan.is_key {
            need / goal / plan.weight
        } else {
            need / goal
        };
        if self.base > 0.0 {
            let (less, more) = if plan.is_key { (0.4, 2.0) } else { (0.8, 1.35) };
            base = base.clamp(self.base * less, self.base * more);
        }
        base = base.clamp(STEPS.0, STEPS.1);
        self.base = base;
        (base * plan.weight).clamp(STEPS.0, STEPS.1)
    }

    /// Notes how many bits a picture took with a step.
    pub fn spent(&mut self, plan: &Plan, detail: u64, step: f64, bits: usize) {
        let Some(speed) = self.speed else {
            return;
        };
        let bits = bits as f64;
        let own = kind(plan);
        let base = if plan.is_key {
            step
        } else {
            step / plan.weight
        };
        let need = bits * base / self.detail(detail);
        let weight = match (self.is_known[own], plan.is_key) {
            (false, _) => 1.0,
            (_, true) => 0.6,
            _ => 0.12,
        };
        self.needs[own] += (need - self.needs[own]) * weight;
        self.is_known[own] = true;
        if own > 0 {
            for other in 1..4 {
                if !self.is_known[other] {
                    self.needs[other] = need;
                }
            }
        }
        let least = -speed * self.window;
        self.debt = (self.debt + bits - self.share).max(least);
    }

    /// Reports whether a picture took so many more bits than there are for it
    /// that it is better encoded once more. [`Pace::spent`] must have been told
    /// about it; that is taken back.
    pub fn is_too_much(&mut self, plan: &Plan, bits: usize) -> bool {
        let Some(speed) = self.speed else {
            return false;
        };
        let bits = bits as f64;
        let most = if plan.is_key { speed } else { speed * 0.4 };
        let is_over = bits > most.max(self.share * 2.0) && self.base < STEPS.1 * 0.7;
        if is_over {
            self.debt -= bits - self.share;
        }
        is_over
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pictures of three layers only come from such of lower ones.
    #[test]
    fn layers() {
        let mut planner = Planner::new(3);
        let plans: Vec<Plan> = (0..9).map(|_| planner.next(false)).collect();
        let layers: Vec<u8> = plans.iter().map(|own| own.layer).collect();
        assert_eq!(layers, [0, 2, 1, 2, 0, 2, 1, 2, 0]);
        assert!(plans[0].is_key && !plans[1].is_key);
        assert!(
            plans[1..]
                .iter()
                .all(|own| own.saves == [false; 3] || own.layer < 2)
        );
        assert!(plans[1..].iter().all(|own| !own.reads[1] || own.layer == 2));
    }

    /// The bits of a made up format come close to what was asked for.
    #[test]
    fn close() {
        let settings = Settings {
            width: 640,
            height: 360,
            frames: 30.0,
            rate: Rate::Even(1_000_000),
            profile: 0,
            level: 0,
            depth: 8,
            layers: 1,
            is_live: true,
        };
        let (mut pace, mut planner) = (Pace::new(&settings), Planner::new(1));
        let mut all = 0;
        for at in 0..150 {
            let plan = planner.next(false);
            let detail = if plan.is_key {
                90_000
            } else {
                30_000 + at % 7 * 3000
            };
            let step = pace.step(&plan, detail, 0);
            let bits = (detail as f64 * 200.0 / step.powf(1.2)) as usize;
            pace.spent(&plan, detail, step, bits);
            all += bits;
        }
        assert!((4_250_000..5_750_000).contains(&all), "{all}");
    }
}
