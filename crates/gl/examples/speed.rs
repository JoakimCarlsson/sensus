//! Measures how many pixels a second a core runs fragment shaders for.

use gl::shader::{
    Features, LANES, Lookup, PixelInput, PixelOutput, Program, Shader, Stage, Surroundings,
    Textures, Word,
};
use std::time::{Duration, Instant};

/// Takes the corners of all shaders.
const CORNERS: &str = "attribute vec4 a; varying vec2 uv; varying vec3 normal; varying vec3 view;
void main() { gl_Position = a; uv = a.xy; normal = a.xyz; view = a.zyx; }";

/// The shaders by name.
const SHADERS: [(&str, &str); 3] = [
    (
        "plain textured",
        "precision mediump float; varying vec2 uv; uniform sampler2D map; uniform vec4 tint;
void main() { gl_FragColor = texture2D(map, uv) * tint; }",
    ),
    (
        "Phong with a texture and three lights",
        "precision highp float; varying vec2 uv; varying vec3 normal; varying vec3 view;
uniform sampler2D map; uniform vec3 lights[3]; uniform vec3 colors[3]; uniform float shine;
void main() {
    vec3 n = normalize(normal); vec3 v = normalize(view); vec4 base = texture2D(map, uv);
    vec3 sum = vec3(0.1) * base.rgb;
    for (int i = 0; i < 3; i++) {
        vec3 l = normalize(lights[i] - view);
        float diffuse = max(dot(n, l), 0.0);
        vec3 r = reflect(-l, n);
        float specular = pow(max(dot(r, v), 0.0), shine);
        sum += colors[i] * (base.rgb * diffuse + vec3(specular));
    }
    gl_FragColor = vec4(pow(sum, vec3(1.0 / 2.2)), base.a);
}",
    ),
    (
        "ray marching with shadows",
        "precision highp float; varying vec2 uv; uniform float time;
float map(vec3 p) {
    vec3 q = vec3(mod(p.x + 2.0, 4.0) - 2.0, p.y, mod(p.z + 2.0, 4.0) - 2.0);
    float ball = length(q - vec3(0.0, 0.3 * sin(time + p.x), 0.0)) - 1.0;
    vec3 d = abs(q) - vec3(0.7);
    float box = length(max(d, 0.0)) + min(max(d.x, max(d.y, d.z)), 0.0);
    return min(max(ball, -box), p.y + 1.0);
}
vec3 slope(vec3 p) {
    vec2 e = vec2(0.001, 0.0);
    return normalize(vec3(map(p + e.xyy) - map(p - e.xyy), map(p + e.yxy) - map(p - e.yxy),
        map(p + e.yyx) - map(p - e.yyx)));
}
float shadow(vec3 o, vec3 d) {
    float t = 0.05; float r = 1.0;
    for (int i = 0; i < 24; i++) {
        float h = map(o + d * t);
        if (h < 0.001) return 0.0;
        r = min(r, 8.0 * h / t); t += h;
        if (t > 10.0) break;
    }
    return r;
}
void main() {
    vec3 o = vec3(0.0, 1.5, time); vec3 d = normalize(vec3(uv, 1.5));
    float t = 0.0; float h = 1.0;
    for (int i = 0; i < 80; i++) {
        h = map(o + d * t);
        if (h < 0.001 || t > 40.0) break;
        t += h;
    }
    vec3 color = vec3(0.5, 0.7, 0.9);
    if (t < 40.0) {
        vec3 p = o + d * t; vec3 n = slope(p); vec3 l = normalize(vec3(0.6, 0.8, -0.4));
        float light = max(dot(n, l), 0.0) * shadow(p, l);
        color = mix(vec3(0.8, 0.5, 0.3) * (0.2 + light), color, 1.0 - exp(-0.002 * t * t));
    }
    gl_FragColor = vec4(sqrt(color), 1.0);
}",
    ),
];

/// A texture of 256 by 256 texels, read without filtering.
struct Checks(Vec<u8>);

impl Textures for Checks {
    fn look_up(&self, _: u32, how: &Lookup, _: u32, out: &mut [Word; 4]) {
        for lane in 0..LANES {
            let at = |axis: usize| {
                let place = f32::from_bits(how.place[axis][lane]);
                ((place - place.floor()) * 256.0) as usize & 255
            };
            let texel = self.0[at(1) * 256 + at(0)];
            for (component, word) in out.iter_mut().enumerate() {
                word[lane] = (f32::from(texel.rotate_left(component as u32)) / 255.0).to_bits();
            }
        }
    }

    fn size(&self, _: u32, _: i32) -> [u32; 3] {
        [256, 256, 1]
    }
}

/// Runs each shader for a while.
fn main() {
    let texels = (0..65536_u32).map(|at| (at ^ at >> 8) as u8).collect();
    let textures = Checks(texels);
    let compile = |text, stage| Shader::compile(text, stage, Features::default());
    let vertex = compile(CORNERS, Stage::Vertex).expect("the vertex shader is fine");
    for (name, text) in SHADERS {
        let start = Instant::now();
        let fragment = compile(text, Stage::Fragment).expect("the shader is fine");
        let program = Program::link(&vertex, &fragment, &[], &[]).expect("the program is fine");
        let build = start.elapsed();
        let words: Vec<u32> = (0..program.words)
            .map(|at| (0.6_f32 + at as f32 * 0.3).to_bits())
            .collect();
        let around = Surroundings {
            words: &words,
            units: &vec![0; program.units as usize],
            blocks: &[],
            textures: &textures,
            depth_range: [0.0, 1.0, 1.0],
        };
        let mut scratch = program.start();
        let mut out = PixelOutput::default();
        let mut varyings = vec![[0; LANES]; program.varyings.len()];
        let position = [[1_f32.to_bits(); LANES]; 4];
        let point = [[0; LANES]; 2];
        let (mut pixels, mut sum) = (0_u64, 0_u32);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(1) {
            for y in (0..256).step_by(2) {
                for x in (0..256).step_by(LANES / 2) {
                    for (number, word) in varyings.iter_mut().enumerate() {
                        for (lane, word) in word.iter_mut().enumerate() {
                            let (x, y) = (x + lane / 4 * 2 + lane % 2, y + lane / 2 % 2);
                            let place = if number % 2 == 0 { x } else { y };
                            *word = (place as f32 / 128.0 - 0.996).to_bits();
                        }
                    }
                    let input = PixelInput {
                        mask: u32::MAX,
                        varyings: &varyings,
                        position: position.each_ref(),
                        point: point.each_ref(),
                        is_front: true,
                    };
                    program.run_pixels(&mut scratch, &around, &input, &mut out);
                    sum = sum.wrapping_add(out.colors[0][0][0]);
                    pixels += LANES as u64;
                }
            }
        }
        let rate = pixels as f64 / start.elapsed().as_secs_f64() / 1e6;
        println!("{name}: {rate:.2} million pixels a second, built in {build:?} ({sum:x})");
    }
}
