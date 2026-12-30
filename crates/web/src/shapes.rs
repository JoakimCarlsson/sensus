//! Where the elements of drawings are, and what programs ask about them.

use crate::bind::{Class, call};
use crate::boxes::Quad;
use crate::scene::Scene;
use crate::web::Web;
use css::transform::Matrix as Map;
use dom::{Namespace, NodeRef};
use js::object::Obj;
use js::value::{Result, Value};
use layout::View;
use layout::tree::Page;
use paint::{Matrix, Outline, Point, Rule, Segment, Stroke};
use render::trace::{Traced, trace};
use std::rc::Rc;

/// Returns the element with a box whose drawing an element is part of.
pub fn root_of(view: &View, node: NodeRef) -> Option<NodeRef> {
    if node.as_element()?.namespace != Namespace::Svg {
        return None;
    }
    let mut around = std::iter::successors(Some(node), |node| node.parent());
    around.find(|node| view.box_of(*node).is_some())
}

/// Returns the shapes of a drawing with a box.
fn shapes(scene: &Scene, view: &View, root: NodeRef) -> Rc<Vec<Traced>> {
    let kept = scene.info().view.borrow();
    let known = kept
        .as_ref()
        .and_then(|kept| kept.traces.borrow().get(&root).cloned());
    if let Some(known) = known {
        return known;
    }
    let size = view.first_spot(root).map_or((0.0, 0.0), |number| {
        let size = view.spot(number).fragment.content_box().size;
        (size.width.to_f64(), size.height.to_f64())
    });
    let made = Rc::new(trace(scene, root, size));
    if let Some(kept) = kept.as_ref() {
        kept.traces.borrow_mut().insert(root, made.clone());
    }
    made
}

/// Returns the shape of an element of a drawing, if it is shown.
pub fn traced(scene: &Scene, view: &View, node: NodeRef) -> Option<Traced> {
    let root = root_of(view, node).filter(|root| *root != node)?;
    let all = shapes(scene, view, root);
    all.iter().find(|own| own.node == node).cloned()
}

/// Returns the corners of the rectangle around an element of a drawing, in the
/// window.
pub fn quad_of(scene: &Scene, view: &View, node: NodeRef) -> Option<Quad> {
    let own = traced(scene, view, node)?;
    let whole = own.whole?;
    let number = view.first_spot(root_of(view, node)?)?;
    let inner = view.spot(number).fragment.content_box().at;
    let place = view.place(scene, number);
    let corners = [
        (whole.x, whole.y),
        (whole.right(), whole.y),
        (whole.right(), whole.bottom()),
        (whole.x, whole.bottom()),
    ];
    Some(corners.map(|(x, y)| {
        let at = own.matrix.apply(Point::new(x, y));
        let x = f64::from(at.x) + inner.x.to_f64();
        let y = f64::from(at.y) + inner.y.to_f64();
        place.corners([x, y, 0.0, 0.0])[0]
    }))
}

/// Returns the rectangle around an element of a drawing, in the window.
pub fn rect_of(scene: &Scene, view: &View, node: NodeRef) -> Option<[f64; 4]> {
    let quad = quad_of(scene, view, node)?;
    let reach = |pick: fn(&(f64, f64)) -> f64| {
        let start = (f64::MAX, f64::MIN);
        quad.iter()
            .map(pick)
            .fold(start, |(low, high), own| (low.min(own), high.max(own)))
    };
    let ((left, right), (top, bottom)) = (reach(|own| own.0), reach(|own| own.1));
    Some([left, top, right - left, bottom - top])
}

/// Returns the nodes at a place in the window, the one in front first, with
/// those of drawings.
pub fn nodes_at(scene: &Scene, view: &View, x: f64, y: f64) -> Vec<NodeRef> {
    let mut nodes = view.nodes_at(scene, x, y);
    nodes.retain(|node| !scene.web.is_inert(*node));
    let is_drawing = |node: &NodeRef| {
        node.as_element()
            .is_some_and(|own| own.namespace == Namespace::Svg)
    };
    let has_areas = |node: &NodeRef| {
        node.is_html(dom::name::img) && crate::form::attribute(*node, dom::name::usemap).is_some()
    };
    if !nodes.iter().any(|node| is_drawing(node) || has_areas(node)) {
        return nodes;
    }
    let mut found = Vec::with_capacity(nodes.len() + 1);
    for node in nodes {
        found.extend(crate::areas::area_at(scene, view, node, x, y));
        if is_drawing(&node)
            && let Some(number) = view.first_spot(node)
            && let Some((x, y)) = View::point_in(&view.place(scene, number), x, y)
        {
            let inner = view.spot(number).fragment.content_box().at;
            let (x, y) = (x - inner.x.to_f64(), y - inner.y.to_f64());
            for own in shapes(scene, view, node).iter().rev() {
                if own.is_at(x, y) && !found.contains(&own.node) {
                    found.push(own.node);
                }
            }
        }
        found.push(node);
    }
    found
}

