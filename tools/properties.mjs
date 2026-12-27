/**
 * Turns the property definitions of the standards, as webref collects them,
 * into the tables of the crate `css`.
 *
 * Usage: node tools/properties.mjs <css.json> <output.rs>
 *
 * `properties.json` holds what differs from the standards: definitions of
 * properties and types, the longhands of shorthands, the groups whose values
 * are stored together and words that no definition mentions.
 */

import { readFileSync, writeFileSync } from "node:fs";

const [input, output] = process.argv.slice(2);
const { properties, types, functions } = JSON.parse(readFileSync(input, "utf8"));

/** Properties no browser has, by the start of their name. */
const UNKNOWN = `background-position-block background-position-inline background-repeat-block background-repeat-inline
block-ellipsis block-step bookmark- border-block-clip border-block-end-clip border-block-start-clip border-block-end-radius
border-block-start-radius border-bottom-clip border-bottom-radius border-boundary border-clip border-inline-clip
border-inline-end-clip border-inline-start-clip border-inline-end-radius border-inline-start-radius border-left-clip
border-left-radius border-limit border-right-clip border-right-radius border-top-clip border-top-radius border-shape box-shadow-
box-snap caret-animation caret-shape$ caret$ column-wrap continue copy-into corner$ corner-block-end$ corner-block-start$
corner-bottom$ corner-bottom-left$ corner-bottom-right$ corner-end-end$ corner-end-start$ corner-inline-end$
corner-inline-start$ corner-left$ corner-right$ corner-start-end$ corner-start-start$ corner-top$ corner-top-left$
corner-top-right$ cue environment fill-break fill-color fill-image fill-origin fill-position fill-repeat fill-size
fit-tolerance flex-line-count float-defer float-offset float-reference flow- footnote- frame-sizing front-limit
image-animation image-resolution initial-letter-align initial-letter-wrap inline-sizing input-security interactivity
interest-delay line-fit-edge line-grid line-height-step line-padding line-snap link-parameters margin-break
marker-side max-lines max-size min-intrinsic-sizing min-size nav- pause portal- position-context region-fragment rest
scroll-axis-lock scroll-group shape-inside shape-padding slider-orientation spatial speak string-set stroke-align
stroke-break stroke-color stroke-dash-corner stroke-dash-justify stroke-dashadjust stroke-dashcorner stroke-image
stroke-origin stroke-position stroke-repeat stroke-size text-align-all text-autospace-size text-decoration-skip$
text-decoration-skip-box text-decoration-skip-self text-decoration-skip-spaces text-emphasis-skip text-fit
text-group-align text-spacing$ voice- white-space-trim window-drag word-space-transform wrap- z-align-
size$ row-rule column-rule-break column-rule-inset column-rule-visibility rule hyphenate-limit-last hyphenate-limit-lines
hyphenate-limit-zone font-language-override$ inset-front inset-back scroll-marker-group scroll-target-group
display-visibility overscroll-container-type animation-delay- animation-range-center animation-trigger
event-trigger pointer-timeline timeline-trigger trigger-scope color-adjust column-height inset-top inset-right inset-bottom$
inset-left overflow-clip-margin- path-length text-decoration-inset reading- ruby-merge math-shift$ view-transition-scope
font-synthesis-position object-view-box$ glyph-orientation hanging-punctuation hyphenate-limit-chars line-clamp
position-visibility scroll-initial-target box-decoration-break baseline-source -webkit-user-select`.split(/\s+/);

/** Definitions that differ from the collected ones. */
const OVERRIDES = JSON.parse(readFileSync(new URL("properties.json", import.meta.url), "utf8"));

/** Reports whether a property is left out. */
const isUnknown = (name) =>
  UNKNOWN.some((entry) => (entry.endsWith("$") ? entry.slice(0, -1) === name : name.startsWith(entry)));

