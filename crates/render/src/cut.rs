//! What a `clip-path` leaves of something: any of some shapes, each of which
//! may be cut itself, and all of them cut once more.

use paint::{Clip, Matrix, Outline, Rule};

/// One of the shapes of a cut.
#[derive(Clone)]
struct Part {
    /// Its outline.
    outline: Outline,
    /// What of the outline is inside.
    rule: Rule,
    /// What it is cut to itself.
    cut: Option<Box<Cut>>,
}

/// What a `clip-path` leaves of something, in the coordinates of what is cut.
#[derive(Clone, Default)]
pub(crate) struct Cut {
    /// The shapes, any of which lets something be seen.
    parts: Vec<Part>,
    /// What all of them are cut to together.
    around: Option<Box<Cut>>,
}

impl Cut {
    /// Makes the cut to one outline.
    pub(crate) fn of(outline: Outline, rule: Rule) -> Cut {
        let mut cut = Cut::default();
        cut.add(outline, rule, None);
        cut
    }

    /// Adds a shape that is cut to `cut` itself.
    pub(crate) fn add(&mut self, outline: Outline, rule: Rule, cut: Option<Cut>) {
        self.parts.push(Part {
            outline,
            rule,
            cut: cut.map(Box::new),
        });
    }

    /// Cuts all shapes to another cut together.
    pub(crate) fn keep_to(&mut self, around: Option<Cut>) {
        self.around = around.map(Box::new);
    }

    /// Moves all outlines by a map. The cut around all shapes is left where it
    /// is if `is_around_kept`.
    pub(crate) fn map(&mut self, matrix: &Matrix, is_around_kept: bool) {
        for part in &mut self.parts {
            part.outline.transform(matrix);
            if let Some(cut) = &mut part.cut {
                cut.map(matrix, false);
            }
        }
        if let Some(around) = &mut self.around
            && !is_around_kept
        {
            around.map(matrix, false);
        }
    }

    /// Returns what is also inside of this cut, which `matrix` maps to pixels.
    pub(crate) fn apply(&self, before: &Clip, matrix: &Matrix) -> Clip {
        let around;
        let before = match &self.around {
            Some(cut) => {
                around = cut.apply(before, matrix);
                &around
            }
            None => before,
        };
        match &self.parts[..] {
            [part] => part.apply(before, matrix),
            parts if before.is_recorded => {
                let mut all = Outline::default();
                for part in parts {
                    all.segments.extend_from_slice(&part.outline.segments);
                }
                before.within(&all, matrix, Rule::NonZero, true)
            }
            parts => {
                let own: Vec<Clip> = parts
                    .iter()
                    .map(|part| part.apply(before, matrix))
                    .collect();
                before.any(&own)
            }
        }
    }

    /// Returns the outlines that have to be hit together: the one of all
    /// shapes, then those of what is around them.
    pub(crate) fn outlines(&self) -> Vec<(Outline, Rule)> {
        let mut all = Outline::default();
        let mut rule = Rule::NonZero;
        for part in &self.parts {
            all.segments.extend_from_slice(&part.outline.segments);
            rule = part.rule;
        }
        let mut out = vec![(all, rule)];
        if let Some(around) = &self.around {
            out.extend(around.outlines());
        }
        out
    }
}

impl Part {
    /// Returns what is also inside of this shape.
    fn apply(&self, before: &Clip, matrix: &Matrix) -> Clip {
        let own = before.within(&self.outline, matrix, self.rule, true);
        match &self.cut {
            Some(cut) => cut.apply(&own, matrix),
            None => own,
        }
    }
}
