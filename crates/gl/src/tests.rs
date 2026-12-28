//! Draws small pictures and checks their pixels.

use crate::names::*;
use crate::{Call, Colors, Context, Layout, Picture, Settings, Sink, Source};

/// The layout of the pixels tests read.
const COLORS: Layout = Layout {
    base: RGBA,
    kind: UNSIGNED_BYTE,
};

/// Makes a context with a picture of 8 times 8 pixels.
fn context(is_modern: bool) -> Context {
    let settings = Settings {
        is_modern,
        alpha: true,
        depth: true,
        stencil: true,
        antialias: false,
        is_multiplied: true,
        is_kept: true,
    };
    Context::new(settings, [8, 8])
}

/// Reads pixels.
fn read(gl: &mut Context, [x, y, width, height]: [i32; 4]) -> Vec<[u8; 4]> {
    let mut bytes = vec![7; width as usize * height as usize * 4];
    gl.read_pixels(
        [x, y, width, height],
        COLORS,
        Sink::Bytes(&mut bytes, UNSIGNED_BYTE),
    );
    bytes.as_chunks::<4>().0.to_vec()
}

/// Uses a program that puts two triangles over the lower left quarter.
fn use_program(gl: &mut Context, fragment: &str) {
    let vertex = "attribute vec2 place; varying vec2 at;
        void main() { at = place; gl_Position = vec4(place - 1.0, 0.0, 1.0); }";
    let program = gl.new_program();
    for (kind, source) in [(VERTEX_SHADER, vertex), (FRAGMENT_SHADER, fragment)] {
        let shader = gl.new_shader(kind).expect("the kind is known");
        gl.set_source(&shader, source);
        gl.compile(&shader);
        gl.attach_shader(&program, &shader);
    }
    gl.place_attribute(&program, 0, "place");
    gl.link(&program);
    gl.use_program(Some(&program));
    let corners = [0f32, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let bytes: Vec<u8> = corners.iter().flat_map(|part| part.to_ne_bytes()).collect();
    let buffer = gl.new_buffer();
    gl.bind_buffer(ARRAY_BUFFER, Some(&buffer));
    gl.fill_buffer(ARRAY_BUFFER, &bytes, STATIC_DRAW);
    gl.set_attribute_on(0, true);
    gl.set_pointer(0, 2, FLOAT, false, false, 0, 0);
}

/// Draws the first vertices.
fn draw(gl: &mut Context, count: i32) {
    gl.draw(Call {
        mode: TRIANGLE_STRIP,
        first: 0,
        count,
        indexes: None,
        copies: None,
    });
}

/// Triangles cover exactly the pixels whose middle they hold.
#[test]
fn draws_triangles() {
    let mut gl = context(false);
    use_program(
        &mut gl,
        "void main() { gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }",
    );
    draw(&mut gl, 4);
    assert_eq!(gl.take_error(), NO_ERROR);
    let pixels = read(&mut gl, [0, 0, 8, 8]);
    for (at, pixel) in pixels.iter().enumerate() {
        let is_in = at % 8 < 4 && at / 8 < 4;
        let wanted = if is_in { [255, 0, 0, 255] } else { [0; 4] };
        assert_eq!(*pixel, wanted, "pixel {at}");
    }
}

/// Vertices that are not in the buffer are an error and draw nothing.
#[test]
fn refuses_missing_vertices() {
    let mut gl = context(false);
    use_program(&mut gl, "void main() { gl_FragColor = vec4(1.0); }");
    draw(&mut gl, 5);
    assert_eq!(gl.take_error(), INVALID_OPERATION);
    assert_eq!(read(&mut gl, [0, 0, 1, 1]), [[0; 4]]);
}

/// Draw calls that would take forever or need too much memory are refused,
/// and others are drawn however many copies there are.
#[test]
fn bounds_draw_calls() {
    let mut gl = context(true);
    use_program(
        &mut gl,
        "void main() { gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }",
    );
    let mut call = Call {
        mode: TRIANGLES,
        first: 0,
        count: 3,
        indexes: None,
        copies: Some(i32::MAX),
    };
    gl.draw(call);
    assert_eq!(gl.take_error(), OUT_OF_MEMORY);
    call.copies = Some(400_000);
    gl.draw(call);
    assert_eq!(gl.take_error(), NO_ERROR);
    assert_eq!(read(&mut gl, [0, 0, 1, 1]), [[255, 0, 0, 255]]);
    gl.set_attribute_on(0, false);
    call.copies = Some(1);
    call.count = i32::MAX;
    gl.draw(call);
    assert_eq!(gl.take_error(), OUT_OF_MEMORY);
}

/// Pixels outside of the picture stay as they were in the array.
#[test]
fn reads_beyond_the_picture() {
    let mut gl = context(true);
    gl.set_clear_color([0.0, 1.0, 0.0, 1.0]);
    gl.clear(COLOR_BUFFER_BIT);
    assert_eq!(
        read(&mut gl, [-1, 0, 2, 1]),
        [[7, 7, 7, 7], [0, 255, 0, 255]]
    );
    assert_eq!(read(&mut gl, [i32::MAX, i32::MIN, 1, 1]), [[7; 4]]);
    assert_eq!(gl.take_error(), NO_ERROR);
}

/// Clearing leaves out the parts a format does not have.
#[test]
fn clears_small_formats() {
    let mut gl = context(true);
    let texture = gl.new_texture();
    gl.bind_texture(TEXTURE_2D, Some(&texture));
    gl.tex_storage(TEXTURE_2D, 1, R8, [2, 2, 1]);
    let frame = gl.new_framebuffer();
    gl.bind_framebuffer(FRAMEBUFFER, Some(&frame));
    gl.framebuffer_texture(
        FRAMEBUFFER,
        COLOR_ATTACHMENT0,
        TEXTURE_2D,
        Some(&texture),
        0,
    );
    gl.set_clear_color([0.6, 1.0, 1.0, 0.0]);
    gl.clear(COLOR_BUFFER_BIT);
    assert_eq!(read(&mut gl, [0, 0, 1, 1]), [[153, 0, 0, 255]]);
    assert_eq!(gl.take_error(), NO_ERROR);
}

/// The part of a picture is chosen after the picture was turned.
#[test]
fn turns_pictures_before_parts() {
    let mut gl = context(true);
    let pixels = [[1, 0, 0, 255], [2, 0, 0, 255], [3, 0, 0, 255]];
    let texture = gl.new_texture();
    gl.bind_texture(TEXTURE_2D, Some(&texture));
    let picture = Picture {
        colors: Colors::Bytes(&pixels),
        width: 1,
        height: 3,
        is_multiplied: false,
        multiplies: false,
        is_flipped: true,
        has_part: true,
    };
    let source = Source::Picture(picture);
    gl.tex_image(TEXTURE_2D, 0, RGBA, [1, 2, 1], 0, COLORS, source);
    let frame = gl.new_framebuffer();
    gl.bind_framebuffer(FRAMEBUFFER, Some(&frame));
    gl.framebuffer_texture(
        FRAMEBUFFER,
        COLOR_ATTACHMENT0,
        TEXTURE_2D,
        Some(&texture),
        0,
    );
    assert_eq!(
        read(&mut gl, [0, 0, 1, 2]),
        [[3, 0, 0, 255], [2, 0, 0, 255]]
    );
    assert_eq!(gl.take_error(), NO_ERROR);
}

/// Numbers of pictures keep their bits, are multiplied by alpha and packed by
/// cutting off fractions.
#[test]
fn keeps_bits_of_pictures() {
    let mut gl = context(true);
    let pixels = [[0.5, 0.001, 1.0, 0.5], [0.002, 0.25, 0.0, 1.0]];
    let texture = gl.new_texture();
    gl.bind_texture(TEXTURE_2D, Some(&texture));
    let picture = Picture {
        colors: Colors::Numbers(&pixels),
        width: 1,
        height: 2,
        is_multiplied: false,
        multiplies: true,
        is_flipped: true,
        has_part: false,
    };
    let mut write = |internal, kind| {
        let layout = Layout { base: RGBA, kind };
        let source = Source::Picture(picture);
        gl.tex_image(TEXTURE_2D, 0, internal, [1, 2, 1], 0, layout, source);
        assert_eq!(gl.take_error(), NO_ERROR);
        let image = texture.image(0, 0).unwrap();
        [0, 1].map(|at| image.load(at).map(f32::from_bits))
    };
    let made = write(RGBA32F, FLOAT);
    assert_eq!(made, [[0.002, 0.25, 0.0, 1.0], [0.25, 0.0005, 0.5, 0.5]]);
    let made = write(RGB10_A2, UNSIGNED_INT_2_10_10_10_REV);
    let steps = made.map(|[red, green, blue, alpha]| {
        [red * 1023.0, green * 1023.0, blue * 1023.0, alpha * 3.0].map(|part| part.round() as u32)
    });
    assert_eq!(steps, [[2, 255, 0, 3], [255, 0, 511, 1]]);
}

/// A picture without a size fails and takes the texels away.
#[test]
fn takes_pictures_without_size() {
    let mut gl = context(true);
    let texture = gl.new_texture();
    gl.tex_nothing(TEXTURE_2D, 0, COLORS);
    assert_eq!(gl.take_error(), INVALID_OPERATION);
    gl.bind_texture(TEXTURE_2D, Some(&texture));
    gl.tex_image(TEXTURE_2D, 0, RGBA, [2, 2, 1], 0, COLORS, Source::None);
    gl.tex_nothing(TEXTURE_2D, 0, COLORS);
    assert_eq!(gl.take_error(), INVALID_VALUE);
    assert_eq!(gl.take_error(), NO_ERROR);
    assert_eq!(texture.image(0, 0).unwrap().size(), [0, 0, 1]);
}
