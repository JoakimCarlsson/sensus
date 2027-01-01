//! Made by `tools/properties.mjs`. Do not edit.

#![allow(missing_docs)]

use crate::property::{Definition, Property};
use crate::word::Word;

/// The number of properties that are no shorthands.
pub const LONGHANDS: usize = 468;

/// The number of groups of values that are stored together.
pub const GROUPS: usize = 11;

/// Where each group starts.
pub static BOUNDS: [usize; 12] = [0, 32, 108, 129, 168, 185, 223, 235, 267, 307, 334, 468];

/// The properties by number.
pub static PROPERTIES: [Definition; 609] = [
    Definition {
        name: "-webkit-locale",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | <string>",
        longhands: &[],
    },
    Definition {
        name: "color",
        is_inherited: true,
        initial: "CanvasText",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "color-scheme",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | [ light | dark | <custom-ident> ]+ && only?",
        longhands: &[],
    },
    Definition {
        name: "direction",
        is_inherited: true,
        initial: "ltr",
        syntax: "ltr | rtl",
        longhands: &[],
    },
    Definition {
        name: "font-family",
        is_inherited: true,
        initial: "\"Times New Roman\"",
        syntax: "[ <font-family-name> | <generic-font-family> ]#",
        longhands: &[],
    },
    Definition {
        name: "font-feature-settings",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | <feature-tag-value>#",
        longhands: &[],
    },
    Definition {
        name: "font-kerning",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | normal | none",
        longhands: &[],
    },
    Definition {
        name: "font-language-override",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | <string [1,4]>",
        longhands: &[],
    },
    Definition {
        name: "font-optical-sizing",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | none",
        longhands: &[],
    },
    Definition {
        name: "font-palette",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | light | dark | <palette-identifier> | <palette-mix()>",
        longhands: &[],
    },
    Definition {
        name: "font-size",
        is_inherited: true,
        initial: "medium",
        syntax: "<absolute-size> | <relative-size> | <length-percentage [0,∞]> | math",
        longhands: &[],
    },
    Definition {
        name: "font-size-adjust",
        is_inherited: true,
        initial: "none",
        syntax: "none | [ ex-height | cap-height | ch-width | ic-width | ic-height ]? [ from-font | <number [0,∞]> ]",
        longhands: &[],
    },
    Definition {
        name: "font-style",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | italic | oblique <angle [-90deg,90deg]>?",
        longhands: &[],
    },
    Definition {
        name: "font-synthesis-position",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | none",
        longhands: &[],
    },
    Definition {
        name: "font-synthesis-small-caps",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | none",
        longhands: &[],
    },
    Definition {
        name: "font-synthesis-style",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | none | oblique-only",
        longhands: &[],
    },
    Definition {
        name: "font-synthesis-weight",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | none",
        longhands: &[],
    },
    Definition {
        name: "font-variant-alternates",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | [ stylistic(<font-feature-value-name>) || historical-forms || styleset(<font-feature-value-name>#) || character-variant(<font-feature-value-name>#) || swash(<font-feature-value-name>) || ornaments(<font-feature-value-name>) || annotation(<font-feature-value-name>) ]",
        longhands: &[],
    },
    Definition {
        name: "font-variant-caps",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | small-caps | all-small-caps | petite-caps | all-petite-caps | unicase | titling-caps",
        longhands: &[],
    },
    Definition {
        name: "font-variant-east-asian",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | [ <east-asian-variant-values> || <east-asian-width-values> || ruby ]",
        longhands: &[],
    },
    Definition {
        name: "font-variant-emoji",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | text | emoji | unicode",
        longhands: &[],
    },
    Definition {
        name: "font-variant-ligatures",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | none | [ <common-lig-values> || <discretionary-lig-values> || <historical-lig-values> || <contextual-alt-values> ]",
        longhands: &[],
    },
    Definition {
        name: "font-variant-numeric",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | [ <numeric-figure-values> || <numeric-spacing-values> || <numeric-fraction-values> || ordinal || slashed-zero ]",
        longhands: &[],
    },
    Definition {
        name: "font-variant-position",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | sub | super",
        longhands: &[],
    },
    Definition {
        name: "font-variation-settings",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | [ <opentype-tag> <number> ]#",
        longhands: &[],
    },
    Definition {
        name: "font-weight",
        is_inherited: true,
        initial: "normal",
        syntax: "<font-weight-absolute> | bolder | lighter",
        longhands: &[],
    },
    Definition {
        name: "font-width",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | <percentage [0,∞]> | <font-width-css3>",
        longhands: &[],
    },
    Definition {
        name: "line-height",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | <number [0,∞]> | <length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "math-depth",
        is_inherited: true,
        initial: "0",
        syntax: "auto-add | add( <integer> ) | <integer>",
        longhands: &[],
    },
    Definition {
        name: "math-style",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | compact",
        longhands: &[],
    },
    Definition {
        name: "text-orientation",
        is_inherited: true,
        initial: "mixed",
        syntax: "mixed | upright | sideways",
        longhands: &[],
    },
    Definition {
        name: "writing-mode",
        is_inherited: true,
        initial: "horizontal-tb",
        syntax: "horizontal-tb | vertical-rl | vertical-lr | sideways-rl | sideways-lr",
        longhands: &[],
    },
    Definition {
        name: "-webkit-font-smoothing",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | none | antialiased | subpixel-antialiased",
        longhands: &[],
    },
    Definition {
        name: "-webkit-rtl-ordering",
        is_inherited: true,
        initial: "logical",
        syntax: "logical | visual",
        longhands: &[],
    },
    Definition {
        name: "-webkit-tap-highlight-color",
        is_inherited: true,
        initial: "rgba(0, 0, 0, 0.4)",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "-webkit-text-fill-color",
        is_inherited: true,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "-webkit-text-security",
        is_inherited: true,
        initial: "none",
        syntax: "none | disc | circle | square",
        longhands: &[],
    },
    Definition {
        name: "-webkit-text-stroke-color",
        is_inherited: true,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "-webkit-text-stroke-width",
        is_inherited: true,
        initial: "0",
        syntax: "<line-width>",
        longhands: &[],
    },
    Definition {
        name: "-webkit-user-modify",
        is_inherited: true,
        initial: "read-only",
        syntax: "read-only | read-write | read-write-plaintext-only",
        longhands: &[],
    },
    Definition {
        name: "accent-color",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | <color>",
        longhands: &[],
    },
    Definition {
        name: "block-ellipsis",
        is_inherited: true,
        initial: "no-ellipsis",
        syntax: "no-ellipsis | ellipsis | <string>",
        longhands: &[],
    },
    Definition {
        name: "border-collapse",
        is_inherited: true,
        initial: "separate",
        syntax: "separate | collapse",
        longhands: &[],
    },
    Definition {
        name: "border-spacing",
        is_inherited: true,
        initial: "0px 0px",
        syntax: "<length [0,∞]>{1,2}",
        longhands: &[],
    },
    Definition {
        name: "caption-side",
        is_inherited: true,
        initial: "top",
        syntax: "top | bottom",
        longhands: &[],
    },
    Definition {
        name: "caret-animation",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | manual",
        longhands: &[],
    },
    Definition {
        name: "caret-color",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | <color>",
        longhands: &[],
    },
    Definition {
        name: "caret-shape",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | bar | block | underscore",
        longhands: &[],
    },
    Definition {
        name: "cursor",
        is_inherited: true,
        initial: "auto",
        syntax: "<cursor-image>#? , <cursor-predefined>",
        longhands: &[],
    },
    Definition {
        name: "dynamic-range-limit",
        is_inherited: true,
        initial: "no-limit",
        syntax: "standard | no-limit | constrained | <dynamic-range-limit-mix()>",
        longhands: &[],
    },
    Definition {
        name: "empty-cells",
        is_inherited: true,
        initial: "show",
        syntax: "show | hide",
        longhands: &[],
    },
    Definition {
        name: "forced-color-adjust",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | none | preserve-parent-color",
        longhands: &[],
    },
    Definition {
        name: "hanging-punctuation",
        is_inherited: true,
        initial: "none",
        syntax: "none | first || [ force-end | allow-end ] || last",
        longhands: &[],
    },
    Definition {
        name: "hyphenate-character",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | <string>",
        longhands: &[],
    },
    Definition {
        name: "hyphenate-limit-chars",
        is_inherited: true,
        initial: "auto",
        syntax: "[ auto | <integer [0,∞]> ]{1,3}",
        longhands: &[],
    },
    Definition {
        name: "hyphenate-limit-lines",
        is_inherited: true,
        initial: "no-limit",
        syntax: "no-limit | <integer [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "hyphens",
        is_inherited: true,
        initial: "manual",
        syntax: "none | manual | auto",
        longhands: &[],
    },
    Definition {
        name: "image-orientation",
        is_inherited: true,
        initial: "from-image",
        syntax: "from-image | none",
        longhands: &[],
    },
    Definition {
        name: "image-rendering",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | smooth | high-quality | pixelated | crisp-edges",
        longhands: &[],
    },
    Definition {
        name: "image-resolution",
        is_inherited: true,
        initial: "1dppx",
        syntax: "[ from-image || <resolution [0,∞]> ] && snap?",
        longhands: &[],
    },
    Definition {
        name: "interactivity",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | inert",
        longhands: &[],
    },
    Definition {
        name: "interpolate-size",
        is_inherited: true,
        initial: "numeric-only",
        syntax: "numeric-only | allow-keywords",
        longhands: &[],
    },
    Definition {
        name: "letter-spacing",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | <length-percentage>",
        longhands: &[],
    },
    Definition {
        name: "line-break",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | loose | normal | strict | anywhere",
        longhands: &[],
    },
    Definition {
        name: "list-style-image",
        is_inherited: true,
        initial: "none",
        syntax: "<image> | none",
        longhands: &[],
    },
    Definition {
        name: "list-style-position",
        is_inherited: true,
        initial: "outside",
        syntax: "inside | outside",
        longhands: &[],
    },
    Definition {
        name: "list-style-type",
        is_inherited: true,
        initial: "disc",
        syntax: "<counter-style> | <string> | none",
        longhands: &[],
    },
    Definition {
        name: "orphans",
        is_inherited: true,
        initial: "2",
        syntax: "<integer [1,∞]>",
        longhands: &[],
    },
    Definition {
        name: "overflow-wrap",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | break-word | anywhere",
        longhands: &[],
    },
    Definition {
        name: "pointer-events",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | bounding-box | visiblePainted | visibleFill | visibleStroke | visible | painted | fill | stroke | all | none",
        longhands: &[],
    },
    Definition {
        name: "print-color-adjust",
        is_inherited: true,
        initial: "economy",
        syntax: "economy | exact",
        longhands: &[],
    },
    Definition {
        name: "quotes",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | none | match-parent | [ <string> <string> ]+",
        longhands: &[],
    },
    Definition {
        name: "ruby-align",
        is_inherited: true,
        initial: "space-around",
        syntax: "start | center | space-between | space-around",
        longhands: &[],
    },
    Definition {
        name: "ruby-merge",
        is_inherited: true,
        initial: "separate",
        syntax: "separate | merge | auto",
        longhands: &[],
    },
    Definition {
        name: "ruby-overhang",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | spaces | none",
        longhands: &[],
    },
    Definition {
        name: "ruby-position",
        is_inherited: true,
        initial: "over",
        syntax: "over | under | alternate | inter-character",
        longhands: &[],
    },
    Definition {
        name: "scrollbar-color",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | <color>{2}",
        longhands: &[],
    },
    Definition {
        name: "speak",
        is_inherited: true,
        initial: "normal",
        syntax: "none | normal | spell-out | digits | literal-punctuation | no-punctuation",
        longhands: &[],
    },
    Definition {
        name: "tab-size",
        is_inherited: true,
        initial: "8",
        syntax: "<number [0,∞]> | <length [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "text-align",
        is_inherited: true,
        initial: "start",
        syntax: "start | end | left | right | center | justify | match-parent | -webkit-center | -webkit-left | -webkit-right | justify-all",
        longhands: &[],
    },
    Definition {
        name: "text-align-last",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | start | end | left | right | center | justify | match-parent",
        longhands: &[],
    },
    Definition {
        name: "text-autospace",
        is_inherited: true,
        initial: "no-autospace",
        syntax: "normal | auto | no-autospace | [ ideograph-alpha || ideograph-numeric || punctuation ] || [ insert | replace ]",
        longhands: &[],
    },
    Definition {
        name: "text-autospace-size",
        is_inherited: true,
        initial: "0.125",
        syntax: "<number>",
        longhands: &[],
    },
    Definition {
        name: "text-box-edge",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | <text-edge>",
        longhands: &[],
    },
    Definition {
        name: "text-combine-upright",
        is_inherited: true,
        initial: "none",
        syntax: "none | all | [ digits <integer [2,4]>? ]",
        longhands: &[],
    },
    Definition {
        name: "text-decoration-skip-ink",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | none | all",
        longhands: &[],
    },
    Definition {
        name: "text-decoration-skip-spaces",
        is_inherited: true,
        initial: "start end",
        syntax: "none | all | [ start || end ]",
        longhands: &[],
    },
    Definition {
        name: "text-emphasis-color",
        is_inherited: true,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "text-emphasis-position",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | [ over | under ] && [ right | left ]?",
        longhands: &[],
    },
    Definition {
        name: "text-emphasis-style",
        is_inherited: true,
        initial: "none",
        syntax: "none | [ [ filled | open ] || [ dot | circle | double-circle | triangle | sesame ] ] | <string>",
        longhands: &[],
    },
    Definition {
        name: "text-fit",
        is_inherited: true,
        initial: "none",
        syntax: "none | [ grow | shrink ] [ consistent | per-line | per-line-all ]? <percentage [0,∞]>?",
        longhands: &[],
    },
    Definition {
        name: "text-indent",
        is_inherited: true,
        initial: "0",
        syntax: "<length-percentage> && hanging? && each-line?",
        longhands: &[],
    },
    Definition {
        name: "text-justify",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | none | inter-word | inter-character | distribute",
        longhands: &[],
    },
    Definition {
        name: "text-rendering",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | optimizeSpeed | optimizeLegibility | geometricPrecision",
        longhands: &[],
    },
    Definition {
        name: "text-shadow",
        is_inherited: true,
        initial: "none",
        syntax: "none | <shadow>#",
        longhands: &[],
    },
    Definition {
        name: "text-size-adjust",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | none | <percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "text-spacing-trim",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | auto | space-all | space-first | trim-start | trim-both | trim-all",
        longhands: &[],
    },
    Definition {
        name: "text-transform",
        is_inherited: true,
        initial: "none",
        syntax: "none | [ capitalize | uppercase | lowercase ] || full-width || full-size-kana | math-auto",
        longhands: &[],
    },
    Definition {
        name: "text-underline-offset",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | <length-percentage>",
        longhands: &[],
    },
    Definition {
        name: "text-underline-position",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | [ from-font | under ] || [ left | right ]",
        longhands: &[],
    },
    Definition {
        name: "text-wrap-mode",
        is_inherited: true,
        initial: "wrap",
        syntax: "wrap | nowrap",
        longhands: &[],
    },
    Definition {
        name: "text-wrap-style",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | balance | stable | pretty",
        longhands: &[],
    },
    Definition {
        name: "visibility",
        is_inherited: true,
        initial: "visible",
        syntax: "visible | hidden | collapse",
        longhands: &[],
    },
    Definition {
        name: "white-space-collapse",
        is_inherited: true,
        initial: "collapse",
        syntax: "collapse | discard | preserve | preserve-breaks | preserve-spaces | break-spaces",
        longhands: &[],
    },
    Definition {
        name: "widows",
        is_inherited: true,
        initial: "2",
        syntax: "<integer [1,∞]>",
        longhands: &[],
    },
    Definition {
        name: "word-break",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | break-all | keep-all | keep-hangul | manual | auto-phrase | break-word",
        longhands: &[],
    },
    Definition {
        name: "word-space-transform",
        is_inherited: true,
        initial: "none",
        syntax: "none | [ space | ideographic-space ] && auto-phrase?",
        longhands: &[],
    },
    Definition {
        name: "word-spacing",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | <length-percentage>",
        longhands: &[],
    },
    Definition {
        name: "clip-rule",
        is_inherited: true,
        initial: "nonzero",
        syntax: "nonzero | evenodd",
        longhands: &[],
    },
    Definition {
        name: "color-interpolation",
        is_inherited: true,
        initial: "sRGB",
        syntax: "auto | sRGB | linearRGB",
        longhands: &[],
    },
    Definition {
        name: "color-interpolation-filters",
        is_inherited: true,
        initial: "linearRGB",
        syntax: "auto | sRGB | linearRGB",
        longhands: &[],
    },
    Definition {
        name: "dominant-baseline",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | text-bottom | alphabetic | ideographic | middle | central | mathematical | hanging | text-top | use-script | no-change | reset-size | text-after-edge | text-before-edge",
        longhands: &[],
    },
    Definition {
        name: "fill",
        is_inherited: true,
        initial: "black",
        syntax: "<paint>",
        longhands: &[],
    },
    Definition {
        name: "fill-opacity",
        is_inherited: true,
        initial: "1",
        syntax: "<opacity-value>",
        longhands: &[],
    },
    Definition {
        name: "fill-rule",
        is_inherited: true,
        initial: "nonzero",
        syntax: "nonzero | evenodd",
        longhands: &[],
    },
    Definition {
        name: "marker-end",
        is_inherited: true,
        initial: "none",
        syntax: "none | <marker-ref>",
        longhands: &[],
    },
    Definition {
        name: "marker-mid",
        is_inherited: true,
        initial: "none",
        syntax: "none | <marker-ref>",
        longhands: &[],
    },
    Definition {
        name: "marker-start",
        is_inherited: true,
        initial: "none",
        syntax: "none | <marker-ref>",
        longhands: &[],
    },
    Definition {
        name: "paint-order",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | [ fill || stroke || markers ]",
        longhands: &[],
    },
    Definition {
        name: "shape-rendering",
        is_inherited: true,
        initial: "auto",
        syntax: "auto | optimizeSpeed | crispEdges | geometricPrecision",
        longhands: &[],
    },
    Definition {
        name: "stroke",
        is_inherited: true,
        initial: "none",
        syntax: "<paint>",
        longhands: &[],
    },
    Definition {
        name: "stroke-dasharray",
        is_inherited: true,
        initial: "none",
        syntax: "none | <dasharray>",
        longhands: &[],
    },
    Definition {
        name: "stroke-dashoffset",
        is_inherited: true,
        initial: "0px",
        syntax: "<length-percentage> | <number>",
        longhands: &[],
    },
    Definition {
        name: "stroke-linecap",
        is_inherited: true,
        initial: "butt",
        syntax: "butt | round | square",
        longhands: &[],
    },
    Definition {
        name: "stroke-linejoin",
        is_inherited: true,
        initial: "miter",
        syntax: "miter | round | bevel",
        longhands: &[],
    },
    Definition {
        name: "stroke-miterlimit",
        is_inherited: true,
        initial: "4",
        syntax: "<number [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "stroke-opacity",
        is_inherited: true,
        initial: "1",
        syntax: "<opacity-value>",
        longhands: &[],
    },
    Definition {
        name: "stroke-width",
        is_inherited: true,
        initial: "1px",
        syntax: "<length-percentage [0,∞]> | <number [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "text-anchor",
        is_inherited: true,
        initial: "start",
        syntax: "start | middle | end",
        longhands: &[],
    },
    Definition {
        name: "aspect-ratio",
        is_inherited: false,
        initial: "auto",
        syntax: "auto || <ratio>",
        longhands: &[],
    },
    Definition {
        name: "block-size",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "bottom",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage> | <anchor()> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "box-sizing",
        is_inherited: false,
        initial: "content-box",
        syntax: "content-box | border-box",
        longhands: &[],
    },
    Definition {
        name: "clear",
        is_inherited: false,
        initial: "none",
        syntax: "none | left | right | both | inline-start | inline-end",
        longhands: &[],
    },
    Definition {
        name: "contain",
        is_inherited: false,
        initial: "none",
        syntax: "none | strict | content | [ [size | inline-size] || layout || style || paint ]",
        longhands: &[],
    },
    Definition {
        name: "contain-intrinsic-block-size",
        is_inherited: false,
        initial: "none",
        syntax: "none | auto? <length [0,∞]> | auto none",
        longhands: &[],
    },
    Definition {
        name: "contain-intrinsic-height",
        is_inherited: false,
        initial: "none",
        syntax: "none | auto? <length [0,∞]> | auto none",
        longhands: &[],
    },
    Definition {
        name: "contain-intrinsic-inline-size",
        is_inherited: false,
        initial: "none",
        syntax: "none | auto? <length [0,∞]> | auto none",
        longhands: &[],
    },
    Definition {
        name: "contain-intrinsic-width",
        is_inherited: false,
        initial: "none",
        syntax: "none | auto? <length [0,∞]> | auto none",
        longhands: &[],
    },
    Definition {
        name: "container-name",
        is_inherited: false,
        initial: "none",
        syntax: "none | <custom-ident>+",
        longhands: &[],
    },
    Definition {
        name: "container-type",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | [ [ size | inline-size ] || scroll-state || anchored ]",
        longhands: &[],
    },
    Definition {
        name: "display",
        is_inherited: false,
        initial: "inline",
        syntax: "[ <display-outside> || <display-inside> ] | <display-listitem> | <display-internal> | <display-box> | <display-legacy> | grid-lanes | inline-grid-lanes | <display-outside> || [ <display-inside> | math ]",
        longhands: &[],
    },
    Definition {
        name: "float",
        is_inherited: false,
        initial: "none",
        syntax: "none | left | right | inline-start | inline-end",
        longhands: &[],
    },
    Definition {
        name: "height",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "inline-size",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "inset-block-end",
        is_inherited: false,
        initial: "auto",
        syntax: "<'top'>",
        longhands: &[],
    },
    Definition {
        name: "inset-block-start",
        is_inherited: false,
        initial: "auto",
        syntax: "<'top'>",
        longhands: &[],
    },
    Definition {
        name: "inset-inline-end",
        is_inherited: false,
        initial: "auto",
        syntax: "<'top'>",
        longhands: &[],
    },
    Definition {
        name: "inset-inline-start",
        is_inherited: false,
        initial: "auto",
        syntax: "<'top'>",
        longhands: &[],
    },
    Definition {
        name: "left",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage> | <anchor()> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "max-block-size",
        is_inherited: false,
        initial: "none",
        syntax: "none | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "max-height",
        is_inherited: false,
        initial: "none",
        syntax: "none | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "max-inline-size",
        is_inherited: false,
        initial: "none",
        syntax: "none | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "max-lines",
        is_inherited: false,
        initial: "auto",
        syntax: "<integer [1,∞]> || auto",
        longhands: &[],
    },
    Definition {
        name: "max-width",
        is_inherited: false,
        initial: "none",
        syntax: "none | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "min-block-size",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "min-height",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "min-inline-size",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "min-width",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "opacity",
        is_inherited: false,
        initial: "1",
        syntax: "<opacity-value>",
        longhands: &[],
    },
    Definition {
        name: "overflow-x",
        is_inherited: false,
        initial: "visible",
        syntax: "visible | hidden | clip | scroll | auto | overlay",
        longhands: &[],
    },
    Definition {
        name: "overflow-y",
        is_inherited: false,
        initial: "visible",
        syntax: "visible | hidden | clip | scroll | auto | overlay",
        longhands: &[],
    },
    Definition {
        name: "position",
        is_inherited: false,
        initial: "static",
        syntax: "static | relative | absolute | sticky | fixed",
        longhands: &[],
    },
    Definition {
        name: "right",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage> | <anchor()> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "top",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage> | <anchor()> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "vertical-align",
        is_inherited: false,
        initial: "baseline",
        syntax: "baseline | sub | super | text-top | text-bottom | middle | top | bottom | <length-percentage>",
        longhands: &[],
    },
    Definition {
        name: "width",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <box-size> | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "z-index",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <integer>",
        longhands: &[],
    },
    Definition {
        name: "margin-block-end",
        is_inherited: false,
        initial: "0",
        syntax: "<'margin-top'>",
        longhands: &[],
    },
    Definition {
        name: "margin-block-start",
        is_inherited: false,
        initial: "0",
        syntax: "<'margin-top'>",
        longhands: &[],
    },
    Definition {
        name: "margin-bottom",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage> | auto | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "margin-inline-end",
        is_inherited: false,
        initial: "0",
        syntax: "<'margin-top'>",
        longhands: &[],
    },
    Definition {
        name: "margin-inline-start",
        is_inherited: false,
        initial: "0",
        syntax: "<'margin-top'>",
        longhands: &[],
    },
    Definition {
        name: "margin-left",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage> | auto | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "margin-right",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage> | auto | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "margin-top",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage> | auto | <anchor-size()>",
        longhands: &[],
    },
    Definition {
        name: "margin-trim",
        is_inherited: false,
        initial: "none",
        syntax: "none | block | [ block-start || block-end ]",
        longhands: &[],
    },
    Definition {
        name: "padding-block-end",
        is_inherited: false,
        initial: "0",
        syntax: "<'padding-top'>",
        longhands: &[],
    },
    Definition {
        name: "padding-block-start",
        is_inherited: false,
        initial: "0",
        syntax: "<'padding-top'>",
        longhands: &[],
    },
    Definition {
        name: "padding-bottom",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "padding-inline-end",
        is_inherited: false,
        initial: "0",
        syntax: "<'padding-top'>",
        longhands: &[],
    },
    Definition {
        name: "padding-inline-start",
        is_inherited: false,
        initial: "0",
        syntax: "<'padding-top'>",
        longhands: &[],
    },
    Definition {
        name: "padding-left",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "padding-right",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "padding-top",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "border-block-end-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "border-block-end-style",
        is_inherited: false,
        initial: "none",
        syntax: "<line-style>",
        longhands: &[],
    },
    Definition {
        name: "border-block-end-width",
        is_inherited: false,
        initial: "medium",
        syntax: "<line-width>",
        longhands: &[],
    },
    Definition {
        name: "border-block-start-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "border-block-start-style",
        is_inherited: false,
        initial: "none",
        syntax: "<line-style>",
        longhands: &[],
    },
    Definition {
        name: "border-block-start-width",
        is_inherited: false,
        initial: "medium",
        syntax: "<line-width>",
        longhands: &[],
    },
    Definition {
        name: "border-bottom-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "border-bottom-left-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<border-radius>",
        longhands: &[],
    },
    Definition {
        name: "border-bottom-right-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<border-radius>",
        longhands: &[],
    },
    Definition {
        name: "border-bottom-style",
        is_inherited: false,
        initial: "none",
        syntax: "<line-style>",
        longhands: &[],
    },
    Definition {
        name: "border-bottom-width",
        is_inherited: false,
        initial: "medium",
        syntax: "<line-width>",
        longhands: &[],
    },
    Definition {
        name: "border-end-end-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<border-radius>",
        longhands: &[],
    },
    Definition {
        name: "border-end-start-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<border-radius>",
        longhands: &[],
    },
    Definition {
        name: "border-image-outset",
        is_inherited: false,
        initial: "0",
        syntax: "[ <length [0,∞]> | <number [0,∞]> ]{1,4}",
        longhands: &[],
    },
    Definition {
        name: "border-image-repeat",
        is_inherited: false,
        initial: "stretch",
        syntax: "[ stretch | repeat | round | space ]{1,2}",
        longhands: &[],
    },
    Definition {
        name: "border-image-slice",
        is_inherited: false,
        initial: "100%",
        syntax: "[<number [0,∞]> | <percentage [0,∞]>]{1,4} && fill?",
        longhands: &[],
    },
    Definition {
        name: "border-image-source",
        is_inherited: false,
        initial: "none",
        syntax: "none | <image>",
        longhands: &[],
    },
    Definition {
        name: "border-image-width",
        is_inherited: false,
        initial: "1",
        syntax: "[ <length-percentage [0,∞]> | <number [0,∞]> | auto ]{1,4}",
        longhands: &[],
    },
    Definition {
        name: "border-inline-end-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "border-inline-end-style",
        is_inherited: false,
        initial: "none",
        syntax: "<line-style>",
        longhands: &[],
    },
    Definition {
        name: "border-inline-end-width",
        is_inherited: false,
        initial: "medium",
        syntax: "<line-width>",
        longhands: &[],
    },
    Definition {
        name: "border-inline-start-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "border-inline-start-style",
        is_inherited: false,
        initial: "none",
        syntax: "<line-style>",
        longhands: &[],
    },
    Definition {
        name: "border-inline-start-width",
        is_inherited: false,
        initial: "medium",
        syntax: "<line-width>",
        longhands: &[],
    },
    Definition {
        name: "border-left-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "border-left-style",
        is_inherited: false,
        initial: "none",
        syntax: "<line-style>",
        longhands: &[],
    },
    Definition {
        name: "border-left-width",
        is_inherited: false,
        initial: "medium",
        syntax: "<line-width>",
        longhands: &[],
    },
    Definition {
        name: "border-right-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "border-right-style",
        is_inherited: false,
        initial: "none",
        syntax: "<line-style>",
        longhands: &[],
    },
    Definition {
        name: "border-right-width",
        is_inherited: false,
        initial: "medium",
        syntax: "<line-width>",
        longhands: &[],
    },
    Definition {
        name: "border-shape",
        is_inherited: false,
        initial: "none",
        syntax: "none | [ <basic-shape> [ <geometry-box> | half-border-box ]? ]{1,2}",
        longhands: &[],
    },
    Definition {
        name: "border-start-end-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<border-radius>",
        longhands: &[],
    },
    Definition {
        name: "border-start-start-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<border-radius>",
        longhands: &[],
    },
    Definition {
        name: "border-top-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "border-top-left-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<border-radius>",
        longhands: &[],
    },
    Definition {
        name: "border-top-right-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<border-radius>",
        longhands: &[],
    },
    Definition {
        name: "border-top-style",
        is_inherited: false,
        initial: "none",
        syntax: "<line-style>",
        longhands: &[],
    },
    Definition {
        name: "border-top-width",
        is_inherited: false,
        initial: "medium",
        syntax: "<line-width>",
        longhands: &[],
    },
    Definition {
        name: "background-attachment",
        is_inherited: false,
        initial: "scroll",
        syntax: "<attachment>#",
        longhands: &[],
    },
    Definition {
        name: "background-blend-mode",
        is_inherited: false,
        initial: "normal",
        syntax: "<'mix-blend-mode'>#",
        longhands: &[],
    },
    Definition {
        name: "background-clip",
        is_inherited: false,
        initial: "border-box",
        syntax: "[ <visual-box> | border-area || text ]#",
        longhands: &[],
    },
    Definition {
        name: "background-color",
        is_inherited: false,
        initial: "transparent",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "background-image",
        is_inherited: false,
        initial: "none",
        syntax: "<bg-image>#",
        longhands: &[],
    },
    Definition {
        name: "background-origin",
        is_inherited: false,
        initial: "padding-box",
        syntax: "<visual-box>#",
        longhands: &[],
    },
    Definition {
        name: "background-position-x",
        is_inherited: false,
        initial: "0%",
        syntax: "[ center | [ [ left | right | x-start | x-end ]? <length-percentage>? ]! ]#",
        longhands: &[],
    },
    Definition {
        name: "background-position-y",
        is_inherited: false,
        initial: "0%",
        syntax: "[ center | [ [ top | bottom | y-start | y-end ]? <length-percentage>? ]! ]#",
        longhands: &[],
    },
    Definition {
        name: "background-repeat",
        is_inherited: false,
        initial: "repeat",
        syntax: "<repeat-style>#",
        longhands: &[],
    },
    Definition {
        name: "background-repeat-x",
        is_inherited: false,
        initial: "repeat",
        syntax: "<repetition>#",
        longhands: &[],
    },
    Definition {
        name: "background-repeat-y",
        is_inherited: false,
        initial: "repeat",
        syntax: "<repetition>#",
        longhands: &[],
    },
    Definition {
        name: "background-size",
        is_inherited: false,
        initial: "auto",
        syntax: "<bg-size>#",
        longhands: &[],
    },
    Definition {
        name: "-webkit-box-align",
        is_inherited: false,
        initial: "stretch",
        syntax: "start | end | center | baseline | stretch",
        longhands: &[],
    },
    Definition {
        name: "-webkit-box-decoration-break",
        is_inherited: false,
        initial: "slice",
        syntax: "slice | clone",
        longhands: &[],
    },
    Definition {
        name: "-webkit-box-direction",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | reverse",
        longhands: &[],
    },
    Definition {
        name: "-webkit-box-flex",
        is_inherited: false,
        initial: "0",
        syntax: "<number>",
        longhands: &[],
    },
    Definition {
        name: "-webkit-box-ordinal-group",
        is_inherited: false,
        initial: "1",
        syntax: "<integer [1,∞]>",
        longhands: &[],
    },
    Definition {
        name: "-webkit-box-orient",
        is_inherited: false,
        initial: "horizontal",
        syntax: "horizontal | vertical | inline-axis | block-axis",
        longhands: &[],
    },
    Definition {
        name: "-webkit-box-pack",
        is_inherited: false,
        initial: "start",
        syntax: "start | end | center | justify",
        longhands: &[],
    },
    Definition {
        name: "align-content",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | <baseline-position> | <content-distribution> | <overflow-position>? <content-position>",
        longhands: &[],
    },
    Definition {
        name: "align-items",
        is_inherited: false,
        initial: "normal",
        syntax: "<overflow-position>? normal | stretch | <baseline-position> | <overflow-position>? <self-position>",
        longhands: &[],
    },
    Definition {
        name: "align-self",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <overflow-position>? normal | stretch | <baseline-position> | <overflow-position>? <self-position> | anchor-center",
        longhands: &[],
    },
    Definition {
        name: "column-gap",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | <length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "flex-basis",
        is_inherited: false,
        initial: "auto",
        syntax: "content | <'width'>",
        longhands: &[],
    },
    Definition {
        name: "flex-direction",
        is_inherited: false,
        initial: "row",
        syntax: "row | row-reverse | column | column-reverse",
        longhands: &[],
    },
    Definition {
        name: "flex-grow",
        is_inherited: false,
        initial: "0",
        syntax: "<number [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "flex-line-count",
        is_inherited: false,
        initial: "1",
        syntax: "<integer [1,∞]>",
        longhands: &[],
    },
    Definition {
        name: "flex-shrink",
        is_inherited: false,
        initial: "1",
        syntax: "<number [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "flex-wrap",
        is_inherited: false,
        initial: "nowrap",
        syntax: "nowrap | [ wrap | wrap-reverse ] || balance",
        longhands: &[],
    },
    Definition {
        name: "grid-auto-columns",
        is_inherited: false,
        initial: "auto",
        syntax: "<track-size>+",
        longhands: &[],
    },
    Definition {
        name: "grid-auto-flow",
        is_inherited: false,
        initial: "row",
        syntax: "[ row | column ] || dense",
        longhands: &[],
    },
    Definition {
        name: "grid-auto-rows",
        is_inherited: false,
        initial: "auto",
        syntax: "<track-size>+",
        longhands: &[],
    },
    Definition {
        name: "grid-column-end",
        is_inherited: false,
        initial: "auto",
        syntax: "<grid-line>",
        longhands: &[],
    },
    Definition {
        name: "grid-column-start",
        is_inherited: false,
        initial: "auto",
        syntax: "<grid-line>",
        longhands: &[],
    },
    Definition {
        name: "grid-row-end",
        is_inherited: false,
        initial: "auto",
        syntax: "<grid-line>",
        longhands: &[],
    },
    Definition {
        name: "grid-row-start",
        is_inherited: false,
        initial: "auto",
        syntax: "<grid-line>",
        longhands: &[],
    },
    Definition {
        name: "grid-template-areas",
        is_inherited: false,
        initial: "none",
        syntax: "none | <string>+",
        longhands: &[],
    },
    Definition {
        name: "grid-template-columns",
        is_inherited: false,
        initial: "none",
        syntax: "none | <track-list> | <auto-track-list> | subgrid <line-name-list>?",
        longhands: &[],
    },
    Definition {
        name: "grid-template-rows",
        is_inherited: false,
        initial: "none",
        syntax: "none | <track-list> | <auto-track-list> | subgrid <line-name-list>?",
        longhands: &[],
    },
    Definition {
        name: "justify-content",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | <content-distribution> | <overflow-position>? [ <content-position> | left | right ]",
        longhands: &[],
    },
    Definition {
        name: "justify-items",
        is_inherited: false,
        initial: "legacy",
        syntax: "<overflow-position>? normal | stretch | <baseline-position> | <overflow-position>? [ <self-position> | left | right ] | legacy | legacy && [ left | right | center ]",
        longhands: &[],
    },
    Definition {
        name: "justify-self",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <overflow-position>? normal | stretch | <baseline-position> | <overflow-position>? [ <self-position> | left | right ] | anchor-center",
        longhands: &[],
    },
    Definition {
        name: "order",
        is_inherited: false,
        initial: "0",
        syntax: "<integer>",
        longhands: &[],
    },
    Definition {
        name: "row-gap",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | <length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "backdrop-filter",
        is_inherited: false,
        initial: "none",
        syntax: "none | <filter-value-list>",
        longhands: &[],
    },
    Definition {
        name: "backface-visibility",
        is_inherited: false,
        initial: "visible",
        syntax: "visible | hidden",
        longhands: &[],
    },
    Definition {
        name: "clip",
        is_inherited: false,
        initial: "auto",
        syntax: "<clip-rect()> | auto",
        longhands: &[],
    },
    Definition {
        name: "clip-path",
        is_inherited: false,
        initial: "none",
        syntax: "none | <url> | [ <basic-shape> || [ <geometry-box> | half-border-box ] ]",
        longhands: &[],
    },
    Definition {
        name: "filter",
        is_inherited: false,
        initial: "none",
        syntax: "none | <filter-value-list>",
        longhands: &[],
    },
    Definition {
        name: "isolation",
        is_inherited: false,
        initial: "auto",
        syntax: "<isolation-mode>",
        longhands: &[],
    },
    Definition {
        name: "mask-border-mode",
        is_inherited: false,
        initial: "alpha",
        syntax: "luminance | alpha",
        longhands: &[],
    },
    Definition {
        name: "mask-border-outset",
        is_inherited: false,
        initial: "0",
        syntax: "<'border-image-outset'>",
        longhands: &[],
    },
    Definition {
        name: "mask-border-repeat",
        is_inherited: false,
        initial: "stretch",
        syntax: "<'border-image-repeat'>",
        longhands: &[],
    },
    Definition {
        name: "mask-border-slice",
        is_inherited: false,
        initial: "0",
        syntax: "<'border-image-slice'>",
        longhands: &[],
    },
    Definition {
        name: "mask-border-source",
        is_inherited: false,
        initial: "none",
        syntax: "<'border-image-source'>",
        longhands: &[],
    },
    Definition {
        name: "mask-border-width",
        is_inherited: false,
        initial: "auto",
        syntax: "<'border-image-width'>",
        longhands: &[],
    },
    Definition {
        name: "mask-clip",
        is_inherited: false,
        initial: "border-box",
        syntax: "[ <coord-box> | no-clip ]#",
        longhands: &[],
    },
    Definition {
        name: "mask-composite",
        is_inherited: false,
        initial: "add",
        syntax: "<compositing-operator>#",
        longhands: &[],
    },
    Definition {
        name: "mask-image",
        is_inherited: false,
        initial: "none",
        syntax: "<mask-reference>#",
        longhands: &[],
    },
    Definition {
        name: "mask-mode",
        is_inherited: false,
        initial: "match-source",
        syntax: "<masking-mode>#",
        longhands: &[],
    },
    Definition {
        name: "mask-origin",
        is_inherited: false,
        initial: "border-box",
        syntax: "<coord-box>#",
        longhands: &[],
    },
    Definition {
        name: "mask-position",
        is_inherited: false,
        initial: "0% 0%",
        syntax: "<position>#",
        longhands: &[],
    },
    Definition {
        name: "mask-repeat",
        is_inherited: false,
        initial: "repeat",
        syntax: "<repeat-style>#",
        longhands: &[],
    },
    Definition {
        name: "mask-size",
        is_inherited: false,
        initial: "auto",
        syntax: "<bg-size>#",
        longhands: &[],
    },
    Definition {
        name: "mask-type",
        is_inherited: false,
        initial: "luminance",
        syntax: "luminance | alpha",
        longhands: &[],
    },
    Definition {
        name: "mix-blend-mode",
        is_inherited: false,
        initial: "normal",
        syntax: "<blend-mode> | plus-lighter",
        longhands: &[],
    },
    Definition {
        name: "object-fit",
        is_inherited: false,
        initial: "fill",
        syntax: "fill | none | [ contain | cover ] || scale-down",
        longhands: &[],
    },
    Definition {
        name: "object-position",
        is_inherited: false,
        initial: "50% 50%",
        syntax: "<position>",
        longhands: &[],
    },
    Definition {
        name: "object-view-box",
        is_inherited: false,
        initial: "none",
        syntax: "none | <basic-shape-rect>",
        longhands: &[],
    },
    Definition {
        name: "offset-anchor",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <position>",
        longhands: &[],
    },
    Definition {
        name: "offset-distance",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage>",
        longhands: &[],
    },
    Definition {
        name: "offset-path",
        is_inherited: false,
        initial: "none",
        syntax: "none | <offset-path> || <coord-box>",
        longhands: &[],
    },
    Definition {
        name: "offset-position",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | auto | <position>",
        longhands: &[],
    },
    Definition {
        name: "offset-rotate",
        is_inherited: false,
        initial: "auto",
        syntax: "[ auto | reverse ] || <angle>",
        longhands: &[],
    },
    Definition {
        name: "perspective",
        is_inherited: false,
        initial: "none",
        syntax: "none | <length [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "perspective-origin",
        is_inherited: false,
        initial: "50% 50%",
        syntax: "<position>",
        longhands: &[],
    },
    Definition {
        name: "rotate",
        is_inherited: false,
        initial: "none",
        syntax: "none | <angle> | [ x | y | z | <number>{3} ] && <angle>",
        longhands: &[],
    },
    Definition {
        name: "scale",
        is_inherited: false,
        initial: "none",
        syntax: "none | [ <number> | <percentage> ]{1,3}",
        longhands: &[],
    },
    Definition {
        name: "transform",
        is_inherited: false,
        initial: "none",
        syntax: "none | <transform-list>",
        longhands: &[],
    },
    Definition {
        name: "transform-box",
        is_inherited: false,
        initial: "view-box",
        syntax: "content-box | border-box | fill-box | stroke-box | view-box",
        longhands: &[],
    },
    Definition {
        name: "transform-origin",
        is_inherited: false,
        initial: "50% 50%",
        syntax: "<transform-origin>",
        longhands: &[],
    },
    Definition {
        name: "transform-style",
        is_inherited: false,
        initial: "flat",
        syntax: "flat | preserve-3d",
        longhands: &[],
    },
    Definition {
        name: "translate",
        is_inherited: false,
        initial: "none",
        syntax: "none | <length-percentage> [ <length-percentage> <length>? ]?",
        longhands: &[],
    },
    Definition {
        name: "will-change",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <animateable-feature>#",
        longhands: &[],
    },
    Definition {
        name: "animation-composition",
        is_inherited: false,
        initial: "replace",
        syntax: "<single-animation-composition>#",
        longhands: &[],
    },
    Definition {
        name: "animation-delay",
        is_inherited: false,
        initial: "0s",
        syntax: "<time>#",
        longhands: &[],
    },
    Definition {
        name: "animation-direction",
        is_inherited: false,
        initial: "normal",
        syntax: "<single-animation-direction>#",
        longhands: &[],
    },
    Definition {
        name: "animation-duration",
        is_inherited: false,
        initial: "auto",
        syntax: "[ auto | <time [0s,∞]> ]#",
        longhands: &[],
    },
    Definition {
        name: "animation-fill-mode",
        is_inherited: false,
        initial: "none",
        syntax: "<single-animation-fill-mode>#",
        longhands: &[],
    },
    Definition {
        name: "animation-iteration-count",
        is_inherited: false,
        initial: "1",
        syntax: "<single-animation-iteration-count>#",
        longhands: &[],
    },
    Definition {
        name: "animation-name",
        is_inherited: false,
        initial: "none",
        syntax: "[ none | <keyframes-name> ]#",
        longhands: &[],
    },
    Definition {
        name: "animation-play-state",
        is_inherited: false,
        initial: "running",
        syntax: "<single-animation-play-state>#",
        longhands: &[],
    },
    Definition {
        name: "animation-range-end",
        is_inherited: false,
        initial: "normal",
        syntax: "[ normal | <length-percentage> | <timeline-range-name> <length-percentage>? ]#",
        longhands: &[],
    },
    Definition {
        name: "animation-range-start",
        is_inherited: false,
        initial: "normal",
        syntax: "[ normal | <length-percentage> | <timeline-range-name> <length-percentage>? ]#",
        longhands: &[],
    },
    Definition {
        name: "animation-timeline",
        is_inherited: false,
        initial: "auto",
        syntax: "<single-animation-timeline>#",
        longhands: &[],
    },
    Definition {
        name: "animation-timing-function",
        is_inherited: false,
        initial: "ease",
        syntax: "<easing-function>#",
        longhands: &[],
    },
    Definition {
        name: "scroll-timeline-axis",
        is_inherited: false,
        initial: "block",
        syntax: "[ block | inline | x | y ]#",
        longhands: &[],
    },
    Definition {
        name: "scroll-timeline-name",
        is_inherited: false,
        initial: "none",
        syntax: "[ none | <dashed-ident> ]#",
        longhands: &[],
    },
    Definition {
        name: "timeline-scope",
        is_inherited: false,
        initial: "none",
        syntax: "none | all | <dashed-ident>#",
        longhands: &[],
    },
    Definition {
        name: "transition-behavior",
        is_inherited: false,
        initial: "normal",
        syntax: "<transition-behavior-value>#",
        longhands: &[],
    },
    Definition {
        name: "transition-delay",
        is_inherited: false,
        initial: "0s",
        syntax: "<time>#",
        longhands: &[],
    },
    Definition {
        name: "transition-duration",
        is_inherited: false,
        initial: "0s",
        syntax: "<time [0s,∞]>#",
        longhands: &[],
    },
    Definition {
        name: "transition-property",
        is_inherited: false,
        initial: "all",
        syntax: "none | <single-transition-property>#",
        longhands: &[],
    },
    Definition {
        name: "transition-timing-function",
        is_inherited: false,
        initial: "ease",
        syntax: "<easing-function>#",
        longhands: &[],
    },
    Definition {
        name: "view-timeline-axis",
        is_inherited: false,
        initial: "block",
        syntax: "[ block | inline | x | y ]#",
        longhands: &[],
    },
    Definition {
        name: "view-timeline-inset",
        is_inherited: false,
        initial: "auto",
        syntax: "[ [ auto | <length-percentage> ]{1,2} ]#",
        longhands: &[],
    },
    Definition {
        name: "view-timeline-name",
        is_inherited: false,
        initial: "none",
        syntax: "[ none | <dashed-ident> ]#",
        longhands: &[],
    },
    Definition {
        name: "view-transition-class",
        is_inherited: false,
        initial: "none",
        syntax: "none | <custom-ident>+",
        longhands: &[],
    },
    Definition {
        name: "view-transition-group",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | contain | nearest | <custom-ident>",
        longhands: &[],
    },
    Definition {
        name: "view-transition-name",
        is_inherited: false,
        initial: "none",
        syntax: "none | auto | match-element | <custom-ident>",
        longhands: &[],
    },
    Definition {
        name: "view-transition-scope",
        is_inherited: false,
        initial: "none",
        syntax: "none | all",
        longhands: &[],
    },
    Definition {
        name: "-webkit-user-drag",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | none | element",
        longhands: &[],
    },
    Definition {
        name: "alignment-baseline",
        is_inherited: false,
        initial: "baseline",
        syntax: "baseline | text-bottom | alphabetic | ideographic | middle | central | mathematical | hanging | text-top | before-edge | text-before-edge | after-edge | text-after-edge",
        longhands: &[],
    },
    Definition {
        name: "anchor-name",
        is_inherited: false,
        initial: "none",
        syntax: "none | <anchor-name>#",
        longhands: &[],
    },
    Definition {
        name: "anchor-scope",
        is_inherited: false,
        initial: "none",
        syntax: "none | all | <anchor-name>#",
        longhands: &[],
    },
    Definition {
        name: "app-region",
        is_inherited: false,
        initial: "none",
        syntax: "none | drag | no-drag",
        longhands: &[],
    },
    Definition {
        name: "appearance",
        is_inherited: false,
        initial: "none",
        syntax: "none | auto | base-select | <compat-auto> | <compat-special> | push-button | square-button | slider-horizontal | searchfield-cancel-button | slider-vertical",
        longhands: &[],
    },
    Definition {
        name: "baseline-shift",
        is_inherited: false,
        initial: "0px",
        syntax: "<length-percentage> | sub | super | baseline | top | center | bottom",
        longhands: &[],
    },
    Definition {
        name: "box-decoration-break",
        is_inherited: false,
        initial: "slice",
        syntax: "slice | clone",
        longhands: &[],
    },
    Definition {
        name: "box-shadow",
        is_inherited: false,
        initial: "none",
        syntax: "none | <shadow>#",
        longhands: &[],
    },
    Definition {
        name: "break-after",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | avoid | avoid-page | page | left | right | recto | verso | avoid-column | column | always | avoid-region | region",
        longhands: &[],
    },
    Definition {
        name: "break-before",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | avoid | avoid-page | page | left | right | recto | verso | avoid-column | column | always | avoid-region | region",
        longhands: &[],
    },
    Definition {
        name: "break-inside",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | avoid | avoid-page | avoid-column | avoid-region",
        longhands: &[],
    },
    Definition {
        name: "buffered-rendering",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | dynamic | static",
        longhands: &[],
    },
    Definition {
        name: "column-count",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <integer [1,∞]>",
        longhands: &[],
    },
    Definition {
        name: "column-fill",
        is_inherited: false,
        initial: "balance",
        syntax: "auto | balance | balance-all",
        longhands: &[],
    },
    Definition {
        name: "column-height",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "column-rule-break",
        is_inherited: false,
        initial: "normal",
        syntax: "none | normal | intersection",
        longhands: &[],
    },
    Definition {
        name: "column-rule-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "[ <color> | repeat( [ <integer [1,∞]> | auto ] , <color># ) ]#",
        longhands: &[],
    },
    Definition {
        name: "column-rule-inset-cap-end",
        is_inherited: false,
        initial: "0",
        syntax: "<inset-value>",
        longhands: &[],
    },
    Definition {
        name: "column-rule-inset-cap-start",
        is_inherited: false,
        initial: "0",
        syntax: "<inset-value>",
        longhands: &[],
    },
    Definition {
        name: "column-rule-inset-junction-end",
        is_inherited: false,
        initial: "0",
        syntax: "<inset-value>",
        longhands: &[],
    },
    Definition {
        name: "column-rule-inset-junction-start",
        is_inherited: false,
        initial: "0",
        syntax: "<inset-value>",
        longhands: &[],
    },
    Definition {
        name: "column-rule-style",
        is_inherited: false,
        initial: "none",
        syntax: "[ <line-style> | repeat( [ <integer [1,∞]> | auto ] , <line-style># ) ]#",
        longhands: &[],
    },
    Definition {
        name: "column-rule-visibility-items",
        is_inherited: false,
        initial: "normal",
        syntax: "all | around | between | normal",
        longhands: &[],
    },
    Definition {
        name: "column-rule-width",
        is_inherited: false,
        initial: "medium",
        syntax: "[ <line-width> | repeat( [ <integer [1,∞]> | auto ] , <line-width># ) ]#",
        longhands: &[],
    },
    Definition {
        name: "column-span",
        is_inherited: false,
        initial: "none",
        syntax: "none | all | auto",
        longhands: &[],
    },
    Definition {
        name: "column-width",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "column-wrap",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | nowrap | wrap",
        longhands: &[],
    },
    Definition {
        name: "content",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | none | [ <image> | <content-item> ]+ [ / <alt-text> ]?",
        longhands: &[],
    },
    Definition {
        name: "content-visibility",
        is_inherited: false,
        initial: "visible",
        syntax: "visible | auto | hidden",
        longhands: &[],
    },
    Definition {
        name: "continue",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | discard | collapse | -webkit-legacy | overflow | paginate | fragments",
        longhands: &[],
    },
    Definition {
        name: "corner-bottom-left-shape",
        is_inherited: false,
        initial: "round",
        syntax: "<corner-shape-value>",
        longhands: &[],
    },
    Definition {
        name: "corner-bottom-right-shape",
        is_inherited: false,
        initial: "round",
        syntax: "<corner-shape-value>",
        longhands: &[],
    },
    Definition {
        name: "corner-end-end-shape",
        is_inherited: false,
        initial: "round",
        syntax: "<corner-shape-value>",
        longhands: &[],
    },
    Definition {
        name: "corner-end-start-shape",
        is_inherited: false,
        initial: "round",
        syntax: "<corner-shape-value>",
        longhands: &[],
    },
    Definition {
        name: "corner-start-end-shape",
        is_inherited: false,
        initial: "round",
        syntax: "<corner-shape-value>",
        longhands: &[],
    },
    Definition {
        name: "corner-start-start-shape",
        is_inherited: false,
        initial: "round",
        syntax: "<corner-shape-value>",
        longhands: &[],
    },
    Definition {
        name: "corner-top-left-shape",
        is_inherited: false,
        initial: "round",
        syntax: "<corner-shape-value>",
        longhands: &[],
    },
    Definition {
        name: "corner-top-right-shape",
        is_inherited: false,
        initial: "round",
        syntax: "<corner-shape-value>",
        longhands: &[],
    },
    Definition {
        name: "counter-increment",
        is_inherited: false,
        initial: "none",
        syntax: "[ <counter-name> <integer>? ]+ | none",
        longhands: &[],
    },
    Definition {
        name: "counter-reset",
        is_inherited: false,
        initial: "none",
        syntax: "[ <counter-name> <integer>? | <reversed-counter-name> <integer>? ]+ | none",
        longhands: &[],
    },
    Definition {
        name: "counter-set",
        is_inherited: false,
        initial: "none",
        syntax: "[ <counter-name> <integer>? ]+ | none",
        longhands: &[],
    },
    Definition {
        name: "cx",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage>",
        longhands: &[],
    },
    Definition {
        name: "cy",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage>",
        longhands: &[],
    },
    Definition {
        name: "d",
        is_inherited: false,
        initial: "none",
        syntax: "none | <path()>",
        longhands: &[],
    },
    Definition {
        name: "field-sizing",
        is_inherited: false,
        initial: "fixed",
        syntax: "fixed | content",
        longhands: &[],
    },
    Definition {
        name: "fit-tolerance",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | <length-percentage [0,∞]> | infinite",
        longhands: &[],
    },
    Definition {
        name: "flood-color",
        is_inherited: false,
        initial: "black",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "flood-opacity",
        is_inherited: false,
        initial: "1",
        syntax: "<opacity-value>",
        longhands: &[],
    },
    Definition {
        name: "frame-sizing",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | content-width | content-height | content-block-size | content-inline-size",
        longhands: &[],
    },
    Definition {
        name: "initial-letter",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | <number [1,∞]> && [ <integer [1,∞]> | drop | raise ]?",
        longhands: &[],
    },
    Definition {
        name: "lighting-color",
        is_inherited: false,
        initial: "white",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "outline-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "auto | <color>",
        longhands: &[],
    },
    Definition {
        name: "outline-offset",
        is_inherited: false,
        initial: "0px",
        syntax: "<length> | inset",
        longhands: &[],
    },
    Definition {
        name: "outline-style",
        is_inherited: false,
        initial: "none",
        syntax: "auto | <outline-line-style>",
        longhands: &[],
    },
    Definition {
        name: "outline-width",
        is_inherited: false,
        initial: "medium",
        syntax: "<line-width>",
        longhands: &[],
    },
    Definition {
        name: "overflow-anchor",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | none",
        longhands: &[],
    },
    Definition {
        name: "overflow-block",
        is_inherited: false,
        initial: "visible",
        syntax: "visible | hidden | clip | scroll | auto",
        longhands: &[],
    },
    Definition {
        name: "overflow-clip-margin",
        is_inherited: false,
        initial: "0px",
        syntax: "<visual-box> || <length>",
        longhands: &[],
    },
    Definition {
        name: "overflow-inline",
        is_inherited: false,
        initial: "visible",
        syntax: "visible | hidden | clip | scroll | auto",
        longhands: &[],
    },
    Definition {
        name: "overlay",
        is_inherited: false,
        initial: "none",
        syntax: "none | auto",
        longhands: &[],
    },
    Definition {
        name: "overscroll-behavior-block",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | contain | none | chain",
        longhands: &[],
    },
    Definition {
        name: "overscroll-behavior-inline",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | contain | none | chain",
        longhands: &[],
    },
    Definition {
        name: "overscroll-behavior-x",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | contain | none | chain",
        longhands: &[],
    },
    Definition {
        name: "overscroll-behavior-y",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | contain | none | chain",
        longhands: &[],
    },
    Definition {
        name: "page",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <custom-ident>",
        longhands: &[],
    },
    Definition {
        name: "position-anchor",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | none | auto | <anchor-name> | match-parent",
        longhands: &[],
    },
    Definition {
        name: "position-area",
        is_inherited: false,
        initial: "none",
        syntax: "none | <position-area>",
        longhands: &[],
    },
    Definition {
        name: "position-try-fallbacks",
        is_inherited: false,
        initial: "none",
        syntax: "none | [ [<dashed-ident> || <try-tactic>] | <position-area> ]#",
        longhands: &[],
    },
    Definition {
        name: "position-try-order",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | <try-size>",
        longhands: &[],
    },
    Definition {
        name: "position-visibility",
        is_inherited: false,
        initial: "anchor-visible",
        syntax: "always | [ anchor-valid || anchor-visible || no-overflow ]",
        longhands: &[],
    },
    Definition {
        name: "r",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "resize",
        is_inherited: false,
        initial: "none",
        syntax: "none | both | horizontal | vertical | block | inline",
        longhands: &[],
    },
    Definition {
        name: "row-rule-break",
        is_inherited: false,
        initial: "normal",
        syntax: "none | normal | intersection",
        longhands: &[],
    },
    Definition {
        name: "row-rule-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "[ <color> | repeat( [ <integer [1,∞]> | auto ] , <color># ) ]#",
        longhands: &[],
    },
    Definition {
        name: "row-rule-inset-cap-end",
        is_inherited: false,
        initial: "0",
        syntax: "<inset-value>",
        longhands: &[],
    },
    Definition {
        name: "row-rule-inset-cap-start",
        is_inherited: false,
        initial: "0",
        syntax: "<inset-value>",
        longhands: &[],
    },
    Definition {
        name: "row-rule-inset-junction-end",
        is_inherited: false,
        initial: "0",
        syntax: "<inset-value>",
        longhands: &[],
    },
    Definition {
        name: "row-rule-inset-junction-start",
        is_inherited: false,
        initial: "0",
        syntax: "<inset-value>",
        longhands: &[],
    },
    Definition {
        name: "row-rule-style",
        is_inherited: false,
        initial: "none",
        syntax: "[ <line-style> | repeat( [ <integer [1,∞]> | auto ] , <line-style># ) ]#",
        longhands: &[],
    },
    Definition {
        name: "row-rule-visibility-items",
        is_inherited: false,
        initial: "normal",
        syntax: "all | around | between | normal",
        longhands: &[],
    },
    Definition {
        name: "row-rule-width",
        is_inherited: false,
        initial: "medium",
        syntax: "[ <line-width> | repeat( [ <integer [1,∞]> | auto ] , <line-width># ) ]#",
        longhands: &[],
    },
    Definition {
        name: "rule-overlap",
        is_inherited: false,
        initial: "row-over-column",
        syntax: "row-over-column | column-over-row",
        longhands: &[],
    },
    Definition {
        name: "rx",
        is_inherited: false,
        initial: "auto",
        syntax: "<length-percentage [0,∞]> | auto",
        longhands: &[],
    },
    Definition {
        name: "ry",
        is_inherited: false,
        initial: "auto",
        syntax: "<length-percentage [0,∞]> | auto",
        longhands: &[],
    },
    Definition {
        name: "scroll-axis-lock",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | none",
        longhands: &[],
    },
    Definition {
        name: "scroll-behavior",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | smooth",
        longhands: &[],
    },
    Definition {
        name: "scroll-margin-block-end",
        is_inherited: false,
        initial: "0",
        syntax: "<length>",
        longhands: &[],
    },
    Definition {
        name: "scroll-margin-block-start",
        is_inherited: false,
        initial: "0",
        syntax: "<length>",
        longhands: &[],
    },
    Definition {
        name: "scroll-margin-bottom",
        is_inherited: false,
        initial: "0",
        syntax: "<length>",
        longhands: &[],
    },
    Definition {
        name: "scroll-margin-inline-end",
        is_inherited: false,
        initial: "0",
        syntax: "<length>",
        longhands: &[],
    },
    Definition {
        name: "scroll-margin-inline-start",
        is_inherited: false,
        initial: "0",
        syntax: "<length>",
        longhands: &[],
    },
    Definition {
        name: "scroll-margin-left",
        is_inherited: false,
        initial: "0",
        syntax: "<length>",
        longhands: &[],
    },
    Definition {
        name: "scroll-margin-right",
        is_inherited: false,
        initial: "0",
        syntax: "<length>",
        longhands: &[],
    },
    Definition {
        name: "scroll-margin-top",
        is_inherited: false,
        initial: "0",
        syntax: "<length>",
        longhands: &[],
    },
    Definition {
        name: "scroll-marker-group",
        is_inherited: false,
        initial: "none",
        syntax: "none | [ [ before | after ] || [ links | tabs ] ]",
        longhands: &[],
    },
    Definition {
        name: "scroll-padding-block-end",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "scroll-padding-block-start",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "scroll-padding-bottom",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "scroll-padding-inline-end",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "scroll-padding-inline-start",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "scroll-padding-left",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "scroll-padding-right",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "scroll-padding-top",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | <length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "scroll-snap-align",
        is_inherited: false,
        initial: "none",
        syntax: "[ none | start | end | center ]{1,2}",
        longhands: &[],
    },
    Definition {
        name: "scroll-snap-stop",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | always",
        longhands: &[],
    },
    Definition {
        name: "scroll-snap-type",
        is_inherited: false,
        initial: "none",
        syntax: "none | [ x | y | block | inline | both | pair ] [ mandatory | proximity ]?",
        longhands: &[],
    },
    Definition {
        name: "scroll-target-group",
        is_inherited: false,
        initial: "none",
        syntax: "none | auto",
        longhands: &[],
    },
    Definition {
        name: "scrollbar-gutter",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | stable && both-edges?",
        longhands: &[],
    },
    Definition {
        name: "scrollbar-width",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | thin | none",
        longhands: &[],
    },
    Definition {
        name: "shape-image-threshold",
        is_inherited: false,
        initial: "0",
        syntax: "<opacity-value>",
        longhands: &[],
    },
    Definition {
        name: "shape-margin",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "shape-outside",
        is_inherited: false,
        initial: "none",
        syntax: "none | [ <basic-shape> || <shape-box> ] | <image>",
        longhands: &[],
    },
    Definition {
        name: "size",
        is_inherited: false,
        initial: "auto",
        syntax: "<length [0,∞]>{1,2} | auto | [ <page-size> || [ portrait | landscape ] ]",
        longhands: &[],
    },
    Definition {
        name: "stop-color",
        is_inherited: false,
        initial: "black",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "stop-opacity",
        is_inherited: false,
        initial: "1",
        syntax: "<opacity-value>",
        longhands: &[],
    },
    Definition {
        name: "table-layout",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | fixed",
        longhands: &[],
    },
    Definition {
        name: "text-box-trim",
        is_inherited: false,
        initial: "none",
        syntax: "none | trim-start | trim-end | trim-both",
        longhands: &[],
    },
    Definition {
        name: "text-decoration-color",
        is_inherited: false,
        initial: "currentcolor",
        syntax: "<color>",
        longhands: &[],
    },
    Definition {
        name: "text-decoration-inset",
        is_inherited: false,
        initial: "0px",
        syntax: "auto | <length-percentage>{1,2}",
        longhands: &[],
    },
    Definition {
        name: "text-decoration-line",
        is_inherited: false,
        initial: "none",
        syntax: "none | [ underline || overline || line-through || blink ] | spelling-error | grammar-error",
        longhands: &[],
    },
    Definition {
        name: "text-decoration-style",
        is_inherited: false,
        initial: "solid",
        syntax: "solid | double | dotted | dashed | wavy",
        longhands: &[],
    },
    Definition {
        name: "text-decoration-thickness",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | from-font | <length-percentage>",
        longhands: &[],
    },
    Definition {
        name: "text-group-align",
        is_inherited: false,
        initial: "none",
        syntax: "none | start | end | left | right | center",
        longhands: &[],
    },
    Definition {
        name: "text-overflow",
        is_inherited: false,
        initial: "clip",
        syntax: "[ clip | ellipsis | <string> ]{1,2}",
        longhands: &[],
    },
    Definition {
        name: "touch-action",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | none | [ [ pan-x | pan-left | pan-right ] || [ pan-y | pan-up | pan-down ] || pinch-zoom ] | manipulation",
        longhands: &[],
    },
    Definition {
        name: "unicode-bidi",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | embed | isolate | bidi-override | isolate-override | plaintext",
        longhands: &[],
    },
    Definition {
        name: "user-select",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | text | none | contain | all",
        longhands: &[],
    },
    Definition {
        name: "vector-effect",
        is_inherited: false,
        initial: "none",
        syntax: "none | non-scaling-stroke | non-scaling-size | non-rotation | fixed-position",
        longhands: &[],
    },
    Definition {
        name: "white-space-trim",
        is_inherited: false,
        initial: "none",
        syntax: "none | discard-before || discard-after || discard-inner",
        longhands: &[],
    },
    Definition {
        name: "wrap-inside",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | avoid",
        longhands: &[],
    },
    Definition {
        name: "x",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage>",
        longhands: &[],
    },
    Definition {
        name: "y",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage>",
        longhands: &[],
    },
    Definition {
        name: "zoom",
        is_inherited: false,
        initial: "1",
        syntax: "normal | <number [0,∞]> | <percentage [0,∞]>",
        longhands: &[],
    },
    Definition {
        name: "-webkit-line-clamp",
        is_inherited: false,
        initial: "none",
        syntax: "none | <integer [1,∞]>",
        longhands: &[Property(153), Property(41), Property(364)],
    },
    Definition {
        name: "-webkit-text-stroke",
        is_inherited: true,
        initial: "See individual properties",
        syntax: "<line-width> || <color>",
        longhands: &[Property(38), Property(37)],
    },
    Definition {
        name: "all",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "initial | inherit | unset | revert | revert-layer | revert-rule",
        longhands: &[],
    },
    Definition {
        name: "animation",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<single-animation>#",
        longhands: &[
            Property(310),
            Property(318),
            Property(308),
            Property(312),
            Property(309),
            Property(311),
            Property(314),
            Property(313),
            Property(317),
            Property(316),
            Property(315),
        ],
    },
    Definition {
        name: "animation-range",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "[ <'animation-range-start'> <'animation-range-end'>? ]#",
        longhands: &[Property(316), Property(315)],
    },
    Definition {
        name: "background",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<bg-layer>#? , <final-bg-layer>",
        longhands: &[
            Property(227),
            Property(229),
            Property(230),
            Property(234),
            Property(231),
            Property(223),
            Property(228),
            Property(225),
            Property(226),
        ],
    },
    Definition {
        name: "background-position",
        is_inherited: false,
        initial: "0% 0%",
        syntax: "<bg-position>#",
        longhands: &[Property(229), Property(230)],
    },
    Definition {
        name: "border",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<line-width> || <line-style> || <color>",
        longhands: &[
            Property(222),
            Property(214),
            Property(195),
            Property(211),
            Property(221),
            Property(213),
            Property(194),
            Property(210),
            Property(218),
            Property(212),
            Property(191),
            Property(209),
            Property(201),
            Property(200),
            Property(202),
            Property(198),
            Property(199),
        ],
    },
    Definition {
        name: "border-block",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'border-block-start'>",
        longhands: &[
            Property(190),
            Property(187),
            Property(189),
            Property(186),
            Property(188),
            Property(185),
        ],
    },
    Definition {
        name: "border-block-color",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'border-top-color'>{1,2}",
        longhands: &[Property(188), Property(185)],
    },
    Definition {
        name: "border-block-end",
        is_inherited: false,
        initial: "See individual properties",
        syntax: "<line-width> || <line-style> || <color>",
        longhands: &[Property(187), Property(186), Property(185)],
    },
    Definition {
        name: "border-block-end-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>{1,2} [ / <length-percentage [0,∞]>{1,2} ]?",
        longhands: &[Property(197), Property(196)],
    },
    Definition {
        name: "border-block-start",
        is_inherited: false,
        initial: "See individual properties",
        syntax: "<line-width> || <line-style> || <color>",
        longhands: &[Property(190), Property(189), Property(188)],
    },
    Definition {
        name: "border-block-start-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>{1,2} [ / <length-percentage [0,∞]>{1,2} ]?",
        longhands: &[Property(217), Property(216)],
    },
    Definition {
        name: "border-block-style",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'border-top-style'>{1,2}",
        longhands: &[Property(189), Property(186)],
    },
    Definition {
        name: "border-block-width",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'border-top-width'>{1,2}",
        longhands: &[Property(190), Property(187)],
    },
    Definition {
        name: "border-bottom",
        is_inherited: false,
        initial: "See individual properties",
        syntax: "<line-width> || <line-style> || <color>",
        longhands: &[Property(195), Property(194), Property(191)],
    },
    Definition {
        name: "border-bottom-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>{1,2} [ / <length-percentage [0,∞]>{1,2} ]?",
        longhands: &[Property(192), Property(193)],
    },
    Definition {
        name: "border-color",
        is_inherited: false,
        initial: "",
        syntax: "<color>{1,4}",
        longhands: &[Property(218), Property(212), Property(191), Property(209)],
    },
    Definition {
        name: "border-image",
        is_inherited: false,
        initial: "See individual properties",
        syntax: "<'border-image-source'> || <'border-image-slice'> [ / <'border-image-width'> | / <'border-image-width'>? / <'border-image-outset'> ]? || <'border-image-repeat'>",
        longhands: &[
            Property(201),
            Property(200),
            Property(202),
            Property(198),
            Property(199),
        ],
    },
    Definition {
        name: "border-inline",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'border-block-start'>",
        longhands: &[
            Property(208),
            Property(205),
            Property(207),
            Property(204),
            Property(206),
            Property(203),
        ],
    },
    Definition {
        name: "border-inline-color",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'border-top-color'>{1,2}",
        longhands: &[Property(206), Property(203)],
    },
    Definition {
        name: "border-inline-end",
        is_inherited: false,
        initial: "See individual properties",
        syntax: "<line-width> || <line-style> || <color>",
        longhands: &[Property(205), Property(204), Property(203)],
    },
    Definition {
        name: "border-inline-end-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>{1,2} [ / <length-percentage [0,∞]>{1,2} ]?",
        longhands: &[Property(216), Property(196)],
    },
    Definition {
        name: "border-inline-start",
        is_inherited: false,
        initial: "See individual properties",
        syntax: "<line-width> || <line-style> || <color>",
        longhands: &[Property(208), Property(207), Property(206)],
    },
    Definition {
        name: "border-inline-start-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>{1,2} [ / <length-percentage [0,∞]>{1,2} ]?",
        longhands: &[Property(217), Property(197)],
    },
    Definition {
        name: "border-inline-style",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'border-top-style'>{1,2}",
        longhands: &[Property(207), Property(204)],
    },
    Definition {
        name: "border-inline-width",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'border-top-width'>{1,2}",
        longhands: &[Property(208), Property(205)],
    },
    Definition {
        name: "border-left",
        is_inherited: false,
        initial: "See individual properties",
        syntax: "<line-width> || <line-style> || <color>",
        longhands: &[Property(211), Property(210), Property(209)],
    },
    Definition {
        name: "border-left-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>{1,2} [ / <length-percentage [0,∞]>{1,2} ]?",
        longhands: &[Property(219), Property(192)],
    },
    Definition {
        name: "border-radius",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<length-percentage [0,∞]>{1,4} [ / <length-percentage [0,∞]>{1,4} ]?",
        longhands: &[Property(219), Property(220), Property(193), Property(192)],
    },
    Definition {
        name: "border-right",
        is_inherited: false,
        initial: "See individual properties",
        syntax: "<line-width> || <line-style> || <color>",
        longhands: &[Property(214), Property(213), Property(212)],
    },
    Definition {
        name: "border-right-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>{1,2} [ / <length-percentage [0,∞]>{1,2} ]?",
        longhands: &[Property(220), Property(193)],
    },
    Definition {
        name: "border-style",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'border-top-style'>{1,4}",
        longhands: &[Property(221), Property(213), Property(194), Property(210)],
    },
    Definition {
        name: "border-top",
        is_inherited: false,
        initial: "See individual properties",
        syntax: "<line-width> || <line-style> || <color>",
        longhands: &[Property(222), Property(221), Property(218)],
    },
    Definition {
        name: "border-top-radius",
        is_inherited: false,
        initial: "0",
        syntax: "<length-percentage [0,∞]>{1,2} [ / <length-percentage [0,∞]>{1,2} ]?",
        longhands: &[Property(219), Property(220)],
    },
    Definition {
        name: "border-width",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'border-top-width'>{1,4}",
        longhands: &[Property(222), Property(214), Property(195), Property(211)],
    },
    Definition {
        name: "color-adjust",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'print-color-adjust'>",
        longhands: &[Property(70)],
    },
    Definition {
        name: "column-rule",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<gap-rule-list> | <gap-auto-rule-list>",
        longhands: &[Property(358), Property(356), Property(351)],
    },
    Definition {
        name: "column-rule-inset",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-inset-cap'> [ / <'column-rule-inset-junction'> ]?",
        longhands: &[Property(353), Property(352), Property(355), Property(354)],
    },
    Definition {
        name: "column-rule-inset-cap",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<inset-value> <inset-value>?",
        longhands: &[Property(353), Property(352)],
    },
    Definition {
        name: "column-rule-inset-end",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<inset-value>",
        longhands: &[Property(352), Property(354)],
    },
    Definition {
        name: "column-rule-inset-junction",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<inset-value> <inset-value>?",
        longhands: &[Property(355), Property(354)],
    },
    Definition {
        name: "column-rule-inset-start",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<inset-value>",
        longhands: &[Property(353), Property(355)],
    },
    Definition {
        name: "columns",
        is_inherited: false,
        initial: "auto",
        syntax: "[ <'column-width'> || <'column-count'> ] [ / <'column-height'> ]?",
        longhands: &[Property(360), Property(347), Property(349), Property(361)],
    },
    Definition {
        name: "contain-intrinsic-size",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "[ auto? [ none | <length [0,∞]> ] ]{1,2}",
        longhands: &[Property(138), Property(136)],
    },
    Definition {
        name: "container",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'container-name'> [ / <'container-type'> ]?",
        longhands: &[Property(139), Property(140)],
    },
    Definition {
        name: "corner",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-shape'> || <'border-radius'>",
        longhands: &[
            Property(371),
            Property(372),
            Property(366),
            Property(365),
            Property(219),
            Property(220),
            Property(193),
            Property(192),
        ],
    },
    Definition {
        name: "corner-block-end",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-shape'> || <'border-top-radius'>",
        longhands: &[Property(368), Property(367), Property(197), Property(196)],
    },
    Definition {
        name: "corner-block-end-shape",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'corner-top-left-shape'>{1,2}",
        longhands: &[Property(368), Property(367)],
    },
    Definition {
        name: "corner-block-start",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-shape'> || <'border-top-radius'>",
        longhands: &[Property(370), Property(369), Property(217), Property(216)],
    },
    Definition {
        name: "corner-block-start-shape",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'corner-top-left-shape'>{1,2}",
        longhands: &[Property(370), Property(369)],
    },
    Definition {
        name: "corner-bottom",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-shape'> || <'border-top-radius'>",
        longhands: &[Property(365), Property(366), Property(192), Property(193)],
    },
    Definition {
        name: "corner-bottom-left",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-left-shape'> || <'border-top-left-radius'>",
        longhands: &[Property(365), Property(192)],
    },
    Definition {
        name: "corner-bottom-right",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-left-shape'> || <'border-top-left-radius'>",
        longhands: &[Property(366), Property(193)],
    },
    Definition {
        name: "corner-bottom-shape",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'corner-top-left-shape'>{1,2}",
        longhands: &[Property(365), Property(366)],
    },
    Definition {
        name: "corner-end-end",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-left-shape'> || <'border-top-left-radius'>",
        longhands: &[Property(367), Property(196)],
    },
    Definition {
        name: "corner-end-start",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-left-shape'> || <'border-top-left-radius'>",
        longhands: &[Property(368), Property(197)],
    },
    Definition {
        name: "corner-inline-end",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-shape'> || <'border-top-radius'>",
        longhands: &[Property(369), Property(367), Property(216), Property(196)],
    },
    Definition {
        name: "corner-inline-end-shape",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'corner-top-left-shape'>{1,2}",
        longhands: &[Property(369), Property(367)],
    },
    Definition {
        name: "corner-inline-start",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-shape'> || <'border-top-radius'>",
        longhands: &[Property(370), Property(368), Property(217), Property(197)],
    },
    Definition {
        name: "corner-inline-start-shape",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'corner-top-left-shape'>{1,2}",
        longhands: &[Property(370), Property(368)],
    },
    Definition {
        name: "corner-left",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-shape'> || <'border-top-radius'>",
        longhands: &[Property(371), Property(365), Property(219), Property(192)],
    },
    Definition {
        name: "corner-left-shape",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'corner-top-left-shape'>{1,2}",
        longhands: &[Property(371), Property(365)],
    },
    Definition {
        name: "corner-right",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-shape'> || <'border-top-radius'>",
        longhands: &[Property(372), Property(366), Property(220), Property(193)],
    },
    Definition {
        name: "corner-right-shape",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'corner-top-left-shape'>{1,2}",
        longhands: &[Property(372), Property(366)],
    },
    Definition {
        name: "corner-shape",
        is_inherited: false,
        initial: "round",
        syntax: "<'corner-top-left-shape'>{1,4}",
        longhands: &[Property(371), Property(372), Property(366), Property(365)],
    },
    Definition {
        name: "corner-start-end",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-left-shape'> || <'border-top-left-radius'>",
        longhands: &[Property(369), Property(216)],
    },
    Definition {
        name: "corner-start-start",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-left-shape'> || <'border-top-left-radius'>",
        longhands: &[Property(370), Property(217)],
    },
    Definition {
        name: "corner-top",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-shape'> || <'border-top-radius'>",
        longhands: &[Property(371), Property(372), Property(219), Property(220)],
    },
    Definition {
        name: "corner-top-left",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-left-shape'> || <'border-top-left-radius'>",
        longhands: &[Property(371), Property(219)],
    },
    Definition {
        name: "corner-top-right",
        is_inherited: false,
        initial: "0",
        syntax: "<'corner-top-left-shape'> || <'border-top-left-radius'>",
        longhands: &[Property(372), Property(220)],
    },
    Definition {
        name: "corner-top-shape",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'corner-top-left-shape'>{1,2}",
        longhands: &[Property(371), Property(372)],
    },
    Definition {
        name: "flex",
        is_inherited: false,
        initial: "0 1 auto",
        syntax: "none | [ <'flex-grow'> <'flex-shrink'>? || <'flex-basis'> ]",
        longhands: &[Property(248), Property(250), Property(246)],
    },
    Definition {
        name: "flex-flow",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'flex-direction'> || <'flex-wrap'>",
        longhands: &[Property(247), Property(251)],
    },
    Definition {
        name: "font",
        is_inherited: true,
        initial: "see individual properties",
        syntax: "[ [ <'font-style'> || <font-variant-css2> || <'font-weight'> || <font-width-css3> ]? <'font-size'> [ / <'line-height'> ]? <'font-family'># ] | <system-font-family-name>",
        longhands: &[
            Property(12),
            Property(21),
            Property(18),
            Property(17),
            Property(22),
            Property(19),
            Property(23),
            Property(20),
            Property(25),
            Property(26),
            Property(10),
            Property(27),
            Property(4),
            Property(5),
            Property(6),
            Property(8),
            Property(11),
            Property(24),
            Property(7),
        ],
    },
    Definition {
        name: "font-synthesis",
        is_inherited: true,
        initial: "weight style small-caps position",
        syntax: "none | [ weight || [ style | oblique-only ] || small-caps || position ]",
        longhands: &[Property(16), Property(15), Property(14)],
    },
    Definition {
        name: "font-variant",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | none | [ [ <common-lig-values> || <discretionary-lig-values> || <historical-lig-values> || <contextual-alt-values> ] || [ small-caps | all-small-caps | petite-caps | all-petite-caps | unicase | titling-caps ] || [ stylistic(<font-feature-value-name>) || historical-forms || styleset(<font-feature-value-name>#) || character-variant(<font-feature-value-name>#) || swash(<font-feature-value-name>) || ornaments(<font-feature-value-name>) || annotation(<font-feature-value-name>) ] || [ <numeric-figure-values> || <numeric-spacing-values> || <numeric-fraction-values> || ordinal || slashed-zero ] || [ <east-asian-variant-values> || <east-asian-width-values> || ruby ] || [ sub | super ] || [ text | emoji | unicode ] ]",
        longhands: &[
            Property(21),
            Property(18),
            Property(17),
            Property(22),
            Property(19),
            Property(23),
            Property(20),
        ],
    },
    Definition {
        name: "gap",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'row-gap'> <'column-gap'>?",
        longhands: &[Property(266), Property(245)],
    },
    Definition {
        name: "grid",
        is_inherited: false,
        initial: "none",
        syntax: "<'grid-template'> | <'grid-template-rows'> / [ auto-flow && dense? ] <'grid-auto-columns'>? | [ auto-flow && dense? ] <'grid-auto-rows'>? / <'grid-template-columns'>",
        longhands: &[
            Property(261),
            Property(260),
            Property(259),
            Property(254),
            Property(252),
            Property(253),
        ],
    },
    Definition {
        name: "grid-area",
        is_inherited: false,
        initial: "auto",
        syntax: "<grid-line> [ / <grid-line> ]{0,3}",
        longhands: &[Property(258), Property(256), Property(257), Property(255)],
    },
    Definition {
        name: "grid-column",
        is_inherited: false,
        initial: "auto",
        syntax: "<grid-line> [ / <grid-line> ]?",
        longhands: &[Property(256), Property(255)],
    },
    Definition {
        name: "grid-row",
        is_inherited: false,
        initial: "auto",
        syntax: "<grid-line> [ / <grid-line> ]?",
        longhands: &[Property(258), Property(257)],
    },
    Definition {
        name: "grid-template",
        is_inherited: false,
        initial: "none",
        syntax: "none | [ <'grid-template-rows'> / <'grid-template-columns'> ] | [ <line-names>? <string> <track-size>? <line-names>? ]+ [ / <explicit-track-list> ]?",
        longhands: &[Property(261), Property(260), Property(259)],
    },
    Definition {
        name: "inset",
        is_inherited: false,
        initial: "auto",
        syntax: "<'top'>{1,4} | <'top'>{1,4} / <'inset-back'> <'inset-front'>?",
        longhands: &[Property(164), Property(163), Property(131), Property(149)],
    },
    Definition {
        name: "inset-block",
        is_inherited: false,
        initial: "auto",
        syntax: "<'top'>{1,2}",
        longhands: &[Property(146), Property(145)],
    },
    Definition {
        name: "inset-inline",
        is_inherited: false,
        initial: "auto",
        syntax: "<'top'>{1,2}",
        longhands: &[Property(148), Property(147)],
    },
    Definition {
        name: "line-clamp",
        is_inherited: false,
        initial: "none",
        syntax: "none | [ <integer [1,∞]> || auto || [ no-ellipsis | ellipsis | <string> ] ] -webkit-legacy?",
        longhands: &[Property(153), Property(41), Property(364)],
    },
    Definition {
        name: "list-style",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'list-style-position'> || <'list-style-image'> || <'list-style-type'>",
        longhands: &[Property(65), Property(64), Property(66)],
    },
    Definition {
        name: "margin",
        is_inherited: false,
        initial: "0",
        syntax: "<'margin-top'>{1,4}",
        longhands: &[Property(175), Property(174), Property(170), Property(173)],
    },
    Definition {
        name: "margin-block",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'margin-top'>{1,2}",
        longhands: &[Property(169), Property(168)],
    },
    Definition {
        name: "margin-inline",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'margin-top'>{1,2}",
        longhands: &[Property(172), Property(171)],
    },
    Definition {
        name: "marker",
        is_inherited: true,
        initial: "not defined for shorthand properties",
        syntax: "none | <marker-ref>",
        longhands: &[Property(117), Property(116), Property(115)],
    },
    Definition {
        name: "mask",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<mask-layer>#",
        longhands: &[
            Property(281),
            Property(284),
            Property(286),
            Property(285),
            Property(283),
            Property(279),
            Property(280),
            Property(282),
        ],
    },
    Definition {
        name: "mask-border",
        is_inherited: false,
        initial: "See individual properties",
        syntax: "<'mask-border-source'> || <'mask-border-slice'> [ / <'mask-border-width'>? [ / <'mask-border-outset'> ]? ]? || <'mask-border-repeat'> || <'mask-border-mode'>",
        longhands: &[
            Property(277),
            Property(276),
            Property(278),
            Property(274),
            Property(275),
            Property(273),
        ],
    },
    Definition {
        name: "offset",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "[ <'offset-position'>? [ <'offset-path'> [ <'offset-distance'> || <'offset-rotate'> ]? ]? ]! [ / <'offset-anchor'> ]?",
        longhands: &[
            Property(295),
            Property(294),
            Property(293),
            Property(296),
            Property(292),
        ],
    },
    Definition {
        name: "outline",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'outline-width'> || <'outline-style'> || <'outline-color'>",
        longhands: &[Property(386), Property(388), Property(389)],
    },
    Definition {
        name: "overflow",
        is_inherited: false,
        initial: "",
        syntax: "[ visible | hidden | clip | scroll | auto | overlay ]{1,2}",
        longhands: &[Property(160), Property(161)],
    },
    Definition {
        name: "overscroll-behavior",
        is_inherited: false,
        initial: "auto",
        syntax: "[ auto | contain | none | chain ]{1,2}",
        longhands: &[Property(397), Property(398)],
    },
    Definition {
        name: "padding",
        is_inherited: false,
        initial: "0",
        syntax: "<'padding-top'>{1,4}",
        longhands: &[Property(184), Property(183), Property(179), Property(182)],
    },
    Definition {
        name: "padding-block",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'padding-top'>{1,2}",
        longhands: &[Property(178), Property(177)],
    },
    Definition {
        name: "padding-inline",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'padding-top'>{1,2}",
        longhands: &[Property(181), Property(180)],
    },
    Definition {
        name: "page-break-after",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | always | avoid | left | right",
        longhands: &[Property(343)],
    },
    Definition {
        name: "page-break-before",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | always | avoid | left | right",
        longhands: &[Property(344)],
    },
    Definition {
        name: "page-break-inside",
        is_inherited: false,
        initial: "auto",
        syntax: "auto | avoid",
        longhands: &[Property(345)],
    },
    Definition {
        name: "place-content",
        is_inherited: false,
        initial: "normal",
        syntax: "<'align-content'> <'justify-content'>?",
        longhands: &[Property(242), Property(262)],
    },
    Definition {
        name: "place-items",
        is_inherited: false,
        initial: "",
        syntax: "<'align-items'> <'justify-items'>?",
        longhands: &[Property(243), Property(263)],
    },
    Definition {
        name: "place-self",
        is_inherited: false,
        initial: "",
        syntax: "<'align-self'> <'justify-self'>?",
        longhands: &[Property(244), Property(264)],
    },
    Definition {
        name: "position-try",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'position-try-order'>? <'position-try-fallbacks'>",
        longhands: &[Property(403), Property(402)],
    },
    Definition {
        name: "row-rule",
        is_inherited: false,
        initial: "",
        syntax: "<line-width> || <line-style> || <color>",
        longhands: &[Property(415), Property(413), Property(408)],
    },
    Definition {
        name: "row-rule-inset",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-inset-cap'> [ / <'column-rule-inset-junction'> ]?",
        longhands: &[Property(410), Property(409), Property(412), Property(411)],
    },
    Definition {
        name: "row-rule-inset-cap",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<inset-value> <inset-value>?",
        longhands: &[Property(410), Property(409)],
    },
    Definition {
        name: "row-rule-inset-end",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<inset-value>",
        longhands: &[Property(409), Property(411)],
    },
    Definition {
        name: "row-rule-inset-junction",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<inset-value> <inset-value>?",
        longhands: &[Property(412), Property(411)],
    },
    Definition {
        name: "row-rule-inset-start",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<inset-value>",
        longhands: &[Property(410), Property(412)],
    },
    Definition {
        name: "rule",
        is_inherited: false,
        initial: "",
        syntax: "<line-width> || <line-style> || <color>",
        longhands: &[
            Property(358),
            Property(356),
            Property(351),
            Property(415),
            Property(413),
            Property(408),
        ],
    },
    Definition {
        name: "rule-break",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-break'>",
        longhands: &[Property(350), Property(407)],
    },
    Definition {
        name: "rule-color",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-color'>",
        longhands: &[Property(351), Property(408)],
    },
    Definition {
        name: "rule-inset",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-inset'>",
        longhands: &[
            Property(353),
            Property(352),
            Property(355),
            Property(354),
            Property(410),
            Property(409),
            Property(412),
            Property(411),
        ],
    },
    Definition {
        name: "rule-inset-cap",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-inset-cap'>",
        longhands: &[Property(353), Property(352), Property(410), Property(409)],
    },
    Definition {
        name: "rule-inset-end",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-inset-end'>",
        longhands: &[Property(352), Property(354), Property(409), Property(411)],
    },
    Definition {
        name: "rule-inset-junction",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-inset-junction'>",
        longhands: &[Property(355), Property(354), Property(412), Property(411)],
    },
    Definition {
        name: "rule-inset-start",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-inset-start'>",
        longhands: &[Property(353), Property(355), Property(410), Property(412)],
    },
    Definition {
        name: "rule-style",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-style'>",
        longhands: &[Property(356), Property(413)],
    },
    Definition {
        name: "rule-visibility-items",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-visibility-items'>",
        longhands: &[Property(357), Property(414)],
    },
    Definition {
        name: "rule-width",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'column-rule-width'>",
        longhands: &[Property(358), Property(415)],
    },
    Definition {
        name: "scroll-margin",
        is_inherited: false,
        initial: "0",
        syntax: "<length>{1,4}",
        longhands: &[Property(428), Property(427), Property(423), Property(426)],
    },
    Definition {
        name: "scroll-margin-block",
        is_inherited: false,
        initial: "0",
        syntax: "<length>{1,2}",
        longhands: &[Property(422), Property(421)],
    },
    Definition {
        name: "scroll-margin-inline",
        is_inherited: false,
        initial: "0",
        syntax: "<length>{1,2}",
        longhands: &[Property(425), Property(424)],
    },
    Definition {
        name: "scroll-padding",
        is_inherited: false,
        initial: "auto",
        syntax: "[ auto | <length-percentage [0,∞]> ]{1,4}",
        longhands: &[Property(437), Property(436), Property(432), Property(435)],
    },
    Definition {
        name: "scroll-padding-block",
        is_inherited: false,
        initial: "auto",
        syntax: "[ auto | <length-percentage [0,∞]> ]{1,2}",
        longhands: &[Property(431), Property(430)],
    },
    Definition {
        name: "scroll-padding-inline",
        is_inherited: false,
        initial: "auto",
        syntax: "[ auto | <length-percentage [0,∞]> ]{1,2}",
        longhands: &[Property(434), Property(433)],
    },
    Definition {
        name: "scroll-timeline",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "[ <'scroll-timeline-name'> <'scroll-timeline-axis'>? ]#",
        longhands: &[Property(320), Property(319)],
    },
    Definition {
        name: "text-box",
        is_inherited: false,
        initial: "normal",
        syntax: "normal | <'text-box-trim'> || <'text-box-edge'>",
        longhands: &[Property(451), Property(83)],
    },
    Definition {
        name: "text-decoration",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'text-decoration-line'> || <'text-decoration-thickness'> || <'text-decoration-style'> || <'text-decoration-color'>",
        longhands: &[Property(454), Property(456), Property(455), Property(452)],
    },
    Definition {
        name: "text-emphasis",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<'text-emphasis-style'> || <'text-emphasis-color'>",
        longhands: &[Property(89), Property(87)],
    },
    Definition {
        name: "text-spacing",
        is_inherited: true,
        initial: "normal",
        syntax: "none | auto | <'text-spacing-trim'> || <'text-autospace'>",
        longhands: &[Property(96), Property(81)],
    },
    Definition {
        name: "text-wrap",
        is_inherited: false,
        initial: "wrap",
        syntax: "<'text-wrap-mode'> || <'text-wrap-style'>",
        longhands: &[Property(100), Property(101)],
    },
    Definition {
        name: "transition",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "<single-transition>#",
        longhands: &[
            Property(325),
            Property(324),
            Property(326),
            Property(323),
            Property(322),
        ],
    },
    Definition {
        name: "view-timeline",
        is_inherited: false,
        initial: "see individual properties",
        syntax: "[ <'view-timeline-name'> [ <'view-timeline-axis'> || <'view-timeline-inset'> ]? ]#",
        longhands: &[Property(329), Property(327), Property(328)],
    },
    Definition {
        name: "white-space",
        is_inherited: true,
        initial: "normal",
        syntax: "normal | pre | pre-wrap | pre-line | nowrap | break-spaces | <'white-space-collapse'> || <'text-wrap-mode'> || <'white-space-trim'>",
        longhands: &[Property(103), Property(100), Property(463)],
    },
];

/// Other names of properties.
pub static ALIASES: [(&str, Property); 66] = [
    ("-webkit-user-select", Property(461)),
    ("text-align-all", Property(79)),
    ("-webkit-align-content", Property(242)),
    ("-webkit-align-items", Property(243)),
    ("-webkit-align-self", Property(244)),
    ("-webkit-animation", Property(471)),
    ("-webkit-animation-delay", Property(308)),
    ("-webkit-animation-direction", Property(309)),
    ("-webkit-animation-duration", Property(310)),
    ("-webkit-animation-fill-mode", Property(311)),
    ("-webkit-animation-iteration-count", Property(312)),
    ("-webkit-animation-name", Property(313)),
    ("-webkit-animation-play-state", Property(314)),
    ("-webkit-animation-timing-function", Property(318)),
    ("-webkit-appearance", Property(339)),
    ("-webkit-backface-visibility", Property(268)),
    ("-webkit-background-clip", Property(225)),
    ("-webkit-background-origin", Property(228)),
    ("-webkit-background-size", Property(234)),
    ("-webkit-border-bottom-left-radius", Property(192)),
    ("-webkit-border-bottom-right-radius", Property(193)),
    ("-webkit-border-radius", Property(498)),
    ("-webkit-border-top-left-radius", Property(219)),
    ("-webkit-border-top-right-radius", Property(220)),
    ("-webkit-box-shadow", Property(342)),
    ("-webkit-box-sizing", Property(132)),
    ("-webkit-filter", Property(271)),
    ("-webkit-flex", Property(541)),
    ("-webkit-flex-basis", Property(246)),
    ("-webkit-flex-direction", Property(247)),
    ("-webkit-flex-flow", Property(542)),
    ("-webkit-flex-grow", Property(248)),
    ("-webkit-flex-shrink", Property(250)),
    ("-webkit-flex-wrap", Property(251)),
    ("-webkit-justify-content", Property(262)),
    ("-webkit-mask", Property(561)),
    ("-webkit-mask-box-image", Property(562)),
    ("-webkit-mask-box-image-outset", Property(274)),
    ("-webkit-mask-box-image-repeat", Property(275)),
    ("-webkit-mask-box-image-slice", Property(276)),
    ("-webkit-mask-box-image-source", Property(277)),
    ("-webkit-mask-box-image-width", Property(278)),
    ("-webkit-mask-clip", Property(279)),
    ("-webkit-mask-composite", Property(280)),
    ("-webkit-mask-image", Property(281)),
    ("-webkit-mask-origin", Property(283)),
    ("-webkit-mask-position", Property(284)),
    ("-webkit-mask-repeat", Property(285)),
    ("-webkit-mask-size", Property(286)),
    ("-webkit-order", Property(265)),
    ("-webkit-perspective", Property(297)),
    ("-webkit-perspective-origin", Property(298)),
    ("-webkit-text-size-adjust", Property(95)),
    ("-webkit-transform", Property(301)),
    ("-webkit-transform-origin", Property(303)),
    ("-webkit-transform-style", Property(304)),
    ("-webkit-transition", Property(606)),
    ("-webkit-transition-delay", Property(323)),
    ("-webkit-transition-duration", Property(324)),
    ("-webkit-transition-property", Property(325)),
    ("-webkit-transition-timing-function", Property(326)),
    ("font-stretch", Property(26)),
    ("grid-column-gap", Property(245)),
    ("grid-gap", Property(546)),
    ("grid-row-gap", Property(266)),
    ("word-wrap", Property(68)),
];

/// Properties that depend on the direction of text: which side they are and what they stand for.
pub static LOGICAL: [(Property, u8, [Property; 4]); 52] = [
    (
        Property(130),
        4,
        [Property(166), Property(143), Property(166), Property(143)],
    ),
    (
        Property(135),
        4,
        [Property(138), Property(136), Property(138), Property(136)],
    ),
    (
        Property(137),
        5,
        [Property(138), Property(136), Property(138), Property(136)],
    ),
    (
        Property(144),
        5,
        [Property(166), Property(143), Property(166), Property(143)],
    ),
    (
        Property(145),
        1,
        [Property(164), Property(163), Property(131), Property(149)],
    ),
    (
        Property(146),
        0,
        [Property(164), Property(163), Property(131), Property(149)],
    ),
    (
        Property(147),
        3,
        [Property(164), Property(163), Property(131), Property(149)],
    ),
    (
        Property(148),
        2,
        [Property(164), Property(163), Property(131), Property(149)],
    ),
    (
        Property(150),
        4,
        [Property(154), Property(151), Property(154), Property(151)],
    ),
    (
        Property(152),
        5,
        [Property(154), Property(151), Property(154), Property(151)],
    ),
    (
        Property(155),
        4,
        [Property(158), Property(156), Property(158), Property(156)],
    ),
    (
        Property(157),
        5,
        [Property(158), Property(156), Property(158), Property(156)],
    ),
    (
        Property(168),
        1,
        [Property(175), Property(174), Property(170), Property(173)],
    ),
    (
        Property(169),
        0,
        [Property(175), Property(174), Property(170), Property(173)],
    ),
    (
        Property(171),
        3,
        [Property(175), Property(174), Property(170), Property(173)],
    ),
    (
        Property(172),
        2,
        [Property(175), Property(174), Property(170), Property(173)],
    ),
    (
        Property(177),
        1,
        [Property(184), Property(183), Property(179), Property(182)],
    ),
    (
        Property(178),
        0,
        [Property(184), Property(183), Property(179), Property(182)],
    ),
    (
        Property(180),
        3,
        [Property(184), Property(183), Property(179), Property(182)],
    ),
    (
        Property(181),
        2,
        [Property(184), Property(183), Property(179), Property(182)],
    ),
    (
        Property(185),
        1,
        [Property(218), Property(212), Property(191), Property(209)],
    ),
    (
        Property(186),
        1,
        [Property(221), Property(213), Property(194), Property(210)],
    ),
    (
        Property(187),
        1,
        [Property(222), Property(214), Property(195), Property(211)],
    ),
    (
        Property(188),
        0,
        [Property(218), Property(212), Property(191), Property(209)],
    ),
    (
        Property(189),
        0,
        [Property(221), Property(213), Property(194), Property(210)],
    ),
    (
        Property(190),
        0,
        [Property(222), Property(214), Property(195), Property(211)],
    ),
    (
        Property(196),
        9,
        [Property(219), Property(220), Property(193), Property(192)],
    ),
    (
        Property(197),
        8,
        [Property(219), Property(220), Property(193), Property(192)],
    ),
    (
        Property(203),
        3,
        [Property(218), Property(212), Property(191), Property(209)],
    ),
    (
        Property(204),
        3,
        [Property(221), Property(213), Property(194), Property(210)],
    ),
    (
        Property(205),
        3,
        [Property(222), Property(214), Property(195), Property(211)],
    ),
    (
        Property(206),
        2,
        [Property(218), Property(212), Property(191), Property(209)],
    ),
    (
        Property(207),
        2,
        [Property(221), Property(213), Property(194), Property(210)],
    ),
    (
        Property(208),
        2,
        [Property(222), Property(214), Property(195), Property(211)],
    ),
    (
        Property(216),
        7,
        [Property(219), Property(220), Property(193), Property(192)],
    ),
    (
        Property(217),
        6,
        [Property(219), Property(220), Property(193), Property(192)],
    ),
    (
        Property(367),
        9,
        [Property(371), Property(372), Property(366), Property(365)],
    ),
    (
        Property(368),
        8,
        [Property(371), Property(372), Property(366), Property(365)],
    ),
    (
        Property(369),
        7,
        [Property(371), Property(372), Property(366), Property(365)],
    ),
    (
        Property(370),
        6,
        [Property(371), Property(372), Property(366), Property(365)],
    ),
    (
        Property(391),
        4,
        [Property(160), Property(161), Property(160), Property(161)],
    ),
    (
        Property(393),
        5,
        [Property(160), Property(161), Property(160), Property(161)],
    ),
    (
        Property(395),
        4,
        [Property(397), Property(398), Property(397), Property(398)],
    ),
    (
        Property(396),
        5,
        [Property(397), Property(398), Property(397), Property(398)],
    ),
    (
        Property(421),
        1,
        [Property(428), Property(427), Property(423), Property(426)],
    ),
    (
        Property(422),
        0,
        [Property(428), Property(427), Property(423), Property(426)],
    ),
    (
        Property(424),
        3,
        [Property(428), Property(427), Property(423), Property(426)],
    ),
    (
        Property(425),
        2,
        [Property(428), Property(427), Property(423), Property(426)],
    ),
    (
        Property(430),
        1,
        [Property(437), Property(436), Property(432), Property(435)],
    ),
    (
        Property(431),
        0,
        [Property(437), Property(436), Property(432), Property(435)],
    ),
    (
        Property(433),
        3,
        [Property(437), Property(436), Property(432), Property(435)],
    ),
    (
        Property(434),
        2,
        [Property(437), Property(436), Property(432), Property(435)],
    ),
];

/// The definitions of types.
pub static TYPES: [(&str, &str); 236] = [
    (
        "absolute-size",
        "[ xx-small | x-small | small | medium | large | x-large | xx-large | xxx-large ]",
    ),
    ("alpha-value", "<number> | <percentage>"),
    (
        "alt-text",
        "[ <string> | <counter()> | <counters()> | <attr()> ]+",
    ),
    (
        "anchor()",
        "anchor( <anchor-name>? && <anchor-side>, <length-percentage>? )",
    ),
    ("anchor-name", "<dashed-ident>"),
    (
        "anchor-side",
        "inside | outside | top | left | right | bottom | start | end | self-start | self-end | <percentage> | center",
    ),
    (
        "anchor-size",
        "width | height | block | inline | self-block | self-inline",
    ),
    (
        "anchor-size()",
        "anchor-size( [ <anchor-name> || <anchor-size> ]? , <length-percentage>? )",
    ),
    ("angle-percentage", "[ <angle> | <percentage> ]"),
    ("angular-color-hint", "<angle-percentage> | <zero>"),
    ("angular-color-stop", "<color> <color-stop-angle>?"),
    (
        "angular-color-stop-list",
        "<angular-color-stop> , [ <angular-color-hint>? , <angular-color-stop> ]#?",
    ),
    (
        "animateable-feature",
        "scroll-position | contents | <custom-ident>",
    ),
    (
        "arc-command",
        "arc <command-end-point> [ [ of <length-percentage>{1,2} ] && <arc-sweep>? && <arc-size>? && [rotate <angle>]? ]",
    ),
    ("arc-size", "large | small"),
    ("arc-sweep", "cw | ccw"),
    ("attachment", "scroll | fixed | local"),
    ("attr()", "attr( <declaration-value> )"),
    (
        "auto-repeat",
        "repeat( [ auto-fill | auto-fit ] , [ <line-names>? <track-size> ]+ <line-names>? )",
    ),
    (
        "auto-track-list",
        "[ <line-names>? [ <fixed-size> | <fixed-repeat> ] ]* <line-names>? <auto-repeat> [ <line-names>? [ <fixed-size> | <fixed-repeat> ] ]* <line-names>?",
    ),
    ("axis", "block | inline | x | y"),
    ("baseline-position", "[ first | last ]? baseline"),
    (
        "basic-shape",
        "<basic-shape-rect> | <circle()> | <ellipse()> | <polygon()> | <path()> | <shape()>",
    ),
    ("basic-shape-rect", "<inset()> | <rect()> | <xywh()>"),
    ("bg-clip", "<visual-box> | [ border-area || text ]"),
    ("bg-image", "<image> | none"),
    (
        "bg-layer",
        "<bg-image> || <bg-position> [ / <bg-size> ]? || <repeat-style> || <attachment> || <visual-box> || <bg-clip>",
    ),
    (
        "bg-size",
        "[ <length-percentage [0,∞]> | auto ]{1,2} | cover | contain",
    ),
    (
        "blend-mode",
        "normal | darken | multiply | color-burn | lighten | screen | color-dodge | overlay | soft-light | hard-light | difference | exclusion | hue | saturation | color | luminosity",
    ),
    ("blur()", "blur( <length>? )"),
    (
        "border-radius",
        "<slash-separated-border-radius-syntax> | <legacy-border-radius-syntax>",
    ),
    (
        "box-size",
        "<length-percentage [0,∞]> | stretch | stretch( <length-percentage [0,∞]> ) | -webkit-fill-available | min-content | max-content | fit-content | fit-content( <length-percentage [0,∞]> ) | <calc-size()>",
    ),
    ("brightness()", "brightness( [ <number> | <percentage> ]? )"),
    (
        "calc-size()",
        "calc-size( [ auto | min-content | max-content | fit-content | stretch | any | <length-percentage> | content ] , <declaration-value> )",
    ),
    ("cf-image", "[ <image> | <color> ] && <percentage [0,100]>?"),
    (
        "circle()",
        "circle( [ <radial-extent> | <length-percentage [0,∞]> ]? [ at <position> ]? )",
    ),
    (
        "clip-rect()",
        "rect( [ <length> | auto ]#{4} | [ <length> | auto ]{4} )",
    ),
    (
        "color-interpolation-method",
        "in [ <rectangular-color-space> | <polar-color-space> <hue-interpolation-method>? | <custom-color-space> ]",
    ),
    ("color-stop-angle", "[ <angle-percentage> | <zero> ]{1,2}"),
    ("color-stop-length", "<length-percentage>{1,2}"),
    (
        "color-stop-list",
        "<linear-color-stop> , [ <linear-color-hint>? , <linear-color-stop> ]#?",
    ),
    (
        "command-end-point",
        "[ to <position> | by <coordinate-pair> ]",
    ),
    (
        "common-lig-values",
        "[ common-ligatures | no-common-ligatures ]",
    ),
    (
        "compat-auto",
        "searchfield | textarea | checkbox | radio | menulist | listbox | meter | progress-bar | button",
    ),
    ("compat-special", "textfield | menulist-button"),
    (
        "compositing-operator",
        "add | subtract | intersect | exclude",
    ),
    (
        "conic-gradient()",
        "conic-gradient( [ <conic-gradient-syntax> ] )",
    ),
    (
        "conic-gradient-syntax",
        "[ [ [ from [ <angle> | <zero> ] ]? [ at <position> ]? ] || <color-interpolation-method> ]? , <angular-color-stop-list>",
    ),
    (
        "content-distribution",
        "space-between | space-around | space-evenly | stretch",
    ),
    (
        "content-item",
        "<string> | <counter()> | <counters()> | <quote> | <attr()>",
    ),
    (
        "content-position",
        "center | start | end | flow-start | flow-end | flex-start | flex-end",
    ),
    ("contextual-alt-values", "[ contextual | no-contextual ]"),
    ("contrast()", "contrast( [ <number> | <percentage> ]? )"),
    ("control-point", "[ <position> | <relative-control-point> ]"),
    (
        "coord-box",
        "<visual-box> | fill-box | stroke-box | view-box",
    ),
    ("coordinate-pair", "<length-percentage>{2}"),
    (
        "corner-shape-value",
        "round | scoop | bevel | notch | square | squircle | <superellipse()>",
    ),
    ("counter()", "counter( <counter-name>, <counter-style>? )"),
    ("counter-name", "<custom-ident>"),
    ("counter-style", "<symbols()> | <custom-ident>"),
    (
        "counters()",
        "counters( <counter-name>, <string>, <counter-style>? )",
    ),
    (
        "cross-fade()",
        "cross-fade( <cf-image># ) | -webkit-cross-fade( <image> , <image> , <alpha-value> )",
    ),
    ("cursor-image", "[ <url> | <image-set()> ] <number>{2}?"),
    (
        "cursor-predefined",
        "auto | default | none | context-menu | help | pointer | progress | wait | cell | crosshair | text | vertical-text | alias | copy | move | no-drop | not-allowed | grab | grabbing | e-resize | n-resize | ne-resize | nw-resize | s-resize | se-resize | sw-resize | w-resize | ew-resize | ns-resize | nesw-resize | nwse-resize | col-resize | row-resize | all-scroll | zoom-in | zoom-out",
    ),
    (
        "curve-command",
        "curve [ [ to <position> with <control-point> [ / <control-point> ]? ] | [ by <coordinate-pair> with <relative-control-point> [ / <relative-control-point> ]? ] ]",
    ),
    ("custom-color-space", "<dashed-ident>"),
    ("dasharray", "[ [ <length-percentage> | <number> ]+ ]#"),
    (
        "discretionary-lig-values",
        "[ discretionary-ligatures | no-discretionary-ligatures ]",
    ),
    ("display-box", "contents | none"),
    (
        "display-inside",
        "flow | flow-root | table | flex | grid | grid-lanes | ruby",
    ),
    (
        "display-internal",
        "table-row-group | table-header-group | table-footer-group | table-row | table-cell | table-column-group | table-column | table-caption | ruby-base | ruby-text | ruby-base-container | ruby-text-container",
    ),
    (
        "display-legacy",
        "inline-block | inline-table | inline-flex | inline-grid | -webkit-box | -webkit-inline-box | -webkit-flex | -webkit-inline-flex",
    ),
    (
        "display-listitem",
        "<display-outside>? && [ flow | flow-root ]? && list-item",
    ),
    ("display-outside", "block | inline | run-in"),
    (
        "drop-shadow()",
        "drop-shadow( [ <color>? && <length>{2,3} ] )",
    ),
    (
        "dynamic-range-limit-mix()",
        "dynamic-range-limit-mix( [ <'dynamic-range-limit'> && <percentage [0,100]> ]# )",
    ),
    (
        "east-asian-variant-values",
        "[ jis78 | jis83 | jis90 | jis04 | simplified | traditional ]",
    ),
    (
        "east-asian-width-values",
        "[ full-width | proportional-width ]",
    ),
    (
        "ellipse()",
        "ellipse( [ <radial-extent> | <length-percentage [0,∞]> ]{0,2} [ at <position> ]? )",
    ),
    (
        "explicit-track-list",
        "[ <line-names>? <track-size> ]+ <line-names>?",
    ),
    (
        "feature-tag-value",
        "<opentype-tag> [ <integer [0,∞]> | on | off ]?",
    ),
    ("filter()", "filter( <image>, <filter-value-list> )"),
    (
        "filter-function",
        "<blur()> | <brightness()> | <contrast()> | <drop-shadow()> | <grayscale()> | <hue-rotate()> | <invert()> | <opacity()> | <sepia()> | <saturate()>",
    ),
    ("filter-value-list", "[ <filter-function> | <url> ]+"),
    (
        "final-bg-layer",
        "<bg-image> || <bg-position> [ / <bg-size> ]? || <repeat-style> || <attachment> || <visual-box> || <bg-clip> || <'background-color'>",
    ),
    ("fixed-breadth", "<length-percentage [0,∞]>"),
    (
        "fixed-repeat",
        "repeat( [ <integer [1,∞]> ] , [ <line-names>? <fixed-size> ]+ <line-names>? )",
    ),
    (
        "fixed-size",
        "<fixed-breadth> | minmax( <fixed-breadth> , <track-breadth> ) | minmax( <inflexible-breadth> , <fixed-breadth> )",
    ),
    ("font-family-name", "<string> | <custom-ident>+"),
    ("font-feature-value-name", "<ident>"),
    ("font-variant-css2", "normal | small-caps"),
    (
        "font-weight-absolute",
        "[ normal | bold | <number [1,1000]> ]",
    ),
    (
        "font-width-css3",
        "normal | ultra-condensed | extra-condensed | condensed | semi-condensed | semi-expanded | expanded | extra-expanded | ultra-expanded",
    ),
    ("gap-auto-repeat-rule", "repeat( auto , <gap-rule># )"),
    (
        "gap-auto-rule-list",
        "<gap-rule-or-repeat>#? , <gap-auto-repeat-rule> , <gap-rule-or-repeat>#?",
    ),
    ("gap-repeat-rule", "repeat( <integer [1,∞]> , <gap-rule># )"),
    ("gap-rule", "<line-width> || <line-style> || <color>"),
    ("gap-rule-list", "<gap-rule-or-repeat>#"),
    ("gap-rule-or-repeat", "<gap-rule> | <gap-repeat-rule>"),
    (
        "generic-font-complete",
        "serif | sans-serif | system-ui | cursive | fantasy | math | monospace",
    ),
    (
        "generic-font-family",
        "<generic-font-script-specific>| <generic-font-complete> | <generic-font-incomplete>",
    ),
    (
        "generic-font-incomplete",
        "ui-serif | ui-sans-serif | ui-monospace | ui-rounded",
    ),
    ("generic-font-script-specific", "fangsong"),
    (
        "geometry-box",
        "<shape-box> | fill-box | stroke-box | view-box",
    ),
    (
        "gradient",
        "<linear-gradient()> | <repeating-linear-gradient()> | <radial-gradient()> | <repeating-radial-gradient()> | <conic-gradient()> | <repeating-conic-gradient()>",
    ),
    ("grayscale()", "grayscale( [ <number> | <percentage> ]? )"),
    (
        "grid-line",
        "auto | <custom-ident> | [ [ <integer [-∞,-1]> | <integer [1,∞]> ] && <custom-ident>? ] | [ span && [ <integer [1,∞]> || <custom-ident> ] ]",
    ),
    (
        "historical-lig-values",
        "[ historical-ligatures | no-historical-ligatures ]",
    ),
    (
        "horizontal-line-command",
        "hline [ to [ <length-percentage> | left | center | right | x-start | x-end ] | by <length-percentage> ]",
    ),
    (
        "hue-interpolation-method",
        "[ shorter | longer | increasing | decreasing ] hue",
    ),
    ("hue-rotate()", "hue-rotate( [ <angle> | <zero> ]? )"),
    (
        "image",
        "<url> | <gradient> | <image-set()> | <image()> | <filter()> | <cross-fade()> | <light-dark-image>",
    ),
    (
        "image()",
        "image( <color> ) | image( [ <url> | <string> ] , <color> ) | image( <url> | <string> )",
    ),
    (
        "image-set()",
        "image-set( <image-set-option># ) | -webkit-image-set( <image-set-option># )",
    ),
    (
        "image-set-option",
        "[ <image> | <string> ] [ <resolution> || type( <string> ) ]?",
    ),
    (
        "inflexible-breadth",
        "<length-percentage [0,∞]> | min-content | max-content | auto",
    ),
    (
        "inset()",
        "inset( <length-percentage>{1,4} [ round <'border-radius'> ]? )",
    ),
    ("inset-value", "<length-percentage> | overlap-join"),
    ("invert()", "invert( [ <number> | <percentage> ]? )"),
    ("isolation-mode", "auto | isolate"),
    ("keyframes-name", "<custom-ident> | <string>"),
    (
        "legacy-border-radius-syntax",
        "<length-percentage [0,∞]>{1,2}",
    ),
    (
        "light-dark-image",
        "light-dark( [ <image> | none ] , [ <image> | none ] )",
    ),
    ("line-command", "line <command-end-point>"),
    ("line-name-list", "[ <line-names> | <name-repeat> ]+"),
    ("line-names", "'[' <custom-ident>* ']'"),
    (
        "line-style",
        "none | hidden | dotted | dashed | solid | double | groove | ridge | inset | outset",
    ),
    ("line-width", "<length [0,∞]> | thin | medium | thick"),
    ("linear-color-hint", "<length-percentage>"),
    ("linear-color-stop", "<color> <color-stop-length>?"),
    (
        "linear-gradient()",
        "linear-gradient( [ <linear-gradient-syntax> ] )",
    ),
    (
        "linear-gradient-syntax",
        "[ [ <angle> | <zero> | to <side-or-corner> ] || <color-interpolation-method> ]? , <color-stop-list>",
    ),
    ("marker-ref", "<url>"),
    (
        "mask-layer",
        "<mask-reference> || <position> [ / <bg-size> ]? || <repeat-style> || <geometry-box> || [ <geometry-box> | no-clip ] || <compositing-operator> || <masking-mode>",
    ),
    ("mask-reference", "none | <image> | <mask-source>"),
    ("mask-source", "<url>"),
    ("masking-mode", "alpha | luminance | match-source"),
    ("matrix()", "matrix( <number>#{6} )"),
    ("matrix3d()", "matrix3d( <number>#{16} )"),
    ("move-command", "move <command-end-point>"),
    (
        "name-repeat",
        "repeat( [ <integer [1,∞]> | auto-fill ], <line-names>+)",
    ),
    ("numeric-figure-values", "[ lining-nums | oldstyle-nums ]"),
    (
        "numeric-fraction-values",
        "[ diagonal-fractions | stacked-fractions ]",
    ),
    (
        "numeric-spacing-values",
        "[ proportional-nums | tabular-nums ]",
    ),
    ("offset-path", "<ray()> | <url> | <basic-shape>"),
    ("opacity()", "opacity( [ <number> | <percentage> ]? )"),
    ("opacity-value", "<number> | <percentage>"),
    ("opentype-tag", "<string>"),
    (
        "outline-line-style",
        "none | auto | dotted | dashed | solid | double | groove | ridge | inset | outset",
    ),
    ("overflow-position", "unsafe | safe"),
    (
        "page-size",
        "A5 | A4 | A3 | B5 | B4 | JIS-B5 | JIS-B4 | letter | legal | ledger",
    ),
    (
        "paint",
        "none | context-fill | context-stroke | <color> | <url> [ none | <color> ]?",
    ),
    ("palette-identifier", "<dashed-ident>"),
    (
        "palette-mix()",
        "palette-mix( <color-interpolation-method>? , [ <'font-palette'> && <percentage [0,100]>? ]# )",
    ),
    ("path()", "path( <'fill-rule'>? , <string> )"),
    ("perspective()", "perspective( [ <length [0,∞]> | none ] )"),
    ("polar-color-space", "hsl | hwb | lch | oklch"),
    (
        "polygon()",
        "polygon( <'fill-rule'>? [ round <length> ]? , [<length-percentage> <length-percentage>]# )",
    ),
    (
        "position-area",
        "[ [ left | center | right | span-left | span-right | x-start | x-end | span-x-start | span-x-end | self-x-start | self-x-end | span-self-x-start | span-self-x-end | span-all ] || [ top | center | bottom | span-top | span-bottom | y-start | y-end | span-y-start | span-y-end | self-y-start | self-y-end | span-self-y-start | span-self-y-end | span-all ] | [ block-start | center | block-end | span-block-start | span-block-end | span-all ] || [ inline-start | center | inline-end | span-inline-start | span-inline-end | span-all ] | [ self-block-start | center | self-block-end | span-self-block-start | span-self-block-end | span-all ] || [ self-inline-start | center | self-inline-end | span-self-inline-start | span-self-inline-end | span-all ] | [ start | center | end | span-start | span-end | span-all ]{1,2} | [ self-start | center | self-end | span-self-start | span-self-end | span-all ]{1,2} ]",
    ),
    (
        "quote",
        "open-quote | close-quote | no-open-quote | no-close-quote",
    ),
    (
        "radial-extent",
        "closest-corner | closest-side | farthest-corner | farthest-side",
    ),
    (
        "radial-gradient()",
        "radial-gradient( [ <radial-gradient-syntax> ] )",
    ),
    (
        "radial-gradient-syntax",
        "[ [ [ <radial-shape> || <radial-size> ]? [ at <position> ]? ] || <color-interpolation-method>]? , <color-stop-list>",
    ),
    ("radial-shape", "circle | ellipse"),
    (
        "radial-size",
        "<radial-extent> | <length-percentage [0,∞]> | [ <radial-extent> | <length-percentage [0,∞]> ]{2}",
    ),
    (
        "ray()",
        "ray( <angle> && <ray-size>? && contain? && [at <position>]? )",
    ),
    ("ray-size", "<radial-extent> | sides"),
    (
        "rect()",
        "rect( [ <length-percentage> | auto ]{4} [ round <'border-radius'> ]? )",
    ),
    (
        "rectangular-color-space",
        "srgb | srgb-linear | display-p3 | display-p3-linear | a98-rgb | prophoto-rgb | rec2020 | lab | oklab | <xyz-space>",
    ),
    (
        "relative-control-point",
        "<coordinate-pair> [ from [ start | end | origin ] ]?",
    ),
    ("relative-size", "[ larger | smaller ]"),
    ("repeat-style", "repeat-x | repeat-y | <repetition>{1,2}"),
    (
        "repeating-conic-gradient()",
        "repeating-conic-gradient( [ <conic-gradient-syntax> ] )",
    ),
    (
        "repeating-linear-gradient()",
        "repeating-linear-gradient( [ <linear-gradient-syntax> ] )",
    ),
    (
        "repeating-radial-gradient()",
        "repeating-radial-gradient( [ <radial-gradient-syntax> ] )",
    ),
    ("repetition", "repeat | space | round | no-repeat"),
    ("reversed-counter-name", "reversed( <counter-name> )"),
    ("rotate()", "rotate( [ <angle> | <zero> ] )"),
    (
        "rotate3d()",
        "rotate3d( <number> , <number> , <number> , [ <angle> | <zero> ] )",
    ),
    ("rotateX()", "rotateX( [ <angle> | <zero> ] )"),
    ("rotateY()", "rotateY( [ <angle> | <zero> ] )"),
    ("rotateZ()", "rotateZ( [ <angle> | <zero> ] )"),
    ("saturate()", "saturate( [ <number> | <percentage> ]? )"),
    ("scale()", "scale( [ <number> | <percentage> ]#{1,2} )"),
    ("scale3d()", "scale3d( [ <number> | <percentage> ]#{3} )"),
    ("scaleX()", "scaleX( [ <number> | <percentage> ] )"),
    ("scaleY()", "scaleY( [ <number> | <percentage> ] )"),
    ("scaleZ()", "scaleZ( [ <number> | <percentage> ] )"),
    ("scroll()", "scroll( [ <scroller> || <axis> ]? )"),
    ("scroller", "root | nearest | self"),
    (
        "self-position",
        "center | start | end | self-start | self-end | flow-start | flow-end | flex-start | flex-end",
    ),
    ("sepia()", "sepia( [ <number> | <percentage> ]? )"),
    (
        "shadow",
        "<color>? && [ <length>{2} [ <length [0,∞]> <length>? ]? ] && inset?",
    ),
    (
        "shape()",
        "shape( <'fill-rule'>? from <position> , <shape-command># )",
    ),
    ("shape-box", "<visual-box> | margin-box"),
    (
        "shape-command",
        "<move-command> | <line-command> | close | <horizontal-line-command> | <vertical-line-command> | <curve-command> | <smooth-command> | <arc-command>",
    ),
    ("side-or-corner", "[left | right] || [top | bottom]"),
    (
        "single-animation",
        "<'animation-duration'> || <easing-function>",
    ),
    ("single-animation-composition", "replace | add | accumulate"),
    (
        "single-animation-direction",
        "normal | reverse | alternate | alternate-reverse",
    ),
    (
        "single-animation-fill-mode",
        "none | forwards | backwards | both",
    ),
    (
        "single-animation-iteration-count",
        "infinite | <number [0,∞]>",
    ),
    ("single-animation-play-state", "running | paused"),
    (
        "single-animation-timeline",
        "auto | none | <dashed-ident> | <scroll()> | <view()>",
    ),
    (
        "single-transition",
        "[ none | <single-transition-property> ] || <time> || <easing-function> || <time> || <transition-behavior-value>",
    ),
    ("single-transition-property", "all | <custom-ident>"),
    (
        "skew()",
        "skew( [ <angle> | <zero> ] , [ <angle> | <zero> ]? )",
    ),
    ("skewX()", "skewX( [ <angle> | <zero> ] )"),
    ("skewY()", "skewY( [ <angle> | <zero> ] )"),
    (
        "slash-separated-border-radius-syntax",
        "<length-percentage [0,∞]> [ / <length-percentage [0,∞]> ]?",
    ),
    (
        "smooth-command",
        "smooth [ [ to <position> [ with <control-point> ]? ] | [ by <coordinate-pair> [ with <relative-control-point> ]? ] ]",
    ),
    (
        "superellipse()",
        "superellipse(<number> | infinity | -infinity)",
    ),
    ("symbols()", "symbols( <symbols-type>? <string>+ )"),
    (
        "symbols-type",
        "cyclic | numeric | alphabetic | symbolic | fixed",
    ),
    (
        "system-font-family-name",
        "caption | icon | menu | message-box | small-caption | status-bar",
    ),
    (
        "text-edge",
        "[ text | ideographic | ideographic-ink | cap | ex ] [ text | ideographic | ideographic-ink | alphabetic ]? | alphabetic",
    ),
    (
        "timeline-range-name",
        "cover | contain | entry | exit | entry-crossing | exit-crossing | scroll",
    ),
    (
        "track-breadth",
        "<length-percentage [0,∞]> | <flex [0,∞]> | min-content | max-content | auto",
    ),
    (
        "track-list",
        "[ <line-names>? [ <track-size> | <track-repeat> ] ]+ <line-names>?",
    ),
    (
        "track-repeat",
        "repeat( [ <integer [1,∞]> ] , [ <line-names>? <track-size> ]+ <line-names>? )",
    ),
    (
        "track-size",
        "<track-breadth> | minmax( <inflexible-breadth> , <track-breadth> ) | fit-content( <length-percentage [0,∞]> )",
    ),
    (
        "transform-function",
        "<scale3d()> | <scale()> | <scaleX()> | <scaleY()> | <scaleZ()> | <translate3d()> | <translate()> | <translateX()> | <translateY()> | <translateZ()> | <rotate3d()> | <rotate()> | <rotateX()> | <rotateY()> | <rotateZ()> | <skew()> | <skewX()> | <skewY()> | <matrix3d()> | <matrix()> | <perspective()>",
    ),
    ("transform-list", "<transform-function>+"),
    ("transition-behavior-value", "normal | allow-discrete"),
    (
        "translate()",
        "translate( <length-percentage> , <length-percentage>? )",
    ),
    (
        "translate3d()",
        "translate3d( <length-percentage> , <length-percentage> , <length> )",
    ),
    ("translateX()", "translateX( <length-percentage> )"),
    ("translateY()", "translateY( <length-percentage> )"),
    ("translateZ()", "translateZ( <length> )"),
    (
        "try-size",
        "most-width | most-height | most-block-size | most-inline-size",
    ),
    (
        "try-tactic",
        "flip-block || flip-inline || flip-start || flip-x || flip-y",
    ),
    (
        "vertical-line-command",
        "vline [ to [ <length-percentage> | top | center | bottom | y-start | y-end ] | by <length-percentage> ]",
    ),
    ("view()", "view( [ <axis> || <'view-timeline-inset'> ]? )"),
    ("visual-box", "content-box | padding-box | border-box"),
    (
        "xywh()",
        "xywh( <length-percentage>{2} <length-percentage [0,∞]>{2} [ round <'border-radius'> ]? )",
    ),
    ("xyz-space", "xyz | xyz-d50 | xyz-d65"),
];

/// The words by number.
pub static WORDS: [&str; 809] = [
    "-infinity",
    "-internal-center",
    "-webkit-body",
    "-webkit-box",
    "-webkit-calc",
    "-webkit-center",
    "-webkit-cross-fade",
    "-webkit-fill-available",
    "-webkit-flex",
    "-webkit-image-set",
    "-webkit-inline-box",
    "-webkit-inline-flex",
    "-webkit-left",
    "-webkit-legacy",
    "-webkit-match-parent",
    "-webkit-right",
    "a",
    "a3",
    "a4",
    "a5",
    "a98-rgb",
    "abs",
    "absolute",
    "accumulate",
    "acos",
    "add",
    "after",
    "after-edge",
    "alias",
    "all",
    "all-petite-caps",
    "all-scroll",
    "all-small-caps",
    "allow-discrete",
    "allow-end",
    "allow-keywords",
    "alpha",
    "alphabetic",
    "alternate",
    "alternate-reverse",
    "always",
    "anchor",
    "anchor-center",
    "anchor-size",
    "anchor-valid",
    "anchor-visible",
    "anchored",
    "annotation",
    "antialiased",
    "any",
    "anywhere",
    "arc",
    "around",
    "asin",
    "at",
    "atan",
    "atan2",
    "attr",
    "auto",
    "auto-add",
    "auto-fill",
    "auto-fit",
    "auto-flow",
    "auto-phrase",
    "avoid",
    "avoid-column",
    "avoid-page",
    "avoid-region",
    "b",
    "b4",
    "b5",
    "backwards",
    "balance",
    "balance-all",
    "bar",
    "base-select",
    "baseline",
    "before",
    "before-edge",
    "between",
    "bevel",
    "bidi-override",
    "blink",
    "block",
    "block-axis",
    "block-end",
    "block-math",
    "block-start",
    "blur",
    "bold",
    "bolder",
    "border-area",
    "border-box",
    "both",
    "both-edges",
    "bottom",
    "bounding-box",
    "break-all",
    "break-spaces",
    "break-word",
    "brightness",
    "butt",
    "button",
    "by",
    "c",
    "calc",
    "calc-size",
    "cap",
    "cap-height",
    "capitalize",
    "caption",
    "ccw",
    "cell",
    "center",
    "central",
    "ch-width",
    "chain",
    "character-variant",
    "checkbox",
    "circle",
    "clamp",
    "clip",
    "clone",
    "close",
    "close-quote",
    "closest-corner",
    "closest-side",
    "col-resize",
    "collapse",
    "color",
    "color-burn",
    "color-dodge",
    "color-mix",
    "column",
    "column-over-row",
    "column-reverse",
    "common-ligatures",
    "compact",
    "condensed",
    "conic-gradient",
    "consistent",
    "constrained",
    "contain",
    "content",
    "content-block-size",
    "content-box",
    "content-height",
    "content-inline-size",
    "content-width",
    "contents",
    "context-fill",
    "context-menu",
    "context-stroke",
    "contextual",
    "contrast",
    "contrast-color",
    "copy",
    "cos",
    "counter",
    "counters",
    "cover",
    "crisp-edges",
    "crispedges",
    "cross-fade",
    "crosshair",
    "cubic-bezier",
    "currentcolor",
    "cursive",
    "curve",
    "cw",
    "cyclic",
    "dark",
    "darken",
    "dashed",
    "decreasing",
    "default",
    "dense",
    "diagonal-fractions",
    "difference",
    "digits",
    "disc",
    "discard",
    "discard-after",
    "discard-before",
    "discard-inner",
    "discretionary-ligatures",
    "display-p3",
    "display-p3-linear",
    "distribute",
    "dot",
    "dotted",
    "double",
    "double-circle",
    "down",
    "drag",
    "drop",
    "drop-shadow",
    "dynamic",
    "dynamic-range-limit-mix",
    "e",
    "e-resize",
    "each-line",
    "ease",
    "ease-in",
    "ease-in-out",
    "ease-out",
    "economy",
    "element",
    "ellipse",
    "ellipsis",
    "embed",
    "emoji",
    "end",
    "entry",
    "entry-crossing",
    "env",
    "evenodd",
    "ew-resize",
    "ex",
    "ex-height",
    "exact",
    "exclude",
    "exclusion",
    "exit",
    "exit-crossing",
    "exp",
    "expanded",
    "extra-condensed",
    "extra-expanded",
    "fangsong",
    "fantasy",
    "farthest-corner",
    "farthest-side",
    "fill",
    "fill-box",
    "filled",
    "filter",
    "first",
    "fit-content",
    "fixed",
    "fixed-position",
    "flat",
    "flex",
    "flex-end",
    "flex-start",
    "flip-block",
    "flip-inline",
    "flip-start",
    "flip-x",
    "flip-y",
    "flow",
    "flow-end",
    "flow-root",
    "flow-start",
    "force-end",
    "forwards",
    "fragments",
    "from",
    "from-font",
    "from-image",
    "full-size-kana",
    "full-width",
    "g",
    "geometricprecision",
    "grab",
    "grabbing",
    "grammar-error",
    "grayscale",
    "grid",
    "grid-lanes",
    "groove",
    "grow",
    "h",
    "half-border-box",
    "hanging",
    "hard-light",
    "height",
    "help",
    "hidden",
    "hide",
    "high-quality",
    "historical-forms",
    "historical-ligatures",
    "hline",
    "horizontal",
    "horizontal-tb",
    "hsl",
    "hsla",
    "hue",
    "hue-rotate",
    "hwb",
    "hypot",
    "ic-height",
    "ic-width",
    "icon",
    "ideograph-alpha",
    "ideograph-numeric",
    "ideographic",
    "ideographic-ink",
    "ideographic-space",
    "if",
    "image",
    "image-set",
    "in",
    "increasing",
    "inert",
    "infinite",
    "infinity",
    "inherit",
    "initial",
    "inline",
    "inline-axis",
    "inline-block",
    "inline-end",
    "inline-flex",
    "inline-grid",
    "inline-grid-lanes",
    "inline-math",
    "inline-size",
    "inline-start",
    "inline-table",
    "insert",
    "inset",
    "inside",
    "inter-character",
    "inter-word",
    "intersect",
    "intersection",
    "invert",
    "isolate",
    "isolate-override",
    "italic",
    "jis-b4",
    "jis-b5",
    "jis04",
    "jis78",
    "jis83",
    "jis90",
    "jump-both",
    "jump-end",
    "jump-none",
    "jump-start",
    "justify",
    "justify-all",
    "keep-all",
    "keep-hangul",
    "l",
    "lab",
    "landscape",
    "large",
    "larger",
    "last",
    "layout",
    "lch",
    "ledger",
    "left",
    "legacy",
    "legal",
    "letter",
    "light",
    "light-dark",
    "lighten",
    "lighter",
    "line",
    "line-through",
    "linear",
    "linear-gradient",
    "linearrgb",
    "lining-nums",
    "links",
    "list-item",
    "listbox",
    "literal-punctuation",
    "local",
    "log",
    "logical",
    "longer",
    "loose",
    "lowercase",
    "ltr",
    "luminance",
    "luminosity",
    "mandatory",
    "manipulation",
    "manual",
    "margin-box",
    "markers",
    "match-element",
    "match-parent",
    "match-source",
    "math",
    "math-auto",
    "mathematical",
    "matrix",
    "matrix3d",
    "max",
    "max-content",
    "medium",
    "menu",
    "menulist",
    "menulist-button",
    "merge",
    "message-box",
    "meter",
    "middle",
    "min",
    "min-content",
    "minmax",
    "miter",
    "mixed",
    "mod",
    "monospace",
    "most-block-size",
    "most-height",
    "most-inline-size",
    "most-width",
    "move",
    "multiply",
    "n-resize",
    "nan",
    "ne-resize",
    "nearest",
    "nesw-resize",
    "no-autospace",
    "no-change",
    "no-clip",
    "no-close-quote",
    "no-common-ligatures",
    "no-contextual",
    "no-discretionary-ligatures",
    "no-drag",
    "no-drop",
    "no-ellipsis",
    "no-historical-ligatures",
    "no-limit",
    "no-open-quote",
    "no-overflow",
    "no-punctuation",
    "no-repeat",
    "non-rotation",
    "non-scaling-size",
    "non-scaling-stroke",
    "none",
    "nonzero",
    "normal",
    "not-allowed",
    "notch",
    "nowrap",
    "ns-resize",
    "numeric",
    "numeric-only",
    "nw-resize",
    "nwse-resize",
    "oblique",
    "oblique-only",
    "of",
    "off",
    "oklab",
    "oklch",
    "oldstyle-nums",
    "on",
    "only",
    "opacity",
    "open",
    "open-quote",
    "optimizelegibility",
    "optimizespeed",
    "ordinal",
    "origin",
    "ornaments",
    "outset",
    "outside",
    "over",
    "overflow",
    "overlap-join",
    "overlay",
    "overline",
    "padding-box",
    "page",
    "paginate",
    "paint",
    "painted",
    "pair",
    "palette-mix",
    "pan-down",
    "pan-left",
    "pan-right",
    "pan-up",
    "pan-x",
    "pan-y",
    "path",
    "paused",
    "per-line",
    "per-line-all",
    "perspective",
    "petite-caps",
    "pi",
    "pinch-zoom",
    "pixelated",
    "plaintext",
    "plus-lighter",
    "pointer",
    "polygon",
    "portrait",
    "position",
    "pow",
    "pre",
    "pre-line",
    "pre-wrap",
    "preserve",
    "preserve-3d",
    "preserve-breaks",
    "preserve-parent-color",
    "preserve-spaces",
    "pretty",
    "print",
    "progress",
    "progress-bar",
    "prophoto-rgb",
    "proportional-nums",
    "proportional-width",
    "proximity",
    "punctuation",
    "push-button",
    "r",
    "radial-gradient",
    "radio",
    "raise",
    "ray",
    "read-only",
    "read-write",
    "read-write-plaintext-only",
    "rec2020",
    "rec2100-hlg",
    "rec2100-linear",
    "rec2100-pq",
    "rect",
    "recto",
    "region",
    "relative",
    "rem",
    "repeat",
    "repeat-x",
    "repeat-y",
    "repeating-conic-gradient",
    "repeating-linear-gradient",
    "repeating-radial-gradient",
    "replace",
    "reset-size",
    "reverse",
    "reversed",
    "revert",
    "revert-layer",
    "revert-rule",
    "rgb",
    "rgba",
    "ridge",
    "right",
    "root",
    "rotate",
    "rotate3d",
    "rotatex",
    "rotatey",
    "rotatez",
    "round",
    "row",
    "row-over-column",
    "row-resize",
    "row-reverse",
    "rtl",
    "ruby",
    "ruby-base",
    "ruby-base-container",
    "ruby-text",
    "ruby-text-container",
    "run-in",
    "running",
    "s",
    "s-resize",
    "safe",
    "sans-serif",
    "saturate",
    "saturation",
    "scale",
    "scale-down",
    "scale3d",
    "scalex",
    "scaley",
    "scalez",
    "scoop",
    "screen",
    "scroll",
    "scroll-position",
    "scroll-state",
    "se-resize",
    "searchfield",
    "searchfield-cancel-button",
    "self",
    "self-block",
    "self-block-end",
    "self-block-start",
    "self-end",
    "self-inline",
    "self-inline-end",
    "self-inline-start",
    "self-start",
    "self-x-end",
    "self-x-start",
    "self-y-end",
    "self-y-start",
    "semi-condensed",
    "semi-expanded",
    "separate",
    "sepia",
    "serif",
    "sesame",
    "shape",
    "shorter",
    "show",
    "shrink",
    "sides",
    "sideways",
    "sideways-lr",
    "sideways-rl",
    "sign",
    "simplified",
    "sin",
    "size",
    "skew",
    "skewx",
    "skewy",
    "slashed-zero",
    "slice",
    "slider-horizontal",
    "slider-vertical",
    "small",
    "small-caps",
    "small-caption",
    "smaller",
    "smooth",
    "snap",
    "soft-light",
    "solid",
    "space",
    "space-all",
    "space-around",
    "space-between",
    "space-evenly",
    "space-first",
    "spaces",
    "span",
    "span-all",
    "span-block-end",
    "span-block-start",
    "span-bottom",
    "span-end",
    "span-inline-end",
    "span-inline-start",
    "span-left",
    "span-right",
    "span-self-block-end",
    "span-self-block-start",
    "span-self-end",
    "span-self-inline-end",
    "span-self-inline-start",
    "span-self-start",
    "span-self-x-end",
    "span-self-x-start",
    "span-self-y-end",
    "span-self-y-start",
    "span-start",
    "span-top",
    "span-x-end",
    "span-x-start",
    "span-y-end",
    "span-y-start",
    "spell-out",
    "spelling-error",
    "sqrt",
    "square",
    "square-button",
    "squircle",
    "src",
    "srgb",
    "srgb-linear",
    "stable",
    "stacked-fractions",
    "standard",
    "start",
    "static",
    "status-bar",
    "step-end",
    "step-start",
    "steps",
    "sticky",
    "stretch",
    "strict",
    "stroke",
    "stroke-box",
    "style",
    "styleset",
    "stylistic",
    "sub",
    "subgrid",
    "subpixel-antialiased",
    "subtract",
    "super",
    "superellipse",
    "sw-resize",
    "swash",
    "symbolic",
    "symbols",
    "system-ui",
    "table",
    "table-caption",
    "table-cell",
    "table-column",
    "table-column-group",
    "table-footer-group",
    "table-header-group",
    "table-row",
    "table-row-group",
    "tabs",
    "tabular-nums",
    "tan",
    "text",
    "text-after-edge",
    "text-before-edge",
    "text-bottom",
    "text-top",
    "textarea",
    "textfield",
    "thick",
    "thin",
    "titling-caps",
    "to",
    "to-zero",
    "top",
    "traditional",
    "translate",
    "translate3d",
    "translatex",
    "translatey",
    "translatez",
    "triangle",
    "trim-all",
    "trim-both",
    "trim-end",
    "trim-start",
    "type",
    "ui-monospace",
    "ui-rounded",
    "ui-sans-serif",
    "ui-serif",
    "ultra-condensed",
    "ultra-expanded",
    "under",
    "underline",
    "underscore",
    "unicase",
    "unicode",
    "unsafe",
    "unset",
    "up",
    "uppercase",
    "upright",
    "url",
    "use-script",
    "var",
    "verso",
    "vertical",
    "vertical-lr",
    "vertical-rl",
    "vertical-text",
    "view",
    "view-box",
    "visible",
    "visiblefill",
    "visiblepainted",
    "visiblestroke",
    "visual",
    "vline",
    "w",
    "w-resize",
    "wait",
    "wavy",
    "weight",
    "width",
    "with",
    "wrap",
    "wrap-reverse",
    "x",
    "x-end",
    "x-large",
    "x-small",
    "x-start",
    "xx-large",
    "xx-small",
    "xxx-large",
    "xywh",
    "xyz",
    "xyz-d50",
    "xyz-d65",
    "y",
    "y-end",
    "y-start",
    "z",
    "zoom-in",
    "zoom-out",
];

impl Property {
    pub const WEBKIT_LOCALE: Property = Property(0);
    pub const COLOR: Property = Property(1);
    pub const COLOR_SCHEME: Property = Property(2);
    pub const DIRECTION: Property = Property(3);
    pub const FONT_FAMILY: Property = Property(4);
    pub const FONT_FEATURE_SETTINGS: Property = Property(5);
    pub const FONT_KERNING: Property = Property(6);
    pub const FONT_LANGUAGE_OVERRIDE: Property = Property(7);
    pub const FONT_OPTICAL_SIZING: Property = Property(8);
    pub const FONT_PALETTE: Property = Property(9);
    pub const FONT_SIZE: Property = Property(10);
    pub const FONT_SIZE_ADJUST: Property = Property(11);
    pub const FONT_STYLE: Property = Property(12);
    pub const FONT_SYNTHESIS_POSITION: Property = Property(13);
    pub const FONT_SYNTHESIS_SMALL_CAPS: Property = Property(14);
    pub const FONT_SYNTHESIS_STYLE: Property = Property(15);
    pub const FONT_SYNTHESIS_WEIGHT: Property = Property(16);
    pub const FONT_VARIANT_ALTERNATES: Property = Property(17);
    pub const FONT_VARIANT_CAPS: Property = Property(18);
    pub const FONT_VARIANT_EAST_ASIAN: Property = Property(19);
    pub const FONT_VARIANT_EMOJI: Property = Property(20);
    pub const FONT_VARIANT_LIGATURES: Property = Property(21);
    pub const FONT_VARIANT_NUMERIC: Property = Property(22);
    pub const FONT_VARIANT_POSITION: Property = Property(23);
    pub const FONT_VARIATION_SETTINGS: Property = Property(24);
    pub const FONT_WEIGHT: Property = Property(25);
    pub const FONT_WIDTH: Property = Property(26);
    pub const LINE_HEIGHT: Property = Property(27);
    pub const MATH_DEPTH: Property = Property(28);
    pub const MATH_STYLE: Property = Property(29);
    pub const TEXT_ORIENTATION: Property = Property(30);
    pub const WRITING_MODE: Property = Property(31);
    pub const WEBKIT_FONT_SMOOTHING: Property = Property(32);
    pub const WEBKIT_RTL_ORDERING: Property = Property(33);
    pub const WEBKIT_TAP_HIGHLIGHT_COLOR: Property = Property(34);
    pub const WEBKIT_TEXT_FILL_COLOR: Property = Property(35);
    pub const WEBKIT_TEXT_SECURITY: Property = Property(36);
    pub const WEBKIT_TEXT_STROKE_COLOR: Property = Property(37);
    pub const WEBKIT_TEXT_STROKE_WIDTH: Property = Property(38);
    pub const WEBKIT_USER_MODIFY: Property = Property(39);
    pub const ACCENT_COLOR: Property = Property(40);
    pub const BLOCK_ELLIPSIS: Property = Property(41);
    pub const BORDER_COLLAPSE: Property = Property(42);
    pub const BORDER_SPACING: Property = Property(43);
    pub const CAPTION_SIDE: Property = Property(44);
    pub const CARET_ANIMATION: Property = Property(45);
    pub const CARET_COLOR: Property = Property(46);
    pub const CARET_SHAPE: Property = Property(47);
    pub const CURSOR: Property = Property(48);
    pub const DYNAMIC_RANGE_LIMIT: Property = Property(49);
    pub const EMPTY_CELLS: Property = Property(50);
    pub const FORCED_COLOR_ADJUST: Property = Property(51);
    pub const HANGING_PUNCTUATION: Property = Property(52);
    pub const HYPHENATE_CHARACTER: Property = Property(53);
    pub const HYPHENATE_LIMIT_CHARS: Property = Property(54);
    pub const HYPHENATE_LIMIT_LINES: Property = Property(55);
    pub const HYPHENS: Property = Property(56);
    pub const IMAGE_ORIENTATION: Property = Property(57);
    pub const IMAGE_RENDERING: Property = Property(58);
    pub const IMAGE_RESOLUTION: Property = Property(59);
    pub const INTERACTIVITY: Property = Property(60);
    pub const INTERPOLATE_SIZE: Property = Property(61);
    pub const LETTER_SPACING: Property = Property(62);
    pub const LINE_BREAK: Property = Property(63);
    pub const LIST_STYLE_IMAGE: Property = Property(64);
    pub const LIST_STYLE_POSITION: Property = Property(65);
    pub const LIST_STYLE_TYPE: Property = Property(66);
    pub const ORPHANS: Property = Property(67);
    pub const OVERFLOW_WRAP: Property = Property(68);
    pub const POINTER_EVENTS: Property = Property(69);
    pub const PRINT_COLOR_ADJUST: Property = Property(70);
    pub const QUOTES: Property = Property(71);
    pub const RUBY_ALIGN: Property = Property(72);
    pub const RUBY_MERGE: Property = Property(73);
    pub const RUBY_OVERHANG: Property = Property(74);
    pub const RUBY_POSITION: Property = Property(75);
    pub const SCROLLBAR_COLOR: Property = Property(76);
    pub const SPEAK: Property = Property(77);
    pub const TAB_SIZE: Property = Property(78);
    pub const TEXT_ALIGN: Property = Property(79);
    pub const TEXT_ALIGN_LAST: Property = Property(80);
    pub const TEXT_AUTOSPACE: Property = Property(81);
    pub const TEXT_AUTOSPACE_SIZE: Property = Property(82);
    pub const TEXT_BOX_EDGE: Property = Property(83);
    pub const TEXT_COMBINE_UPRIGHT: Property = Property(84);
    pub const TEXT_DECORATION_SKIP_INK: Property = Property(85);
    pub const TEXT_DECORATION_SKIP_SPACES: Property = Property(86);
    pub const TEXT_EMPHASIS_COLOR: Property = Property(87);
    pub const TEXT_EMPHASIS_POSITION: Property = Property(88);
    pub const TEXT_EMPHASIS_STYLE: Property = Property(89);
    pub const TEXT_FIT: Property = Property(90);
    pub const TEXT_INDENT: Property = Property(91);
    pub const TEXT_JUSTIFY: Property = Property(92);
    pub const TEXT_RENDERING: Property = Property(93);
    pub const TEXT_SHADOW: Property = Property(94);
    pub const TEXT_SIZE_ADJUST: Property = Property(95);
    pub const TEXT_SPACING_TRIM: Property = Property(96);
    pub const TEXT_TRANSFORM: Property = Property(97);
    pub const TEXT_UNDERLINE_OFFSET: Property = Property(98);
    pub const TEXT_UNDERLINE_POSITION: Property = Property(99);
    pub const TEXT_WRAP_MODE: Property = Property(100);
    pub const TEXT_WRAP_STYLE: Property = Property(101);
    pub const VISIBILITY: Property = Property(102);
    pub const WHITE_SPACE_COLLAPSE: Property = Property(103);
    pub const WIDOWS: Property = Property(104);
    pub const WORD_BREAK: Property = Property(105);
    pub const WORD_SPACE_TRANSFORM: Property = Property(106);
    pub const WORD_SPACING: Property = Property(107);
    pub const CLIP_RULE: Property = Property(108);
    pub const COLOR_INTERPOLATION: Property = Property(109);
    pub const COLOR_INTERPOLATION_FILTERS: Property = Property(110);
    pub const DOMINANT_BASELINE: Property = Property(111);
    pub const FILL: Property = Property(112);
    pub const FILL_OPACITY: Property = Property(113);
    pub const FILL_RULE: Property = Property(114);
    pub const MARKER_END: Property = Property(115);
    pub const MARKER_MID: Property = Property(116);
    pub const MARKER_START: Property = Property(117);
    pub const PAINT_ORDER: Property = Property(118);
    pub const SHAPE_RENDERING: Property = Property(119);
    pub const STROKE: Property = Property(120);
    pub const STROKE_DASHARRAY: Property = Property(121);
    pub const STROKE_DASHOFFSET: Property = Property(122);
    pub const STROKE_LINECAP: Property = Property(123);
    pub const STROKE_LINEJOIN: Property = Property(124);
    pub const STROKE_MITERLIMIT: Property = Property(125);
    pub const STROKE_OPACITY: Property = Property(126);
    pub const STROKE_WIDTH: Property = Property(127);
    pub const TEXT_ANCHOR: Property = Property(128);
    pub const ASPECT_RATIO: Property = Property(129);
    pub const BLOCK_SIZE: Property = Property(130);
    pub const BOTTOM: Property = Property(131);
    pub const BOX_SIZING: Property = Property(132);
    pub const CLEAR: Property = Property(133);
    pub const CONTAIN: Property = Property(134);
    pub const CONTAIN_INTRINSIC_BLOCK_SIZE: Property = Property(135);
    pub const CONTAIN_INTRINSIC_HEIGHT: Property = Property(136);
    pub const CONTAIN_INTRINSIC_INLINE_SIZE: Property = Property(137);
    pub const CONTAIN_INTRINSIC_WIDTH: Property = Property(138);
    pub const CONTAINER_NAME: Property = Property(139);
    pub const CONTAINER_TYPE: Property = Property(140);
    pub const DISPLAY: Property = Property(141);
    pub const FLOAT: Property = Property(142);
    pub const HEIGHT: Property = Property(143);
    pub const INLINE_SIZE: Property = Property(144);
    pub const INSET_BLOCK_END: Property = Property(145);
    pub const INSET_BLOCK_START: Property = Property(146);
    pub const INSET_INLINE_END: Property = Property(147);
    pub const INSET_INLINE_START: Property = Property(148);
    pub const LEFT: Property = Property(149);
    pub const MAX_BLOCK_SIZE: Property = Property(150);
    pub const MAX_HEIGHT: Property = Property(151);
    pub const MAX_INLINE_SIZE: Property = Property(152);
    pub const MAX_LINES: Property = Property(153);
    pub const MAX_WIDTH: Property = Property(154);
    pub const MIN_BLOCK_SIZE: Property = Property(155);
    pub const MIN_HEIGHT: Property = Property(156);
    pub const MIN_INLINE_SIZE: Property = Property(157);
    pub const MIN_WIDTH: Property = Property(158);
    pub const OPACITY: Property = Property(159);
    pub const OVERFLOW_X: Property = Property(160);
    pub const OVERFLOW_Y: Property = Property(161);
    pub const POSITION: Property = Property(162);
    pub const RIGHT: Property = Property(163);
    pub const TOP: Property = Property(164);
    pub const VERTICAL_ALIGN: Property = Property(165);
    pub const WIDTH: Property = Property(166);
    pub const Z_INDEX: Property = Property(167);
    pub const MARGIN_BLOCK_END: Property = Property(168);
    pub const MARGIN_BLOCK_START: Property = Property(169);
    pub const MARGIN_BOTTOM: Property = Property(170);
    pub const MARGIN_INLINE_END: Property = Property(171);
    pub const MARGIN_INLINE_START: Property = Property(172);
    pub const MARGIN_LEFT: Property = Property(173);
    pub const MARGIN_RIGHT: Property = Property(174);
    pub const MARGIN_TOP: Property = Property(175);
    pub const MARGIN_TRIM: Property = Property(176);
    pub const PADDING_BLOCK_END: Property = Property(177);
    pub const PADDING_BLOCK_START: Property = Property(178);
    pub const PADDING_BOTTOM: Property = Property(179);
    pub const PADDING_INLINE_END: Property = Property(180);
    pub const PADDING_INLINE_START: Property = Property(181);
    pub const PADDING_LEFT: Property = Property(182);
    pub const PADDING_RIGHT: Property = Property(183);
    pub const PADDING_TOP: Property = Property(184);
    pub const BORDER_BLOCK_END_COLOR: Property = Property(185);
    pub const BORDER_BLOCK_END_STYLE: Property = Property(186);
    pub const BORDER_BLOCK_END_WIDTH: Property = Property(187);
    pub const BORDER_BLOCK_START_COLOR: Property = Property(188);
    pub const BORDER_BLOCK_START_STYLE: Property = Property(189);
    pub const BORDER_BLOCK_START_WIDTH: Property = Property(190);
    pub const BORDER_BOTTOM_COLOR: Property = Property(191);
    pub const BORDER_BOTTOM_LEFT_RADIUS: Property = Property(192);
    pub const BORDER_BOTTOM_RIGHT_RADIUS: Property = Property(193);
    pub const BORDER_BOTTOM_STYLE: Property = Property(194);
    pub const BORDER_BOTTOM_WIDTH: Property = Property(195);
    pub const BORDER_END_END_RADIUS: Property = Property(196);
    pub const BORDER_END_START_RADIUS: Property = Property(197);
    pub const BORDER_IMAGE_OUTSET: Property = Property(198);
    pub const BORDER_IMAGE_REPEAT: Property = Property(199);
    pub const BORDER_IMAGE_SLICE: Property = Property(200);
    pub const BORDER_IMAGE_SOURCE: Property = Property(201);
    pub const BORDER_IMAGE_WIDTH: Property = Property(202);
    pub const BORDER_INLINE_END_COLOR: Property = Property(203);
    pub const BORDER_INLINE_END_STYLE: Property = Property(204);
    pub const BORDER_INLINE_END_WIDTH: Property = Property(205);
    pub const BORDER_INLINE_START_COLOR: Property = Property(206);
    pub const BORDER_INLINE_START_STYLE: Property = Property(207);
    pub const BORDER_INLINE_START_WIDTH: Property = Property(208);
    pub const BORDER_LEFT_COLOR: Property = Property(209);
    pub const BORDER_LEFT_STYLE: Property = Property(210);
    pub const BORDER_LEFT_WIDTH: Property = Property(211);
    pub const BORDER_RIGHT_COLOR: Property = Property(212);
    pub const BORDER_RIGHT_STYLE: Property = Property(213);
    pub const BORDER_RIGHT_WIDTH: Property = Property(214);
    pub const BORDER_SHAPE: Property = Property(215);
    pub const BORDER_START_END_RADIUS: Property = Property(216);
    pub const BORDER_START_START_RADIUS: Property = Property(217);
    pub const BORDER_TOP_COLOR: Property = Property(218);
    pub const BORDER_TOP_LEFT_RADIUS: Property = Property(219);
    pub const BORDER_TOP_RIGHT_RADIUS: Property = Property(220);
    pub const BORDER_TOP_STYLE: Property = Property(221);
    pub const BORDER_TOP_WIDTH: Property = Property(222);
    pub const BACKGROUND_ATTACHMENT: Property = Property(223);
    pub const BACKGROUND_BLEND_MODE: Property = Property(224);
    pub const BACKGROUND_CLIP: Property = Property(225);
    pub const BACKGROUND_COLOR: Property = Property(226);
    pub const BACKGROUND_IMAGE: Property = Property(227);
    pub const BACKGROUND_ORIGIN: Property = Property(228);
    pub const BACKGROUND_POSITION_X: Property = Property(229);
    pub const BACKGROUND_POSITION_Y: Property = Property(230);
    pub const BACKGROUND_REPEAT: Property = Property(231);
    pub const BACKGROUND_REPEAT_X: Property = Property(232);
    pub const BACKGROUND_REPEAT_Y: Property = Property(233);
    pub const BACKGROUND_SIZE: Property = Property(234);
    pub const WEBKIT_BOX_ALIGN: Property = Property(235);
    pub const WEBKIT_BOX_DECORATION_BREAK: Property = Property(236);
    pub const WEBKIT_BOX_DIRECTION: Property = Property(237);
    pub const WEBKIT_BOX_FLEX: Property = Property(238);
    pub const WEBKIT_BOX_ORDINAL_GROUP: Property = Property(239);
    pub const WEBKIT_BOX_ORIENT: Property = Property(240);
    pub const WEBKIT_BOX_PACK: Property = Property(241);
    pub const ALIGN_CONTENT: Property = Property(242);
    pub const ALIGN_ITEMS: Property = Property(243);
    pub const ALIGN_SELF: Property = Property(244);
    pub const COLUMN_GAP: Property = Property(245);
    pub const FLEX_BASIS: Property = Property(246);
    pub const FLEX_DIRECTION: Property = Property(247);
    pub const FLEX_GROW: Property = Property(248);
    pub const FLEX_LINE_COUNT: Property = Property(249);
    pub const FLEX_SHRINK: Property = Property(250);
    pub const FLEX_WRAP: Property = Property(251);
    pub const GRID_AUTO_COLUMNS: Property = Property(252);
    pub const GRID_AUTO_FLOW: Property = Property(253);
    pub const GRID_AUTO_ROWS: Property = Property(254);
    pub const GRID_COLUMN_END: Property = Property(255);
    pub const GRID_COLUMN_START: Property = Property(256);
    pub const GRID_ROW_END: Property = Property(257);
    pub const GRID_ROW_START: Property = Property(258);
    pub const GRID_TEMPLATE_AREAS: Property = Property(259);
    pub const GRID_TEMPLATE_COLUMNS: Property = Property(260);
    pub const GRID_TEMPLATE_ROWS: Property = Property(261);
    pub const JUSTIFY_CONTENT: Property = Property(262);
    pub const JUSTIFY_ITEMS: Property = Property(263);
    pub const JUSTIFY_SELF: Property = Property(264);
    pub const ORDER: Property = Property(265);
    pub const ROW_GAP: Property = Property(266);
    pub const BACKDROP_FILTER: Property = Property(267);
    pub const BACKFACE_VISIBILITY: Property = Property(268);
    pub const CLIP: Property = Property(269);
    pub const CLIP_PATH: Property = Property(270);
    pub const FILTER: Property = Property(271);
    pub const ISOLATION: Property = Property(272);
    pub const MASK_BORDER_MODE: Property = Property(273);
    pub const MASK_BORDER_OUTSET: Property = Property(274);
    pub const MASK_BORDER_REPEAT: Property = Property(275);
    pub const MASK_BORDER_SLICE: Property = Property(276);
    pub const MASK_BORDER_SOURCE: Property = Property(277);
    pub const MASK_BORDER_WIDTH: Property = Property(278);
    pub const MASK_CLIP: Property = Property(279);
    pub const MASK_COMPOSITE: Property = Property(280);
    pub const MASK_IMAGE: Property = Property(281);
    pub const MASK_MODE: Property = Property(282);
    pub const MASK_ORIGIN: Property = Property(283);
    pub const MASK_POSITION: Property = Property(284);
    pub const MASK_REPEAT: Property = Property(285);
    pub const MASK_SIZE: Property = Property(286);
    pub const MASK_TYPE: Property = Property(287);
    pub const MIX_BLEND_MODE: Property = Property(288);
    pub const OBJECT_FIT: Property = Property(289);
    pub const OBJECT_POSITION: Property = Property(290);
    pub const OBJECT_VIEW_BOX: Property = Property(291);
    pub const OFFSET_ANCHOR: Property = Property(292);
    pub const OFFSET_DISTANCE: Property = Property(293);
    pub const OFFSET_PATH: Property = Property(294);
    pub const OFFSET_POSITION: Property = Property(295);
    pub const OFFSET_ROTATE: Property = Property(296);
    pub const PERSPECTIVE: Property = Property(297);
    pub const PERSPECTIVE_ORIGIN: Property = Property(298);
    pub const ROTATE: Property = Property(299);
    pub const SCALE: Property = Property(300);
    pub const TRANSFORM: Property = Property(301);
    pub const TRANSFORM_BOX: Property = Property(302);
    pub const TRANSFORM_ORIGIN: Property = Property(303);
    pub const TRANSFORM_STYLE: Property = Property(304);
    pub const TRANSLATE: Property = Property(305);
    pub const WILL_CHANGE: Property = Property(306);
    pub const ANIMATION_COMPOSITION: Property = Property(307);
    pub const ANIMATION_DELAY: Property = Property(308);
    pub const ANIMATION_DIRECTION: Property = Property(309);
    pub const ANIMATION_DURATION: Property = Property(310);
    pub const ANIMATION_FILL_MODE: Property = Property(311);
    pub const ANIMATION_ITERATION_COUNT: Property = Property(312);
    pub const ANIMATION_NAME: Property = Property(313);
    pub const ANIMATION_PLAY_STATE: Property = Property(314);
    pub const ANIMATION_RANGE_END: Property = Property(315);
    pub const ANIMATION_RANGE_START: Property = Property(316);
    pub const ANIMATION_TIMELINE: Property = Property(317);
    pub const ANIMATION_TIMING_FUNCTION: Property = Property(318);
    pub const SCROLL_TIMELINE_AXIS: Property = Property(319);
    pub const SCROLL_TIMELINE_NAME: Property = Property(320);
    pub const TIMELINE_SCOPE: Property = Property(321);
    pub const TRANSITION_BEHAVIOR: Property = Property(322);
    pub const TRANSITION_DELAY: Property = Property(323);
    pub const TRANSITION_DURATION: Property = Property(324);
    pub const TRANSITION_PROPERTY: Property = Property(325);
    pub const TRANSITION_TIMING_FUNCTION: Property = Property(326);
    pub const VIEW_TIMELINE_AXIS: Property = Property(327);
    pub const VIEW_TIMELINE_INSET: Property = Property(328);
    pub const VIEW_TIMELINE_NAME: Property = Property(329);
    pub const VIEW_TRANSITION_CLASS: Property = Property(330);
    pub const VIEW_TRANSITION_GROUP: Property = Property(331);
    pub const VIEW_TRANSITION_NAME: Property = Property(332);
    pub const VIEW_TRANSITION_SCOPE: Property = Property(333);
    pub const WEBKIT_USER_DRAG: Property = Property(334);
    pub const ALIGNMENT_BASELINE: Property = Property(335);
    pub const ANCHOR_NAME: Property = Property(336);
    pub const ANCHOR_SCOPE: Property = Property(337);
    pub const APP_REGION: Property = Property(338);
    pub const APPEARANCE: Property = Property(339);
    pub const BASELINE_SHIFT: Property = Property(340);
    pub const BOX_DECORATION_BREAK: Property = Property(341);
    pub const BOX_SHADOW: Property = Property(342);
    pub const BREAK_AFTER: Property = Property(343);
    pub const BREAK_BEFORE: Property = Property(344);
    pub const BREAK_INSIDE: Property = Property(345);
    pub const BUFFERED_RENDERING: Property = Property(346);
    pub const COLUMN_COUNT: Property = Property(347);
    pub const COLUMN_FILL: Property = Property(348);
    pub const COLUMN_HEIGHT: Property = Property(349);
    pub const COLUMN_RULE_BREAK: Property = Property(350);
    pub const COLUMN_RULE_COLOR: Property = Property(351);
    pub const COLUMN_RULE_INSET_CAP_END: Property = Property(352);
    pub const COLUMN_RULE_INSET_CAP_START: Property = Property(353);
    pub const COLUMN_RULE_INSET_JUNCTION_END: Property = Property(354);
    pub const COLUMN_RULE_INSET_JUNCTION_START: Property = Property(355);
    pub const COLUMN_RULE_STYLE: Property = Property(356);
    pub const COLUMN_RULE_VISIBILITY_ITEMS: Property = Property(357);
    pub const COLUMN_RULE_WIDTH: Property = Property(358);
    pub const COLUMN_SPAN: Property = Property(359);
    pub const COLUMN_WIDTH: Property = Property(360);
    pub const COLUMN_WRAP: Property = Property(361);
    pub const CONTENT: Property = Property(362);
    pub const CONTENT_VISIBILITY: Property = Property(363);
    pub const CONTINUE: Property = Property(364);
    pub const CORNER_BOTTOM_LEFT_SHAPE: Property = Property(365);
    pub const CORNER_BOTTOM_RIGHT_SHAPE: Property = Property(366);
    pub const CORNER_END_END_SHAPE: Property = Property(367);
    pub const CORNER_END_START_SHAPE: Property = Property(368);
    pub const CORNER_START_END_SHAPE: Property = Property(369);
    pub const CORNER_START_START_SHAPE: Property = Property(370);
    pub const CORNER_TOP_LEFT_SHAPE: Property = Property(371);
    pub const CORNER_TOP_RIGHT_SHAPE: Property = Property(372);
    pub const COUNTER_INCREMENT: Property = Property(373);
    pub const COUNTER_RESET: Property = Property(374);
    pub const COUNTER_SET: Property = Property(375);
    pub const CX: Property = Property(376);
    pub const CY: Property = Property(377);
    pub const D: Property = Property(378);
    pub const FIELD_SIZING: Property = Property(379);
    pub const FIT_TOLERANCE: Property = Property(380);
    pub const FLOOD_COLOR: Property = Property(381);
    pub const FLOOD_OPACITY: Property = Property(382);
    pub const FRAME_SIZING: Property = Property(383);
    pub const INITIAL_LETTER: Property = Property(384);
    pub const LIGHTING_COLOR: Property = Property(385);
    pub const OUTLINE_COLOR: Property = Property(386);
    pub const OUTLINE_OFFSET: Property = Property(387);
    pub const OUTLINE_STYLE: Property = Property(388);
    pub const OUTLINE_WIDTH: Property = Property(389);
    pub const OVERFLOW_ANCHOR: Property = Property(390);
    pub const OVERFLOW_BLOCK: Property = Property(391);
    pub const OVERFLOW_CLIP_MARGIN: Property = Property(392);
    pub const OVERFLOW_INLINE: Property = Property(393);
    pub const OVERLAY: Property = Property(394);
    pub const OVERSCROLL_BEHAVIOR_BLOCK: Property = Property(395);
    pub const OVERSCROLL_BEHAVIOR_INLINE: Property = Property(396);
    pub const OVERSCROLL_BEHAVIOR_X: Property = Property(397);
    pub const OVERSCROLL_BEHAVIOR_Y: Property = Property(398);
    pub const PAGE: Property = Property(399);
    pub const POSITION_ANCHOR: Property = Property(400);
    pub const POSITION_AREA: Property = Property(401);
    pub const POSITION_TRY_FALLBACKS: Property = Property(402);
    pub const POSITION_TRY_ORDER: Property = Property(403);
    pub const POSITION_VISIBILITY: Property = Property(404);
    pub const R: Property = Property(405);
    pub const RESIZE: Property = Property(406);
    pub const ROW_RULE_BREAK: Property = Property(407);
    pub const ROW_RULE_COLOR: Property = Property(408);
    pub const ROW_RULE_INSET_CAP_END: Property = Property(409);
    pub const ROW_RULE_INSET_CAP_START: Property = Property(410);
    pub const ROW_RULE_INSET_JUNCTION_END: Property = Property(411);
    pub const ROW_RULE_INSET_JUNCTION_START: Property = Property(412);
    pub const ROW_RULE_STYLE: Property = Property(413);
    pub const ROW_RULE_VISIBILITY_ITEMS: Property = Property(414);
    pub const ROW_RULE_WIDTH: Property = Property(415);
    pub const RULE_OVERLAP: Property = Property(416);
    pub const RX: Property = Property(417);
    pub const RY: Property = Property(418);
    pub const SCROLL_AXIS_LOCK: Property = Property(419);
    pub const SCROLL_BEHAVIOR: Property = Property(420);
    pub const SCROLL_MARGIN_BLOCK_END: Property = Property(421);
    pub const SCROLL_MARGIN_BLOCK_START: Property = Property(422);
    pub const SCROLL_MARGIN_BOTTOM: Property = Property(423);
    pub const SCROLL_MARGIN_INLINE_END: Property = Property(424);
    pub const SCROLL_MARGIN_INLINE_START: Property = Property(425);
    pub const SCROLL_MARGIN_LEFT: Property = Property(426);
    pub const SCROLL_MARGIN_RIGHT: Property = Property(427);
    pub const SCROLL_MARGIN_TOP: Property = Property(428);
    pub const SCROLL_MARKER_GROUP: Property = Property(429);
    pub const SCROLL_PADDING_BLOCK_END: Property = Property(430);
    pub const SCROLL_PADDING_BLOCK_START: Property = Property(431);
    pub const SCROLL_PADDING_BOTTOM: Property = Property(432);
    pub const SCROLL_PADDING_INLINE_END: Property = Property(433);
    pub const SCROLL_PADDING_INLINE_START: Property = Property(434);
    pub const SCROLL_PADDING_LEFT: Property = Property(435);
    pub const SCROLL_PADDING_RIGHT: Property = Property(436);
    pub const SCROLL_PADDING_TOP: Property = Property(437);
    pub const SCROLL_SNAP_ALIGN: Property = Property(438);
    pub const SCROLL_SNAP_STOP: Property = Property(439);
    pub const SCROLL_SNAP_TYPE: Property = Property(440);
    pub const SCROLL_TARGET_GROUP: Property = Property(441);
    pub const SCROLLBAR_GUTTER: Property = Property(442);
    pub const SCROLLBAR_WIDTH: Property = Property(443);
    pub const SHAPE_IMAGE_THRESHOLD: Property = Property(444);
    pub const SHAPE_MARGIN: Property = Property(445);
    pub const SHAPE_OUTSIDE: Property = Property(446);
    pub const SIZE: Property = Property(447);
    pub const STOP_COLOR: Property = Property(448);
    pub const STOP_OPACITY: Property = Property(449);
    pub const TABLE_LAYOUT: Property = Property(450);
    pub const TEXT_BOX_TRIM: Property = Property(451);
    pub const TEXT_DECORATION_COLOR: Property = Property(452);
    pub const TEXT_DECORATION_INSET: Property = Property(453);
    pub const TEXT_DECORATION_LINE: Property = Property(454);
    pub const TEXT_DECORATION_STYLE: Property = Property(455);
    pub const TEXT_DECORATION_THICKNESS: Property = Property(456);
    pub const TEXT_GROUP_ALIGN: Property = Property(457);
    pub const TEXT_OVERFLOW: Property = Property(458);
    pub const TOUCH_ACTION: Property = Property(459);
    pub const UNICODE_BIDI: Property = Property(460);
    pub const USER_SELECT: Property = Property(461);
    pub const VECTOR_EFFECT: Property = Property(462);
    pub const WHITE_SPACE_TRIM: Property = Property(463);
    pub const WRAP_INSIDE: Property = Property(464);
    pub const X: Property = Property(465);
    pub const Y: Property = Property(466);
    pub const ZOOM: Property = Property(467);
    pub const WEBKIT_LINE_CLAMP: Property = Property(468);
    pub const WEBKIT_TEXT_STROKE: Property = Property(469);
    pub const ALL: Property = Property(470);
    pub const ANIMATION: Property = Property(471);
    pub const ANIMATION_RANGE: Property = Property(472);
    pub const BACKGROUND: Property = Property(473);
    pub const BACKGROUND_POSITION: Property = Property(474);
    pub const BORDER: Property = Property(475);
    pub const BORDER_BLOCK: Property = Property(476);
    pub const BORDER_BLOCK_COLOR: Property = Property(477);
    pub const BORDER_BLOCK_END: Property = Property(478);
    pub const BORDER_BLOCK_END_RADIUS: Property = Property(479);
    pub const BORDER_BLOCK_START: Property = Property(480);
    pub const BORDER_BLOCK_START_RADIUS: Property = Property(481);
    pub const BORDER_BLOCK_STYLE: Property = Property(482);
    pub const BORDER_BLOCK_WIDTH: Property = Property(483);
    pub const BORDER_BOTTOM: Property = Property(484);
    pub const BORDER_BOTTOM_RADIUS: Property = Property(485);
    pub const BORDER_COLOR: Property = Property(486);
    pub const BORDER_IMAGE: Property = Property(487);
    pub const BORDER_INLINE: Property = Property(488);
    pub const BORDER_INLINE_COLOR: Property = Property(489);
    pub const BORDER_INLINE_END: Property = Property(490);
    pub const BORDER_INLINE_END_RADIUS: Property = Property(491);
    pub const BORDER_INLINE_START: Property = Property(492);
    pub const BORDER_INLINE_START_RADIUS: Property = Property(493);
    pub const BORDER_INLINE_STYLE: Property = Property(494);
    pub const BORDER_INLINE_WIDTH: Property = Property(495);
    pub const BORDER_LEFT: Property = Property(496);
    pub const BORDER_LEFT_RADIUS: Property = Property(497);
    pub const BORDER_RADIUS: Property = Property(498);
    pub const BORDER_RIGHT: Property = Property(499);
    pub const BORDER_RIGHT_RADIUS: Property = Property(500);
    pub const BORDER_STYLE: Property = Property(501);
    pub const BORDER_TOP: Property = Property(502);
    pub const BORDER_TOP_RADIUS: Property = Property(503);
    pub const BORDER_WIDTH: Property = Property(504);
    pub const COLOR_ADJUST: Property = Property(505);
    pub const COLUMN_RULE: Property = Property(506);
    pub const COLUMN_RULE_INSET: Property = Property(507);
    pub const COLUMN_RULE_INSET_CAP: Property = Property(508);
    pub const COLUMN_RULE_INSET_END: Property = Property(509);
    pub const COLUMN_RULE_INSET_JUNCTION: Property = Property(510);
    pub const COLUMN_RULE_INSET_START: Property = Property(511);
    pub const COLUMNS: Property = Property(512);
    pub const CONTAIN_INTRINSIC_SIZE: Property = Property(513);
    pub const CONTAINER: Property = Property(514);
    pub const CORNER: Property = Property(515);
    pub const CORNER_BLOCK_END: Property = Property(516);
    pub const CORNER_BLOCK_END_SHAPE: Property = Property(517);
    pub const CORNER_BLOCK_START: Property = Property(518);
    pub const CORNER_BLOCK_START_SHAPE: Property = Property(519);
    pub const CORNER_BOTTOM: Property = Property(520);
    pub const CORNER_BOTTOM_LEFT: Property = Property(521);
    pub const CORNER_BOTTOM_RIGHT: Property = Property(522);
    pub const CORNER_BOTTOM_SHAPE: Property = Property(523);
    pub const CORNER_END_END: Property = Property(524);
    pub const CORNER_END_START: Property = Property(525);
    pub const CORNER_INLINE_END: Property = Property(526);
    pub const CORNER_INLINE_END_SHAPE: Property = Property(527);
    pub const CORNER_INLINE_START: Property = Property(528);
    pub const CORNER_INLINE_START_SHAPE: Property = Property(529);
    pub const CORNER_LEFT: Property = Property(530);
    pub const CORNER_LEFT_SHAPE: Property = Property(531);
    pub const CORNER_RIGHT: Property = Property(532);
    pub const CORNER_RIGHT_SHAPE: Property = Property(533);
    pub const CORNER_SHAPE: Property = Property(534);
    pub const CORNER_START_END: Property = Property(535);
    pub const CORNER_START_START: Property = Property(536);
    pub const CORNER_TOP: Property = Property(537);
    pub const CORNER_TOP_LEFT: Property = Property(538);
    pub const CORNER_TOP_RIGHT: Property = Property(539);
    pub const CORNER_TOP_SHAPE: Property = Property(540);
    pub const FLEX: Property = Property(541);
    pub const FLEX_FLOW: Property = Property(542);
    pub const FONT: Property = Property(543);
    pub const FONT_SYNTHESIS: Property = Property(544);
    pub const FONT_VARIANT: Property = Property(545);
    pub const GAP: Property = Property(546);
    pub const GRID: Property = Property(547);
    pub const GRID_AREA: Property = Property(548);
    pub const GRID_COLUMN: Property = Property(549);
    pub const GRID_ROW: Property = Property(550);
    pub const GRID_TEMPLATE: Property = Property(551);
    pub const INSET: Property = Property(552);
    pub const INSET_BLOCK: Property = Property(553);
    pub const INSET_INLINE: Property = Property(554);
    pub const LINE_CLAMP: Property = Property(555);
    pub const LIST_STYLE: Property = Property(556);
    pub const MARGIN: Property = Property(557);
    pub const MARGIN_BLOCK: Property = Property(558);
    pub const MARGIN_INLINE: Property = Property(559);
    pub const MARKER: Property = Property(560);
    pub const MASK: Property = Property(561);
    pub const MASK_BORDER: Property = Property(562);
    pub const OFFSET: Property = Property(563);
    pub const OUTLINE: Property = Property(564);
    pub const OVERFLOW: Property = Property(565);
    pub const OVERSCROLL_BEHAVIOR: Property = Property(566);
    pub const PADDING: Property = Property(567);
    pub const PADDING_BLOCK: Property = Property(568);
    pub const PADDING_INLINE: Property = Property(569);
    pub const PAGE_BREAK_AFTER: Property = Property(570);
    pub const PAGE_BREAK_BEFORE: Property = Property(571);
    pub const PAGE_BREAK_INSIDE: Property = Property(572);
    pub const PLACE_CONTENT: Property = Property(573);
    pub const PLACE_ITEMS: Property = Property(574);
    pub const PLACE_SELF: Property = Property(575);
    pub const POSITION_TRY: Property = Property(576);
    pub const ROW_RULE: Property = Property(577);
    pub const ROW_RULE_INSET: Property = Property(578);
    pub const ROW_RULE_INSET_CAP: Property = Property(579);
    pub const ROW_RULE_INSET_END: Property = Property(580);
    pub const ROW_RULE_INSET_JUNCTION: Property = Property(581);
    pub const ROW_RULE_INSET_START: Property = Property(582);
    pub const RULE: Property = Property(583);
    pub const RULE_BREAK: Property = Property(584);
    pub const RULE_COLOR: Property = Property(585);
    pub const RULE_INSET: Property = Property(586);
    pub const RULE_INSET_CAP: Property = Property(587);
    pub const RULE_INSET_END: Property = Property(588);
    pub const RULE_INSET_JUNCTION: Property = Property(589);
    pub const RULE_INSET_START: Property = Property(590);
    pub const RULE_STYLE: Property = Property(591);
    pub const RULE_VISIBILITY_ITEMS: Property = Property(592);
    pub const RULE_WIDTH: Property = Property(593);
    pub const SCROLL_MARGIN: Property = Property(594);
    pub const SCROLL_MARGIN_BLOCK: Property = Property(595);
    pub const SCROLL_MARGIN_INLINE: Property = Property(596);
    pub const SCROLL_PADDING: Property = Property(597);
    pub const SCROLL_PADDING_BLOCK: Property = Property(598);
    pub const SCROLL_PADDING_INLINE: Property = Property(599);
    pub const SCROLL_TIMELINE: Property = Property(600);
    pub const TEXT_BOX: Property = Property(601);
    pub const TEXT_DECORATION: Property = Property(602);
    pub const TEXT_EMPHASIS: Property = Property(603);
    pub const TEXT_SPACING: Property = Property(604);
    pub const TEXT_WRAP: Property = Property(605);
    pub const TRANSITION: Property = Property(606);
    pub const VIEW_TIMELINE: Property = Property(607);
    pub const WHITE_SPACE: Property = Property(608);
}

impl Word {
    pub const NEGATIVE_INFINITY: Word = Word(0);
    pub const INTERNAL_CENTER: Word = Word(1);
    pub const WEBKIT_BODY: Word = Word(2);
    pub const WEBKIT_BOX: Word = Word(3);
    pub const WEBKIT_CALC: Word = Word(4);
    pub const WEBKIT_CENTER: Word = Word(5);
    pub const WEBKIT_CROSS_FADE: Word = Word(6);
    pub const WEBKIT_FILL_AVAILABLE: Word = Word(7);
    pub const WEBKIT_FLEX: Word = Word(8);
    pub const WEBKIT_IMAGE_SET: Word = Word(9);
    pub const WEBKIT_INLINE_BOX: Word = Word(10);
    pub const WEBKIT_INLINE_FLEX: Word = Word(11);
    pub const WEBKIT_LEFT: Word = Word(12);
    pub const WEBKIT_LEGACY: Word = Word(13);
    pub const WEBKIT_MATCH_PARENT: Word = Word(14);
    pub const WEBKIT_RIGHT: Word = Word(15);
    pub const A: Word = Word(16);
    pub const A3: Word = Word(17);
    pub const A4: Word = Word(18);
    pub const A5: Word = Word(19);
    pub const A98_RGB: Word = Word(20);
    pub const ABS: Word = Word(21);
    pub const ABSOLUTE: Word = Word(22);
    pub const ACCUMULATE: Word = Word(23);
    pub const ACOS: Word = Word(24);
    pub const ADD: Word = Word(25);
    pub const AFTER: Word = Word(26);
    pub const AFTER_EDGE: Word = Word(27);
    pub const ALIAS: Word = Word(28);
    pub const ALL: Word = Word(29);
    pub const ALL_PETITE_CAPS: Word = Word(30);
    pub const ALL_SCROLL: Word = Word(31);
    pub const ALL_SMALL_CAPS: Word = Word(32);
    pub const ALLOW_DISCRETE: Word = Word(33);
    pub const ALLOW_END: Word = Word(34);
    pub const ALLOW_KEYWORDS: Word = Word(35);
    pub const ALPHA: Word = Word(36);
    pub const ALPHABETIC: Word = Word(37);
    pub const ALTERNATE: Word = Word(38);
    pub const ALTERNATE_REVERSE: Word = Word(39);
    pub const ALWAYS: Word = Word(40);
    pub const ANCHOR: Word = Word(41);
    pub const ANCHOR_CENTER: Word = Word(42);
    pub const ANCHOR_SIZE: Word = Word(43);
    pub const ANCHOR_VALID: Word = Word(44);
    pub const ANCHOR_VISIBLE: Word = Word(45);
    pub const ANCHORED: Word = Word(46);
    pub const ANNOTATION: Word = Word(47);
    pub const ANTIALIASED: Word = Word(48);
    pub const ANY: Word = Word(49);
    pub const ANYWHERE: Word = Word(50);
    pub const ARC: Word = Word(51);
    pub const AROUND: Word = Word(52);
    pub const ASIN: Word = Word(53);
    pub const AT: Word = Word(54);
    pub const ATAN: Word = Word(55);
    pub const ATAN2: Word = Word(56);
    pub const ATTR: Word = Word(57);
    pub const AUTO: Word = Word(58);
    pub const AUTO_ADD: Word = Word(59);
    pub const AUTO_FILL: Word = Word(60);
    pub const AUTO_FIT: Word = Word(61);
    pub const AUTO_FLOW: Word = Word(62);
    pub const AUTO_PHRASE: Word = Word(63);
    pub const AVOID: Word = Word(64);
    pub const AVOID_COLUMN: Word = Word(65);
    pub const AVOID_PAGE: Word = Word(66);
    pub const AVOID_REGION: Word = Word(67);
    pub const B: Word = Word(68);
    pub const B4: Word = Word(69);
    pub const B5: Word = Word(70);
    pub const BACKWARDS: Word = Word(71);
    pub const BALANCE: Word = Word(72);
    pub const BALANCE_ALL: Word = Word(73);
    pub const BAR: Word = Word(74);
    pub const BASE_SELECT: Word = Word(75);
    pub const BASELINE: Word = Word(76);
    pub const BEFORE: Word = Word(77);
    pub const BEFORE_EDGE: Word = Word(78);
    pub const BETWEEN: Word = Word(79);
    pub const BEVEL: Word = Word(80);
    pub const BIDI_OVERRIDE: Word = Word(81);
    pub const BLINK: Word = Word(82);
    pub const BLOCK: Word = Word(83);
    pub const BLOCK_AXIS: Word = Word(84);
    pub const BLOCK_END: Word = Word(85);
    pub const BLOCK_MATH: Word = Word(86);
    pub const BLOCK_START: Word = Word(87);
    pub const BLUR: Word = Word(88);
    pub const BOLD: Word = Word(89);
    pub const BOLDER: Word = Word(90);
    pub const BORDER_AREA: Word = Word(91);
    pub const BORDER_BOX: Word = Word(92);
    pub const BOTH: Word = Word(93);
    pub const BOTH_EDGES: Word = Word(94);
    pub const BOTTOM: Word = Word(95);
    pub const BOUNDING_BOX: Word = Word(96);
    pub const BREAK_ALL: Word = Word(97);
    pub const BREAK_SPACES: Word = Word(98);
    pub const BREAK_WORD: Word = Word(99);
    pub const BRIGHTNESS: Word = Word(100);
    pub const BUTT: Word = Word(101);
    pub const BUTTON: Word = Word(102);
    pub const BY: Word = Word(103);
    pub const C: Word = Word(104);
    pub const CALC: Word = Word(105);
    pub const CALC_SIZE: Word = Word(106);
    pub const CAP: Word = Word(107);
    pub const CAP_HEIGHT: Word = Word(108);
    pub const CAPITALIZE: Word = Word(109);
    pub const CAPTION: Word = Word(110);
    pub const CCW: Word = Word(111);
    pub const CELL: Word = Word(112);
    pub const CENTER: Word = Word(113);
    pub const CENTRAL: Word = Word(114);
    pub const CH_WIDTH: Word = Word(115);
    pub const CHAIN: Word = Word(116);
    pub const CHARACTER_VARIANT: Word = Word(117);
    pub const CHECKBOX: Word = Word(118);
    pub const CIRCLE: Word = Word(119);
    pub const CLAMP: Word = Word(120);
    pub const CLIP: Word = Word(121);
    pub const CLONE: Word = Word(122);
    pub const CLOSE: Word = Word(123);
    pub const CLOSE_QUOTE: Word = Word(124);
    pub const CLOSEST_CORNER: Word = Word(125);
    pub const CLOSEST_SIDE: Word = Word(126);
    pub const COL_RESIZE: Word = Word(127);
    pub const COLLAPSE: Word = Word(128);
    pub const COLOR: Word = Word(129);
    pub const COLOR_BURN: Word = Word(130);
    pub const COLOR_DODGE: Word = Word(131);
    pub const COLOR_MIX: Word = Word(132);
    pub const COLUMN: Word = Word(133);
    pub const COLUMN_OVER_ROW: Word = Word(134);
    pub const COLUMN_REVERSE: Word = Word(135);
    pub const COMMON_LIGATURES: Word = Word(136);
    pub const COMPACT: Word = Word(137);
    pub const CONDENSED: Word = Word(138);
    pub const CONIC_GRADIENT: Word = Word(139);
    pub const CONSISTENT: Word = Word(140);
    pub const CONSTRAINED: Word = Word(141);
    pub const CONTAIN: Word = Word(142);
    pub const CONTENT: Word = Word(143);
    pub const CONTENT_BLOCK_SIZE: Word = Word(144);
    pub const CONTENT_BOX: Word = Word(145);
    pub const CONTENT_HEIGHT: Word = Word(146);
    pub const CONTENT_INLINE_SIZE: Word = Word(147);
    pub const CONTENT_WIDTH: Word = Word(148);
    pub const CONTENTS: Word = Word(149);
    pub const CONTEXT_FILL: Word = Word(150);
    pub const CONTEXT_MENU: Word = Word(151);
    pub const CONTEXT_STROKE: Word = Word(152);
    pub const CONTEXTUAL: Word = Word(153);
    pub const CONTRAST: Word = Word(154);
    pub const CONTRAST_COLOR: Word = Word(155);
    pub const COPY: Word = Word(156);
    pub const COS: Word = Word(157);
    pub const COUNTER: Word = Word(158);
    pub const COUNTERS: Word = Word(159);
    pub const COVER: Word = Word(160);
    pub const CRISP_EDGES: Word = Word(161);
    pub const CRISPEDGES: Word = Word(162);
    pub const CROSS_FADE: Word = Word(163);
    pub const CROSSHAIR: Word = Word(164);
    pub const CUBIC_BEZIER: Word = Word(165);
    pub const CURRENTCOLOR: Word = Word(166);
    pub const CURSIVE: Word = Word(167);
    pub const CURVE: Word = Word(168);
    pub const CW: Word = Word(169);
    pub const CYCLIC: Word = Word(170);
    pub const DARK: Word = Word(171);
    pub const DARKEN: Word = Word(172);
    pub const DASHED: Word = Word(173);
    pub const DECREASING: Word = Word(174);
    pub const DEFAULT: Word = Word(175);
    pub const DENSE: Word = Word(176);
    pub const DIAGONAL_FRACTIONS: Word = Word(177);
    pub const DIFFERENCE: Word = Word(178);
    pub const DIGITS: Word = Word(179);
    pub const DISC: Word = Word(180);
    pub const DISCARD: Word = Word(181);
    pub const DISCARD_AFTER: Word = Word(182);
    pub const DISCARD_BEFORE: Word = Word(183);
    pub const DISCARD_INNER: Word = Word(184);
    pub const DISCRETIONARY_LIGATURES: Word = Word(185);
    pub const DISPLAY_P3: Word = Word(186);
    pub const DISPLAY_P3_LINEAR: Word = Word(187);
    pub const DISTRIBUTE: Word = Word(188);
    pub const DOT: Word = Word(189);
    pub const DOTTED: Word = Word(190);
    pub const DOUBLE: Word = Word(191);
    pub const DOUBLE_CIRCLE: Word = Word(192);
    pub const DOWN: Word = Word(193);
    pub const DRAG: Word = Word(194);
    pub const DROP: Word = Word(195);
    pub const DROP_SHADOW: Word = Word(196);
    pub const DYNAMIC: Word = Word(197);
    pub const DYNAMIC_RANGE_LIMIT_MIX: Word = Word(198);
    pub const E: Word = Word(199);
    pub const E_RESIZE: Word = Word(200);
    pub const EACH_LINE: Word = Word(201);
    pub const EASE: Word = Word(202);
    pub const EASE_IN: Word = Word(203);
    pub const EASE_IN_OUT: Word = Word(204);
    pub const EASE_OUT: Word = Word(205);
    pub const ECONOMY: Word = Word(206);
    pub const ELEMENT: Word = Word(207);
    pub const ELLIPSE: Word = Word(208);
    pub const ELLIPSIS: Word = Word(209);
    pub const EMBED: Word = Word(210);
    pub const EMOJI: Word = Word(211);
    pub const END: Word = Word(212);
    pub const ENTRY: Word = Word(213);
    pub const ENTRY_CROSSING: Word = Word(214);
    pub const ENV: Word = Word(215);
    pub const EVENODD: Word = Word(216);
    pub const EW_RESIZE: Word = Word(217);
    pub const EX: Word = Word(218);
    pub const EX_HEIGHT: Word = Word(219);
    pub const EXACT: Word = Word(220);
    pub const EXCLUDE: Word = Word(221);
    pub const EXCLUSION: Word = Word(222);
    pub const EXIT: Word = Word(223);
    pub const EXIT_CROSSING: Word = Word(224);
    pub const EXP: Word = Word(225);
    pub const EXPANDED: Word = Word(226);
    pub const EXTRA_CONDENSED: Word = Word(227);
    pub const EXTRA_EXPANDED: Word = Word(228);
    pub const FANGSONG: Word = Word(229);
    pub const FANTASY: Word = Word(230);
    pub const FARTHEST_CORNER: Word = Word(231);
    pub const FARTHEST_SIDE: Word = Word(232);
    pub const FILL: Word = Word(233);
    pub const FILL_BOX: Word = Word(234);
    pub const FILLED: Word = Word(235);
    pub const FILTER: Word = Word(236);
    pub const FIRST: Word = Word(237);
    pub const FIT_CONTENT: Word = Word(238);
    pub const FIXED: Word = Word(239);
    pub const FIXED_POSITION: Word = Word(240);
    pub const FLAT: Word = Word(241);
    pub const FLEX: Word = Word(242);
    pub const FLEX_END: Word = Word(243);
    pub const FLEX_START: Word = Word(244);
    pub const FLIP_BLOCK: Word = Word(245);
    pub const FLIP_INLINE: Word = Word(246);
    pub const FLIP_START: Word = Word(247);
    pub const FLIP_X: Word = Word(248);
    pub const FLIP_Y: Word = Word(249);
    pub const FLOW: Word = Word(250);
    pub const FLOW_END: Word = Word(251);
    pub const FLOW_ROOT: Word = Word(252);
    pub const FLOW_START: Word = Word(253);
    pub const FORCE_END: Word = Word(254);
    pub const FORWARDS: Word = Word(255);
    pub const FRAGMENTS: Word = Word(256);
    pub const FROM: Word = Word(257);
    pub const FROM_FONT: Word = Word(258);
    pub const FROM_IMAGE: Word = Word(259);
    pub const FULL_SIZE_KANA: Word = Word(260);
    pub const FULL_WIDTH: Word = Word(261);
    pub const G: Word = Word(262);
    pub const GEOMETRICPRECISION: Word = Word(263);
    pub const GRAB: Word = Word(264);
    pub const GRABBING: Word = Word(265);
    pub const GRAMMAR_ERROR: Word = Word(266);
    pub const GRAYSCALE: Word = Word(267);
    pub const GRID: Word = Word(268);
    pub const GRID_LANES: Word = Word(269);
    pub const GROOVE: Word = Word(270);
    pub const GROW: Word = Word(271);
    pub const H: Word = Word(272);
    pub const HALF_BORDER_BOX: Word = Word(273);
    pub const HANGING: Word = Word(274);
    pub const HARD_LIGHT: Word = Word(275);
    pub const HEIGHT: Word = Word(276);
    pub const HELP: Word = Word(277);
    pub const HIDDEN: Word = Word(278);
    pub const HIDE: Word = Word(279);
    pub const HIGH_QUALITY: Word = Word(280);
    pub const HISTORICAL_FORMS: Word = Word(281);
    pub const HISTORICAL_LIGATURES: Word = Word(282);
    pub const HLINE: Word = Word(283);
    pub const HORIZONTAL: Word = Word(284);
    pub const HORIZONTAL_TB: Word = Word(285);
    pub const HSL: Word = Word(286);
    pub const HSLA: Word = Word(287);
    pub const HUE: Word = Word(288);
    pub const HUE_ROTATE: Word = Word(289);
    pub const HWB: Word = Word(290);
    pub const HYPOT: Word = Word(291);
    pub const IC_HEIGHT: Word = Word(292);
    pub const IC_WIDTH: Word = Word(293);
    pub const ICON: Word = Word(294);
    pub const IDEOGRAPH_ALPHA: Word = Word(295);
    pub const IDEOGRAPH_NUMERIC: Word = Word(296);
    pub const IDEOGRAPHIC: Word = Word(297);
    pub const IDEOGRAPHIC_INK: Word = Word(298);
    pub const IDEOGRAPHIC_SPACE: Word = Word(299);
    pub const IF: Word = Word(300);
    pub const IMAGE: Word = Word(301);
    pub const IMAGE_SET: Word = Word(302);
    pub const IN: Word = Word(303);
    pub const INCREASING: Word = Word(304);
    pub const INERT: Word = Word(305);
    pub const INFINITE: Word = Word(306);
    pub const INFINITY: Word = Word(307);
    pub const INHERIT: Word = Word(308);
    pub const INITIAL: Word = Word(309);
    pub const INLINE: Word = Word(310);
    pub const INLINE_AXIS: Word = Word(311);
    pub const INLINE_BLOCK: Word = Word(312);
    pub const INLINE_END: Word = Word(313);
    pub const INLINE_FLEX: Word = Word(314);
    pub const INLINE_GRID: Word = Word(315);
    pub const INLINE_GRID_LANES: Word = Word(316);
    pub const INLINE_MATH: Word = Word(317);
    pub const INLINE_SIZE: Word = Word(318);
    pub const INLINE_START: Word = Word(319);
    pub const INLINE_TABLE: Word = Word(320);
    pub const INSERT: Word = Word(321);
    pub const INSET: Word = Word(322);
    pub const INSIDE: Word = Word(323);
    pub const INTER_CHARACTER: Word = Word(324);
    pub const INTER_WORD: Word = Word(325);
    pub const INTERSECT: Word = Word(326);
    pub const INTERSECTION: Word = Word(327);
    pub const INVERT: Word = Word(328);
    pub const ISOLATE: Word = Word(329);
    pub const ISOLATE_OVERRIDE: Word = Word(330);
    pub const ITALIC: Word = Word(331);
    pub const JIS_B4: Word = Word(332);
    pub const JIS_B5: Word = Word(333);
    pub const JIS04: Word = Word(334);
    pub const JIS78: Word = Word(335);
    pub const JIS83: Word = Word(336);
    pub const JIS90: Word = Word(337);
    pub const JUMP_BOTH: Word = Word(338);
    pub const JUMP_END: Word = Word(339);
    pub const JUMP_NONE: Word = Word(340);
    pub const JUMP_START: Word = Word(341);
    pub const JUSTIFY: Word = Word(342);
    pub const JUSTIFY_ALL: Word = Word(343);
    pub const KEEP_ALL: Word = Word(344);
    pub const KEEP_HANGUL: Word = Word(345);
    pub const L: Word = Word(346);
    pub const LAB: Word = Word(347);
    pub const LANDSCAPE: Word = Word(348);
    pub const LARGE: Word = Word(349);
    pub const LARGER: Word = Word(350);
    pub const LAST: Word = Word(351);
    pub const LAYOUT: Word = Word(352);
    pub const LCH: Word = Word(353);
    pub const LEDGER: Word = Word(354);
    pub const LEFT: Word = Word(355);
    pub const LEGACY: Word = Word(356);
    pub const LEGAL: Word = Word(357);
    pub const LETTER: Word = Word(358);
    pub const LIGHT: Word = Word(359);
    pub const LIGHT_DARK: Word = Word(360);
    pub const LIGHTEN: Word = Word(361);
    pub const LIGHTER: Word = Word(362);
    pub const LINE: Word = Word(363);
    pub const LINE_THROUGH: Word = Word(364);
    pub const LINEAR: Word = Word(365);
    pub const LINEAR_GRADIENT: Word = Word(366);
    pub const LINEARRGB: Word = Word(367);
    pub const LINING_NUMS: Word = Word(368);
    pub const LINKS: Word = Word(369);
    pub const LIST_ITEM: Word = Word(370);
    pub const LISTBOX: Word = Word(371);
    pub const LITERAL_PUNCTUATION: Word = Word(372);
    pub const LOCAL: Word = Word(373);
    pub const LOG: Word = Word(374);
    pub const LOGICAL: Word = Word(375);
    pub const LONGER: Word = Word(376);
    pub const LOOSE: Word = Word(377);
    pub const LOWERCASE: Word = Word(378);
    pub const LTR: Word = Word(379);
    pub const LUMINANCE: Word = Word(380);
    pub const LUMINOSITY: Word = Word(381);
    pub const MANDATORY: Word = Word(382);
    pub const MANIPULATION: Word = Word(383);
    pub const MANUAL: Word = Word(384);
    pub const MARGIN_BOX: Word = Word(385);
    pub const MARKERS: Word = Word(386);
    pub const MATCH_ELEMENT: Word = Word(387);
    pub const MATCH_PARENT: Word = Word(388);
    pub const MATCH_SOURCE: Word = Word(389);
    pub const MATH: Word = Word(390);
    pub const MATH_AUTO: Word = Word(391);
    pub const MATHEMATICAL: Word = Word(392);
    pub const MATRIX: Word = Word(393);
    pub const MATRIX3D: Word = Word(394);
    pub const MAX: Word = Word(395);
    pub const MAX_CONTENT: Word = Word(396);
    pub const MEDIUM: Word = Word(397);
    pub const MENU: Word = Word(398);
    pub const MENULIST: Word = Word(399);
    pub const MENULIST_BUTTON: Word = Word(400);
    pub const MERGE: Word = Word(401);
    pub const MESSAGE_BOX: Word = Word(402);
    pub const METER: Word = Word(403);
    pub const MIDDLE: Word = Word(404);
    pub const MIN: Word = Word(405);
    pub const MIN_CONTENT: Word = Word(406);
    pub const MINMAX: Word = Word(407);
    pub const MITER: Word = Word(408);
    pub const MIXED: Word = Word(409);
    pub const MOD: Word = Word(410);
    pub const MONOSPACE: Word = Word(411);
    pub const MOST_BLOCK_SIZE: Word = Word(412);
    pub const MOST_HEIGHT: Word = Word(413);
    pub const MOST_INLINE_SIZE: Word = Word(414);
    pub const MOST_WIDTH: Word = Word(415);
    pub const MOVE: Word = Word(416);
    pub const MULTIPLY: Word = Word(417);
    pub const N_RESIZE: Word = Word(418);
    pub const NAN: Word = Word(419);
    pub const NE_RESIZE: Word = Word(420);
    pub const NEAREST: Word = Word(421);
    pub const NESW_RESIZE: Word = Word(422);
    pub const NO_AUTOSPACE: Word = Word(423);
    pub const NO_CHANGE: Word = Word(424);
    pub const NO_CLIP: Word = Word(425);
    pub const NO_CLOSE_QUOTE: Word = Word(426);
    pub const NO_COMMON_LIGATURES: Word = Word(427);
    pub const NO_CONTEXTUAL: Word = Word(428);
    pub const NO_DISCRETIONARY_LIGATURES: Word = Word(429);
    pub const NO_DRAG: Word = Word(430);
    pub const NO_DROP: Word = Word(431);
    pub const NO_ELLIPSIS: Word = Word(432);
    pub const NO_HISTORICAL_LIGATURES: Word = Word(433);
    pub const NO_LIMIT: Word = Word(434);
    pub const NO_OPEN_QUOTE: Word = Word(435);
    pub const NO_OVERFLOW: Word = Word(436);
    pub const NO_PUNCTUATION: Word = Word(437);
    pub const NO_REPEAT: Word = Word(438);
    pub const NON_ROTATION: Word = Word(439);
    pub const NON_SCALING_SIZE: Word = Word(440);
    pub const NON_SCALING_STROKE: Word = Word(441);
    pub const NONE: Word = Word(442);
    pub const NONZERO: Word = Word(443);
    pub const NORMAL: Word = Word(444);
    pub const NOT_ALLOWED: Word = Word(445);
    pub const NOTCH: Word = Word(446);
    pub const NOWRAP: Word = Word(447);
    pub const NS_RESIZE: Word = Word(448);
    pub const NUMERIC: Word = Word(449);
    pub const NUMERIC_ONLY: Word = Word(450);
    pub const NW_RESIZE: Word = Word(451);
    pub const NWSE_RESIZE: Word = Word(452);
    pub const OBLIQUE: Word = Word(453);
    pub const OBLIQUE_ONLY: Word = Word(454);
    pub const OF: Word = Word(455);
    pub const OFF: Word = Word(456);
    pub const OKLAB: Word = Word(457);
    pub const OKLCH: Word = Word(458);
    pub const OLDSTYLE_NUMS: Word = Word(459);
    pub const ON: Word = Word(460);
    pub const ONLY: Word = Word(461);
    pub const OPACITY: Word = Word(462);
    pub const OPEN: Word = Word(463);
    pub const OPEN_QUOTE: Word = Word(464);
    pub const OPTIMIZELEGIBILITY: Word = Word(465);
    pub const OPTIMIZESPEED: Word = Word(466);
    pub const ORDINAL: Word = Word(467);
    pub const ORIGIN: Word = Word(468);
    pub const ORNAMENTS: Word = Word(469);
    pub const OUTSET: Word = Word(470);
    pub const OUTSIDE: Word = Word(471);
    pub const OVER: Word = Word(472);
    pub const OVERFLOW: Word = Word(473);
    pub const OVERLAP_JOIN: Word = Word(474);
    pub const OVERLAY: Word = Word(475);
    pub const OVERLINE: Word = Word(476);
    pub const PADDING_BOX: Word = Word(477);
    pub const PAGE: Word = Word(478);
    pub const PAGINATE: Word = Word(479);
    pub const PAINT: Word = Word(480);
    pub const PAINTED: Word = Word(481);
    pub const PAIR: Word = Word(482);
    pub const PALETTE_MIX: Word = Word(483);
    pub const PAN_DOWN: Word = Word(484);
    pub const PAN_LEFT: Word = Word(485);
    pub const PAN_RIGHT: Word = Word(486);
    pub const PAN_UP: Word = Word(487);
    pub const PAN_X: Word = Word(488);
    pub const PAN_Y: Word = Word(489);
    pub const PATH: Word = Word(490);
    pub const PAUSED: Word = Word(491);
    pub const PER_LINE: Word = Word(492);
    pub const PER_LINE_ALL: Word = Word(493);
    pub const PERSPECTIVE: Word = Word(494);
    pub const PETITE_CAPS: Word = Word(495);
    pub const PI: Word = Word(496);
    pub const PINCH_ZOOM: Word = Word(497);
    pub const PIXELATED: Word = Word(498);
    pub const PLAINTEXT: Word = Word(499);
    pub const PLUS_LIGHTER: Word = Word(500);
    pub const POINTER: Word = Word(501);
    pub const POLYGON: Word = Word(502);
    pub const PORTRAIT: Word = Word(503);
    pub const POSITION: Word = Word(504);
    pub const POW: Word = Word(505);
    pub const PRE: Word = Word(506);
    pub const PRE_LINE: Word = Word(507);
    pub const PRE_WRAP: Word = Word(508);
    pub const PRESERVE: Word = Word(509);
    pub const PRESERVE_3D: Word = Word(510);
    pub const PRESERVE_BREAKS: Word = Word(511);
    pub const PRESERVE_PARENT_COLOR: Word = Word(512);
    pub const PRESERVE_SPACES: Word = Word(513);
    pub const PRETTY: Word = Word(514);
    pub const PRINT: Word = Word(515);
    pub const PROGRESS: Word = Word(516);
    pub const PROGRESS_BAR: Word = Word(517);
    pub const PROPHOTO_RGB: Word = Word(518);
    pub const PROPORTIONAL_NUMS: Word = Word(519);
    pub const PROPORTIONAL_WIDTH: Word = Word(520);
    pub const PROXIMITY: Word = Word(521);
    pub const PUNCTUATION: Word = Word(522);
    pub const PUSH_BUTTON: Word = Word(523);
    pub const R: Word = Word(524);
    pub const RADIAL_GRADIENT: Word = Word(525);
    pub const RADIO: Word = Word(526);
    pub const RAISE: Word = Word(527);
    pub const RAY: Word = Word(528);
    pub const READ_ONLY: Word = Word(529);
    pub const READ_WRITE: Word = Word(530);
    pub const READ_WRITE_PLAINTEXT_ONLY: Word = Word(531);
    pub const REC2020: Word = Word(532);
    pub const REC2100_HLG: Word = Word(533);
    pub const REC2100_LINEAR: Word = Word(534);
    pub const REC2100_PQ: Word = Word(535);
    pub const RECT: Word = Word(536);
    pub const RECTO: Word = Word(537);
    pub const REGION: Word = Word(538);
    pub const RELATIVE: Word = Word(539);
    pub const REM: Word = Word(540);
    pub const REPEAT: Word = Word(541);
    pub const REPEAT_X: Word = Word(542);
    pub const REPEAT_Y: Word = Word(543);
    pub const REPEATING_CONIC_GRADIENT: Word = Word(544);
    pub const REPEATING_LINEAR_GRADIENT: Word = Word(545);
    pub const REPEATING_RADIAL_GRADIENT: Word = Word(546);
    pub const REPLACE: Word = Word(547);
    pub const RESET_SIZE: Word = Word(548);
    pub const REVERSE: Word = Word(549);
    pub const REVERSED: Word = Word(550);
    pub const REVERT: Word = Word(551);
    pub const REVERT_LAYER: Word = Word(552);
    pub const REVERT_RULE: Word = Word(553);
    pub const RGB: Word = Word(554);
    pub const RGBA: Word = Word(555);
    pub const RIDGE: Word = Word(556);
    pub const RIGHT: Word = Word(557);
    pub const ROOT: Word = Word(558);
    pub const ROTATE: Word = Word(559);
    pub const ROTATE3D: Word = Word(560);
    pub const ROTATEX: Word = Word(561);
    pub const ROTATEY: Word = Word(562);
    pub const ROTATEZ: Word = Word(563);
    pub const ROUND: Word = Word(564);
    pub const ROW: Word = Word(565);
    pub const ROW_OVER_COLUMN: Word = Word(566);
    pub const ROW_RESIZE: Word = Word(567);
    pub const ROW_REVERSE: Word = Word(568);
    pub const RTL: Word = Word(569);
    pub const RUBY: Word = Word(570);
    pub const RUBY_BASE: Word = Word(571);
    pub const RUBY_BASE_CONTAINER: Word = Word(572);
    pub const RUBY_TEXT: Word = Word(573);
    pub const RUBY_TEXT_CONTAINER: Word = Word(574);
    pub const RUN_IN: Word = Word(575);
    pub const RUNNING: Word = Word(576);
    pub const S: Word = Word(577);
    pub const S_RESIZE: Word = Word(578);
    pub const SAFE: Word = Word(579);
    pub const SANS_SERIF: Word = Word(580);
    pub const SATURATE: Word = Word(581);
    pub const SATURATION: Word = Word(582);
    pub const SCALE: Word = Word(583);
    pub const SCALE_DOWN: Word = Word(584);
    pub const SCALE3D: Word = Word(585);
    pub const SCALEX: Word = Word(586);
    pub const SCALEY: Word = Word(587);
    pub const SCALEZ: Word = Word(588);
    pub const SCOOP: Word = Word(589);
    pub const SCREEN: Word = Word(590);
    pub const SCROLL: Word = Word(591);
    pub const SCROLL_POSITION: Word = Word(592);
    pub const SCROLL_STATE: Word = Word(593);
    pub const SE_RESIZE: Word = Word(594);
    pub const SEARCHFIELD: Word = Word(595);
    pub const SEARCHFIELD_CANCEL_BUTTON: Word = Word(596);
    pub const SELF: Word = Word(597);
    pub const SELF_BLOCK: Word = Word(598);
    pub const SELF_BLOCK_END: Word = Word(599);
    pub const SELF_BLOCK_START: Word = Word(600);
    pub const SELF_END: Word = Word(601);
    pub const SELF_INLINE: Word = Word(602);
    pub const SELF_INLINE_END: Word = Word(603);
    pub const SELF_INLINE_START: Word = Word(604);
    pub const SELF_START: Word = Word(605);
    pub const SELF_X_END: Word = Word(606);
    pub const SELF_X_START: Word = Word(607);
    pub const SELF_Y_END: Word = Word(608);
    pub const SELF_Y_START: Word = Word(609);
    pub const SEMI_CONDENSED: Word = Word(610);
    pub const SEMI_EXPANDED: Word = Word(611);
    pub const SEPARATE: Word = Word(612);
    pub const SEPIA: Word = Word(613);
    pub const SERIF: Word = Word(614);
    pub const SESAME: Word = Word(615);
    pub const SHAPE: Word = Word(616);
    pub const SHORTER: Word = Word(617);
    pub const SHOW: Word = Word(618);
    pub const SHRINK: Word = Word(619);
    pub const SIDES: Word = Word(620);
    pub const SIDEWAYS: Word = Word(621);
    pub const SIDEWAYS_LR: Word = Word(622);
    pub const SIDEWAYS_RL: Word = Word(623);
    pub const SIGN: Word = Word(624);
    pub const SIMPLIFIED: Word = Word(625);
    pub const SIN: Word = Word(626);
    pub const SIZE: Word = Word(627);
    pub const SKEW: Word = Word(628);
    pub const SKEWX: Word = Word(629);
    pub const SKEWY: Word = Word(630);
    pub const SLASHED_ZERO: Word = Word(631);
    pub const SLICE: Word = Word(632);
    pub const SLIDER_HORIZONTAL: Word = Word(633);
    pub const SLIDER_VERTICAL: Word = Word(634);
    pub const SMALL: Word = Word(635);
    pub const SMALL_CAPS: Word = Word(636);
    pub const SMALL_CAPTION: Word = Word(637);
    pub const SMALLER: Word = Word(638);
    pub const SMOOTH: Word = Word(639);
    pub const SNAP: Word = Word(640);
    pub const SOFT_LIGHT: Word = Word(641);
    pub const SOLID: Word = Word(642);
    pub const SPACE: Word = Word(643);
    pub const SPACE_ALL: Word = Word(644);
    pub const SPACE_AROUND: Word = Word(645);
    pub const SPACE_BETWEEN: Word = Word(646);
    pub const SPACE_EVENLY: Word = Word(647);
    pub const SPACE_FIRST: Word = Word(648);
    pub const SPACES: Word = Word(649);
    pub const SPAN: Word = Word(650);
    pub const SPAN_ALL: Word = Word(651);
    pub const SPAN_BLOCK_END: Word = Word(652);
    pub const SPAN_BLOCK_START: Word = Word(653);
    pub const SPAN_BOTTOM: Word = Word(654);
    pub const SPAN_END: Word = Word(655);
    pub const SPAN_INLINE_END: Word = Word(656);
    pub const SPAN_INLINE_START: Word = Word(657);
    pub const SPAN_LEFT: Word = Word(658);
    pub const SPAN_RIGHT: Word = Word(659);
    pub const SPAN_SELF_BLOCK_END: Word = Word(660);
    pub const SPAN_SELF_BLOCK_START: Word = Word(661);
    pub const SPAN_SELF_END: Word = Word(662);
    pub const SPAN_SELF_INLINE_END: Word = Word(663);
    pub const SPAN_SELF_INLINE_START: Word = Word(664);
    pub const SPAN_SELF_START: Word = Word(665);
    pub const SPAN_SELF_X_END: Word = Word(666);
    pub const SPAN_SELF_X_START: Word = Word(667);
    pub const SPAN_SELF_Y_END: Word = Word(668);
    pub const SPAN_SELF_Y_START: Word = Word(669);
    pub const SPAN_START: Word = Word(670);
    pub const SPAN_TOP: Word = Word(671);
    pub const SPAN_X_END: Word = Word(672);
    pub const SPAN_X_START: Word = Word(673);
    pub const SPAN_Y_END: Word = Word(674);
    pub const SPAN_Y_START: Word = Word(675);
    pub const SPELL_OUT: Word = Word(676);
    pub const SPELLING_ERROR: Word = Word(677);
    pub const SQRT: Word = Word(678);
    pub const SQUARE: Word = Word(679);
    pub const SQUARE_BUTTON: Word = Word(680);
    pub const SQUIRCLE: Word = Word(681);
    pub const SRC: Word = Word(682);
    pub const SRGB: Word = Word(683);
    pub const SRGB_LINEAR: Word = Word(684);
    pub const STABLE: Word = Word(685);
    pub const STACKED_FRACTIONS: Word = Word(686);
    pub const STANDARD: Word = Word(687);
    pub const START: Word = Word(688);
    pub const STATIC: Word = Word(689);
    pub const STATUS_BAR: Word = Word(690);
    pub const STEP_END: Word = Word(691);
    pub const STEP_START: Word = Word(692);
    pub const STEPS: Word = Word(693);
    pub const STICKY: Word = Word(694);
    pub const STRETCH: Word = Word(695);
    pub const STRICT: Word = Word(696);
    pub const STROKE: Word = Word(697);
    pub const STROKE_BOX: Word = Word(698);
    pub const STYLE: Word = Word(699);
    pub const STYLESET: Word = Word(700);
    pub const STYLISTIC: Word = Word(701);
    pub const SUB: Word = Word(702);
    pub const SUBGRID: Word = Word(703);
    pub const SUBPIXEL_ANTIALIASED: Word = Word(704);
    pub const SUBTRACT: Word = Word(705);
    pub const SUPER: Word = Word(706);
    pub const SUPERELLIPSE: Word = Word(707);
    pub const SW_RESIZE: Word = Word(708);
    pub const SWASH: Word = Word(709);
    pub const SYMBOLIC: Word = Word(710);
    pub const SYMBOLS: Word = Word(711);
    pub const SYSTEM_UI: Word = Word(712);
    pub const TABLE: Word = Word(713);
    pub const TABLE_CAPTION: Word = Word(714);
    pub const TABLE_CELL: Word = Word(715);
    pub const TABLE_COLUMN: Word = Word(716);
    pub const TABLE_COLUMN_GROUP: Word = Word(717);
    pub const TABLE_FOOTER_GROUP: Word = Word(718);
    pub const TABLE_HEADER_GROUP: Word = Word(719);
    pub const TABLE_ROW: Word = Word(720);
    pub const TABLE_ROW_GROUP: Word = Word(721);
    pub const TABS: Word = Word(722);
    pub const TABULAR_NUMS: Word = Word(723);
    pub const TAN: Word = Word(724);
    pub const TEXT: Word = Word(725);
    pub const TEXT_AFTER_EDGE: Word = Word(726);
    pub const TEXT_BEFORE_EDGE: Word = Word(727);
    pub const TEXT_BOTTOM: Word = Word(728);
    pub const TEXT_TOP: Word = Word(729);
    pub const TEXTAREA: Word = Word(730);
    pub const TEXTFIELD: Word = Word(731);
    pub const THICK: Word = Word(732);
    pub const THIN: Word = Word(733);
    pub const TITLING_CAPS: Word = Word(734);
    pub const TO: Word = Word(735);
    pub const TO_ZERO: Word = Word(736);
    pub const TOP: Word = Word(737);
    pub const TRADITIONAL: Word = Word(738);
    pub const TRANSLATE: Word = Word(739);
    pub const TRANSLATE3D: Word = Word(740);
    pub const TRANSLATEX: Word = Word(741);
    pub const TRANSLATEY: Word = Word(742);
    pub const TRANSLATEZ: Word = Word(743);
    pub const TRIANGLE: Word = Word(744);
    pub const TRIM_ALL: Word = Word(745);
    pub const TRIM_BOTH: Word = Word(746);
    pub const TRIM_END: Word = Word(747);
    pub const TRIM_START: Word = Word(748);
    pub const TYPE: Word = Word(749);
    pub const UI_MONOSPACE: Word = Word(750);
    pub const UI_ROUNDED: Word = Word(751);
    pub const UI_SANS_SERIF: Word = Word(752);
    pub const UI_SERIF: Word = Word(753);
    pub const ULTRA_CONDENSED: Word = Word(754);
    pub const ULTRA_EXPANDED: Word = Word(755);
    pub const UNDER: Word = Word(756);
    pub const UNDERLINE: Word = Word(757);
    pub const UNDERSCORE: Word = Word(758);
    pub const UNICASE: Word = Word(759);
    pub const UNICODE: Word = Word(760);
    pub const UNSAFE: Word = Word(761);
    pub const UNSET: Word = Word(762);
    pub const UP: Word = Word(763);
    pub const UPPERCASE: Word = Word(764);
    pub const UPRIGHT: Word = Word(765);
    pub const URL: Word = Word(766);
    pub const USE_SCRIPT: Word = Word(767);
    pub const VAR: Word = Word(768);
    pub const VERSO: Word = Word(769);
    pub const VERTICAL: Word = Word(770);
    pub const VERTICAL_LR: Word = Word(771);
    pub const VERTICAL_RL: Word = Word(772);
    pub const VERTICAL_TEXT: Word = Word(773);
    pub const VIEW: Word = Word(774);
    pub const VIEW_BOX: Word = Word(775);
    pub const VISIBLE: Word = Word(776);
    pub const VISIBLEFILL: Word = Word(777);
    pub const VISIBLEPAINTED: Word = Word(778);
    pub const VISIBLESTROKE: Word = Word(779);
    pub const VISUAL: Word = Word(780);
    pub const VLINE: Word = Word(781);
    pub const W: Word = Word(782);
    pub const W_RESIZE: Word = Word(783);
    pub const WAIT: Word = Word(784);
    pub const WAVY: Word = Word(785);
    pub const WEIGHT: Word = Word(786);
    pub const WIDTH: Word = Word(787);
    pub const WITH: Word = Word(788);
    pub const WRAP: Word = Word(789);
    pub const WRAP_REVERSE: Word = Word(790);
    pub const X: Word = Word(791);
    pub const X_END: Word = Word(792);
    pub const X_LARGE: Word = Word(793);
    pub const X_SMALL: Word = Word(794);
    pub const X_START: Word = Word(795);
    pub const XX_LARGE: Word = Word(796);
    pub const XX_SMALL: Word = Word(797);
    pub const XXX_LARGE: Word = Word(798);
    pub const XYWH: Word = Word(799);
    pub const XYZ: Word = Word(800);
    pub const XYZ_D50: Word = Word(801);
    pub const XYZ_D65: Word = Word(802);
    pub const Y: Word = Word(803);
    pub const Y_END: Word = Word(804);
    pub const Y_START: Word = Word(805);
    pub const Z: Word = Word(806);
    pub const ZOOM_IN: Word = Word(807);
    pub const ZOOM_OUT: Word = Word(808);
}
