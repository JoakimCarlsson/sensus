//! Draws shapes: finds the pixels they cover, tests depths and stencils, runs
//! the shader for squares of pixels and puts the colors onto the picture.

use crate::blend::{Mixer, Strip};
use crate::geometry::{BAND, Edge, Geometry, PARTS, Shape, Slope};
use crate::image::{MOST_SAMPLES, round_depth};
use crate::limit;
use crate::names::*;
use crate::sample::{Units, compare};
use crate::shader::{Blend, LANES, PixelInput, PixelOutput, Program, Scratch, Surroundings, Word};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How many squares of pixels a run of a shader takes.
const SQUARES: usize = LANES / 4;
/// Where the samples of a pixel lie, in parts of it.
const SPOTS: [[i64; 2]; MOST_SAMPLES] = [[96, 32], [224, 96], [32, 160], [160, 224]];
/// Where a pixel with a single sample is tested.
const MIDDLE: [i64; 2] = [PARTS / 2; 2];

/// What happens to stencils on one side of shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stencil {
    /// How they are compared.
    pub compare: u32,
    /// What they are compared with.
    pub reference: i32,
    /// The bits that are compared.
    pub mask: u32,
    /// The bits that can change.
    pub writes: u32,
    /// What happens when they, the depth, or none of them fail.
    pub actions: [u32; 3],
}

impl Default for Stencil {
    fn default() -> Stencil {
        Stencil {
            compare: ALWAYS,
            reference: 0,
            mask: u32::MAX,
            writes: u32::MAX,
            actions: [KEEP; 3],
        }
    }
}

impl Stencil {
    /// Reports whether it passes for a stencil.
    #[inline]
    fn passes(&self, own: u8) -> bool {
        let mask = self.mask as u8;
        let reference = self.reference.clamp(0, 255) as u8;
        compare(
            self.compare,
            f32::from(reference & mask),
            f32::from(own & mask),
        )
    }

    /// Returns what an action makes of a stencil.
    #[inline]
    fn act(&self, action: u32, own: u8) -> u8 {
        let made = match action {
            ZERO => 0,
            REPLACE => self.reference.clamp(0, 255) as u8,
            INCR => own.saturating_add(1),
            DECR => own.saturating_sub(1),
            INCR_WRAP => own.wrapping_add(1),
            DECR_WRAP => own.wrapping_sub(1),
            INVERT => !own,
            _ => own,
        };
        let writes = self.writes as u8;
        made & writes | own & !writes
    }
}

/// What happens to pixels besides their shader.
#[derive(Clone, Debug, PartialEq)]
pub struct Rules {
    /// How depths are compared, if they are.
    pub depth: Option<u32>,
    /// Whether depths are written.
    pub writes_depth: bool,
    /// What happens to stencils on the front and the back, if anything.
    pub stencil: Option<[Stencil; 2]>,
    /// How colors are put onto each picture.
    pub mixers: Vec<Mixer>,
    /// Whether alpha chooses samples.
    pub is_alpha_spread: bool,
    /// The share of samples that can change and whether it is the other ones.
    pub coverage: Option<(f32, bool)>,
}

/// Shapes with everything they are drawn with.
pub struct Draw {
    /// The shaders.
    pub program: Arc<Program>,
    /// The uniforms outside of blocks.
    pub words: Arc<Vec<u32>>,
    /// The units of samplers.
    pub units: Arc<Vec<u32>>,
    /// The content of the blocks.
    pub blocks: Vec<Arc<Vec<u8>>>,
    /// The textures.
    pub textures: Arc<Units>,
    /// The nearest and farthest depth and the difference.
    pub depth_range: [f32; 3],
    /// What else happens to pixels.
    pub rules: Arc<Rules>,
    /// The shapes.
    pub geometry: Vec<Geometry>,
    /// Counts the samples that pass.
    pub counter: Option<Arc<AtomicU64>>,
    /// The pixels that can change: left, bottom, right and top.
    pub area: [i32; 4],
}

/// Fills a part of the pictures.
#[derive(Clone, Debug)]
pub struct Clear {
    /// The color for each picture, if it changes, and the parts that do.
    pub colors: Vec<Option<([u32; 4], u8)>>,
    /// The depth, if it changes.
    pub depth: Option<f32>,
    /// The stencil and its bits that change.
    pub stencil: Option<(u8, u8)>,
    /// The pixels that change: left, bottom, right and top.
    pub area: [i32; 4],
}

