//! Checks compiling, linking and running shaders.

use super::*;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What WebGL 2 has.
const MODERN: Features = Features {
    is_modern: true,
    derivatives: false,
    depth: false,
    lod: false,
    buffers: false,
};

/// Takes three varyings of four words each from attributes.
const CORNERS: &str = "#version 300 es
in vec4 a_x; in vec4 a_y; in vec4 a_z; out vec4 x; out vec4 y; out vec4 z;
void main() { gl_Position = a_x; x = a_x; y = a_y; z = a_z; }";

/// Notes what textures are asked for and gives the place back.
#[derive(Default)]
struct Asked(Mutex<Vec<String>>);

impl Textures for Asked {
    fn look_up(&self, unit: u32, how: &Lookup, mask: u32, out: &mut [Word; 4]) {
        let number = |word: &Word| f32::from_bits(word[0]);
        let level = match how.level {
            Level::Bias(bias) => format!("bias {:?}", bias.map(number)),
            Level::Given(level) => format!("level {}", number(level)),
            Level::Changes(right, down) => {
                format!(
                    "changes {:?} {:?}",
                    right.map(|x| number(&x)),
                    down.map(|x| number(&x))
                )
            }
            Level::Exact(level) => format!("exact {}", level[0]),
        };
        let place = how.place.map(|word| number(&word));
        let depth = how.depth.map(number);
        let note = format!(
            "{unit} {:?} {place:?} {depth:?} {level} {:?} {mask:x}",
            how.kind, how.offset
        );
        self.0.lock().expect("no test failed here").push(note);
        *out = [
            how.place[0],
            how.place[1],
            how.place[2],
            [1_f32.to_bits(); LANES],
        ];
    }

    fn size(&self, unit: u32, level: i32) -> [u32; 3] {
        [64 >> level, 32 >> level, unit]
    }
}

/// Links a fragment shader with one that takes [`CORNERS`].
fn link(fragment: &str) -> Program {
    let vertex = Shader::compile(CORNERS, Stage::Vertex, MODERN).expect("the corners are fine");
    let fragment = match Shader::compile(fragment, Stage::Fragment, MODERN) {
        Ok(fragment) => fragment,
        Err(log) => panic!("{log}{fragment}"),
    };
    Program::link(&vertex, &fragment, &[], &[]).expect("the program is fine")
}

/// Runs a fragment shader for lanes that all get twelve words.
fn run_with(
    program: &Program,
    input: &[Word; 12],
    words: &[u32],
    blocks: &[&[u8]],
    asked: &Asked,
    mask: u32,
) -> PixelOutput {
    let around = Surroundings {
        words,
        units: &[7, 8, 9, 10],
        blocks,
        textures: asked,
        depth_range: [0.25, 0.75, 0.5],
    };
    let mut place = [[0; LANES]; 4];
    for lane in 0..LANES {
        place[0][lane] = ((lane / 4 * 2 + lane % 2) as f32 + 0.5).to_bits();
        place[1][lane] = ((lane / 2 % 2) as f32 + 0.5).to_bits();
    }
    let input = PixelInput {
        mask,
        varyings: &input[..program.varyings.len()],
        position: place.each_ref(),
        point: [&place[0], &place[1]],
        is_front: true,
    };
    let mut out = PixelOutput::default();
    program.run_pixels(&mut program.start(), &around, &input, &mut out);
    out
}

/// Makes a shader of 3.00 out of what stands before `main` and in it. The
/// varyings are always used, so that their words keep their order.
fn wrap(before: &str, body: &str) -> String {
    format!(
        "#version 300 es
precision highp float; precision highp int; in vec4 x; in vec4 y; in vec4 z; out vec4 color;
{before}
void main() {{ {body} if (x.x == 123.5 && y.x == 7.25 && z.x == 9.125) color = x + y + z; }}"
    )
}

/// Runs the body of a shader with uniforms and returns the color of lane 0.
fn color_with(before: &str, body: &str, words: &[u32]) -> [f32; 4] {
    let program = link(&wrap(before, body));
    let mut input = [[0; LANES]; 12];
    for (word, value) in input.iter_mut().zip(1_u8..) {
        *word = [f32::from(value).to_bits(); LANES];
    }
    let out = run_with(&program, &input, words, &[], &Asked::default(), u32::MAX);
    out.colors[0].map(|word| f32::from_bits(word[0]))
}

/// Runs the body of a shader and returns the color of lane 0.
fn color(before: &str, body: &str) -> [f32; 4] {
    color_with(before, body, &[])
}

