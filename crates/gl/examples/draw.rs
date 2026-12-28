//! Holds what programs compute against what Chrome computed.
//!
//! `draw <cases.jsonl> <results.jsonl> [identifier]` runs each case: `f` fills
//! eight by eight pixels, `v` captures the outputs of eight vertices. A result
//! is the number of a case with the words Chrome gave.

use gl::shader::{
    Features, LANES, Level, Lookup, Numbers, PixelInput, PixelOutput, Program, Shader, Stage,
    Surroundings, Textures, VertexInput, VertexOutput, Word,
};
use json::Json;
use std::collections::BTreeMap;
use std::path::Path;

/// How many pixels a row and a column have.
const SIZE: usize = 8;

/// The place in points.
const HALF: Word = [0.5_f32.to_bits(); LANES];

/// Textures that are not complete.
struct Incomplete;

impl Textures for Incomplete {
    fn look_up(&self, _: u32, how: &Lookup, _: u32, out: &mut [Word; 4]) {
        *out = [[0; LANES]; 4];
        match how.kind.1 {
            _ if matches!(how.level, Level::Exact(_)) => {}
            Numbers::Float => out[3] = [1_f32.to_bits(); LANES],
            Numbers::Shadow => out[0] = [1_f32.to_bits(); LANES],
            _ => {}
        }
    }

    fn size(&self, _: u32, _: i32) -> [u32; 3] {
        [1; 3]
    }
}

/// Compares all cases.
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [cases, results, rest @ ..] = &arguments[..] else {
        eprintln!("draw <cases.jsonl> <results.jsonl> [identifier]");
        return;
    };
    let cases = read_lines(Path::new(cases));
    let mut tally: BTreeMap<&str, usize> = BTreeMap::new();
    for result in read_lines(Path::new(results)) {
        let [number, result] = result.items() else {
            continue;
        };
        let at = number
            .as_i64()
            .and_then(|number| usize::try_from(number).ok());
        let Some(case) = at.and_then(|at| cases.get(at)) else {
            continue;
        };
        let id = text(case, "id");
        if rest.first().is_some_and(|wanted| wanted != id) {
            continue;
        }
        let theirs = words(result.get("words"));
        let what = if theirs.is_empty() {
            "skipped by Chrome"
        } else {
            match run(case) {
                Err(log) => {
                    println!("{id} {log}");
                    "not linked"
                }
                Ok(ours) => compare(case, &ours, &theirs, !rest.is_empty()),
            }
        };
        *tally.entry(what).or_default() += 1;
    }
    println!("{tally:#?}");
}

/// Reads the lines of a file as JSON.
fn read_lines(path: &Path) -> Vec<Json> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .filter_map(|line| Json::parse(line).ok())
        .collect()
}

/// Returns a text of an object.
fn text<'a>(entry: &'a Json, key: &str) -> &'a str {
    entry.get(key).as_str().unwrap_or_default()
}

/// Returns a list of numbers.
fn words(list: &Json) -> Vec<u32> {
    let numbers = list.items().iter().filter_map(Json::as_i64);
    numbers
        .map(|number| u32::try_from(number).unwrap_or(0))
        .collect()
}

/// Compares words as fractions and as whole numbers.
fn compare(case: &Json, ours: &[u32], theirs: &[u32], is_loud: bool) -> &'static str {
    let mut worst = 0.0_f32;
    for (at, (ours, theirs)) in ours.iter().zip(theirs).enumerate() {
        let (a, b) = (f32::from_bits(*ours), f32::from_bits(*theirs));
        let is_same = ours == theirs || a == b || a.is_nan() && b.is_nan();
        let error = if is_same {
            0.0
        } else if a.is_nan() || b.is_nan() || a.is_infinite() || b.is_infinite() {
            f32::INFINITY
        } else {
            (a - b).abs() / b.abs().max(1.0)
        };
        if is_loud && error > 0.001 {
            println!("{at}: ours {a} ({ours}), Chrome {b} ({theirs})");
        }
        worst = worst.max(error);
    }
    if worst > 0.001 && !is_loud {
        println!(
            "{} {} differs by {worst}",
            text(case, "mode"),
            text(case, "id")
        );
    }
    match worst {
        0.0 => "same",
        worst if worst < 0.000_01 => "nearly the same",
        worst if worst < 0.001 => "a bit different",
        _ => "DIFFERENT",
    }
}

/// Runs a case.
fn run(case: &Json) -> Result<Vec<u32>, String> {
    let is_modern = case.get("two").as_bool() == Some(true);
    let has = |name| {
        let mut extensions = case.get("ext").items().iter();
        extensions.any(|item| item.as_str() == Some(name))
    };
    let features = Features {
        is_modern,
        derivatives: has("oes_standard_derivatives"),
        depth: has("ext_frag_depth"),
        lod: has("ext_shader_texture_lod"),
        buffers: has("webgl_draw_buffers"),
    };
    let vertex = Shader::compile(text(case, "vs"), Stage::Vertex, features)?;
    let fragment = Shader::compile(text(case, "fs"), Stage::Fragment, features)?;
    let names = case.get("tf").items().iter();
    let captured: Vec<String> = names
        .filter_map(|name| name.as_str().map(str::to_owned))
        .collect();
    let places = [("a_place".to_owned(), 0)];
    let program = Program::link(&vertex, &fragment, &places, &captured)?;
    let mut uniforms = vec![0; program.words as usize];
    for entry in case.get("u").items() {
        let [name, _, _, values] = entry.items() else {
            continue;
        };
        let known = program.uniforms.iter();
        for uniform in known.filter(|uniform| Some(&*uniform.name) == name.as_str()) {
            let start = uniform.offset as usize;
            let values = words(values);
            uniforms[start..start + values.len()].copy_from_slice(&values);
        }
    }
    let blocks: Vec<Vec<u8>> = program
        .blocks
        .iter()
        .map(|block| {
            let entries = case.get("b").items().iter();
            let mut found = entries.filter(|entry| entry.items()[0].as_str() == Some(&*block.name));
            let words = found.next().map(|entry| words(&entry.items()[1]));
            words
                .unwrap_or_default()
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect()
        })
        .collect();
    let blocks: Vec<&[u8]> = blocks.iter().map(Vec::as_slice).collect();
    let around = Surroundings {
        words: &uniforms,
        units: &vec![0; program.units as usize],
        blocks: &blocks,
        textures: &Incomplete,
        depth_range: [0.0, 1.0, 1.0],
    };
    if text(case, "mode") == "f" {
        Ok(run_pixels(&program, &around))
    } else {
        Ok(run_vertices(&program, &around))
    }
}