/// Something that changes the pictures.
pub enum Job {
    /// Draws shapes.
    Draw(Box<Draw>),
    /// Fills a part.
    Clear(Clear),
}

/// Rows of all pictures that are drawn on together.
pub struct Band<'a> {
    /// Its number.
    pub number: usize,
    /// The first row.
    pub start: i32,
    /// How many rows there are.
    pub rows: i32,
    /// The colors, by the number of the output that goes there.
    pub colors: Vec<Option<Strip<'a>>>,
    /// The depths, with samples next to each other, or nothing.
    pub depths: &'a mut [f32],
    /// The stencils, or nothing.
    pub stencils: &'a mut [u8],
    /// Pixels in a row of depths and stencils.
    pub width: usize,
    /// How many samples a pixel has.
    pub samples: usize,
    /// The format of depths.
    pub format: Option<&'static crate::format::Format>,
}

/// A square of pixels that waits for its colors.
#[derive(Clone, Copy, Debug, Default)]
struct Square {
    /// Its first pixel.
    x: i32,
    /// Its first row.
    y: i32,
    /// The samples it covers: four bits for each pixel.
    cover: u16,
}

/// How long something may take, for all threads that work on it.
pub struct Patience {
    /// When it ends.
    end: Instant,
    /// Whether it did while there was something left.
    is_over: AtomicBool,
}

impl Patience {
    /// Starts to wait.
    pub fn new(length: Duration) -> Patience {
        Patience {
            end: Instant::now() + length,
            is_over: AtomicBool::new(false),
        }
    }

    /// Reports whether it is time to stop, and notes it.
    fn ends(&self) -> bool {
        let ends = self.is_over() || Instant::now() > self.end;
        if ends {
            self.is_over.store(true, Ordering::Relaxed);
        }
        ends
    }

    /// Reports whether something was left out.
    pub fn is_over(&self) -> bool {
        self.is_over.load(Ordering::Relaxed)
    }
}

/// What a thread draws with.
pub struct Painter {
    /// The registers and the program they belong to.
    scratch: Option<(Arc<Program>, Scratch)>,
    /// The squares that wait.
    squares: [Square; SQUARES],
    /// How many there are.
    count: usize,
    /// Whether they are seen from the front.
    is_front: bool,
    /// What the shader gets.
    varyings: Vec<Word>,
    /// The places of pixels.
    position: [Word; 4],
    /// The places in points.
    point: [Word; 2],
    /// The depths of the squares, if they matter after the shader ran.
    depths: [[[f32; MOST_SAMPLES]; 4]; SQUARES],
    /// What the shader gives.
    output: PixelOutput,
    /// The samples that passed.
    passed: u64,
}

impl Default for Painter {
    fn default() -> Painter {
        Painter {
            scratch: None,
            squares: [Square::default(); SQUARES],
            count: 0,
            is_front: true,
            varyings: Vec::new(),
            position: [[0; LANES]; 4],
            point: [[0; LANES]; 2],
            depths: [[[0.0; MOST_SAMPLES]; 4]; SQUARES],
            output: PixelOutput::default(),
            passed: 0,
        }
    }
}

/// Returns the pixels of a row, first and behind the last, that lie inside of
/// a shape.
#[inline]
fn span(edges: &[Edge], row: i64, spot: [i64; 2], area: [i32; 2]) -> [i32; 2] {
    let (mut first, mut last) = (i64::from(area[0]), i64::from(area[1]));
    let height = row * PARTS + spot[1];
    for edge in edges {
        let (a, b) = (i64::from(edge.a), i64::from(edge.b));
        let value = b * height + edge.c + a * spot[0];
        if a > 0 {
            first = first.max(-(value.div_euclid(a * PARTS)));
        } else if a < 0 {
            last = last.min(value.div_euclid(-a * PARTS) + 1);
        } else if value < 0 {
            return [0, 0];
        }
    }
    if first < last {
        [first as i32, last as i32]
    } else {
        [0, 0]
    }
}

/// Returns a value of a shape at a place relative to its origin.
#[inline(always)]
fn at(slope: &Slope, x: f32, y: f32) -> f32 {
    slope[0] + (slope[1] * x + slope[2] * y)
}

/// What is known about a draw call while a band is drawn.
struct Task<'a> {
    /// The draw call.
    draw: &'a Draw,
    /// What its shaders see.
    around: Surroundings<'a>,
    /// Whether depths or stencils are tested.
    tests: bool,
    /// Whether that happens before the shader runs.
    is_early: bool,
    /// Whether they are written only after it.
    is_late: bool,
}