/// Computes an expression of the fractions `a`, `b` and `c` for many of them.
fn compute(expression: &str, inputs: &[[f32; 3]]) -> Vec<u32> {
    let body = format!(
        "float a = x.x; float b = y.x; float c = z.x; color = uintBitsToFloat(uvec4({expression}));"
    );
    let program = link(&wrap("", &body));
    let mut out = Vec::new();
    for group in inputs.chunks(LANES) {
        let mut words = [[0; LANES]; 12];
        for (lane, input) in group.iter().enumerate() {
            for (number, value) in input.iter().enumerate() {
                words[number * 4][lane] = value.to_bits();
            }
        }
        let result = run_with(&program, &words, &[], &[], &Asked::default(), u32::MAX);
        out.extend_from_slice(&result.colors[0][0][..group.len()]);
    }
    out
}

/// Returns fractions that are spread evenly between two bounds, with others
/// beside them.
fn spread(low: f32, high: f32) -> Vec<[f32; 3]> {
    let count = 4000_u16;
    let at = |step: u16| low + (high - low) * f32::from(step) / f32::from(count);
    (0..=count)
        .map(|step| {
            [
                at(step),
                at(step.wrapping_mul(7919) % count),
                at(step.wrapping_mul(31) % count),
            ]
        })
        .collect()
}

/// Checks an expression against one of twice the precision. `relative` and
/// `absolute` are the errors allowed.
fn check(
    expression: &str,
    bounds: (f32, f32),
    relative: f64,
    absolute: f64,
    exact: impl Fn(f64, f64, f64) -> f64,
) {
    let inputs = spread(bounds.0, bounds.1);
    let results = compute(&format!("floatBitsToUint({expression})"), &inputs);
    for (input, result) in inputs.iter().zip(results) {
        let ours = f64::from(f32::from_bits(result));
        let [a, b, c] = input.map(f64::from);
        let wanted = exact(a, b, c);
        let error = (ours - wanted).abs();
        assert!(
            error <= wanted.abs() * relative + absolute || ours == f64::from(wanted as f32),
            "{expression} of {input:?} is {ours}, not {wanted}"
        );
    }
}

