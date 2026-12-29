/**
 * Takes the tables of VP9 out of the VP9 Bitstream & Decoding Process
 * Specification, turned into text by `pdftotext -layout`, and writes them as
 * Rust.
 *
 * Usage: node tools/vp9.mjs <specification.txt> <out.rs>
 */
import { readFileSync, writeFileSync } from "node:fs";

const [source, target] = process.argv.slice(2);
const text = readFileSync(source, "utf8")
  .split("\n")
  .filter((line) => !/Copyright ©|Decoding Process Specification - v/.test(line))
  .join("\n")
  .replace(/\/\*[\s\S]*?\*\//g, "")
  .replace(/\/\/.*/g, "");

/**
 * Returns the numbers of a table.
 *
 * @param {string} name What it is called in the specification.
 * @param {number} count How many numbers it has.
 * @returns {number[]} The numbers.
 */
function numbers(name, count) {
  const found = new RegExp(`(?<![\\w])${name}\\s*\\[[^={}]*\\]\\s*=\\s*\\{`).exec(text);
  if (!found) {
    throw new Error(`${name} is not there`);
  }
  let depth = 1;
  let end = found.index + found[0].length;
  const from = end;
  while (depth > 0) {
    depth += text[end] === "{" ? 1 : text[end] === "}" ? -1 : 0;
    end += 1;
  }
  const values = text.slice(from, end).match(/-?\d+/g).map(Number);
  if (values.length !== count) {
    throw new Error(`${name} has ${values.length} numbers, not ${count}`);
  }
  return values;
}

/**
 * Writes numbers as nested arrays.
 *
 * @param {number[]} values The numbers.
 * @param {number[]} sizes How many parts each level has.
 * @returns {string} The Rust expression.
 */
function nested(values, sizes) {
  if (sizes.length === 1) {
    return `[${values.join(", ")}]`;
  }
  const size = values.length / sizes[0];
  const parts = Array.from({ length: sizes[0] }, (_, at) =>
    nested(values.slice(at * size, (at + 1) * size), sizes.slice(1)),
  );
  return `[${parts.join(", ")}]`;
}

const tables = [
  ["SCAN_4", "The order of the coefficients of 4 by 4 samples.", "default_scan_4x4", [16], "u16"],
  ["COLUMNS_4", "The same for what changes mostly downwards.", "col_scan_4x4", [16], "u16"],
  ["ROWS_4", "The same for what changes mostly to the right.", "row_scan_4x4", [16], "u16"],
  ["SCAN_8", "The order of the coefficients of 8 by 8 samples.", "default_scan_8x8", [64], "u16"],
  ["COLUMNS_8", "The same for what changes mostly downwards.", "col_scan_8x8", [64], "u16"],
  ["ROWS_8", "The same for what changes mostly to the right.", "row_scan_8x8", [64], "u16"],
  ["SCAN_16", "The order of the coefficients of 16 by 16 samples.", "default_scan_16x16", [256], "u16"],
  ["COLUMNS_16", "The same for what changes mostly downwards.", "col_scan_16x16", [256], "u16"],
  ["ROWS_16", "The same for what changes mostly to the right.", "row_scan_16x16", [256], "u16"],
  ["SCAN_32", "The order of the coefficients of 32 by 32 samples.", "default_scan_32x32", [1024], "u16"],
  ["PARETO", "The chances of large tokens by every other chance of one that is not one.", "pareto_table", [128, 8], "u8"],
  ["FIRST_STEPS", "What first coefficients are multiplied with, by depth.", "dc_qlookup", [3, 256], "u16"],
  ["STEPS", "What other coefficients are multiplied with, by depth.", "ac_qlookup", [3, 256], "u16"],
  ["FILTERS", "The weights of eight samples, by kind and by sixteenths of the way.", "subpel_filters", [4, 16, 8], "i16"],
  ["NEAR", "Where blocks lie, downwards and to the right, whose vectors are likely, by size.", "mv_ref_blocks", [13, 8, 2], "i8"],
  ["CHANGES", "How much a chance changes, by the number that is written.", "inv_map_table", [255], "u8"],
  ["KEY_PARTITIONS", "The chances of partitions in key frames.", "kf_partition_probs", [16, 3], "u8"],
  ["KEY_MODES", "The chances of modes in key frames, by those above and to the left.", "kf_y_mode_probs", [10, 10, 9], "u8"],
  ["KEY_TINT_MODES", "The chances of modes of colour in key frames, by that of brightness.", "kf_uv_mode_probs", [10, 9], "u8"],
  ["PARTITIONS", "The chances of partitions at the start.", "default_partition_probs", [16, 3], "u8"],
  ["MODES", "The chances of modes at the start, by size.", "default_y_mode_probs", [4, 9], "u8"],
  ["TINT_MODES", "The chances of modes of colour at the start, by that of brightness.", "default_uv_mode_probs", [10, 9], "u8"],
  ["SKIPS", "The chances at the start that a block has coefficients.", "default_skip_prob", [3], "u8"],
  ["INTERS", "The chances at the start that a block is predicted from itself.", "default_is_inter_prob", [4], "u8"],
  ["PAIRS", "The chances at the start that a block has one reference.", "default_comp_mode_prob", [5], "u8"],
  ["PAIR_REFERENCES", "The chances at the start of the other reference of pairs.", "default_comp_ref_prob", [5], "u8"],
  ["REFERENCES", "The chances at the start of single references.", "default_single_ref_prob", [5, 2], "u8"],
  ["SIZES", "The chances of sizes of transforms at the start, by the largest and by the neighbors.", "default_tx_probs", [4, 2, 3], "u8"],
  ["VECTOR_MODES", "The chances at the start of how a vector is found.", "default_inter_mode_probs", [7, 3], "u8"],
  ["KINDS", "The chances of filters at the start.", "default_interp_filter_probs", [4, 2], "u8"],
  ["JOINTS", "The chances at the start of which parts of a vector change.", "default_mv_joint_probs", [3], "u8"],
  ["SIGNS", "The chances at the start that a part of a vector grows.", "default_mv_sign_prob", [2], "u8"],
  ["CLASSES", "The chances at the start of how much a part of a vector changes.", "default_mv_class_probs", [2, 10], "u8"],
  ["SMALLS", "The chances at the start of the whole step of small changes.", "default_mv_class0_bit_prob", [2], "u8"],
  ["BITS", "The chances at the start of the bits of large changes.", "default_mv_bits_prob", [2, 10], "u8"],
  ["SMALL_QUARTERS", "The chances at the start of the quarter steps of small changes.", "default_mv_class0_fr_probs", [2, 2, 3], "u8"],
  ["QUARTERS", "The chances at the start of the quarter steps of large changes.", "default_mv_fr_probs", [2, 3], "u8"],
  ["SMALL_EIGHTHS", "The chances at the start of the eighth steps of small changes.", "default_mv_class0_hp_prob", [2], "u8"],
  ["EIGHTHS", "The chances at the start of the eighth steps of large changes.", "default_mv_hp_prob", [2], "u8"],
  ["COEFFICIENTS", "The chances of tokens at the start.", "default_coef_probs", [4, 2, 2, 6, 6, 3], "u8", "super::chances::Coefficients"],
];
let out =
  "//! Tables of the VP9 Bitstream & Decoding Process Specification.\n//!\n//! Generated by `tools/vp9.mjs`.\n";
for (const [name, words, mark, sizes, type, alias] of tables) {
  const count = sizes.reduce((a, b) => a * b);
  const kind = alias ?? sizes.reduceRight((inner, size) => `[${inner}; ${size}]`, type);
  out += `\n/// ${words}\npub static ${name}: ${kind} = ${nested(numbers(mark, count), sizes)};\n`;
}
writeFileSync(target, out);