/// Runs the vertex shader for eight vertices and returns what is captured.
fn run_vertices(program: &Program, around: &Surroundings) -> Vec<u32> {
    let mut attributes = vec![[[0; LANES]; 4]; 16];
    for attribute in program
        .attributes
        .iter()
        .filter(|attribute| attribute.location < 16)
    {
        let first = attribute.location as usize;
        let columns = match attribute.kind {
            gl::shader::Kind::Matrix(columns, _) => usize::from(columns),
            _ => 1,
        };
        let is_fraction = matches!(
            attribute.kind,
            gl::shader::Kind::Matrix(..) | gl::shader::Kind::Float(_)
        );
        for (slot, words) in attributes.iter_mut().enumerate().skip(first).take(columns) {
            for vertex in 0..SIZE {
                for (component, word) in words.iter_mut().enumerate() {
                    let at = i32::try_from((slot * SIZE + vertex) * 4 + component).unwrap_or(0);
                    word[vertex] = if is_fraction {
                        (f64::from(at * 7 % 23) * 0.125 - 1.0) as f32
                    } else {
                        f32::from_bits((at * 5 % 7 - 2).cast_unsigned())
                    }
                    .to_bits();
                }
            }
        }
    }
    let mut vertex = [0; LANES];
    vertex.iter_mut().zip(0..).for_each(|(lane, at)| *lane = at);
    let mut out = VertexOutput::default();
    let input = VertexInput {
        attributes: &attributes,
        vertex: &vertex,
        instance: &[0; LANES],
        count: SIZE,
    };
    program.run_vertices(&mut program.start(), around, &input, &mut out);
    let first = program.varyings.len();
    (0..SIZE)
        .flat_map(|lane| out.varyings[first..].iter().map(move |word| word[lane]))
        .collect()
}

/// Fills all pixels and returns their colors.
fn run_pixels(program: &Program, around: &Surroundings) -> Vec<u32> {
    let mut scratch = program.start();
    let mut attributes = vec![[[0; LANES]; 4]; 16];
    for (lane, place) in [[-1_f32, -1.0], [3.0, -1.0], [-1.0, 3.0]]
        .iter()
        .enumerate()
    {
        attributes[0][0][lane] = place[0].to_bits();
        attributes[0][1][lane] = place[1].to_bits();
    }
    let mut corners = VertexOutput::default();
    let input = VertexInput {
        attributes: &attributes,
        vertex: &[0; LANES],
        instance: &[0; LANES],
        count: 3,
    };
    program.run_vertices(&mut scratch, around, &input, &mut corners);
    let mut colors = vec![77_f32.to_bits(); SIZE * SIZE * 4];
    let is_whole = program
        .outputs
        .first()
        .is_some_and(|output| !matches!(output.kind, gl::shader::Kind::Float(_)));
    if is_whole {
        colors.fill(77);
    }
    let mut out = PixelOutput::default();
    for group in 0..SIZE * SIZE / LANES {
        let place = |lane: usize| {
            let square = group * LANES / 4 + lane / 4;
            let (x, y) = (square % (SIZE / 2) * 2, square / (SIZE / 2) * 2);
            (x + lane % 2, y + lane / 2 % 2)
        };
        let mut varyings = vec![[0; LANES]; program.varyings.len()];
        for ((word, corner), blend) in varyings
            .iter_mut()
            .zip(&corners.varyings)
            .zip(&program.varyings)
        {
            let [a, b, c] = [corner[0], corner[1], corner[2]].map(f32::from_bits);
            for (lane, word) in word.iter_mut().enumerate() {
                let (x, y) = place(lane);
                let share = |at: usize| (at as f32 + 0.5) / (SIZE * 2) as f32;
                *word = match blend {
                    gl::shader::Blend::Flat => corner[2],
                    gl::shader::Blend::Smooth => {
                        (a + (b - a) * share(x) + (c - a) * share(y)).to_bits()
                    }
                };
            }
        }
        let mut position = [[0; LANES], [0; LANES], [0; LANES], [1_f32.to_bits(); LANES]];
        for lane in 0..LANES {
            let (x, y) = place(lane);
            position[0][lane] = (x as f32 + 0.5).to_bits();
            position[1][lane] = (y as f32 + 0.5).to_bits();
            position[2][lane] = 0.75_f32.to_bits();
        }
        let input = PixelInput {
            mask: u32::MAX,
            varyings: &varyings,
            position: position.each_ref(),
            point: [&HALF; 2],
            is_front: true,
        };
        program.run_pixels(&mut scratch, around, &input, &mut out);
        let Some(color) = out.colors.first() else {
            continue;
        };
        for lane in (0..LANES).filter(|lane| out.mask >> lane & 1 != 0) {
            let (x, y) = place(lane);
            for (component, word) in color.iter().enumerate() {
                colors[(y * SIZE + x) * 4 + component] = word[lane];
            }
        }
    }
    colors
}
