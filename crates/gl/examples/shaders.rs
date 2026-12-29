//! Holds the shader compiler against others.
//!
//! `shaders corpus <folder> [part of a page]` reads what Chrome said about the
//! shaders and programs of web pages from `shaders.jsonl` and
//! `programs.jsonl`. `shaders files <folder>` compiles the `.vert` and `.frag`
//! files and the scripts of pages in a folder and asks `glslangValidator` as
//! well. `shaders damage <folder> <count>` damages those at random, compiles
//! them on a small stack and runs what can be linked.

use gl::shader::{
    Features, Kind, LANES, Lookup, Numbers, PixelInput, PixelOutput, Program, Shader, Shape, Stage,
    Surroundings, Textures, VertexInput, VertexOutput, Word,
};
use json::Json;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

/// Runs what the arguments ask for.
fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match arguments[..] {
        ["corpus", folder] => corpus(Path::new(folder), ""),
        ["corpus", folder, page] => corpus(Path::new(folder), page),
        ["files", folder] => files(Path::new(folder)),
        ["damage", folder, count] => {
            let (folder, count) = (PathBuf::from(folder), count.parse().unwrap_or(1000));
            let worker = std::thread::spawn(move || damage(&folder, count));
            if worker.join().is_err() {
                return ExitCode::FAILURE;
            }
        }
        _ => {
            eprintln!("shaders corpus|files|damage <folder>");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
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

/// Compares verdicts, logs and lists with those of Chrome.
fn corpus(folder: &Path, page: &str) {
    let mut shaders: HashMap<String, Result<Shader, String>> = HashMap::new();
    let mut tally: BTreeMap<&str, usize> = BTreeMap::new();
    let mut slowest = (Duration::ZERO, String::new());
    for entry in read_lines(&folder.join("shaders.jsonl")) {
        let has = |name| {
            entry
                .get("ext")
                .items()
                .iter()
                .any(|item| item.as_str() == Some(name))
        };
        let features = Features {
            is_modern: entry.get("two").as_bool() == Some(true),
            derivatives: has("oes_standard_derivatives"),
            depth: has("ext_frag_depth"),
            lod: has("ext_shader_texture_lod"),
            buffers: has("webgl_draw_buffers"),
        };
        let stage = if text(&entry, "stage") == "v" {
            Stage::Vertex
        } else {
            Stage::Fragment
        };
        let start = Instant::now();
        let shader = Shader::compile(text(&entry, "src"), stage, features);
        let time = start.elapsed();
        let id = text(&entry, "id");
        if time > slowest.0 {
            slowest = (time, id.to_owned());
        }
        if text(&entry, "page").contains(page) {
            let is_fine = entry.get("ok").as_bool() == Some(true);
            let log = text(&entry, "log").trim_end_matches('\0');
            let ours = shader.as_ref().err().map_or("", String::as_str);
            let what = verdict(is_fine, shader.is_ok(), log == ours, "shaders");
            *tally.entry(what).or_default() += 1;
            if !what.starts_with("same") {
                println!(
                    "{what} {id} {}\n  chrome {log:?}\n  ours   {ours:?}",
                    text(&entry, "page")
                );
            }
        }
        shaders.insert(id.to_owned(), shader);
    }
    println!("slowest shader: {slowest:?}");
    slowest.0 = Duration::ZERO;
    for entry in read_lines(&folder.join("programs.jsonl")) {
        let page_name = text(&entry, "page");
        if !page_name.contains(page) {
            continue;
        }
        let ids = [text(&entry, "v"), text(&entry, "f")];
        let [Some(Ok(vertex)), Some(Ok(fragment))] = ids.map(|id| shaders.get(id)) else {
            *tally.entry("programs without shaders").or_default() += 1;
            continue;
        };
        let places: Vec<(String, u32)> = entry
            .get("places")
            .members()
            .iter()
            .filter_map(|(name, at)| Some((name.clone(), u32::try_from(at.as_i64()?).ok()?)))
            .collect();
        let names = entry.get("tf").items().iter();
        let captured: Vec<String> = names
            .filter_map(|name| name.as_str().map(str::to_owned))
            .collect();
        let start = Instant::now();
        let program = Program::link(vertex, fragment, &places, &captured);
        let time = start.elapsed();
        if time > slowest.0 {
            slowest = (time, ids.join(" "));
        }
        let is_fine = entry.get("ok").as_bool() == Some(true);
        let log = text(&entry, "log").trim_end_matches('\0');
        let ours = program.as_ref().err().map_or("", String::as_str);
        let what = verdict(is_fine, program.is_ok(), log == ours, "programs");
        *tally.entry(what).or_default() += 1;
        if !what.starts_with("same") {
            println!("{what} {ids:?} {page_name}\n  chrome {log:?}\n  ours   {ours:?}");
        }
        let Ok(program) = program else { continue };
        if !is_fine {
            continue;
        }
        for (key, ours) in ["a", "u", "b"]
            .into_iter()
            .zip(describe(&program, entry.get("u")))
        {
            let what = if *entry.get(key) == ours {
                "same lists"
            } else {
                "other lists"
            };
            *tally.entry(what).or_default() += 1;
            if what == "other lists" {
                println!(
                    "{what} {ids:?} {page_name}\n  chrome {}\n  ours   {ours}",
                    entry.get(key)
                );
            }
        }
    }
    println!("slowest program: {slowest:?}\n{tally:#?}");
}

/// Says how a result compares to the one of Chrome.
fn verdict(theirs: bool, ours: bool, is_same_log: bool, what: &str) -> &'static str {
    match (theirs, ours, is_same_log, what) {
        (true, true, true, "shaders") => "same good shaders",
        (true, true, true, _) => "same good programs",
        (false, false, true, "shaders") => "same bad shaders",
        (false, false, true, _) => "same bad programs",
        (true, false, _, "shaders") => "WRONGLY refused shaders",
        (true, false, ..) => "WRONGLY refused programs",
        (false, true, _, "shaders") => "WRONGLY taken shaders",
        (false, true, ..) => "WRONGLY taken programs",
        (_, _, _, "shaders") => "other logs of shaders",
        _ => "other logs of programs",
    }
}

/// Lists attributes, uniforms and blocks as the captures of Chrome have them.
fn describe(program: &Program, theirs: &Json) -> [Json; 3] {
    let number = |value: u32| Json::Number(f64::from(value));
    let place = |value: Option<u32>| Json::Number(value.map_or(-1.0, f64::from));
    let name = |name: &str| Json::String(name.to_owned());
    let is_long = theirs
        .items()
        .first()
        .is_some_and(|entry| entry.items().len() > 3);
    let attributes = program.attributes.iter().map(|attribute| {
        let location = (attribute.location != u32::MAX).then_some(attribute.location);
        Json::Array(vec![
            name(&attribute.name),
            number(code(attribute.kind)),
            number(1),
            place(location),
        ])
    });
    let uniforms = program.uniforms.iter().map(|uniform| {
        let mut entry = vec![
            name(&uniform.name),
            number(code(uniform.kind)),
            number(uniform.count),
        ];
        if is_long {
            let inside = |value| place(uniform.block.map(|_| value));
            entry.extend([
                place(uniform.block),
                inside(uniform.offset),
                inside(uniform.list_stride),
                inside(uniform.matrix_stride),
                Json::Bool(uniform.is_row_major),
            ]);
        }
        Json::Array(entry)
    });
    let blocks = program.blocks.iter().map(|block| {
        let [vertex, fragment] = block.users.map(Json::Bool);
        Json::Array(vec![
            name(&block.name),
            number(block.size),
            vertex,
            fragment,
        ])
    });
    [
        Json::Array(attributes.collect()),
        Json::Array(uniforms.collect()),
        Json::Array(blocks.collect()),
    ]
}

/// Returns the number WebGL has for a type.
fn code(kind: Kind) -> u32 {
    let vector = |one: u32, two: u32, rows: u8| {
        if rows == 1 {
            one
        } else {
            two + u32::from(rows) - 2
        }
    };
    match kind {
        Kind::Float(rows) => vector(0x1406, 0x8B50, rows),
        Kind::Int(rows) => vector(0x1404, 0x8B53, rows),
        Kind::Uint(rows) => vector(0x1405, 0x8DC6, rows),
        Kind::Bool(rows) => vector(0x8B56, 0x8B57, rows),
        Kind::Matrix(columns, rows) if columns == rows => 0x8B5A + u32::from(columns) - 2,
        Kind::Matrix(columns, rows) => {
            let skipped = u32::from(rows > columns);
            0x8B65 + (u32::from(columns) - 2) * 2 + u32::from(rows) - 2 - skipped
        }
        Kind::Sampler(shape, numbers) => match (shape, numbers) {
            (Shape::Plane, Numbers::Float) => 0x8B5E,
            (Shape::Solid, Numbers::Float) => 0x8B5F,
            (Shape::Cube, Numbers::Float) => 0x8B60,
            (Shape::Stack, Numbers::Float) => 0x8DC1,
            (Shape::Plane, Numbers::Shadow) => 0x8B62,
            (Shape::Stack, Numbers::Shadow) => 0x8DC4,
            (_, Numbers::Shadow) => 0x8DC5,
            (Shape::Plane, Numbers::Int) => 0x8DCA,
            (Shape::Solid, Numbers::Int) => 0x8DCB,
            (Shape::Cube, Numbers::Int) => 0x8DCC,
            (Shape::Stack, Numbers::Int) => 0x8DCF,
            (Shape::Plane, Numbers::Uint) => 0x8DD2,
            (Shape::Solid, Numbers::Uint) => 0x8DD3,
            (Shape::Cube, Numbers::Uint) => 0x8DD4,
            (Shape::Stack, Numbers::Uint) => 0x8DD7,
        },
    }
}

/// A shader from a file.
struct Source {
    /// Where it is from.
    name: String,
    /// What it works on.
    stage: Stage,
    /// Its text.
    text: String,
}

/// Collects the shaders in a folder and those in it.
fn collect(folder: &Path, out: &mut Vec<Source>) {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut paths: Vec<PathBuf> = entries.map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect(&path, out);
            continue;
        }
        let kind = path
            .extension()
            .and_then(|kind| kind.to_str())
            .unwrap_or_default();
        let name = path.display().to_string();
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match kind {
            "vert" => out.push(Source {
                name,
                stage: Stage::Vertex,
                text,
            }),
            "frag" => out.push(Source {
                name,
                stage: Stage::Fragment,
                text,
            }),
            "html" => collect_scripts(&name, &text, out),
            _ => {}
        }
    }
}

