//! What is drawn on the same pictures is collected and then done at once, by
//! several threads that each take some rows.

use crate::blend::{Cells, Rows, Strip};
use crate::crew;
use crate::geometry::BAND;
use crate::image::{Grid, Image, Texels};
use crate::object::{Attachment, Texture};
use crate::raster::{Band, Clear, Job, Painter, Patience, band_count};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The most memory that waits.
const MOST_WAITING: usize = 48 << 20;
/// How many covered pixels may wait.
const MOST_PIXELS: u64 = 1 << 30;
/// How long drawing what waits may take.
const LONGEST: Duration = Duration::from_secs(10);
/// How many pixels are worth a thread.
const WORTH: u64 = 24_000;
/// The most threads.
const MOST_THREADS: usize = 16;

/// The pictures that are drawn on.
#[derive(Clone, Debug, Default)]
pub struct Target {
    /// The colors, by the number of the output that goes there.
    pub colors: Vec<Option<Attachment>>,
    /// The depths and stencils.
    pub deep: Option<Attachment>,
    /// Whether depths can be used.
    pub has_depth: bool,
    /// Whether stencils can be used.
    pub has_stencil: bool,
    /// The width and height all of them have.
    pub size: [u32; 2],
    /// How many samples a pixel has.
    pub samples: usize,
}

impl Target {
    /// Returns all pictures.
    pub fn all(&self) -> impl Iterator<Item = &Attachment> {
        self.colors.iter().chain([&self.deep]).flatten()
    }

    /// Reports whether it is the same as another one.
    fn is_same(&self, other: &Target) -> bool {
        let is_same = |one: &Option<Attachment>, two: &Option<Attachment>| match (one, two) {
            (Some(one), Some(two)) => one.is_same(two) && one.layer() == two.layer(),
            (None, None) => true,
            _ => false,
        };
        self.colors.len() == other.colors.len()
            && self.has_depth == other.has_depth
            && self.has_stencil == other.has_stencil
            && self.size == other.size
            && is_same(&self.deep, &other.deep)
            && (self.colors.iter().zip(&other.colors)).all(|(one, two)| is_same(one, two))
    }
}

/// What waits to be drawn.
#[derive(Default)]
pub struct Pass {
    /// Where it goes.
    target: Target,
    /// What it is, in order.
    jobs: Vec<Job>,
    /// The memory it takes, roughly.
    size: usize,
    /// How many pixels it changes, roughly.
    cost: u64,
    /// Whether something was left out because it took too long.
    pub is_late: bool,
}

impl Pass {
    /// Adds something, after drawing what goes elsewhere.
    pub fn add(&mut self, target: Target, job: Job) {
        self.turn_to(&target);
        match &job {
            Job::Draw(draw) => {
                for geometry in &draw.geometry {
                    self.size += geometry.size();
                    self.cost += geometry.cost;
                }
                self.size += 1024;
            }
            Job::Clear(clear) => {
                if !self.jobs.is_empty() && self.is_covered(clear) {
                    self.jobs.clear();
                    (self.size, self.cost) = (0, 0);
                }
                let [left, bottom, right, top] = clear.area;
                let count = i64::from(right - left) * i64::from(top - bottom);
                self.cost += count.max(0) as u64 / 16;
            }
        }
        self.target = target;
        self.jobs.push(job);
        if self.size > MOST_WAITING || self.cost > MOST_PIXELS {
            self.finish();
        }
    }

    /// Reports whether it changes a picture.
    pub fn touches(&self, attachment: &Attachment) -> bool {
        !self.jobs.is_empty() && self.target.all().any(|own| own.is_same(attachment))
    }

    /// Reports whether it changes any image of a texture.
    pub fn uses(&self, texture: &Rc<Texture>) -> bool {
        let is_it = |own: &Attachment| match own {
            Attachment::Texture { texture: own, .. } => Rc::ptr_eq(own, texture),
            Attachment::Renderbuffer(_) => false,
        };
        !self.jobs.is_empty() && self.target.all().any(is_it)
    }

    /// Draws all that waits if it goes elsewhere.
    pub fn turn_to(&mut self, target: &Target) {
        if !self.jobs.is_empty() && !self.target.is_same(target) {
            self.finish();
        }
    }

    /// Reports whether nothing of what waits is seen after a part is filled.
    fn is_covered(&self, clear: &Clear) -> bool {
        let [width, height] = self.target.size.map(|side| side as i32);
        let is_full = |color: &Option<([u32; 4], u8)>| color.is_some_and(|(_, mask)| mask == 15);
        let is_counted = |job: &Job| matches!(job, Job::Draw(draw) if draw.counter.is_some());
        clear.area == [0, 0, width, height]
            && self
                .target
                .colors
                .iter()
                .zip(&clear.colors)
                .all(|(own, color)| own.is_none() || is_full(color))
            && (clear.depth.is_some() || !self.target.has_depth)
            && (clear.stencil.is_some_and(|(_, mask)| mask == 255) || !self.target.has_stencil)
            && !self.jobs.iter().any(is_counted)
    }