/// Returns the shape of the element of an object, if it is shown.
fn own_shape(web: &Web, this: Obj) -> Option<Traced> {
    let node = web.node(this);
    let (scene, view) = web.view_of(node.owner())?;
    traced(&scene, &view, node)
}

/// Returns the outline of the element of an object, even if it is not shown.
fn own_outline(web: &Web, this: Obj) -> Outline {
    let node = web.node(this);
    let Some(scene) = web.scene(node.owner()) else {
        return Outline::default();
    };
    let size = scene.device();
    let style = scene.style(node);
    render::svg::outline(node, &style, (size.width, size.height)).unwrap_or_default()
}

/// Makes the object for a map.
fn map_object(web: &Web, own: &Matrix) -> Value {
    let numbers = [own.xx, own.yx, own.xy, own.yy, own.dx, own.dy];
    web.new_matrix(Map::flat(numbers.map(f64::from)), true)
        .into()
}

/// Returns the map from an element to the nearest drawing around it.
fn own_map(web: &Web, this: Obj, _: &[Value]) -> Result {
    let node = web.node(this);
    let Some((scene, view)) = web.view_of(node.owner()) else {
        return Ok(Value::NULL);
    };
    if let Some(number) = view.first_spot(node) {
        let size = view.spot(number).fragment.content_box().size;
        let (map, _) = render::svg::view_map(node, (size.width.to_f64(), size.height.to_f64()));
        return Ok(map_object(web, &map));
    }
    let own = traced(&scene, &view, node);
    Ok(own.map_or(Value::NULL, |own| map_object(web, &own.matrix)))
}

/// Returns the map from an element to the window.
fn window_map(web: &Web, this: Obj, _: &[Value]) -> Result {
    let node = web.node(this);
    let Some((scene, view)) = web.view_of(node.owner()) else {
        return Ok(Value::NULL);
    };
    let Some(number) = root_of(&view, node).and_then(|root| view.first_spot(root)) else {
        return Ok(Value::NULL);
    };
    let content = view.spot(number).fragment.content_box();
    let size = (content.size.width.to_f64(), content.size.height.to_f64());
    let own = if view.first_spot(node).is_some() {
        render::svg::view_map(node, size).0
    } else {
        match traced(&scene, &view, node) {
            Some(own) => own.matrix,
            None => return Ok(Value::NULL),
        }
    };
    let numbers = [own.xx, own.yx, own.xy, own.yy, own.dx, own.dy];
    let moved = Map::translation(content.at.x.to_f64(), content.at.y.to_f64(), 0.0);
    let place = view.place(&scene, number).matrix();
    let whole = place
        .after(&moved)
        .after(&Map::flat(numbers.map(f64::from)));
    Ok(web.new_matrix(Map::flat(whole.plane()), true).into())
}

/// Returns the lines an outline is made of, with their lengths.
fn lines_of(outline: &Outline) -> Vec<(Point, Point, f32)> {
    let mut lines = Vec::new();
    let far = |one: Point, other: Point| (other.x - one.x).hypot(other.y - one.y);
    let (mut last, mut start) = (Point::new(0.0, 0.0), Point::new(0.0, 0.0));
    for segment in &outline.segments {
        let from = last;
        let mut add = |to: Point| {
            lines.push((last, to, far(last, to)));
            last = to;
        };
        match *segment {
            Segment::Move(to) => (last, start) = (to, to),
            Segment::Line(to) => add(to),
            Segment::Close => add(start),
            Segment::Quad(..) | Segment::Cubic(..) => {
                let parts = 64;
                for part in 1..=parts {
                    let t = part as f32 / parts as f32;
                    let s = 1.0 - t;
                    let mix = |own: &[(Point, f32)]| {
                        own.iter().fold(Point::new(0.0, 0.0), |sum, (point, by)| {
                            Point::new(sum.x + point.x * by, sum.y + point.y * by)
                        })
                    };
                    add(match *segment {
                        Segment::Quad(one, to) => {
                            mix(&[(from, s * s), (one, 2.0 * s * t), (to, t * t)])
                        }
                        Segment::Cubic(one, two, to) => mix(&[
                            (from, s * s * s),
                            (one, 3.0 * s * s * t),
                            (two, 3.0 * s * t * t),
                            (to, t * t * t),
                        ]),
                        _ => from,
                    });
                }
            }
        }
    }
    lines
}