/** Puts a text on one line. */
const flat = (text) => (text ?? "").replace(/\s+/g, " ").trim();

const table = new Map();
const aliases = [["-webkit-user-select", "user-select"]];
for (const [name, [inherited, initial, syntax]] of Object.entries(OVERRIDES.properties)) {
  table.set(name, { inherited, initial, syntax });
}
for (const property of properties) {
  if (property.legacyAliasOf) {
    aliases.push([property.name, property.legacyAliasOf]);
    continue;
  }
  if (isUnknown(property.name) || !property.syntax || table.has(property.name)) continue;
  table.set(property.name, {
    inherited: flat(property.inherited).startsWith("yes"),
    initial: flat(property.initial),
    syntax: flat(property.syntax),
  });
}
table.set("white-space", { ...table.get("white-space"), syntax: "normal | pre | pre-wrap | pre-line | nowrap | break-spaces | <'white-space-collapse'> || <'text-wrap-mode'>" });

const shorthands = OVERRIDES.shorthands;
const isShorthand = (name) => name in shorthands;

/** Returns the number of the group of a property. */
const groupOf = (name) => {
  const { groups } = OVERRIDES;
  const fits = (entry) => (entry.endsWith("$") ? entry.slice(0, -1) === name : name.startsWith(entry));
  const { inherited } = table.get(name);
  const found = groups.findIndex((group, index) => (index < 3) === inherited && group.some(fits));
  return found >= 0 ? found : inherited ? 1 : groups.length - 1;
};

const LONG = [...table.keys()].filter((name) => !isShorthand(name));
LONG.sort((a, b) => groupOf(a) - groupOf(b) || (a < b ? -1 : 1));
const SHORT = [...table.keys()].filter(isShorthand).sort();
const NAMES = [...LONG, ...SHORT];
const numberOf = new Map(NAMES.map((name, index) => [name, index]));

/** Returns the name of a constant. */
const constant = (name) => {
  const upper = name.replace(/^-infinity$/, "negative-infinity").replace(/^-/, "").replace(/[^A-Za-z0-9]+/g, "_").toUpperCase();
  return /^[0-9]/.test(upper) ? `N${upper}` : upper;
};

const allTypes = new Map(Object.entries(OVERRIDES.types).map(([name, syntax]) => [name, syntax]));
for (const type of [...types, ...functions]) {
  const name = type.name.replace(/^<|>$/g, "");
  if (allTypes.has(name) || !type.syntax || /-token$/.test(name)) continue;
  allTypes.set(name, flat(type.syntax));
}
/** Types that are read by hand. */
const BUILTIN = new Set(`length percentage length-percentage number integer angle time resolution flex frequency string url
custom-ident dashed-ident ident color position bg-position ratio easing-function transform-origin declaration-value zero
hex-color dimension-token ident-token`.split(/\s+/));
const used = new Map();
const words = new Set(OVERRIDES.words);

/** Collects the types and words of a definition. */
const visit = (syntax) => {
  for (const [, name] of syntax.matchAll(/<([a-zA-Z][\w-]*(?:\(\))?)(?:\s*\[[^\]]*\])?>/g)) {
    if (BUILTIN.has(name) || used.has(name)) continue;
    const found = allTypes.get(name);
    if (found === undefined) throw new Error(`<${name}> is not defined in ${syntax}`);
    used.set(name, found);
    visit(found);
  }
  const rest = syntax.replace(/<[^>]*>/g, " ").replace(/'[^']*'/g, " ");
  for (const [word] of rest.matchAll(/-?[a-zA-Z][\w-]*/g)) words.add(word.toLowerCase());
};
for (const name of NAMES) visit(table.get(name).syntax);

