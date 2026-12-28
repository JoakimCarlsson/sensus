//! The order in which pictures are shown.

use super::buffer::NEVER;
use super::header::{Header, Part};
use super::sets::{Order, Sequence};

/// What must be known about the pictures before one to tell when it is shown.
#[derive(Default)]
pub struct Clock {
    /// The high bits of when the last picture that is referred to is shown.
    high: i32,
    /// The low bits of that.
    low: i32,
    /// What is added to the numbers of frames.
    offset: i32,
    /// The number of the last frame.
    number: u32,
    /// The number of the last frame that is referred to.
    pub reference: u32,
}

impl Clock {
    /// Returns when the fields of a picture are shown.
    pub fn order(&mut self, header: &Header, sequence: &Sequence) -> [i32; 2] {
        if header.is_key {
            *self = Clock::default();
        }
        let [step, bottom_step] = header.order_steps;
        let (top, bottom) = match &sequence.order {
            Order::Bits(bits) => {
                let all = 1i32 << bits;
                let low = header.order as i32;
                let mut high = self.high;
                if low < self.low && self.low - low >= all / 2 {
                    high = high.wrapping_add(all);
                } else if low > self.low && low - self.low > all / 2 {
                    high = high.wrapping_sub(all);
                }
                if header.is_referred {
                    (self.high, self.low) = (high, low);
                }
                let top = high.wrapping_add(low);
                (top, top.wrapping_add(bottom_step))
            }
            _ => {
                let (top, bottom) = self.count(header.number, header.is_referred, sequence);
                let top = top.wrapping_add(step);
                match header.part {
                    Part::Bottom => (top, top.wrapping_add(bottom)),
                    _ => (top, top.wrapping_add(bottom).wrapping_add(bottom_step)),
                }
            }
        };
        self.number = header.number;
        if header.is_referred {
            self.reference = header.number;
        }
        match header.part {
            Part::Frame => [top, bottom],
            Part::Top => [top, NEVER],
            Part::Bottom => [NEVER, bottom],
        }
    }

    /// Returns when the fields of a frame are shown whose number was left out.
    pub fn skip(&mut self, number: u32, sequence: &Sequence) -> [i32; 2] {
        let (top, bottom) = match sequence.order {
            Order::Bits(_) => (0, 0),
            _ => self.count(number, true, sequence),
        };
        self.number = number;
        self.reference = number;
        [top, top.wrapping_add(bottom)]
    }

    /// Returns when the frame with a number is expected to be shown, and how
    /// much later its bottom field.
    fn count(&mut self, number: u32, is_referred: bool, sequence: &Sequence) -> (i32, i32) {
        if self.number > number {
            self.offset = self.offset.wrapping_add(1 << sequence.frame_bits);
        }
        let number = self.offset.wrapping_add(number as i32);
        let Order::Cycle {
            unreferenced,
            bottom,
            steps,
            ..
        } = &sequence.order
        else {
            return (
                number.wrapping_mul(2) - i32::from(!is_referred && number > 0),
                0,
            );
        };
        let mut number = if steps.is_empty() { 0 } else { number };
        let mut expected = 0i32;
        if !is_referred {
            number -= i32::from(number > 0);
            expected = *unreferenced;
        }
        if number > 0 {
            let sum = |steps: &[i32]| steps.iter().fold(0i32, |sum, &step| sum.wrapping_add(step));
            let cycles = (number - 1) / steps.len() as i32;
            let rest = (number - 1) as usize % steps.len();
            expected = expected
                .wrapping_add(cycles.wrapping_mul(sum(steps)))
                .wrapping_add(sum(&steps[..=rest]));
        }
        (expected, *bottom)
    }

    /// Starts anew behind a picture that is shown at `order`, and returns when
    /// it is shown from then on.
    pub fn reset(&mut self, order: [i32; 2], part: Part) -> [i32; 2] {
        let first = order[0].min(order[1]);
        let order = order.map(|at| {
            if at == NEVER {
                NEVER
            } else {
                at.wrapping_sub(first)
            }
        });
        *self = Clock {
            low: if part == Part::Bottom { 0 } else { order[0] },
            ..Clock::default()
        };
        order
    }
}