    /// Draws all that waits.
    pub fn finish(&mut self) {
        let jobs = std::mem::take(&mut self.jobs);
        let target = std::mem::take(&mut self.target);
        let cost = std::mem::take(&mut self.cost);
        self.size = 0;
        if jobs.is_empty() {
            return;
        }
        let mut taken: Vec<(&Attachment, Arc<Image>)> = Vec::new();
        for own in target.all() {
            if !taken.iter().any(|(known, _)| known.is_same(own))
                && let Some(image) = own.swap(None)
            {
                taken.push((own, image));
            }
        }
        let patience = Patience::new(LONGEST);
        draw(&target, &mut taken, &jobs, cost, &patience);
        self.is_late |= patience.is_over();
        drop(jobs);
        for (own, image) in taken {
            own.swap(Some(image));
        }
    }
}

/// Draws on pictures that were taken out of their places.
fn draw(
    target: &Target,
    taken: &mut [(&Attachment, Arc<Image>)],
    jobs: &[Job],
    cost: u64,
    patience: &Patience,
) {
    let count = band_count(target.size[1]);
    let mut bands: Vec<Band> = (0..count)
        .map(|number| Band {
            number,
            start: number as i32 * BAND,
            rows: BAND.min(target.size[1] as i32 - number as i32 * BAND),
            colors: target.colors.iter().map(|_| None).collect(),
            depths: &mut [],
            stencils: &mut [],
            width: 0,
            samples: target.samples,
            format: None,
        })
        .collect();
    for (own, image) in taken {
        let uses: Vec<(usize, usize)> = (target.colors.iter().enumerate())
            .filter_map(|(number, color)| {
                let color = color.as_ref().filter(|color| color.is_same(own))?;
                Some((number, color.layer() as usize))
            })
            .collect();
        let image = Arc::make_mut(image);
        let (format, width, plane) = (image.format, image.width as usize, image.plane());
        let rows = width * BAND as usize;
        match &mut image.texels {
            Texels::Bytes(grid) => {
                for (number, cells) in split(grid, &uses, plane, rows) {
                    for (band, rows) in bands.iter_mut().zip(cells) {
                        let cells = Cells::Bytes(rows);
                        band.colors[number] = Some(Strip {
                            format,
                            width,
                            cells,
                        });
                    }
                }
            }
            Texels::Words(grid) => {
                for (number, cells) in split(grid, &uses, plane, rows) {
                    for (band, rows) in bands.iter_mut().zip(cells) {
                        let cells = Cells::Words(rows);
                        band.colors[number] = Some(Strip {
                            format,
                            width,
                            cells,
                        });
                    }
                }
            }
            Texels::Depth(depths, stencils) => {
                let start = own.layer() as usize * plane * target.samples;
                let rows = rows * target.samples;
                let depths = depths.get_mut(start..).unwrap_or_default();
                let stencils = stencils.get_mut(start..).unwrap_or_default();
                let mut depths = depths.chunks_mut(rows);
                let mut stencils = stencils.chunks_mut(rows);
                for band in &mut bands {
                    band.width = width;
                    band.format = Some(format);
                    if target.has_depth {
                        band.depths = depths.next().unwrap_or_default();
                    }
                    if target.has_stencil {
                        band.stencils = stencils.next().unwrap_or_default();
                    }
                }
            }
        }
    }
    let threads = crew::processors()
        .min(MOST_THREADS)
        .min(count)
        .min(1 + (cost / WORTH) as usize);
    let queue = Mutex::new(bands.into_iter());
    let work = || {
        let mut painter = Painter::default();
        loop {
            let next = queue.lock().ok().and_then(|mut queue| queue.next());
            let Some(mut band) = next else { return };
            painter.band(&mut band, jobs, patience);
        }
    };
    crew::share(threads - 1, &work, work);
}

/// The bands of a picture with the number of the output that goes there.
type Split<'a, T> = Vec<(usize, Vec<Rows<'a, T>>)>;

/// Splits the layers of an image that are in use into bands.
fn split<'a, T>(
    grid: &'a mut Grid<T>,
    uses: &[(usize, usize)],
    plane: usize,
    rows: usize,
) -> Split<'a, T> {
    let plane = plane.max(1);
    let is_sampled = !grid.rest.is_empty();
    let mut firsts: Vec<_> = grid.first.chunks_mut(plane).map(Some).collect();
    let mut rests: Vec<_> = grid.rest.chunks_mut(plane).map(Some).collect();
    let mut mixes: Vec<_> = grid.is_mixed.chunks_mut(plane).map(Some).collect();
    let mut made = Vec::with_capacity(uses.len());
    for (number, layer) in uses {
        let Some(first) = firsts.get_mut(*layer).and_then(Option::take) else {
            continue;
        };
        let rest = rests.get_mut(*layer).and_then(Option::take);
        let mixed = mixes.get_mut(*layer).and_then(Option::take);
        let mut rest = rest.unwrap_or_default().chunks_mut(rows);
        let mut mixed = mixed.unwrap_or_default().chunks_mut(rows);
        let bands = first.chunks_mut(rows).map(|first| Rows {
            first,
            rest: if is_sampled {
                rest.next().unwrap_or_default()
            } else {
                &mut []
            },
            is_mixed: mixed.next().unwrap_or_default(),
        });
        made.push((*number, bands.collect()));
    }
    made
}