impl Painter {
    /// Draws a band of everything.
    pub fn band(&mut self, band: &mut Band, jobs: &[Job], patience: &Patience) {
        for job in jobs {
            match job {
                Job::Clear(clear) => fill(band, clear),
                Job::Draw(draw) => self.draw(band, draw, patience),
            }
        }
    }

    /// Draws the shapes of a draw call that lie in a band.
    fn draw(&mut self, band: &mut Band, draw: &Draw, patience: &Patience) {
        if draw
            .geometry
            .iter()
            .all(|own| own.band(band.number).is_empty())
        {
            return;
        }
        let blocks: Vec<&[u8]> = draw.blocks.iter().map(|block| &block[..]).collect();
        let around = Surroundings {
            words: &draw.words,
            units: &draw.units,
            blocks: &blocks,
            textures: &*draw.textures,
            depth_range: draw.depth_range,
        };
        match &mut self.scratch {
            Some((program, scratch)) if Arc::ptr_eq(program, &draw.program) => scratch.renew(),
            own => *own = Some((draw.program.clone(), draw.program.start())),
        }
        let count = draw.program.varyings.len();
        self.varyings.resize(count.max(1), [0; LANES]);
        let kills = draw.program.uses_discard
            || draw.rules.is_alpha_spread
            || draw.rules.coverage.is_some();
        let changes_stencil = draw.rules.stencil.is_some_and(|sides| {
            let changes = |side: &Stencil| side.writes & 255 != 0 && side.actions != [KEEP; 3];
            sides.iter().any(changes)
        });
        let task = Task {
            draw,
            around,
            tests: draw.rules.depth.is_some() || draw.rules.stencil.is_some(),
            is_early: !draw.program.uses_depth && !(kills && changes_stencil),
            is_late: kills || draw.program.uses_depth,
        };
        for geometry in &draw.geometry {
            for (at, number) in geometry.band(band.number).iter().enumerate() {
                if at % 64 == 0 && patience.ends() {
                    break;
                }
                self.shape(band, &task, geometry, &geometry.shapes[*number as usize]);
            }
        }
        self.finish(band, &task);
        if let Some(counter) = &draw.counter {
            counter.fetch_add(std::mem::take(&mut self.passed), Ordering::Relaxed);
        }
    }

    /// Draws the part of a shape that lies in a band.
    fn shape(&mut self, band: &mut Band, task: &Task, geometry: &Geometry, shape: &Shape) {
        let area = task.draw.area;
        let low = shape.rows[0].max(area[1]).max(band.start);
        let high = shape.rows[1].min(area[3]).min(band.start + band.rows);
        if low >= high {
            return;
        }
        if shape.is_front != self.is_front {
            self.finish(band, task);
            self.is_front = shape.is_front;
        }
        let edges = &shape.edges[..usize::from(shape.count)];
        let sides = [area[0], area[2]];
        let samples = band.samples;
        for y in ((low & !1)..high).step_by(2) {
            let mut spans = [[0i32; 2]; 2 * MOST_SAMPLES];
            for row in 0..2 {
                if y + row < low || y + row >= high {
                    continue;
                }
                let place = i64::from(y + row);
                if samples == 1 {
                    spans[row as usize] = span(edges, place, MIDDLE, sides);
                } else {
                    for (sample, spot) in SPOTS.iter().enumerate() {
                        spans[row as usize * MOST_SAMPLES + sample] =
                            span(edges, place, *spot, sides);
                    }
                }
            }
            let spans = &spans[..2 * samples];
            let (mut first, mut last) = (i32::MAX, i32::MIN);
            let (mut inner, mut outer) = (i32::MIN, i32::MAX);
            for [start, end] in spans {
                if start < end {
                    first = first.min(*start);
                    last = last.max(*end);
                }
                inner = inner.max(*start);
                outer = outer.min(*end);
            }
            if first >= last {
                continue;
            }
            for x in ((first & !1)..last).step_by(2) {
                let cover = if x >= inner && x + 2 <= outer {
                    0xffff
                } else {
                    let mut cover = 0u16;
                    for (number, [start, end]) in spans.iter().enumerate() {
                        for pixel in 0..2 {
                            if x + pixel < *start || x + pixel >= *end {
                                continue;
                            }
                            let lane = pixel as usize + number / samples * 2;
                            cover |= if samples == 1 {
                                15 << (lane * 4)
                            } else {
                                1 << (lane * 4 + number % samples)
                            };
                        }
                    }
                    cover
                };
                if cover != 0 {
                    self.square(band, task, geometry, shape, Square { x, y, cover });
                }
            }
        }
    }