const WORDS = [...words].sort();
const quote = JSON.stringify;
const LOGICAL = [];
const SIDES = ["top", "right", "bottom", "left"];
const PARTS = ["block-start", "block-end", "inline-start", "inline-end"];
for (const name of LONG) {
  const side = PARTS.findIndex((part) => name.includes(part));
  if (side >= 0) {
    const physical = SIDES.map((way) => name.replace(/^inset-/, "").replace(PARTS[side], way));
    if (physical.every((way) => numberOf.has(way))) LOGICAL.push([name, side, physical]);
  } else if (/(block|inline)(-size)?$/.test(name) && !/^(margin|padding)/.test(name)) {
    const isBlock = /block/.test(name);
    const make = (size, axis) =>
      name.includes("-size") || name === "block-size" || name === "inline-size"
        ? name.replace(/(block|inline)-size/, size)
        : name.replace(/(block|inline)$/, axis);
    const physical = [make("width", "x"), make("height", "y")];
    if (physical.every((way) => numberOf.has(way))) LOGICAL.push([name, isBlock ? 4 : 5, [...physical, ...physical]]);
  } else {
    const corner = /(start|end)-(start|end)/.exec(name);
    if (corner) {
      const physical = ["top-left", "top-right", "bottom-right", "bottom-left"].map((way) => name.replace(corner[0], way));
      LOGICAL.push([name, 6 + (corner[1] === "end" ? 2 : 0) + (corner[2] === "end" ? 1 : 0), physical]);
    }
  }
}

const bounds = OVERRIDES.groups.map((_, index) => LONG.findIndex((name) => groupOf(name) === index));
bounds.push(LONG.length);
const out = [];
const list = (doc, name, type, items) =>
  out.push(`/// ${doc}`, `pub static ${name}: [${type}; ${items.length}] = [`, ...items.map((item) => `    ${item},`), "];", "");
out.push("//! Made by `tools/properties.mjs`. Do not edit.", "", "#![allow(missing_docs)]", "");
out.push("use crate::property::{Definition, Property};", "use crate::word::Word;", "");
out.push("/// The number of properties that are no shorthands.", `pub const LONGHANDS: usize = ${LONG.length};`, "");
out.push("/// The number of groups of values that are stored together.", `pub const GROUPS: usize = ${OVERRIDES.groups.length};`, "");
list("Where each group starts.", "BOUNDS", "usize", bounds.map(String));
list("The properties by number.", "PROPERTIES", "Definition", NAMES.map((name) => {
  const { inherited, initial, syntax } = table.get(name);
  const parts = (shorthands[name] ?? []).map((part) => {
    if (!numberOf.has(part)) throw new Error(`${part} of ${name} is not there`);
    return `Property(${numberOf.get(part)})`;
  });
  return `Definition { name: ${quote(name)}, is_inherited: ${inherited}, initial: ${quote(initial)}, syntax: ${quote(syntax)}, longhands: &[${parts.join(", ")}] }`;
}));
list("Other names of properties.", "ALIASES", "(&str, Property)", aliases.filter(([, name]) => numberOf.has(name)).map(([alias, name]) => `(${quote(alias)}, Property(${numberOf.get(name)}))`));
list("Properties that depend on the direction of text: which side they are and what they stand for.", "LOGICAL", "(Property, u8, [Property; 4])",
  LOGICAL.map(([name, side, ways]) => `(Property(${numberOf.get(name)}), ${side}, [${ways.map((way) => `Property(${numberOf.get(way)})`).join(", ")}])`));
list("The definitions of types.", "TYPES", "(&str, &str)", [...used].sort(([a], [b]) => (a < b ? -1 : 1)).map(([name, syntax]) => `(${quote(name)}, ${quote(syntax)})`));
list("The words by number.", "WORDS", "&str", WORDS.map(quote));
out.push("impl Property {", ...NAMES.map((name, index) => `    pub const ${constant(name)}: Property = Property(${index});`), "}", "");
out.push("impl Word {", ...WORDS.map((word, index) => `    pub const ${constant(word)}: Word = Word(${index});`), "}", "");
writeFileSync(output, out.join("\n"));
