//! Parts of planes that threads work on side by side.

/// A rectangle of a plane. Places are those in the whole plane.
pub(super) struct Area<'a, T = u16> {
    /// The rows of the rectangle.
    rows: Vec<&'a mut [T]>,
    /// The first column.
    left: usize,
    /// The first row.
    top: usize,
}

impl<'a, T> Area<'a, T> {
    /// Splits a plane where columns and rows start, both lists with the end
    /// of the last one. Returns the rectangles row by row.
    pub fn split(
        plane: &'a mut [T],
        stride: usize,
        columns: &[usize],
        rows: &[usize],
    ) -> Vec<Area<'a, T>> {
        let across = columns.len() - 1;
        let mut areas = Vec::with_capacity(across * (rows.len() - 1));
        for own in rows.windows(2) {
            for left in &columns[..across] {
                areas.push(Area {
                    rows: Vec::with_capacity(own[1] - own[0] + 1),
                    left: *left,
                    top: own[0],
                });
            }
        }
        if stride == 0 {
            return areas;
        }
        let mut lines = plane.chunks_exact_mut(stride);
        for (down, own) in rows.windows(2).enumerate() {
            for line in lines.by_ref().take(own[1] - own[0]) {
                let mut rest = line;
                for (at, two) in columns.windows(2).enumerate() {
                    let (part, behind) = rest.split_at_mut(two[1] - two[0]);
                    areas[down * across + at].rows.push(part);
                    rest = behind;
                }
            }
        }
        areas
    }

    /// Adds the only row of another rectangle above the first one, if there can
    /// be one.
    pub fn put_above(&mut self, other: Area<'a, T>) {
        if self.top > 0 {
            self.rows.splice(0..0, other.rows);
            self.top -= 1;
        }
    }

    /// Returns a part of a row.
    #[inline(always)]
    pub fn row(&self, x: usize, y: usize, count: usize) -> &[T] {
        &self.rows[y - self.top][x - self.left..][..count]
    }

    /// Returns a part of a row that can be changed.
    #[inline(always)]
    pub fn row_mut(&mut self, x: usize, y: usize, count: usize) -> &mut [T] {
        &mut self.rows[y - self.top][x - self.left..][..count]
    }
}

impl<T: Copy> Area<'_, T> {
    /// Returns an entry.
    #[inline(always)]
    pub fn at(&self, x: usize, y: usize) -> T {
        self.rows[y - self.top][x - self.left]
    }

    /// Gives all entries of a rectangle one value, as far as it is within
    /// this one.
    #[inline]
    pub fn fill(&mut self, x: usize, y: usize, width: usize, height: usize, value: T) {
        let left = x - self.left;
        let rows = self.rows.iter_mut().skip(y - self.top).take(height);
        for row in rows {
            let end = (left + width).min(row.len());
            row[left..end].fill(value);
        }
    }
}
