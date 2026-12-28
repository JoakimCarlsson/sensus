// Writes the large tables of AV1 from the source of its specification
// (https://github.com/AOMediaCodec/av1-spec) into one file:
// the chances of symbols, noise for grain, quantizers and their matrices, filters.
//
// Usage: node tools/av1.mjs <10.additional.tables.md> <08.decoding.process.md> crates/video/src/av1/tables.bin

import { readFileSync, writeFileSync } from 'node:fs';

const [tables, process_, out] = process.argv.slice(2);
const text = readFileSync(tables, 'utf8') + readFileSync(process_, 'utf8');

/** Returns all numbers of a table, in order. */
function numbers(name) {
  const start = text.search(new RegExp(`^ *${name} ?\\[[^=]*=\\s*\\{`, 'm'));
  if (start < 0) throw new Error(`${name} is missing`);
  let at = text.indexOf('{', text.indexOf('=', start));
  const from = at;
  let depth = 0;
  do {
    if (text[at] === '{') depth++;
    if (text[at] === '}') depth--;
    at++;
  } while (depth > 0);
  const body = text.slice(from, at).replace(/\/\*.*?\*\/|\/\/.*/g, '');
  return body.match(/-?\s*\d+(\s*\*\s*\d+)?/g)
    .map((part) => part.replace(/\s/g, '').split('*').reduce((product, factor) => product * factor, 1));
}

/** The tables of chances, in the order of the fields of `Chances`. */
const modes = ['Y_Mode', 'Uv_Mode_Cfl_Not_Allowed', 'Uv_Mode_Cfl_Allowed', 'Angle_Delta', 'Intrabc', 'Partition_W8',
  'Partition_W16', 'Partition_W32', 'Partition_W64', 'Partition_W128', 'Segment_Id', 'Segment_Id_Predicted', 'Tx_8x8',
  'Tx_16x16', 'Tx_32x32', 'Tx_64x64', 'Txfm_Split', 'Filter_Intra_Mode', 'Filter_Intra', 'Interp_Filter',
  'Motion_Mode', 'New_Mv', 'Zero_Mv', 'Ref_Mv', 'Compound_Mode', 'Drl_Mode', 'Is_Inter', 'Comp_Mode', 'Skip_Mode',
  'Skip', 'Comp_Ref', 'Comp_Bwd_Ref', 'Single_Ref', 'Palette_Y_Mode', 'Palette_Uv_Mode', 'Palette_Y_Size',
  'Palette_Uv_Size', ...[2, 3, 4, 5, 6, 7, 8].flatMap((size) => [`Palette_Size_${size}_Y_Color`,
    `Palette_Size_${size}_Uv_Color`]), 'Delta_Q', 'Delta_Lf', 'Intra_Tx_Type_Set1', 'Intra_Tx_Type_Set2',
  'Inter_Tx_Type_Set1', 'Inter_Tx_Type_Set2', 'Inter_Tx_Type_Set3', 'Use_Obmc', 'Inter_Intra', 'Comp_Ref_Type',
  'Cfl_Sign', 'Uni_Comp_Ref', 'Wedge_Inter_Intra', 'Comp_Group_Idx', 'Compound_Idx', 'Compound_Type',
  'Inter_Intra_Mode', 'Wedge_Index', 'Cfl_Alpha', 'Use_Wiener', 'Use_Sgrproj', 'Restoration_Type',
  'Intra_Frame_Y_Mode'];

/** The tables of chances of motion down and across, and whether they have both. */
const motion = [['Mv_Class', true], ['Mv_Fr', true], ['Mv_Class0_Fr', true], ['Mv_Class0_Bit'], ['Mv_Class0_Hp'],
  ['Mv_Sign'], ['Mv_Bit'], ['Mv_Hp']];

/** The tables of chances of coefficients, which there are for four ranges of quantizers. */
const coefficients = ['Txb_Skip', 'Eob_Pt_16', 'Eob_Pt_32', 'Eob_Pt_64', 'Eob_Pt_128', 'Eob_Pt_256', 'Eob_Pt_512',
  'Eob_Pt_1024', 'Eob_Extra', 'Dc_Sign', 'Coeff_Base_Eob', 'Coeff_Base', 'Coeff_Br'];

const words = modes.flatMap((name) => numbers(`Default_${name}_Cdf`));
for (let times = 0; times < 4; times++) words.push(...numbers('Default_Delta_Lf_Cdf'));
for (let context = 0; context < 2; context++) {
  words.push(...numbers('Default_Mv_Joint_Cdf'));
  for (let direction = 0; direction < 2; direction++) {
    for (const [name, hasBoth] of motion) {
      const all = numbers(`Default_${name}_Cdf`);
      const half = all.length / 2;
      words.push(...(hasBoth ? all.slice(direction * half, (direction + 1) * half) : all));
    }
  }
}
console.log('chances', words.length);
for (let range = 0; range < 4; range++) {
  for (const name of coefficients) {
    const all = numbers(`Default_${name}_Cdf`);
    words.push(...all.slice(all.length / 4 * range, all.length / 4 * (range + 1)));
  }
}
console.log('with coefficients', words.length);
for (const name of ['Gaussian_Sequence', 'Dc_Qlookup', 'Ac_Qlookup', 'Warped_Filters', 'Upscale_Filter']) {
  words.push(...numbers(name));
}

/** The matrices of 32 by 32 numbers up to the diagonal and those of 16 by 32; all others are parts of them. */
const matrices = numbers('Quantizer_Matrix');
const bytes = [];
for (let at = 0; at < matrices.length; at += 3344) {
  for (let y = 0; y < 32; y++) for (let x = 0; x <= y; x++) bytes.push(matrices[at + 336 + y * 32 + x]);
  for (let index = 0; index < 512; index++) bytes.push(matrices[at + 1680 + index]);
}
const data = Buffer.alloc(words.length * 2 + bytes.length);
words.forEach((word, index) => data.writeUInt16LE(word & 0xffff, index * 2));
Buffer.from(bytes).copy(data, words.length * 2);
writeFileSync(out, data);
console.log('words', words.length, 'bytes', bytes.length, 'size', data.length);
