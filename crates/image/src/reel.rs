//! The frames of pictures that move, one at a time.

use crate::{Bitmap, Broken, Kind, MOST_PIXELS, Picture, avif, gif, over, png, webp};

/// The most pixels of frames that are decoded for one that is shown.
const MOST_AT_ONCE: u64 = MOST_PIXELS;

/// What a frame leaves for the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Leaves {
    /// Everything as it was shown.
    All,
    /// Nothing where it was.
    Nothing,
    /// What was there before it.
    Before,
}

/// What a file says about a frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cell {
    /// Where it goes: the pixels left of it and above it, its width and height.
    pub area: [u32; 4],
    /// How long it is shown, in milliseconds.
    pub duration: u32,
    /// What it leaves.
    pub leaves: Leaves,
    /// Whether what is below shines through its pixels.
    pub blends: bool,
    /// Whether nothing below it is ever seen in its area.
    pub is_solid: bool,
}

/// Reads the pixels of the frames of a file.
pub(crate) trait Film {
    /// Reads the pixels of a frame, given the file. Damaged frames are read as
    /// far as possible.
    ///
    /// # Errors
    ///
    /// Fails when nothing of the frame can be shown.
    fn part(&mut self, data: &[u8], at: usize) -> Result<Bitmap, Broken>;
}

/// The frames of a picture that moves. It keeps what the next frame is drawn
/// onto, but not the file.
pub struct Reel {
    /// Reads the pixels.
    film: Box<dyn Film>,
    /// The frames.
    cells: Vec<Cell>,
    /// How many of them are there from beginning to end.
    whole: usize,
    /// The width and height of the picture before it is turned.
    size: (u32, u32),
    /// How often the frames are shown; 0 stands for forever.
    loops: u32,
    /// How the picture is turned, as EXIF numbers it.
    orientation: u8,
    /// Whether frames are not put onto each other.
    is_apart: bool,
    /// What the frame before `next` left.
    canvas: Option<Bitmap>,
    /// The number of the frame that comes next.
    next: usize,
}

impl Reel {
    /// Puts together what a file says.
    pub(crate) fn new(
        film: Box<dyn Film>,
        cells: Vec<Cell>,
        size: (u32, u32),
        loops: u32,
        orientation: u8,
    ) -> Reel {
        Reel {
            film,
            whole: cells.len(),
            cells,
            size,
            loops,
            orientation,
            is_apart: false,
            canvas: None,
            next: 0,
        }
    }

    /// Makes one whose frames are not put onto each other, but need those
    /// before them back to the last solid one.
    pub(crate) fn apart(self) -> Reel {
        Reel {
            is_apart: true,
            ..self
        }
    }

    /// Notes that only some of the frames are all there, unless `is_whole`.
    pub(crate) fn cut(self, is_whole: bool) -> Reel {
        Reel {
            whole: self.cells.len() - usize::from(!is_whole && !self.cells.is_empty()),
            ..self
        }
    }

    /// Finds the frames of a file. Returns nothing if it is of a kind that does
    /// not move, or shows a single picture first.
    pub fn read(data: &[u8]) -> Option<Reel> {
        match Kind::of(data)? {
            Kind::Png => png::reel(data),
            Kind::Gif => gif::reel(data),
            Kind::Webp => webp::reel(data),
            Kind::Avif if avif::is_sequence(data) => avif::reel(data),
            _ => None,
        }
    }

    /// Finds the frames of an AVIF file, even if it shows a single picture first.
    pub fn read_beside(data: &[u8]) -> Option<Reel> {
        avif::is_avif(data).then(|| avif::reel(data)).flatten()
    }

    /// Returns how many frames there are.
    pub fn count(&self) -> usize {
        self.cells.len()
    }

    /// Returns how many frames there are of which no data is missing at the end.
    pub fn whole(&self) -> usize {
        self.whole
    }

    /// Returns how long the frames are shown as the file says, in milliseconds.
    pub fn durations(&self) -> impl Iterator<Item = u32> {
        self.cells.iter().map(|cell| cell.duration)
    }

    /// Returns the number of the frame that was read last.
    pub fn last(&self) -> usize {
        self.next.wrapping_sub(1)
    }

    /// Returns how often the frames are shown; 0 stands for forever.
    pub fn loops(&self) -> u32 {
        self.loops
    }