/// Collects the shaders in the scripts of a page.
fn collect_scripts(name: &str, page: &str, out: &mut Vec<Source>) {
    for part in page.split("<script").skip(1) {
        let Some((head, rest)) = part.split_once('>') else {
            continue;
        };
        let stage = match () {
            () if head.contains("x-shader/x-vertex") => Stage::Vertex,
            () if head.contains("x-shader/x-fragment") => Stage::Fragment,
            () => continue,
        };
        let text = rest
            .split("</script")
            .next()
            .unwrap_or_default()
            .trim_start()
            .to_owned();
        out.push(Source {
            name: format!("{name}{head}"),
            stage,
            text,
        });
    }
}

/// The extensions of WebGL 2, or all of WebGL 1.
fn features(source: &str) -> Features {
    let is_modern = source.contains("#version 300 es");
    let others = !is_modern;
    Features {
        is_modern,
        derivatives: others,
        depth: others,
        lod: others,
        buffers: others,
    }
}

/// Compares verdicts with those of `glslangValidator`.
fn files(folder: &Path) {
    let mut sources = Vec::new();
    collect(folder, &mut sources);
    let (mut good, mut bad, mut others) = (0, 0, String::new());
    for source in &sources {
        let ours = Shader::compile(&source.text, source.stage, features(&source.text));
        let theirs = validate(source);
        match (&ours, theirs) {
            (Ok(_), true) => good += 1,
            (Err(_), false) => bad += 1,
            _ => {
                let ours = ours.err().unwrap_or_else(|| "taken\n".to_owned());
                let _ = write!(others, "{}: {ours}", source.name);
            }
        }
    }
    print!("{others}");
    println!(
        "{} shaders: both take {good}, both refuse {bad}",
        sources.len()
    );
}