#[test]
fn functions_of_fractions_are_exact_enough() {
    let step = f64::from(f32::EPSILON);
    let pi = std::f64::consts::PI;
    check("a + b", (-9.0, 9.0), step, 0.0, |a, b, _| a + b);
    check("a - b", (-9.0, 9.0), step, 0.0, |a, b, _| a - b);
    check("a * b", (-9.0, 9.0), step, 0.0, |a, b, _| a * b);
    check("a / b", (0.1, 9.0), step, 0.0, |a, b, _| a / b);
    check("-a", (-9.0, 9.0), 0.0, 0.0, |a, _, _| -a);
    check("radians(a)", (-400.0, 400.0), 2.0 * step, 0.0, |a, _, _| {
        a.to_radians()
    });
    check("degrees(a)", (-9.0, 9.0), 2.0 * step, 0.0, |a, _, _| {
        a.to_degrees()
    });
    check("sin(a)", (-pi as f32, pi as f32), 0.0, step, |a, _, _| {
        a.sin()
    });
    check("cos(a)", (-pi as f32, pi as f32), 0.0, step, |a, _, _| {
        a.cos()
    });
    check("sin(a)", (-9000.0, 9000.0), 0.0, 2.0 * step, |a, _, _| {
        a.sin()
    });
    check("cos(a)", (-9000.0, 9000.0), 0.0, 2.0 * step, |a, _, _| {
        a.cos()
    });
    check("tan(a)", (-1.5, 1.5), 4.0 * step, 0.0, |a, _, _| a.tan());
    check("asin(a)", (-1.0, 1.0), 4.0 * step, 0.0, |a, _, _| a.asin());
    check("acos(a)", (-1.0, 1.0), 4.0 * step, step, |a, _, _| a.acos());
    check("atan(a)", (-30.0, 30.0), 4.0 * step, 0.0, |a, _, _| {
        a.atan()
    });
    check("atan(a, b)", (-9.0, 9.0), 4.0 * step, 0.0, |a, b, _| {
        a.atan2(b)
    });
    check("sinh(a)", (-9.0, 9.0), 1e-5, 1e-6, |a, _, _| a.sinh());
    check("cosh(a)", (-9.0, 9.0), 1e-5, 0.0, |a, _, _| a.cosh());
    check("tanh(a)", (-30.0, 30.0), 1e-5, 1e-6, |a, _, _| a.tanh());
    check("asinh(a)", (-90.0, 90.0), 1e-5, 1e-6, |a, _, _| a.asinh());
    check("acosh(a)", (1.0, 90.0), 1e-5, 1e-3, |a, _, _| a.acosh());
    check("atanh(a)", (-0.99, 0.99), 1e-5, 1e-6, |a, _, _| a.atanh());
    check("exp(a)", (-80.0, 80.0), 4.0 * step, 0.0, |a, _, _| a.exp());
    check("exp2(a)", (-120.0, 120.0), 4.0 * step, 0.0, |a, _, _| {
        a.exp2()
    });
    check("log(a)", (0.0001, 900.0), 4.0 * step, step, |a, _, _| {
        a.ln()
    });
    check("log2(a)", (0.0001, 900.0), 4.0 * step, step, |a, _, _| {
        a.log2()
    });
    check("pow(a, b)", (0.01, 8.0), 60.0 * step, 0.0, |a, b, _| {
        a.powf(b)
    });
    check("pow(a, 2.2)", (0.01, 8.0), 60.0 * step, 0.0, |a, _, _| {
        a.powf(f64::from(2.2_f32))
    });
    check("pow(a, 3.0)", (0.01, 8.0), 4.0 * step, 0.0, |a, _, _| {
        a.powi(3)
    });
    check("sqrt(a)", (0.0, 90.0), step, 0.0, |a, _, _| a.sqrt());
    check(
        "inversesqrt(a)",
        (0.01, 90.0),
        2.0 * step,
        0.0,
        |a, _, _| 1.0 / a.sqrt(),
    );
    check("abs(a)", (-9.0, 9.0), 0.0, 0.0, |a, _, _| a.abs());
    check("floor(a)", (-9.0, 9.0), 0.0, 0.0, |a, _, _| a.floor());
    check("ceil(a)", (-9.0, 9.0), 0.0, 0.0, |a, _, _| a.ceil());
    check("trunc(a)", (-9.0, 9.0), 0.0, 0.0, |a, _, _| a.trunc());
    check("roundEven(a)", (-9.0, 9.0), 0.0, 0.0, |a, _, _| {
        a.round_ties_even()
    });
    check("fract(a)", (-9.0, 9.0), 0.0, step, |a, _, _| a - a.floor());
    check("sign(a)", (-9.0, 9.0), 0.0, 0.0, |a, _, _| {
        if a == 0.0 { 0.0 } else { a.signum() }
    });
    check("mod(a, 0.75)", (-9.0, 9.0), 0.0, 9.0 * step, |a, _, _| {
        a - 0.75 * (a / 0.75).floor()
    });
    check("min(a, b)", (-9.0, 9.0), 0.0, 0.0, |a, b, _| a.min(b));
    check("max(a, b)", (-9.0, 9.0), 0.0, 0.0, |a, b, _| a.max(b));
    check("clamp(a, -2.0, 3.0)", (-9.0, 9.0), 0.0, 0.0, |a, _, _| {
        a.clamp(-2.0, 3.0)
    });
    check("mix(a, b, c)", (0.0, 1.0), 0.0, 2.0 * step, |a, b, c| {
        a * (1.0 - c) + b * c
    });
    check("step(a, b)", (-9.0, 9.0), 0.0, 0.0, |a, b, _| {
        f64::from(u8::from(b >= a))
    });
    check(
        "smoothstep(-2.0, 3.0, a)",
        (-9.0, 9.0),
        0.0,
        4.0 * step,
        |a, _, _| {
            let share = ((a + 2.0) / 5.0).clamp(0.0, 1.0);
            share * share * (3.0 - 2.0 * share)
        },
    );
    check(
        "length(vec3(a, b, c))",
        (-9.0, 9.0),
        3.0 * step,
        0.0,
        |a, b, c| (a * a + b * b + c * c).sqrt(),
    );
    check(
        "distance(vec2(a, b), vec2(c))",
        (-9.0, 9.0),
        4.0 * step,
        0.0,
        |a, b, c| (a - c).hypot(b - c),
    );
    check(
        "dot(vec3(a, b, c), vec3(1.0, 2.0, 3.0))",
        (0.0, 9.0),
        3.0 * step,
        0.0,
        |a, b, c| a + 2.0 * b + 3.0 * c,
    );
    check(
        "cross(vec3(a, b, c), vec3(1.0, 2.0, 3.0)).x",
        (0.0, 9.0),
        0.0,
        40.0 * step,
        |_, b, c| b * 3.0 - c * 2.0,
    );
    check(
        "normalize(vec3(a, b, c)).y",
        (0.1, 9.0),
        4.0 * step,
        0.0,
        |a, b, c| b / (a * a + b * b + c * c).sqrt(),
    );
    check(
        "reflect(vec2(a, b), vec2(0.6, 0.8)).x",
        (0.0, 9.0),
        0.0,
        40.0 * step,
        |a, b, _| a - 2.0 * (a * 0.6 + b * 0.8) * 0.6,
    );
    check(
        "refract(vec2(0.6, -0.8), vec2(0.0, 1.0), a).x",
        (0.0, 1.0),
        4.0 * step,
        0.0,
        |a, _, _| a * f64::from(0.6_f32),
    );
    check("faceforward(a, b, c)", (-9.0, 9.0), 0.0, 0.0, |a, b, c| {
        if b * c < 0.0 { a } else { -a }
    });
    check(
        "determinant(mat2(a, b, c, 2.0))",
        (-3.0, 3.0),
        0.0,
        30.0 * step,
        |a, b, c| a * 2.0 - b * c,
    );
    check(
        "inverse(mat2(a, 1.0, 1.0, 9.0))[0][0]",
        (1.0, 9.0),
        20.0 * step,
        0.0,
        |a, _, _| 9.0 / (a * 9.0 - 1.0),
    );
    check(
        "(mat2(a, b, c, 2.0) * vec2(3.0, 4.0)).y",
        (0.0, 9.0),
        3.0 * step,
        0.0,
        |_, b, _| b * 3.0 + 8.0,
    );
    check(
        "outerProduct(vec2(a, b), vec3(c))[2][1]",
        (0.0, 9.0),
        step,
        0.0,
        |_, b, c| b * c,
    );
    check(
        "transpose(mat2x3(a, b, c, 1.0, 2.0, 3.0))[2][0]",
        (0.0, 9.0),
        0.0,
        0.0,
        |_, _, c| c,
    );
    check("float(int(a))", (-9.0, 9.0), 0.0, 0.0, |a, _, _| a.trunc());
    check(
        "unpackHalf2x16(packHalf2x16(vec2(a, b))).y",
        (-9.0, 9.0),
        0.0005,
        0.0,
        |_, b, _| b,
    );
    check(
        "unpackSnorm2x16(packSnorm2x16(vec2(a, b))).x",
        (-1.0, 1.0),
        0.0,
        2e-5,
        |a, _, _| a,
    );
    check(
        "unpackUnorm2x16(packUnorm2x16(vec2(a, b))).y",
        (0.0, 1.0),
        0.0,
        1e-5,
        |_, b, _| b,
    );
}