    /// Tests a square of pixels and keeps it for the shader.
    #[inline]
    fn square(
        &mut self,
        band: &mut Band,
        task: &Task,
        geometry: &Geometry,
        shape: &Shape,
        mut square: Square,
    ) {
        let own = &self.squares[..self.count];
        if own.iter().any(|own| own.x == square.x && own.y == square.y) {
            self.finish(band, task);
        }
        let (x, y) = (
            square.x as f32 - shape.origin[0],
            square.y as f32 - shape.origin[1],
        );
        let rules = &task.draw.rules;
        if task.tests {
            let depths = depths_of(band, shape, x, y);
            if task.is_early {
                let side = usize::from(!shape.is_front);
                square.cover = test(band, rules, square, side, &depths, task.is_late);
                if square.cover == 0 {
                    return;
                }
            }
            if task.is_late {
                self.depths[self.count] = depths;
            }
        }
        let start = self.count * 4;
        let program = &task.draw.program;
        const ACROSS: [f32; 4] = [0.5, 1.5, 0.5, 1.5];
        const UP: [f32; 4] = [0.5, 0.5, 1.5, 1.5];
        let mut shares = [[0f32; 4]; 2];
        for lane in 0..4 {
            shares[0][lane] = at(&shape.shares[0], x + ACROSS[lane], y + UP[lane]);
            shares[1][lane] = at(&shape.shares[1], x + ACROSS[lane], y + UP[lane]);
        }
        let mut inverse = [shape.inverse[0]; 4];
        if !shape.is_even {
            for lane in 0..4 {
                inverse[lane] = at(&shape.inverse, x + ACROSS[lane], y + UP[lane]);
                let w = 1.0 / inverse[lane];
                shares[0][lane] *= shape.inverses[0] * w;
                shares[1][lane] *= shape.inverses[1] * w;
            }
        }
        if program.uses_corner {
            for lane in 0..4 {
                let (across, up) = (ACROSS[lane], UP[lane]);
                self.position[0][start + lane] = (square.x as f32 + across).to_bits();
                self.position[1][start + lane] = (square.y as f32 + up).to_bits();
                let depth = at(&shape.depth, x + across, y + up).clamp(0.0, 1.0);
                self.position[2][start + lane] = depth.to_bits();
                self.position[3][start + lane] = inverse[lane].to_bits();
            }
        }
        if program.uses_point {
            for lane in 0..4 {
                self.point[0][start + lane] = shares[0][lane].to_bits();
                self.point[1][start + lane] = shares[1][lane].to_bits();
            }
        }
        let words = &geometry.words[shape.words as usize..];
        for ((out, word), blend) in self.varyings.iter_mut().zip(words).zip(&program.varyings) {
            let out = &mut out[start..start + 4];
            match blend {
                Blend::Smooth => {
                    for lane in 0..4 {
                        let value = word[0] + shares[0][lane] * word[1] + shares[1][lane] * word[2];
                        out[lane] = value.to_bits();
                    }
                }
                Blend::Flat => out.fill(word[0].to_bits()),
            }
        }
        self.squares[self.count] = square;
        self.count += 1;
        if self.count == SQUARES {
            self.finish(band, task);
        }
    }

    /// Tests the squares that wait after the shader ran, for programs that
    /// decide about depths or leave pixels out.
    fn late(&mut self, band: &mut Band, task: &Task) {
        let side = usize::from(!self.is_front);
        for number in 0..self.count {
            let depths = &mut self.depths[number];
            if task.draw.program.uses_depth {
                for (lane, own) in depths.iter_mut().enumerate() {
                    let depth = f32::from_bits(self.output.depth[number * 4 + lane]);
                    let depth = limit(depth, 0.0, 1.0);
                    *own = [band
                        .format
                        .map_or(depth, |format| round_depth(format, depth));
                        MOST_SAMPLES];
                }
            }
            let square = self.squares[number];
            self.squares[number].cover = test(band, &task.draw.rules, square, side, depths, false);
        }
    }