/// Returns the point some way along an element.
fn point_along(web: &Web, this: Obj, args: &[Value]) -> Result {
    let lines = lines_of(&own_outline(web, this));
    let mut rest = args[0].as_number().unwrap_or(0.0).max(0.0) as f32;
    let mut at = lines.first().map_or(Point::new(0.0, 0.0), |line| line.0);
    for (from, to, length) in lines {
        if rest <= length && length > 0.0 {
            let part = rest / length;
            at = Point::new(
                from.x + (to.x - from.x) * part,
                from.y + (to.y - from.y) * part,
            );
            break;
        }
        rest -= length;
        at = to;
    }
    Ok(web.new_point([at.x.into(), at.y.into(), 0.0, 1.0]).into())
}

/// Reports whether a point is in an outline made from that of an element.
fn has_point(
    web: &Web,
    this: Obj,
    args: &[Value],
    outline: impl FnOnce(Outline) -> Outline,
) -> Result {
    let read = |name: &str| web.field(args[0], name).as_number().unwrap_or(0.0) as f32;
    let point = Point::new(read("x"), read("y"));
    let own = outline(own_outline(web, this));
    let is_in = paint::contains(&own, &Matrix::IDENTITY, Rule::NonZero, point);
    Ok(is_in.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "SVGElement",
        &[call("ownerSVGElement", |web, this, _| {
            let mut around = web.node(this).parent();
            while let Some(node) = around {
                let is_svg = node.as_element().is_some_and(|element| {
                    element.namespace == Namespace::Svg && element.local == dom::name::svg
                });
                if is_svg {
                    break;
                }
                around = node.parent();
            }
            Ok(web.wrap_or_null(around))
        })],
    ),
    (
        "SVGGraphicsElement",
        &[
            call("getBBox", |web, this, _| {
                let own = own_shape(web, this).and_then(|own| own.fill);
                let own = own.unwrap_or_default();
                let [x, y, width, height] = [own.x, own.y, own.width, own.height].map(f64::from);
                Ok(web.new_rect(x, y, width, height).into())
            }),
            call("getCTM", own_map),
            call("getScreenCTM", window_map),
        ],
    ),
    (
        "SVGElement",
        &[call("ownerSVGElement", |web, this, _| {
            let is_drawing = |node: &NodeRef| {
                let element = node.as_element();
                element.is_some_and(|own| {
                    own.namespace == Namespace::Svg && own.local.as_str() == "svg"
                })
            };
            let above = web.node(this).parent();
            let own = std::iter::successors(above, |node| node.parent()).find(is_drawing);
            Ok(web.wrap_or_null(own))
        })],
    ),
    ("SVGSVGElement", &[]),
    (
        "SVGGeometryElement",
        &[
            call("getTotalLength", |web, this, _| {
                let lines = lines_of(&own_outline(web, this));
                let sum: f64 = lines.iter().map(|line| f64::from(line.2)).sum();
                Ok(sum.into())
            }),
            call("getPointAtLength", point_along),
            call("isPointInFill", |web, this, args| {
                has_point(web, this, args, |own| own)
            }),
            call("isPointInStroke", |web, this, args| {
                let node = web.node(this);
                let width = web.scene(node.owner()).map_or(1.0, |scene| {
                    scene.style(node).px(css::Property::STROKE_WIDTH)
                });
                has_point(web, this, args, |own| {
                    let pen = Stroke {
                        width: width as f32,
                        ..Stroke::default()
                    };
                    paint::stroke(&own, &pen, 1.0)
                })
            }),
        ],
    ),
];