#[test]
fn whole_numbers_behave_like_those_of_processors() {
    let numbers = [
        0,
        1,
        2,
        7,
        31,
        1000,
        0x7fff_ffff,
        0x8000_0000,
        0xffff_fff9,
        u32::MAX,
    ];
    let mut inputs = Vec::new();
    for a in numbers {
        for b in numbers {
            inputs.push([f32::from_bits(a), f32::from_bits(b), 0.0]);
        }
    }
    let check = |expression: &str, exact: &dyn Fn(u32, u32) -> u32| {
        let expression = expression
            .replace("ia", "floatBitsToInt(a)")
            .replace("ib", "floatBitsToInt(b)")
            .replace("ua", "floatBitsToUint(a)")
            .replace("ub", "floatBitsToUint(b)");
        for (input, ours) in inputs.iter().zip(compute(&expression, &inputs)) {
            let [a, b, _] = input.map(f32::to_bits);
            assert_eq!(ours, exact(a, b), "{expression} of {a} and {b}");
        }
    };
    let signed = |f: fn(i32, i32) -> i32| {
        move |a: u32, b: u32| f(a.cast_signed(), b.cast_signed()).cast_unsigned()
    };
    check("ia + ib", &u32::wrapping_add);
    check("ia - ib", &u32::wrapping_sub);
    check("ia * ib", &u32::wrapping_mul);
    check("ua / ub", &|a, b| a / if b == 0 { u32::MAX } else { b });
    check("ua % ub", &|a, b| a % if b == 0 { u32::MAX } else { b });
    check(
        "ia / ib",
        &signed(|a, b| a.wrapping_div(if b == 0 { -1 } else { b })),
    );
    check(
        "ia % ib",
        &signed(|a, b| a.wrapping_rem(if b == 0 { -1 } else { b })),
    );
    check("ia & ib", &|a, b| a & b);
    check("ia | ib", &|a, b| a | b);
    check("ia ^ ib", &|a, b| a ^ b);
    check("~ia", &|a, _| !a);
    check("-ia", &|a, _| a.wrapping_neg());
    check("ua << (ub & 31u)", &|a, b| a << (b & 31));
    check("ua >> (ub & 31u)", &|a, b| a >> (b & 31));
    check("ia >> (ub & 31u)", &|a, b| {
        (a.cast_signed() >> (b & 31)).cast_unsigned()
    });
    check("ua < ub", &|a, b| u32::from(a < b));
    check("ua >= ub", &|a, b| u32::from(a >= b));
    check("ia < ib", &|a, b| {
        u32::from(a.cast_signed() < b.cast_signed())
    });
    check("ia > ib", &|a, b| {
        u32::from(a.cast_signed() > b.cast_signed())
    });
    check("ia == ib", &|a, b| u32::from(a == b));
    check("ia != ib", &|a, b| u32::from(a != b));
    check("min(ia, ib)", &signed(i32::min));
    check("max(ia, ib)", &signed(i32::max));
    check("min(ua, ub)", &u32::min);
    check("max(ua, ub)", &u32::max);
    check("abs(ia)", &signed(|a, _| a.wrapping_abs()));
    check("sign(ia)", &signed(|a, _| a.signum()));
    check("floatBitsToUint(float(ia))", &|a, _| {
        (a.cast_signed() as f32).to_bits()
    });
    check("floatBitsToUint(float(ua))", &|a, _| (a as f32).to_bits());
}