/// Asks `glslangValidator` whether a shader is fine.
fn validate(source: &Source) -> bool {
    let stage = if source.stage == Stage::Vertex {
        "vert"
    } else {
        "frag"
    };
    let child = Command::new("glslangValidator")
        .args(["--stdin", "-S", stage])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return false };
    if let Some(mut input) = child.stdin.take() {
        let _ = input.write_all(source.text.as_bytes());
    }
    child.wait().is_ok_and(|status| status.success())
}

/// A texture without content.
struct Nothing;

impl Textures for Nothing {
    fn look_up(&self, _: u32, _: &Lookup, _: u32, _: &mut [Word; 4]) {}

    fn size(&self, _: u32, _: i32) -> [u32; 3] {
        [1; 3]
    }
}

/// Runs both shaders of a program once.
fn try_out(program: &Program) {
    let around = Surroundings {
        words: &vec![0; program.words as usize],
        units: &vec![0; program.units as usize],
        blocks: &[],
        textures: &Nothing,
        depth_range: [0.0, 1.0, 1.0],
    };
    let zeros = [0; LANES];
    let mut scratch = program.start();
    let corners = VertexInput {
        attributes: &[[zeros; 4]; 16],
        vertex: &zeros,
        instance: &zeros,
        count: 3,
    };
    program.run_vertices(
        &mut scratch,
        &around,
        &corners,
        &mut VertexOutput::default(),
    );
    let pixels = PixelInput {
        mask: u32::MAX,
        varyings: &vec![zeros; program.varyings.len()],
        position: [&zeros; 4],
        point: [&zeros; 2],
        is_front: true,
    };
    program.run_pixels(&mut scratch, &around, &pixels, &mut PixelOutput::default());
}

