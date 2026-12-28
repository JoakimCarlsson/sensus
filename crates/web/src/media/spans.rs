//! Parts of a line of time: ordered, and without any that touch.

/// Parts of time in microseconds, each from its start to before its end.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spans(pub Vec<(i64, i64)>);

/// The latest time that is told from others, in microseconds. Two of them can be
/// added.
const LATEST: i64 = i64::MAX / 4;

/// Turns seconds into microseconds.
pub fn micros(seconds: f64) -> i64 {
    ((seconds * 1e6).round() as i64).clamp(-LATEST, LATEST)
}

/// Turns microseconds into seconds.
pub fn seconds(micros: i64) -> f64 {
    micros as f64 / 1e6
}

impl Spans {
    /// Adds a part. It is joined with those that are at most `gap` away.
    pub fn add(&mut self, start: i64, end: i64, gap: i64) {
        let first = self
            .0
            .partition_point(|own| own.1.saturating_add(gap) < start);
        let last = self
            .0
            .partition_point(|own| own.0 <= end.saturating_add(gap));
        let (mut from, mut until) = (start, end);
        if let Some(joined) = self.0.get(first..last) {
            for own in joined {
                (from, until) = (from.min(own.0), until.max(own.1));
            }
        }
        self.0.splice(first..last.max(first), [(from, until)]);
    }

    /// Returns what is in both.
    pub fn shared(&self, other: &Spans) -> Spans {
        let mut made = Vec::new();
        let (mut one, mut two) = (0, 0);
        while let (Some(a), Some(b)) = (self.0.get(one), other.0.get(two)) {
            let (start, end) = (a.0.max(b.0), a.1.min(b.1));
            if start < end {
                made.push((start, end));
            }
            match a.1 < b.1 {
                true => one += 1,
                false => two += 1,
            }
        }
        Spans(made)
    }

    /// Returns when the last part ends.
    pub fn end(&self) -> Option<i64> {
        self.0.last().map(|own| own.1)
    }

    /// Returns when the first part starts.
    pub fn start(&self) -> Option<i64> {
        self.0.first().map(|own| own.0)
    }

    /// Lets the last part end later.
    pub fn stretch(&mut self, end: i64) {
        if let Some(last) = self.0.last_mut() {
            last.1 = last.1.max(end);
        }
    }

    /// Returns the part a time is in.
    pub fn at(&self, time: i64) -> Option<(i64, i64)> {
        let next = self.0.partition_point(|own| own.0 <= time);
        let found = self.0[..next].last().copied();
        found.filter(|own| time < own.1)
    }

    /// Returns the parts in seconds.
    pub fn seconds(&self) -> Vec<(f64, f64)> {
        let own = self.0.iter();
        own.map(|own| (seconds(own.0), seconds(own.1))).collect()
    }
}