#[test]
fn both_ways_to_run_give_the_same_bits() {
    let body = "vec4 a = x * 3.7 - y; vec4 b = sin(a) + cos(z) * tan(a * 0.1);
        for (int i = 0; i < 9; i++) { b += exp(-a * a) / (1.0 + abs(b)); if (b.x > 3.0) break; }
        ivec4 n = ivec4(a * 100.0); uvec4 u = uvec4(abs(b) * 1e9);
        color = b + vec4(n / 7 + n % 5) + vec4(u) + pow(abs(a), abs(z)) + log2(abs(b))
            + asin(sin(a)) + atan(a, b) + dFdx(a) + fract(b) + vec4(lessThan(a, b));";
    let program = link(&wrap("", body));
    let code = &program.halves[1].code;
    let mut words = [[0; LANES]; 12];
    for (number, word) in words.iter_mut().enumerate() {
        for (lane, word) in word.iter_mut().enumerate() {
            *word = (number as f32 * 0.37 - lane as f32 * 0.21).to_bits();
        }
    }
    let run = |is_plain: bool| {
        let around = Surroundings {
            words: &[],
            units: &[],
            blocks: &[],
            textures: &Asked::default(),
            depth_range: [0.0; 3],
        };
        let mut registers = code.start();
        let mut machine = Machine {
            code,
            around: &around,
            input: Input::Pixel(&words, [&words[0]; 4], [&words[0]; 2], true),
            mask: u32::MAX,
            covered: u32::MAX,
            killed: 0,
            saved: &mut Vec::new(),
            rounds: 1000,
        };
        if is_plain {
            machine.run_plain(&code.steps, &mut registers);
        } else {
            machine.run(&code.steps, &mut registers);
        }
        let colors = program.halves[1].colors.iter();
        colors
            .map(|(.., register)| registers[usize::from(*register)].0)
            .collect::<Vec<_>>()
    };
    assert_eq!(run(true), run(false));
}

#[test]
fn statements_run_in_the_right_lanes() {
    let program = link(&wrap(
        "",
        "int n = int(gl_FragCoord.x); int sum = 0;
        for (int i = 0; i < n; i++) { if (i == 2) continue; if (i == 9) break; sum += i; }
        int k = 0; do { k++; if (k > n) break; } while (k < 5);
        int chosen = 0;
        switch (n % 4) { case 0: chosen = 10; case 1: chosen += 1; break; default: chosen = 7; }
        if (n == 3) discard;
        color = vec4(sum, k, chosen, n);",
    ));
    let input = [[0; LANES]; 12];
    let out = run_with(&program, &input, &[], &[], &Asked::default(), 0xffff_00ff);
    for lane in 0..LANES {
        let n = lane / 4 * 2 + lane % 2;
        let is_there = n != 3 && 0xffff_00ff_u32 >> lane & 1 != 0;
        assert_eq!(out.mask >> lane & 1 != 0, is_there);
        if !is_there {
            continue;
        }
        let sum: usize = (0..n).take_while(|i| *i != 9).filter(|i| *i != 2).sum();
        let k = 5.min(n + 1);
        let chosen = [11, 1, 7, 7][n % 4];
        let ours = out.colors[0].map(|word| f32::from_bits(word[lane]));
        assert_eq!(
            ours,
            [sum, k, chosen, n].map(|value| value as f32),
            "lane {lane}"
        );
    }
    assert!(program.uses_discard && program.uses_corner);
}