    /// Runs the shader for the squares that wait and leaves out what it
    /// discards.
    fn run(&mut self, task: &Task) {
        let mut mask = 0u32;
        for (number, square) in self.squares[..self.count].iter().enumerate() {
            for lane in 0..4 {
                if square.cover >> (lane * 4) & 15 != 0 {
                    mask |= 1 << (number * 4 + lane);
                }
            }
        }
        let Some((program, scratch)) = &mut self.scratch else {
            return;
        };
        let [x, y, z, w] = &self.position;
        let input = PixelInput {
            mask,
            varyings: &self.varyings[..program.varyings.len()],
            position: [x, y, z, w],
            point: [&self.point[0], &self.point[1]],
            is_front: self.is_front,
        };
        program.run_pixels(scratch, &task.around, &input, &mut self.output);
        let rules = &task.draw.rules;
        let kills = rules.is_alpha_spread || rules.coverage.is_some();
        if self.output.mask == mask && !kills {
            return;
        }
        for number in 0..self.count {
            for lane in 0..4 {
                let own = number * 4 + lane;
                let mut keeps = if self.output.mask >> own & 1 == 0 {
                    0u16
                } else {
                    15
                };
                if rules.is_alpha_spread
                    && let Some(color) = self.output.colors.first()
                {
                    keeps &= spread(f32::from_bits(color[3][own]));
                }
                if let Some((share, is_other)) = rules.coverage {
                    let own = spread(share);
                    keeps &= if is_other { !own & 15 } else { own };
                }
                self.squares[number].cover &= !(15 << (lane * 4)) | keeps << (lane * 4);
            }
        }
    }

    /// Draws all squares that wait.
    fn finish(&mut self, band: &mut Band, task: &Task) {
        if self.count == 0 {
            return;
        }
        self.run(task);
        if task.tests && !task.is_early {
            self.late(band, task);
        } else if task.is_late && task.draw.rules.depth.is_some() && task.draw.rules.writes_depth {
            self.write_depths(band);
        }
        self.color(band, task);
        self.count = 0;
    }

    /// Writes the depths of squares that passed their test before the shader
    /// left some of their pixels out.
    fn write_depths(&mut self, band: &mut Band) {
        if band.depths.is_empty() {
            return;
        }
        for (square, depths) in self.squares[..self.count].iter().zip(&self.depths) {
            for (lane, depths) in depths.iter().enumerate() {
                let place = place_of(band, square, lane);
                for (sample, depth) in depths.iter().enumerate().take(band.samples) {
                    if square.cover >> (lane * 4 + sample) & 1 != 0 {
                        band.depths[place + sample] = *depth;
                    }
                }
            }
        }
    }

    /// Puts the colors of the squares that wait onto the pictures.
    fn color(&mut self, band: &mut Band, task: &Task) {
        let squares = &self.squares[..self.count];
        if task.draw.counter.is_some() {
            for square in squares {
                self.passed += if band.samples == 1 {
                    u64::from(square.cover.count_ones() / 4)
                } else {
                    square.cover.count_ones().into()
                };
            }
        }
        for (number, strip) in band.colors.iter_mut().enumerate() {
            let from = if task.draw.program.is_spread {
                0
            } else {
                number
            };
            let (Some(strip), Some(color)) = (strip, self.output.colors.get(from)) else {
                continue;
            };
            let Some(mixer) = task.draw.rules.mixers.get(number) else {
                continue;
            };
            if mixer.mask == 0 || !task.draw.program.is_spread && !has_output(task, number) {
                continue;
            }
            let ready = strip.prepare(color, mixer);
            for (own, square) in squares.iter().enumerate() {
                let y = square.y - band.start;
                for lane in 0..4 {
                    let cover = square.cover >> (lane * 4) & 15;
                    if cover == 0 {
                        continue;
                    }
                    let (x, y) = (square.x + (lane as i32 & 1), y + (lane as i32 >> 1));
                    strip.put(x, y, cover as u8, &ready, own * 4 + lane, mixer);
                }
            }
        }
    }
}

/// Reports whether a program gives a color with a number.
fn has_output(task: &Task, number: usize) -> bool {
    let number = number as u32;
    let mut outputs = task.draw.program.outputs.iter();
    outputs.any(|output| (output.location..output.location + output.count).contains(&number))
}

