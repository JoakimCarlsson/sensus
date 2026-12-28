/**
 * Writes the tests of the web platform that are run, by the manifest of the
 * suite: `harness.list`, `pictures.list` and `crashes.list`, one address to a
 * line.
 *
 * Usage: node tools/wpt.mjs <manifest.json> <folder>
 *
 * The manifest is made by `wpt manifest -p <manifest.json>` in the suite. Left
 * out are tests that need a driver, a permission or HTTP/3, tentative ones, and
 * features no other browser than Chrome is going to have.
 */

import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [input, folder] = process.argv.slice(2);

/** The folders whose tests are run. */
const FOLDERS = `dom html css url encoding streams storage webstorage workers fetch xhr custom-elements shadow-dom
intersection-observer resize-observer performance-timeline user-timing hr-time FileAPI webmessaging websockets eventsource
domparsing domxpath selection geometry cookies x-frame-options content-security-policy/frame-ancestors`.split(/\s+/);

/** Folders below them that are left out. */
const OMITTED = `css/css-paint-api css/css-layout-api css/css-animation-worklet css/css-image-animation
html/user-activation fetch/private-network-access fetch/local-network-access fetch/fetch-later`.split(/\s+/);

/** The kinds of tests and the lists they go to. */
const LISTS = { testharness: "harness", reftest: "pictures", crashtest: "crashes" };

/** Reports whether a path is in one of some folders. */
const isIn = (path, folders) => folders.some((each) => path.startsWith(`${each}/`));

/** Yields the path of each file of a part of the manifest with its tests. */
function* files(node, path) {
  for (const [name, below] of Object.entries(node)) {
    const own = path ? `${path}/${name}` : name;
    if (Array.isArray(below)) yield [own, below.slice(1)];
    else yield* files(below, own);
  }
}

const { items } = JSON.parse(readFileSync(input, "utf8"));
for (const [kind, list] of Object.entries(LISTS)) {
  const found = [];
  for (const [path, tests] of files(items[kind] ?? {}, "")) {
    if (!isIn(path, FOLDERS) || isIn(path, OMITTED) || /\.tentative\b|\/tentative\//.test(path)) continue;
    for (const test of tests) {
      const address = test[0] || path;
      if (test.at(-1).testdriver || /shadowrealm|wpt_flags=(websocket|webtransport)-h3/.test(address)) continue;
      found.push(`/${address}`);
    }
  }
  writeFileSync(join(folder, `${list}.list`), `${found.sort().join("\n")}\n`);
  console.log(`${list}: ${found.length}`);
}