#[test]
fn functions_lists_and_structures_hold_their_values() {
    let before = "struct Pair { vec2 a; float b[3]; };
        void change(inout Pair p, out float q, in float r) { p.b[1] += r; q = p.a.y; r = 0.0; }
        float twice(float v) { return v * 2.0; } vec2 twice(vec2 v) { return v * 2.0; }
        int early(int n) { for (int i = 0; ; i++) { if (i * i >= n) return i; } }";
    let body = "Pair p = Pair(x.xy, float[3](1.0, 2.0, 3.0)); float q;
        change(p, q, x.z); int at = int(x.y); p.b[at] = 50.0; Pair other = p; other.a.x = 9.0;
        color = vec4(p.b[1], q + p.a.x, other.b[at] + float(other == p), twice(x.xy).y);";
    assert_eq!(color(before, body), [5.0, 3.0, 50.0, 4.0]);
    let body = "float list[5]; for (int i = 0; i < 5; i++) list[i] = float(i * i);
        mat3 m = mat3(2.0); m[int(x.x)][2] = 4.0; vec4 v = x; v[int(x.z)] += 1.0; v.zyx = v.xyz;
        color = vec4(list[int(x.w)], m[1][2] + m[2][2], v.z, early(int(z.x)));";
    assert_eq!(color(before, body), [16.0, 6.0, 1.0, 3.0]);
    let body = "int i = 3; int j = i++ + ++i; bool b = false; if (b && (i = 9) > 0) i = 1;
        color = vec4(i, j, (i = 2, i + 1), b || x.x > 0.0 ? 1.0 : 2.0);";
    assert_eq!(color("", body), [5.0, 8.0, 3.0, 1.0]);
}

#[test]
fn uniforms_and_blocks_are_found() {
    let before = "uniform vec2 plain[3]; uniform mat2 turn;
        layout(std140) uniform Block { float one; vec3 three; layout(row_major) mat3x2 wide;
            float list[2]; } block[2];";
    let body = "int at = int(x.x); color = vec4(plain[at].y + turn[1][0], block[1].three.z,
            block[0].wide[2][1], block[1].list[at]);";
    let program = link(&wrap(before, body));
    let find = |name: &str| {
        let found = program.uniforms.iter().find(|uniform| uniform.name == name);
        found.expect("the uniform is listed")
    };
    let mut words = vec![0; program.words as usize];
    words[find("plain[0]").offset as usize + 3] = 5_f32.to_bits();
    words[find("turn").offset as usize + 2] = 6_f32.to_bits();
    let wide = find("Block.wide");
    assert_eq!(
        (wide.offset, wide.matrix_stride, wide.is_row_major),
        (32, 16, true)
    );
    let list = find("Block.list[0]");
    assert_eq!((list.offset, list.list_stride, list.count), (64, 16, 2));
    assert_eq!(program.blocks.len(), 2);
    let mut contents = [vec![0; 96], vec![0; 96]];
    let mut put = |block: usize, at: usize, value: f32| {
        contents[block][at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    put(1, 24, 7.0);
    put(0, 32 + 16 + 8, 8.0);
    put(1, 64 + 16, 9.0);
    let mut input = [[0; LANES]; 12];
    input[0] = [1_f32.to_bits(); LANES];
    let blocks = [&contents[0][..], &contents[1][..]];
    let out = run_with(
        &program,
        &input,
        &words,
        &blocks,
        &Asked::default(),
        u32::MAX,
    );
    let ours = out.colors[0].map(|word| f32::from_bits(word[5]));
    assert_eq!(ours, [11.0, 7.0, 8.0, 9.0]);
}

#[test]
fn textures_are_asked_for_the_right_texels() {
    let cases = [
        (
            "sampler2D",
            "texture(s, x.xy)",
            "7 (Plane, Float) [1.0, 2.0, 0.0] None bias None [0, 0, 0]",
        ),
        (
            "sampler2D",
            "textureProj(s, x, 0.5)",
            "7 (Plane, Float) [0.25, 0.5, 0.0] None bias Some(0.5) [0, 0, 0]",
        ),
        (
            "sampler2DArray",
            "textureLodOffset(s, x.xyz, 2.0, ivec2(-3, 4))",
            "7 (Stack, Float) [1.0, 2.0, 3.0] None level 2 [-3, 4, 0]",
        ),
        (
            "samplerCube",
            "textureGrad(s, x.xyz, y.xyz, z.xyz)",
            "7 (Cube, Float) [1.0, 2.0, 3.0] None changes [5.0, 6.0, 7.0] [9.0, 10.0, 11.0] [0, 0, 0]",
        ),
        (
            "sampler2DShadow",
            "vec4(texture(s, x.xyz))",
            "7 (Plane, Shadow) [1.0, 2.0, 0.0] Some(3.0) bias None [0, 0, 0]",
        ),
    ];
    let mut input = [[0; LANES]; 12];
    for (word, value) in input.iter_mut().zip(1_u8..) {
        *word = [f32::from(value).to_bits(); LANES];
    }
    for (kind, call, wanted) in cases {
        let program = link(&wrap(
            &format!("uniform highp {kind} s;"),
            &format!("color = {call};"),
        ));
        let asked = Asked::default();
        run_with(&program, &input, &[], &[], &asked, u32::MAX);
        let notes = asked.0.into_inner().expect("no test failed here");
        assert_eq!(notes, [format!("{wanted} ffffffff")], "{call}");
    }
    let before = "uniform sampler2D s[2];";
    let body = "color = vec4(textureSize(s[1], 1), texelFetch(s[1], ivec2(3, 4), 1).zw);";
    assert_eq!(color(before, body), [32.0, 16.0, 0.0, 1.0]);
}

#[test]
fn derivatives_compare_neighbours() {
    let body = "color = vec4(dFdx(gl_FragCoord.x * 3.0), dFdy(gl_FragCoord.y * 5.0),
        fwidth(gl_FragCoord.x - gl_FragCoord.y), float(gl_FrontFacing));";
    assert_eq!(color("", body), [3.0, 5.0, 2.0, 1.0]);
}