/// Compiles and links damaged shaders.
fn damage(folder: &Path, count: usize) {
    let mut sources = Vec::new();
    collect(folder, &mut sources);
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut random = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state >> 32).unwrap_or(0) % below.max(1)
    };
    let pixels = "precision mediump float; void main() { gl_FragColor = vec4(1); }";
    let corners = "void main() { gl_Position = vec4(1); }";
    let modern = |text: &str| text.contains("#version 300 es");
    let compile = |text: &str, stage| Shader::compile(text, stage, features(text));
    let (Ok(pixels), Ok(corners)) = (
        compile(pixels, Stage::Fragment),
        compile(corners, Stage::Vertex),
    ) else {
        return;
    };
    let (mut taken, mut linked, mut slowest) = (0, 0, Duration::ZERO);
    for _ in 0..count {
        let source = &sources[random(sources.len())];
        let other = &sources[random(sources.len())].text;
        let mut text = source.text.clone().into_bytes();
        for _ in 0..=random(3) {
            let (at, length) = (random(text.len()), random(40));
            let end = (at + length).min(text.len());
            match random(5) {
                0 => drop(text.drain(at..end)),
                1 => {
                    let piece = text[at..end].to_vec();
                    let to = random(text.len());
                    text.splice(to..to, piece);
                }
                2 => {
                    let from = random(other.len());
                    let piece = other.as_bytes()[from..(from + length).min(other.len())].to_vec();
                    text.splice(at..end, piece);
                }
                3 => {
                    if let Some(byte) = text.get_mut(at) {
                        *byte = b"{}()[];,.*+-/<>=!&|^?:0123456789aeuf# \n"[random(39)];
                    }
                }
                _ => text.truncate(at),
            }
        }
        let text = String::from_utf8_lossy(&text);
        let start = Instant::now();
        if let Ok(shader) = compile(&text, source.stage) {
            taken += 1;
            let is_old = !modern(&text);
            let program = match source.stage {
                Stage::Vertex if is_old => Program::link(&shader, &pixels, &[], &[]),
                Stage::Fragment if is_old => Program::link(&corners, &shader, &[], &[]),
                _ => Program::link(&shader, &shader, &[], &[]),
            };
            if let Ok(program) = program {
                linked += 1;
                try_out(&program);
            }
        }
        if start.elapsed() > slowest {
            slowest = start.elapsed();
            println!("{slowest:?} {}", source.name);
        }
    }
    println!("{count} damaged shaders: {taken} compiled, {linked} linked, slowest {slowest:?}");
}
