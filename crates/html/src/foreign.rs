//! Names whose case or namespace changes inside SVG and MathML.

use crate::token::Tag;
use dom::{Atom, Namespace, name};

/// SVG element names that are not all lower case.
const SVG_TAGS: [&str; 37] = [
    "altGlyph",
    "altGlyphDef",
    "altGlyphItem",
    "animateColor",
    "animateMotion",
    "animateTransform",
    "clipPath",
    "feBlend",
    "feColorMatrix",
    "feComponentTransfer",
    "feComposite",
    "feConvolveMatrix",
    "feDiffuseLighting",
    "feDisplacementMap",
    "feDistantLight",
    "feDropShadow",
    "feFlood",
    "feFuncA",
    "feFuncB",
    "feFuncG",
    "feFuncR",
    "feGaussianBlur",
    "feImage",
    "feMerge",
    "feMergeNode",
    "feMorphology",
    "feOffset",
    "fePointLight",
    "feSpecularLighting",
    "feSpotLight",
    "feTile",
    "feTurbulence",
    "foreignObject",
    "glyphRef",
    "linearGradient",
    "radialGradient",
    "textPath",
];

/// SVG attribute names that are not all lower case.
const SVG_ATTRIBUTES: [&str; 58] = [
    "attributeName",
    "attributeType",
    "baseFrequency",
    "baseProfile",
    "calcMode",
    "clipPathUnits",
    "diffuseConstant",
    "edgeMode",
    "filterUnits",
    "glyphRef",
    "gradientTransform",
    "gradientUnits",
    "kernelMatrix",
    "kernelUnitLength",
    "keyPoints",
    "keySplines",
    "keyTimes",
    "lengthAdjust",
    "limitingConeAngle",
    "markerHeight",
    "markerUnits",
    "markerWidth",
    "maskContentUnits",
    "maskUnits",
    "numOctaves",
    "pathLength",
    "patternContentUnits",
    "patternTransform",
    "patternUnits",
    "pointsAtX",
    "pointsAtY",
    "pointsAtZ",
    "preserveAlpha",
    "preserveAspectRatio",
    "primitiveUnits",
    "refX",
    "refY",
    "repeatCount",
    "repeatDur",
    "requiredExtensions",
    "requiredFeatures",
    "specularConstant",
    "specularExponent",
    "spreadMethod",
    "startOffset",
    "stdDeviation",
    "stitchTiles",
    "surfaceScale",
    "systemLanguage",
    "tableValues",
    "targetX",
    "targetY",
    "textLength",
    "viewBox",
    "viewTarget",
    "xChannelSelector",
    "yChannelSelector",
    "zoomAndPan",
];

/// Returns the entry of `names` that differs from `lower` only by case.
fn adjust(names: &[&str], lower: Atom) -> Atom {
    names
        .iter()
        .find(|name| name.eq_ignore_ascii_case(lower.as_str()))
        .map_or(lower, |name| Atom::new(name))
}

/// Restores the case of an SVG element name.
pub(crate) fn svg_name(lower: Atom) -> Atom {
    adjust(&SVG_TAGS, lower)
}

/// Restores case and namespaces of a foreign element's attributes.
pub(crate) fn adjust_attributes(tag: &mut Tag, namespace: Namespace) {
    for attribute in &mut tag.attributes {
        if namespace == Namespace::Svg {
            attribute.local = adjust(&SVG_ATTRIBUTES, attribute.local);
        } else if attribute.local == Atom::new("definitionurl") {
            attribute.local = name::definitionURL;
        }
        let (space, prefix, local) = match attribute.local.as_str() {
            "xlink:actuate" | "xlink:arcrole" | "xlink:href" | "xlink:role" | "xlink:show"
            | "xlink:title" | "xlink:type" => (
                Namespace::XLink,
                name::xlink,
                &attribute.local.as_str()[6..],
            ),
            "xml:lang" | "xml:space" => (Namespace::Xml, name::xml, &attribute.local.as_str()[4..]),
            "xmlns" => (Namespace::Xmlns, Atom::EMPTY, "xmlns"),
            "xmlns:xlink" => (Namespace::Xmlns, name::xmlns, "xlink"),
            _ => continue,
        };
        attribute.namespace = space;
        attribute.prefix = prefix;
        attribute.local = Atom::new(local);
    }
}

/// Reports whether a start tag ends foreign content.
pub(crate) fn breaks_out(tag: &Tag) -> bool {
    if tag.name == name::font {
        return [name::color, name::face, name::size]
            .into_iter()
            .any(|local| tag.attribute(local).is_some());
    }
    [
        name::b,
        name::big,
        name::blockquote,
        name::body,
        name::br,
        name::center,
        name::code,
        name::dd,
        name::div,
        name::dl,
        name::dt,
        name::em,
        name::embed,
        name::h1,
        name::h2,
        name::h3,
        name::h4,
        name::h5,
        name::h6,
        name::head,
        name::hr,
        name::i,
        name::img,
        name::li,
        name::listing,
        name::menu,
        name::meta,
        name::nobr,
        name::ol,
        name::p,
        name::pre,
        name::ruby,
        name::s,
        name::small,
        name::span,
        name::strong,
        name::strike,
        name::sub,
        name::sup,
        name::table,
        name::tt,
        name::u,
        name::ul,
        name::var,
    ]
    .contains(&tag.name)
}