#[test]
fn endless_loops_end() {
    let start = Instant::now();
    color(
        "",
        "float a = x.x; while (a > 0.0) { a += 1.0; } color = vec4(a);",
    );
    assert!(start.elapsed() < Duration::from_secs(20));
}

/// Compiles a shader of version 1.00.
fn compile(source: &str, stage: Stage) -> Result<Shader, String> {
    Shader::compile(source, stage, Features::default())
}

#[test]
fn faults_are_told_as_chrome_tells_them() {
    let cases = [
        (
            "void main() { x = 1.0; }",
            "ERROR: 0:1: 'x' : undeclared identifier\n",
        ),
        ("void main() {\n  float x = 1; }", ""),
        ("void f() {}", "ERROR: Missing main()\n"),
        ("float f() { return f(); } void main() { f(); }", ""),
        ("void main() { while (true) {} }", ""),
        ("uniform float u; void main() { u = 1.0; }", ""),
        ("int gl_x; void main() {}", ""),
        ("int webgl_x; void main() {}", ""),
        ("void main() { discard; }", ""),
        ("struct S { struct T { int a; } b; }; void main() {}", ""),
        ("void main() { const int a = 1; a = 2; }", ""),
        ("void main() { int a; int a; }", ""),
        ("void main() { vec2 a; a.xyz; }", ""),
        ("void main() { vec2 a; a.xx = vec2(1); }", ""),
        ("void main() { float a[2]; a[2] = 1.0; }", ""),
        ("#version 300 es\nvoid main() {}", ""),
        ("#if 1\nvoid main() {}", ""),
        ("#error no\nvoid main() {}", "ERROR: 0:1: '' :  no\n"),
        ("void main() { 1 << 2; }", ""),
        ("void main() { asm; }", ""),
    ];
    for (source, wanted) in cases {
        let log = compile(source, Stage::Vertex).expect_err(source);
        assert!(log.starts_with("ERROR: ") && log.ends_with('\n'), "{log}");
        if !wanted.is_empty() {
            assert_eq!(log, wanted);
        }
    }
    let pixels = "void main() { gl_FragColor = vec4(0); }\nvarying float a;";
    let log = compile(pixels, Stage::Fragment).expect_err("there is no precision");
    assert_eq!(log, "ERROR: 0:2: '' : No precision specified for (float)\n");
}

#[test]
fn directives_are_carried_out() {
    let source = "#version 300 es
#define SUM(a, b) ((a) + (b))
#define LIST SUM(1.0, SUM(2.0, 3.0))
#if defined(LIST) && __VERSION__ == 300 && !defined(OTHER)
#define VALUE LIST /* and
more */
#else
#error wrong
#endif
precision highp float; in vec4 x; in vec4 y; in vec4 z; out vec4 color;
void main() { color = x * 0.0 + y * 0.0 + z * 0.0 + vec4(VALUE, __LINE__, \\
SUM(__LINE__, 0), 1.0); }";
    let out = run_with(
        &link(source),
        &[[0; LANES]; 12],
        &[],
        &[],
        &Asked::default(),
        u32::MAX,
    );
    let ours = out.colors[0].map(|word| f32::from_bits(word[0]));
    assert_eq!(ours, [6.0, 11.0, 12.0, 1.0]);
}