/// Returns the samples a share stands for.
fn spread(share: f32) -> u16 {
    match (share.clamp(0.0, 1.0) * MOST_SAMPLES as f32 + 0.5) as u32 {
        0 => 0,
        1 => 1,
        2 => 0b1001,
        3 => 0b1011,
        _ => 15,
    }
}

/// Returns where the depths and stencils of a pixel of a square lie.
#[inline(always)]
fn place_of(band: &Band, square: &Square, lane: usize) -> usize {
    let x = square.x as usize + (lane & 1);
    let y = (square.y - band.start) as usize + (lane >> 1);
    (y * band.width + x) * band.samples
}

/// Returns the depths of a square of pixels.
#[inline]
fn depths_of(band: &Band, shape: &Shape, x: f32, y: f32) -> [[f32; MOST_SAMPLES]; 4] {
    let mut depths = [[0.0; MOST_SAMPLES]; 4];
    let round = |depth: f32| {
        let depth = depth.clamp(0.0, 1.0);
        match band.format {
            Some(format) if format.depth == 16 => round_depth(format, depth),
            _ => depth,
        }
    };
    for (lane, depths) in depths.iter_mut().enumerate() {
        let (x, y) = (x + (lane & 1) as f32, y + (lane >> 1) as f32);
        if band.samples == 1 {
            depths[0] = round(at(&shape.depth, x + 0.5, y + 0.5));
            continue;
        }
        for (depth, spot) in depths.iter_mut().zip(SPOTS) {
            let [across, up] = spot.map(|part| part as f32 / PARTS as f32);
            *depth = round(at(&shape.depth, x + across, y + up));
        }
    }
    depths
}

/// Tests the stencils and depths of a square of pixels and changes them.
/// Returns the samples that pass.
#[inline]
fn test(
    band: &mut Band,
    rules: &Rules,
    square: Square,
    side: usize,
    depths: &[[f32; MOST_SAMPLES]; 4],
    is_late: bool,
) -> u16 {
    let mut cover = square.cover;
    let stencil = rules.stencil.filter(|_| !band.stencils.is_empty());
    let depth = rules.depth.filter(|_| !band.depths.is_empty());
    let writes = rules.writes_depth && !is_late;
    let single = band.samples == 1;
    for (lane, depths) in depths.iter().enumerate() {
        let own = cover >> (lane * 4) & 15;
        if own == 0 {
            continue;
        }
        let place = place_of(band, &square, lane);
        for (sample, new) in depths.iter().enumerate().take(band.samples) {
            if own >> sample & 1 == 0 {
                continue;
            }
            let bits = if single { 15 } else { 1 << sample } << (lane * 4);
            let at = place + sample;
            if let Some(sides) = &stencil {
                let rule = &sides[side];
                let own = band.stencils[at];
                let passes = rule.passes(own);
                let is_near = passes && depth.is_none_or(|how| compare(how, *new, band.depths[at]));
                let action = match (passes, is_near) {
                    (false, _) => rule.actions[0],
                    (_, false) => rule.actions[1],
                    _ => rule.actions[2],
                };
                band.stencils[at] = rule.act(action, own);
                if !passes {
                    cover &= !bits;
                    continue;
                }
            }
            if let Some(how) = depth {
                if !compare(how, *new, band.depths[at]) {
                    cover &= !bits;
                } else if writes {
                    band.depths[at] = *new;
                }
            }
        }
    }
    cover
}

/// Fills a part of a band.
fn fill(band: &mut Band, clear: &Clear) {
    let [left, bottom, right, top] = clear.area;
    let first = bottom.max(band.start) - band.start;
    let last = top.min(band.start + band.rows) - band.start;
    if left >= right {
        return;
    }
    for y in first..last {
        for (strip, color) in band.colors.iter_mut().zip(&clear.colors) {
            if let (Some(strip), Some((color, mask))) = (strip, color) {
                strip.fill(y, left..right, *color, *mask);
            }
        }
        let range = |x: i32| (y as usize * band.width + x as usize) * band.samples;
        if let Some(depth) = clear.depth
            && let Some(depths) = band.depths.get_mut(range(left)..range(right))
        {
            depths.fill(depth);
        }
        if let Some((stencil, mask)) = clear.stencil
            && let Some(stencils) = band.stencils.get_mut(range(left)..range(right))
        {
            for own in stencils {
                *own = stencil & mask | *own & !mask;
            }
        }
    }
}

/// Returns how many bands a height has.
pub fn band_count(height: u32) -> usize {
    height.div_ceil(BAND as u32) as usize
}