    /// Reads a frame as it is shown, given the file. That takes the least time
    /// for the one after the last that was read. If there is too much to do
    /// before that frame, an earlier one is read, and a later call goes on.
    ///
    /// # Errors
    ///
    /// Fails when there is no such frame or it cannot be shown.
    pub fn frame(&mut self, data: &[u8], index: usize) -> Result<Picture, Broken> {
        if index >= self.cells.len() {
            return Err(Broken("there is no such frame"));
        }
        let key = (0..=index).rev().find(|at| self.is_key(*at)).unwrap_or(0);
        let is_next = (key + 1..=index).contains(&self.next);
        let start = if is_next { self.next } else { key };
        let index = self.reach(start, index);
        self.next = usize::MAX;
        let made = if self.is_apart {
            self.run(data, start, index)
        } else {
            self.compose(data, start, index, is_next)
        };
        let picture = Picture {
            bitmap: made?,
            orientation: self.orientation,
        };
        self.next = index + 1;
        Ok(picture)
    }

    /// Returns the last frame up to `index` that is reached from another one
    /// without decoding too much.
    fn reach(&self, start: usize, index: usize) -> usize {
        let mut pixels = 0;
        let is_too_far = |at: &usize| {
            let [_, _, width, height] = self.cells[*at].area;
            pixels += u64::from(width) * u64::from(height);
            pixels > MOST_AT_ONCE
        };
        (start..index).find(is_too_far).unwrap_or(index)
    }

    /// Reports whether nothing of the frames before one is seen in it.
    fn is_key(&self, at: usize) -> bool {
        let is_whole =
            |cell: &Cell| cell.area[..2] == [0, 0] && (cell.area[2], cell.area[3]) == self.size;
        let own = &self.cells[at];
        let is_first = at == 0 || own.is_solid && is_whole(own);
        is_first || {
            let before = &self.cells[at - 1];
            !self.is_apart && before.leaves == Leaves::Nothing && is_whole(before)
        }
    }

    /// Reads frames that are not put onto each other and returns the last.
    fn run(&mut self, data: &[u8], start: usize, index: usize) -> Result<Bitmap, Broken> {
        for at in start..index {
            let _ = self.film.part(data, at);
        }
        self.film.part(data, index)
    }

    /// Puts frames onto each other and returns the last as it is shown.
    fn compose(
        &mut self,
        data: &[u8],
        start: usize,
        index: usize,
        is_next: bool,
    ) -> Result<Bitmap, Broken> {
        let mut canvas = match self.canvas.take() {
            Some(canvas) if is_next => canvas,
            Some(mut canvas) => {
                canvas.pixels.fill([0; 4]);
                canvas
            }
            None => Bitmap::new(self.size.0, self.size.1, [0; 4])?,
        };
        for at in start..index {
            let cell = &self.cells[at];
            if cell.leaves == Leaves::Before {
                continue;
            }
            if let Ok(part) = self.film.part(data, at) {
                draw(&mut canvas, &part, cell);
            }
            if cell.leaves == Leaves::Nothing {
                clear(&mut canvas, cell);
            }
        }
        let cell = &self.cells[index];
        let part = self.film.part(data, index)?;
        if index + 1 == self.cells.len() {
            draw(&mut canvas, &part, cell);
            return Ok(canvas);
        }
        let shown = if cell.leaves == Leaves::Before {
            let mut shown = canvas.clone();
            draw(&mut shown, &part, cell);
            shown
        } else {
            draw(&mut canvas, &part, cell);
            let shown = canvas.clone();
            if cell.leaves == Leaves::Nothing {
                clear(&mut canvas, cell);
            }
            shown
        };
        self.canvas = Some(canvas);
        Ok(shown)
    }
}

/// Calls a function with the pixels of each row of a frame that are in a
/// picture and with the number of the row in the frame.
fn each_row(canvas: &mut Bitmap, cell: &Cell, mut change: impl FnMut(&mut [[u8; 4]], u32)) {
    let [left, top, width, height] = cell.area;
    let end = left.saturating_add(width).min(canvas.width) as usize;
    let from = (left as usize).min(end);
    let rows = canvas.pixels.chunks_exact_mut(canvas.width as usize);
    let rows = rows.skip(top as usize).take(height as usize);
    for (row, y) in rows.zip(0..) {
        change(&mut row[from..end], y);
    }
}

/// Puts the pixels of a frame onto a picture.
fn draw(canvas: &mut Bitmap, part: &Bitmap, cell: &Cell) {
    each_row(canvas, cell, |row, y| {
        if y >= part.height {
            return;
        }
        let own = part.row(y);
        if cell.blends {
            for (below, top) in row.iter_mut().zip(own) {
                *below = over(*top, *below);
            }
        } else {
            let count = row.len().min(own.len());
            row[..count].copy_from_slice(&own[..count]);
        }
    });
}

/// Makes the area of a frame transparent.
fn clear(canvas: &mut Bitmap, cell: &Cell) {
    each_row(canvas, cell, |row, _| row.fill([0; 4]));
}