#[test]
fn programs_are_checked_when_linked() {
    let link = |vertex: &str, fragment: &str, places: &[(String, u32)], captured: &[String]| {
        let fragment = format!("precision mediump float; {fragment}");
        let vertex = compile(vertex, Stage::Vertex).expect("the vertex shader is fine");
        let fragment = compile(&fragment, Stage::Fragment).expect("the fragment shader is fine");
        Program::link(&vertex, &fragment, places, captured)
    };
    let fragment = "varying vec2 v; void main() { gl_FragColor = v.xyxy; }";
    let log = link("void main() {}", fragment, &[], &[]).expect_err("v is missing");
    assert_eq!(
        log,
        "FRAGMENT varying v does not match any VERTEX varying\n"
    );
    let vertex = "attribute vec4 a; attribute mat2 m; varying vec3 v;
        void main() { v = a.xyz + m[1].xyx; gl_Position = a; }";
    let log = link(vertex, fragment, &[], &[]).expect_err("the types differ");
    assert!(log.starts_with("Types of varying 'v' differ between VERTEX and FRAGMENT shaders.\n"));
    let fragment = "varying vec3 v; uniform struct { vec2 a; float b[2]; } u[2];
        void main() { gl_FragColor = vec4(v, u[1].b[1]); }";
    let places = [("a".to_owned(), 3)];
    let captured = ["gl_Position".to_owned(), "v".to_owned()];
    let program = link(vertex, fragment, &places, &captured).expect("the program is fine");
    let places: Vec<_> = program
        .attributes
        .iter()
        .map(|a| (&*a.name, a.location))
        .collect();
    assert_eq!(places, [("a", 3), ("m", 0)]);
    let names: Vec<_> = program
        .uniforms
        .iter()
        .map(|u| (&*u.name, u.offset, u.count))
        .collect();
    assert_eq!(
        names,
        [
            ("u[0].a", 0, 1),
            ("u[0].b[0]", 2, 2),
            ("u[1].a", 4, 1),
            ("u[1].b[0]", 6, 2)
        ]
    );
    assert_eq!(program.varyings, [Blend::Smooth; 3]);
    let firsts: Vec<_> = program
        .captured
        .iter()
        .map(|captured| captured.first)
        .collect();
    assert_eq!(firsts, [3, 7]);
    assert!(program.is_spread && program.check_separate().is_ok());
    let places = [("a".to_owned(), 1), ("m".to_owned(), 0)];
    assert!(link(vertex, fragment, &places, &[]).is_err());
}

#[test]
fn hard_shaders_are_built_or_refused_soon() {
    let mut doubling = "float f0(float x) { return x * 1.5; }".to_owned();
    for number in 1..60 {
        let below = number - 1;
        doubling +=
            &format!("float f{number}(float x) {{ return f{below}(x) + f{below}(x + 1.0); }}\n");
    }
    doubling += "void main() { gl_Position = vec4(f59(1.0)); }";
    let brackets = |count: usize| {
        let (open, close) = ("(".repeat(count), ")".repeat(count));
        format!("void main() {{ gl_Position = vec4({open}1.0{close}); }}")
    };
    let nested = |count: usize| {
        let (open, close) = ("if (a.x > 0.0) {".repeat(count), "}".repeat(count));
        format!("attribute vec4 a; void main() {{ {open} gl_Position = a; {close} }}")
    };
    let mut macros = "#define A0 1.0 + 1.0\n".to_owned();
    for number in 1..60 {
        macros += &format!("#define A{number} A{0} + A{0}\n", number - 1);
    }
    macros += "void main() { gl_Position = vec4(A59); }";
    let loops = "attribute vec4 a; void main() { float s = 0.0; ".to_owned()
        + &(0..12)
            .map(|n| format!("for (int i{n} = 0; i{n} < 200; i{n}++) "))
            .collect::<String>()
        + "s += a.x; gl_Position = vec4(s); }";
    let chain = "attribute vec4 a; void main() { float s = a.x; ".to_owned()
        + &"s = s * a.y + a.z; if (s > 2.0) s -= 1.0;".repeat(5000)
        + "gl_Position = vec4(s); }";
    let large = "float list[4000000]; void main() { gl_Position = vec4(list[1]); }".to_owned();
    let pixels = compile("void main() {}", Stage::Fragment).expect("nothing is wrong");
    let sources = [
        doubling,
        brackets(200),
        brackets(100_000),
        nested(200),
        nested(50_000),
        macros,
        loops,
        chain,
        large,
    ];
    for source in sources {
        let start = Instant::now();
        if let Ok(shader) = compile(&source, Stage::Vertex) {
            let _ = Program::link(&shader, &pixels, &[], &[]);
        }
        let time = start.elapsed();
        assert!(
            time < Duration::from_secs(20),
            "{time:?} for {}",
            &source[..60]
        );
    }
}
