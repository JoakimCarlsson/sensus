//! Which face of a family is the best for a style.

/// How letters lean.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Slant {
    /// They stand upright.
    #[default]
    Upright,
    /// They are drawn to lean.
    Italic,
    /// They lean by degrees.
    Oblique(f32),
}

/// What a face offers: the smallest and largest value of each trait.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Traits {
    /// How bold it is, from 1 to 1000.
    pub weight: (f32, f32),
    /// How wide it is in percent.
    pub width: (f32, f32),
    /// How it leans.
    pub slant: Slant,
    /// How far it can lean, if it leans by degrees.
    pub most_slant: f32,
}

impl Default for Traits {
    fn default() -> Traits {
        Traits {
            weight: (400.0, 400.0),
            width: (100.0, 100.0),
            slant: Slant::Upright,
            most_slant: 0.0,
        }
    }
}

/// What is wanted from a face.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Wish {
    /// How bold it should be.
    pub weight: f32,
    /// How wide it should be in percent.
    pub width: f32,
    /// How it should lean.
    pub slant: Slant,
}

impl Default for Wish {
    fn default() -> Wish {
        Wish {
            weight: 400.0,
            width: 100.0,
            slant: Slant::Upright,
        }
    }
}

/// How far a face is from a wish. Less is better.
type Rank = [f32; 6];

/// Returns how far a range is from a wanted value: on which side first, then
/// by how much.
fn distance(range: (f32, f32), wanted: f32, prefers_less: bool) -> (f32, f32) {
    if range.0 <= wanted && wanted <= range.1 {
        (0.0, 0.0)
    } else if range.1 < wanted {
        (if prefers_less { 1.0 } else { 2.0 }, wanted - range.1)
    } else {
        (if prefers_less { 2.0 } else { 1.0 }, range.0 - wanted)
    }
}

/// Returns how far the weight of a face is from a wanted one.
fn weight_distance(range: (f32, f32), wanted: f32) -> (f32, f32) {
    if !(400.0..=500.0).contains(&wanted) {
        return distance(range, wanted, wanted < 400.0);
    }
    if range.0 <= wanted && wanted <= range.1 {
        (0.0, 0.0)
    } else if range.0 > wanted && range.0 <= 500.0 {
        (1.0, range.0 - wanted)
    } else if range.1 < wanted {
        (2.0, wanted - range.1)
    } else {
        (3.0, range.0 - wanted)
    }
}

/// Returns how far the slant of a face is from a wanted one.
fn slant_distance(traits: &Traits, wanted: Slant) -> (f32, f32) {
    match (wanted, traits.slant) {
        (Slant::Upright, Slant::Upright) | (Slant::Italic, Slant::Italic) => (0.0, 0.0),
        (Slant::Upright, Slant::Oblique(least)) => {
            if least <= 0.0 && traits.most_slant >= 0.0 {
                (0.0, 0.0)
            } else {
                (1.0, least.abs())
            }
        }
        (Slant::Upright, Slant::Italic) => (2.0, 0.0),
        (Slant::Italic, Slant::Oblique(least)) => {
            let (side, by) = distance((least, traits.most_slant), 14.0, false);
            (1.0 + side / 4.0, by)
        }
        (Slant::Italic, Slant::Upright) => (3.0, 0.0),
        (Slant::Oblique(angle), Slant::Oblique(least)) => {
            let (side, by) = distance((least, traits.most_slant), angle, angle < 14.0);
            (side / 4.0, by)
        }
        (Slant::Oblique(angle), Slant::Upright) => (if angle == 0.0 { 0.0 } else { 3.0 }, 0.0),
        (Slant::Oblique(_), Slant::Italic) => (2.0, 0.0),
    }
}

/// Returns how far a face is from a wish.
fn rank(traits: &Traits, wish: &Wish) -> Rank {
    let width = distance(traits.width, wish.width, wish.width <= 100.0);
    let slant = slant_distance(traits, wish.slant);
    let weight = weight_distance(traits.weight, wish.weight);
    [width.0, width.1, slant.0, slant.1, weight.0, weight.1]
}

/// Returns the place of the best face. Of equal ones the last is taken.
pub fn choose(faces: impl IntoIterator<Item = Traits>, wish: &Wish) -> Option<usize> {
    let mut best: Option<(usize, Rank)> = None;
    for (at, traits) in faces.into_iter().enumerate() {
        let own = rank(&traits, wish);
        if best.is_none_or(|(_, rank)| own <= rank) {
            best = Some((at, own));
        }
    }
    best.map(|(at, _)| at)
}
