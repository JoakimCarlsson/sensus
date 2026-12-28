//! Nodes whose sound comes from a place in a room.

use super::bus::{Block, QUANTUM};
use super::head::Head;
use super::plain::{place_of, shift, sides, spread};
use super::{Env, Io, Param, Unit};

/// How sound gets quieter with the distance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(missing_docs)]
pub enum Distance {
    Linear,
    #[default]
    Inverse,
    Exponential,
}

/// A place or direction.
type Vector = [f64; 3];

/// Returns the product of the lengths and the cosine of the angle between.
fn dot(a: Vector, b: Vector) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Returns a direction that is at right angles to two others.
fn cross(a: Vector, b: Vector) -> Vector {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Returns the difference of two places.
fn minus(a: Vector, b: Vector) -> Vector {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// Returns a direction of length 1, or none for one without length.
fn unit(a: Vector) -> Vector {
    let most = a.iter().fold(0f64, |most, own| most.max(own.abs()));
    if most == 0.0 || !most.is_finite() {
        return [0.0; 3];
    }
    let a = a.map(|own| own / most);
    let size = dot(a, a).sqrt();
    a.map(|own| own / size)
}

/// Lets sound come from a place.
pub struct Panner {
    /// Whether it goes around a head instead of being only louder on one side.
    pub has_head: bool,
    /// How it gets quieter.
    pub distance: Distance,
    /// The distance from which on it gets quieter.
    pub nearest: f64,
    /// The distance from which on it does not get quieter anymore.
    pub farthest: f64,
    /// How fast it gets quieter.
    pub rolloff: f64,
    /// The angle in degrees in which it is loudest.
    pub inner_angle: f64,
    /// The angle outside of which it is quietest.
    pub outer_angle: f64,
    /// How loud it is there.
    pub outer_gain: f64,
    /// The head.
    head: Head,
}

impl Default for Panner {
    fn default() -> Self {
        Panner {
            has_head: false,
            distance: Distance::Inverse,
            nearest: 1.0,
            farthest: 10_000.0,
            rolloff: 1.0,
            inner_angle: 360.0,
            outer_angle: 360.0,
            outer_gain: 0.0,
            head: Head::default(),
        }
    }
}

/// Reads three parameters.
fn read(params: &[Param], first: usize, at: usize) -> Vector {
    [0, 1, 2].map(|own| {
        params
            .get(first + own)
            .map_or(0.0, |own| f64::from(own.at(at)))
    })
}

/// Returns the angles in degrees at which the listener hears a place.
fn angles(place: Vector, ear: &[Param], at: usize) -> (f64, f64) {
    let to = unit(minus(place, read(ear, 0, at)));
    if to == [0.0; 3] {
        return (0.0, 0.0);
    }
    let front = read(ear, 3, at);
    let right = unit(cross(front, read(ear, 6, at)));
    let front = unit(front);
    let up = cross(right, front);
    let height = dot(to, up);
    let flat = unit(minus(to, up.map(|own| own * height)));
    let mut azimuth = dot(flat, right).clamp(-1.0, 1.0).acos().to_degrees();
    if dot(flat, front) < 0.0 {
        azimuth = 360.0 - azimuth;
    }
    let azimuth = if (0.0..=270.0).contains(&azimuth) {
        90.0 - azimuth
    } else {
        450.0 - azimuth
    };
    let up = 90.0 - height.clamp(-1.0, 1.0).acos().to_degrees();
    (azimuth, up)
}

impl Panner {
    /// Returns how loud a sound is at a distance.
    fn fade(&self, distance: f64) -> f64 {
        let (near, far) = (self.nearest, self.farthest);
        match self.distance {
            Distance::Linear => {
                let (near, far) = (near.min(far), near.max(far));
                let rolloff = self.rolloff.clamp(0.0, 1.0);
                if near == far {
                    return 1.0 - rolloff;
                }
                1.0 - rolloff * (distance.clamp(near, far) - near) / (far - near)
            }
            _ if near == 0.0 => 0.0,
            Distance::Inverse => near / (near + self.rolloff * (distance.max(near) - near)),
            Distance::Exponential => (distance.max(near) / near).powf(-self.rolloff),
        }
    }

    /// Returns how loud a sound is for a listener, which depends on where the
    /// source looks.
    fn cone(&self, place: Vector, look: Vector, listener: Vector) -> f64 {
        if look == [0.0; 3] || (self.inner_angle == 360.0 && self.outer_angle == 360.0) {
            return 1.0;
        }
        let to = unit(minus(listener, place));
        let angle = dot(to, unit(look))
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees()
            .abs();
        let (inner, outer) = (self.inner_angle.abs() / 2.0, self.outer_angle.abs() / 2.0);
        if angle <= inner {
            1.0
        } else if angle >= outer {
            self.outer_gain
        } else {
            let part = (angle - inner) / (outer - inner);
            1.0 - part + self.outer_gain * part
        }
    }

    /// Returns how loud a sound is for a sample.
    fn gain(&self, params: &[Param], ear: &[Param], at: usize) -> f32 {
        let place = read(params, 0, at);
        let listener = read(ear, 0, at);
        let way = minus(place, listener);
        let distance = way[0].hypot(way[1]).hypot(way[2]);
        let gain = self.fade(distance) * self.cone(place, read(params, 3, at), listener);
        if gain.is_finite() { gain as f32 } else { 0.0 }
    }
}

/// Returns for an angle how far a sound is to the right, from -1 to 1.
fn turn(azimuth: f64) -> f64 {
    let azimuth = azimuth.clamp(-180.0, 180.0);
    let front = if azimuth < -90.0 {
        -180.0 - azimuth
    } else if azimuth > 90.0 {
        180.0 - azimuth
    } else {
        azimuth
    };
    front / 90.0
}

impl Unit for Panner {
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool {
        let (input, bus) = (io.inputs[0], &mut io.outputs[0].bus);
        let (params, ear) = (&*io.params, env.ear);
        if input.is_silent() && !self.has_head {
            bus.clear(2);
            return true;
        }
        let varies = !self.has_head && params.iter().chain(ear).any(|own| own.varying().is_some());
        let own: [&Block; 2] = [input.channel(0), input.channel(1)];
        let out = bus.open(2);
        if self.has_head {
            let (azimuth, height) = angles(read(params, 0, 0), ear, 0);
            self.head.run(own, out, azimuth, height, env.rate);
        }
        let is_mono = input.count() == 1;
        let sides_at = |at: usize| {
            let pan = turn(angles(read(params, 0, at), ear, at).0);
            let place = if is_mono {
                (pan + 1.0) * 0.5
            } else {
                place_of(pan)
            };
            (pan, sides(place))
        };
        let mut gain = self.gain(params, ear, 0);
        let mut place = sides_at(0);
        for at in 0..QUANTUM {
            if varies && at > 0 {
                gain = self.gain(params, ear, at);
                place = sides_at(at);
            }
            let (left, right) = if self.has_head {
                (out[0][at], out[1][at])
            } else if is_mono {
                spread(own[0][at], place.1)
            } else {
                shift(own[0][at], own[1][at], place.0, place.1)
            };
            (out[0][at], out[1][at]) = (left * gain, right * gain);
        }
        true
    }

    fn tail(&self) -> f64 {
        if self.has_head { Head::tail() } else { 0.0 }
    }

    fn has_ear(&self) -> bool {
        true
    }
}
