/**
 * Turns the interface definitions of the web platform into the tables of the
 * crate `web`.
 *
 * Usage: node tools/idl.mjs <web-platform-tests> <output>
 *
 * All numbers are little endian. The output starts with the places of these
 * parts: interfaces, members, dictionaries, enumerations, signatures, texts.
 * Each is described where it is written.
 */

import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";

const [suite, output] = process.argv.slice(2);
const { parse } = createRequire(import.meta.url)(resolve(suite, "resources/webidl2/lib/webidl2.js"));

/** The specifications that are read. */
const SPECS = `webidl dom html uievents pointerevents input-events touch-events cssom cssom-view
css-font-loading css-fonts css-fonts-5 local-font-access css-conditional css-conditional-5 css-anchor-position css-cascade css-cascade-6 css-animations css-animations-2 css-transitions
css-transitions-2 css-counter-styles css-properties-values-api css-nesting css-typed-om css-contain css-highlight-api
css-view-transitions css-pseudo css-images-4 web-animations web-animations-2 scroll-animations geometry SVG svg-animations svg-paths
filter-effects css-masking fetch xhr url urlpattern encoding streams compression FileAPI webcrypto
webcrypto-secure-curves websockets storage IndexedDB intersection-observer resize-observer performance-timeline
user-timing hr-time navigation-timing resource-timing server-timing paint-timing largest-contentful-paint
event-timing element-timing layout-instability longtasks selection-api permissions clipboard-apis fullscreen
service-workers web-locks trusted-types notifications geolocation cookiestore requestidlecallback reporting CSP
mathml-core console scheduling-apis screen-orientation wai-aria beacon web-share vibration gamepad battery-status
netinfo device-memory ua-client-hints webvtt css-shadow mediacapture-streams entries-api background-sync
referrer-policy sri savedata gpc page-lifecycle media-capabilities mediasession picture-in-picture pointerlock
wasm-js-api wasm-web-api push-api credential-management webauthn fedcm mediaqueries-5 compat autofill-event
keyboard-lock screen-wake-lock orientation-event speech-api file-system-access fs edit-context secure-payment-confirmation
idle-detection netinfo webaudio media-source media-playback-quality mediacapture-fromelement remote-playback
audio-output autoplay-detection mediastream-recording mediacapture-transform webcodecs webcodecs-avc-codec-registration
webcodecs-aac-codec-registration webcodecs-av1-codec-registration webcodecs-opus-codec-registration webcodecs-vp9-codec-registration webgl1 webgl2 ANGLE_instanced_arrays EXT_blend_minmax
EXT_color_buffer_float EXT_color_buffer_half_float EXT_float_blend EXT_frag_depth EXT_shader_texture_lod EXT_sRGB
EXT_texture_compression_bptc EXT_texture_compression_rgtc EXT_texture_filter_anisotropic EXT_texture_mirror_clamp_to_edge
EXT_texture_norm16 KHR_parallel_shader_compile OES_draw_buffers_indexed OES_element_index_uint OES_fbo_render_mipmap
OES_standard_derivatives OES_texture_float OES_texture_float_linear OES_texture_half_float OES_texture_half_float_linear
OES_vertex_array_object WEBGL_color_buffer_float WEBGL_compressed_texture_astc WEBGL_compressed_texture_etc
WEBGL_compressed_texture_etc1 WEBGL_compressed_texture_s3tc WEBGL_compressed_texture_s3tc_srgb WEBGL_debug_renderer_info
WEBGL_debug_shaders WEBGL_depth_texture WEBGL_draw_buffers WEBGL_lose_context WEBGL_multi_draw`
  .split(/\s+/);

const interfaces = new Map();
const mixins = new Map();
const dictionaries = new Map();
const enums = new Map();
const typedefs = new Map();
const callbacks = new Map();
const includes = [];

/** Returns the extended attribute with a name, if there is one. */
const attribute = (item, name) => item.extAttrs?.find((entry) => entry.name === name);

/** Returns the text or list an extended attribute was given. */
const argument = (entry) => {
  if (entry?.rhs?.type === "*") return "*";
  const value = entry?.rhs?.value;
  if (Array.isArray(value)) return value.map((item) => String(item.value ?? item).replace(/"/g, ""));
  return value === undefined ? undefined : String(value).replace(/^"|"$/g, "");
};

/** Returns the bits of the globals that see something, or those of its owner. */
const exposure = (item, inherited) => {
  const entry = attribute(item, "Exposed");
  if (!entry) return inherited;
  const names = [argument(entry)].flat();
  const bits = { Window: 1, Worker: 14, DedicatedWorker: 2, SharedWorker: 4, ServiceWorker: 8, "*": 15 };
  return names.reduce((sum, name) => sum | (bits[name] ?? 0), 0);
};

/**
 * What browsers have and no specification that is read says. A member with
 * `[Override]` replaces those of the same name.
 */
const EXTRAS = `
partial interface ShadowRoot {
  Element? elementFromPoint(double x, double y);
  sequence<Element> elementsFromPoint(double x, double y);
};
partial interface Document {
  readonly attribute boolean webkitIsFullScreen;
};
partial interface NetworkInformation {
  readonly attribute boolean saveData;
};
partial interface PerformanceNavigationTiming {
  readonly attribute DOMHighResTimeStamp activationStart;
};
partial interface Navigator {
  readonly attribute boolean webdriver;
};
typedef (MediaSourceHandle or MediaStream) MediaProvider;
partial interface HTMLMediaElement {
  [SameObject, PutForwards=value] readonly attribute DOMTokenList controlsList;
};
partial interface MediaStreamTrack {
  attribute DOMString contentHint;
};
partial interface FontFace {
  attribute CSSOMString stretch;
};
dictionary MediaStreamTrackGeneratorInit {
  required DOMString kind;
  MediaStreamTrack signalTarget;
};
[Exposed=Window]
interface MediaStreamTrackGenerator : MediaStreamTrack {
  constructor(MediaStreamTrackGeneratorInit init);
  constructor(DOMString kind);
  readonly attribute WritableStream writable;
};
[Exposed=Window]
interface MediaStreamTrackProcessor {
  [Override] constructor(MediaStreamTrackProcessorInit init);
  [Override] constructor(MediaStreamTrack track);
  [Override] readonly attribute ReadableStream readable;
  [Override] readonly attribute unsigned long long discardedFrames;
  [Override] readonly attribute unsigned long long totalFrames;
};
partial interface MediaMetadata {
  [Override] attribute FrozenArray<MediaImage> artwork;
};
partial interface Screen {
  readonly attribute long availLeft;
  readonly attribute long availTop;
};
dictionary SnapEventInit : EventInit {
  Node? snapTargetBlock = null;
  Node? snapTargetInline = null;
};
[Exposed=Window]
interface SnapEvent : Event {
  constructor(DOMString type, optional SnapEventInit eventInitDict = {});
  readonly attribute Node? snapTargetBlock;
  readonly attribute Node? snapTargetInline;
};
[Exposed=Window, SecureContext]
interface BluetoothDevice : EventTarget {
  readonly attribute DOMString id;
  readonly attribute DOMString? name;
};
[Exposed=Window, SecureContext]
interface Bluetooth : EventTarget {
  Promise<boolean> getAvailability();
  Promise<BluetoothDevice> requestDevice(optional object options);
};
partial interface Navigator {
  [SecureContext, SameObject] readonly attribute Bluetooth bluetooth;
};
partial namespace console {
  undefined timeStamp(optional DOMString label = "default");
};
[Exposed=Window, SecureContext]
interface ModelContext : EventTarget {
  undefined registerTool(object tool, optional object options);
  undefined unregisterTool(DOMString name);
  Promise<sequence<object>> getTools();
  Promise<any> executeTool(object tool, optional any input);
};
partial interface Document {
  [SecureContext, SameObject] readonly attribute ModelContext modelContext;
  Promise<boolean> hasStorageAccess();
  Promise<undefined> requestStorageAccess();
};
partial interface mixin GlobalEventHandlers {
  attribute EventHandler onscrollsnapchange;
  attribute EventHandler onscrollsnapchanging;
};
partial interface Memory {
  [Override] constructor(object descriptor);
};
partial interface Table {
  [Override] constructor(object descriptor, optional any value);
  [Override] undefined set(AddressValue index, any... value);
};
partial namespace WebAssembly {
  [Override] Promise<WebAssemblyInstantiatedSource> instantiate([AllowResizable] AllowSharedBufferSource bytes, optional object importObject, optional WebAssemblyCompileOptions options = {});
  [Override] Promise<Instance> instantiate(Module moduleObject, optional object importObject, optional any options);
};
enum ValueType {
  "i32", "i64", "f32", "f64", "v128", "externref", "anyfunc", "anyref", "eqref", "i31ref", "structref", "arrayref", "exnref"
};
partial interface mixin CanvasState {
  undefined beginLayer(optional any options);
  undefined endLayer();
};
dictionary WebSocketStreamOptions {
  sequence<DOMString> protocols;
  AbortSignal signal;
};
dictionary WebSocketCloseInfo {
  [EnforceRange] unsigned short closeCode;
  USVString reason = "";
};
[Exposed=(Window,Worker)]
interface WebSocketStream {
  constructor(USVString url, optional WebSocketStreamOptions options = {});
  readonly attribute USVString url;
  readonly attribute Promise<object> opened;
  readonly attribute Promise<WebSocketCloseInfo> closed;
  undefined close(optional WebSocketCloseInfo closeInfo = {});
};
[Exposed=(Window,Worker)]
interface WebSocketError : DOMException {
  constructor(optional DOMString message = "", optional WebSocketCloseInfo init = {});
  readonly attribute unsigned short? closeCode;
  readonly attribute USVString reason;
};`;

for (const spec of [...SPECS, "extras"]) {
  let source;
  try {
    source = spec === "extras" ? EXTRAS : readFileSync(join(suite, "interfaces", `${spec}.idl`), "utf8");
  } catch {
    console.error("missing", spec);
    continue;
  }
  source = source.replace(
    'optional boolean showUI = false, optional DOMString value = "")',
    'optional boolean showUI = false, optional (TrustedHTML or DOMString) value = "")',
  );
  for (const item of parse(source)) {
    const store = { interface: interfaces, namespace: interfaces, "interface mixin": mixins, dictionary: dictionaries }[item.type];
    if (store) {
      const known = store.get(item.name) ?? { name: item.name, type: item.type, parent: null, members: [], extAttrs: [] };
      const seen = exposure(item, undefined);
      if (!item.partial) {
        known.parent = item.inheritance ?? null;
        known.extAttrs = item.extAttrs;
        known.seen = seen;
      }
      const secure = Boolean(attribute(item, "SecureContext"));
      const replaced = item.members.filter((member) => attribute(member, "Override"));
      known.members = known.members.filter(({ member }) => !replaced.some((other) => other.type === member.type && other.name === member.name));
      for (const member of item.members) known.members.push({ member, seen, secure });
      store.set(item.name, known);
    } else if (item.type === "enum") {
      enums.set(item.name, item.values.map((value) => value.value));
    } else if (item.type === "typedef") {
      typedefs.set(item.name, item.idlType);
    } else if (item.type === "callback" || item.type === "callback interface") {
      callbacks.set(item.name, item);
      const constants = item.type === "callback interface" ? item.members.filter((member) => member.type === "const") : [];
      if (constants.length > 0) {
        const seen = exposure(item, undefined);
        const members = constants.map((member) => ({ member, seen, secure: false }));
        interfaces.set(item.name, { name: item.name, type: "interface", parent: null, members, extAttrs: item.extAttrs, seen });
      }
    } else if (item.type === "includes") {
      includes.push([item.target, item.includes]);
    }
  }
}
for (const [target, mixin] of includes) {
  const to = interfaces.get(target);
  const from = mixins.get(mixin);
  if (to && from) to.members.push(...from.members.map((entry) => ({ ...entry, seen: entry.seen ?? from.seen })));
}

const interfaceNames = [...interfaces.keys()].sort((a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b)));
const dictionaryNames = [...dictionaries.keys()].sort();
const enumNames = [...enums.keys()].sort();
const interfaceNumbers = new Map(interfaceNames.map((name, at) => [name, at]));
const dictionaryNumbers = new Map(dictionaryNames.map((name, at) => [name, at]));
const enumNumbers = new Map(enumNames.map((name, at) => [name, at]));

/** Bytes that grow. */
class Bytes {
  /** The bytes. */
  list = [];

  /** Returns how many there are. */
  get length() {
    return this.list.length;
  }

  /** Adds a number of some bytes. */
  put(value, size) {
    for (let at = 0; at < size; at += 1) this.list.push(Math.floor(value / 256 ** at) & 255);
    return this;
  }
}

const texts = new Bytes();
const knownTexts = new Map();

/** Stores a text behind its length in a byte and returns its place. */
const text = (value) => {
  if (!knownTexts.has(value)) {
    const bytes = Buffer.from(value);
    if (bytes.length > 255) throw new Error(`too long: ${value}`);
    knownTexts.set(value, texts.length);
    texts.list.push(bytes.length, ...bytes);
  }
  return knownTexts.get(value);
};

/** The numbers of types; those of `js/src` types in `web/src/idl.rs`. */
const PLAIN = {
  any: 0,
  undefined: 1,
  boolean: 2,
  byte: 3,
  octet: 4,
  short: 5,
  "unsigned short": 6,
  long: 7,
  "unsigned long": 8,
  "long long": 9,
  "unsigned long long": 10,
  float: 11,
  "unrestricted float": 12,
  double: 13,
  "unrestricted double": 14,
  DOMString: 15,
  ByteString: 16,
  USVString: 17,
  object: 18,
  symbol: 19,
  bigint: 20,
  CSSOMString: 15,
};
const NULLABLE = 32;
const SEQUENCE = 33;
const FROZEN = 34;
const RECORD = 35;
const PROMISE = 36;
const UNION = 37;
const INTERFACE = 38;
const DICTIONARY = 39;
const ENUM = 40;
const CALLBACK = 41;
const CALLBACK_OBJECT = 42;
const BUFFER_VIEW = 43;
const BUFFER = 44;
const TYPED = 45;
const UNKNOWN = 46;
const CLAMP = 47;
const ENFORCE = 48;
const NULL_TO_EMPTY = 49;
const SHARED = 50;
const ASYNC_SEQUENCE = 51;
const TYPED_ARRAYS = ["Int8Array", "Uint8Array", "Uint8ClampedArray", "Int16Array", "Uint16Array", "Int32Array",
  "Uint32Array", "Float16Array", "Float32Array", "Float64Array", "BigInt64Array", "BigUint64Array"];

/** Adds a type to bytes. */
const putType = (out, type, owner) => {
  const annotated = [...(type.extAttrs ?? []), ...(owner?.extAttrs ?? [])];
  const has = (name) => annotated.some((entry) => entry.name === name);
  if (type.nullable) out.put(NULLABLE, 1);
  if (has("Clamp")) out.put(CLAMP, 1);
  if (has("EnforceRange")) out.put(ENFORCE, 1);
  if (has("LegacyNullToEmptyString")) out.put(NULL_TO_EMPTY, 1);
  if (has("AllowShared")) out.put(SHARED, 1);
  if (type.union) {
    out.put(UNION, 1).put(type.idlType.length, 1);
    for (const part of type.idlType) putType(out, part);
    return;
  }
  if (type.generic) {
    const tags = { sequence: SEQUENCE, FrozenArray: FROZEN, ObservableArray: FROZEN, record: RECORD, Promise: PROMISE, async_sequence: ASYNC_SEQUENCE };
    out.put(tags[type.generic] ?? UNKNOWN, 1);
    if (!(type.generic in tags)) return;
    for (const part of type.idlType) putType(out, part);
    return;
  }
  const name = type.idlType;
  if (name === "WindowProxy") return void out.put(INTERFACE, 1).put(interfaceNumbers.get("Window"), 2);
  if (name in PLAIN) return void out.put(PLAIN[name], 1);
  if (typedefs.has(name)) return putType(out, typedefs.get(name));
  if (dictionaryNumbers.has(name)) return void out.put(DICTIONARY, 1).put(dictionaryNumbers.get(name), 2);
  if (enumNumbers.has(name)) return void out.put(ENUM, 1).put(enumNumbers.get(name), 2);
  if (callbacks.has(name)) {
    const legacy = attribute(callbacks.get(name), "LegacyTreatNonObjectAsNull");
    const isObject = callbacks.get(name).type === "callback interface";
    return void out.put(isObject ? CALLBACK_OBJECT : CALLBACK, 1).put(legacy ? 1 : 0, 1);
  }
  if (interfaceNumbers.has(name)) return void out.put(INTERFACE, 1).put(interfaceNumbers.get(name), 2);
  if (name === "ArrayBufferView") return void out.put(BUFFER_VIEW, 1);
  if (name === "ArrayBuffer") return void out.put(BUFFER, 1).put(0, 1);
  if (name === "SharedArrayBuffer") return void out.put(BUFFER, 1).put(1, 1);
  if (name === "DataView") return void out.put(TYPED, 1).put(255, 1);
  if (TYPED_ARRAYS.includes(name)) return void out.put(TYPED, 1).put(TYPED_ARRAYS.indexOf(name), 1);
  if (name === "Function") return void out.put(CALLBACK, 1).put(0, 1);
  unknown.add(name);
  out.put(UNKNOWN, 1);
};
const unknown = new Set();

/** Adds a default value to bytes: 0 none, 1 null, 2 false, 3 true, 4 number, 5 text, 6 empty list, 7 empty dictionary. */
const putDefault = (out, value) => {
  if (!value) return void out.put(0, 1);
  switch (value.type) {
    case "null":
      return void out.put(1, 1);
    case "boolean":
      return void out.put(value.value ? 3 : 2, 1);
    case "number":
    case "Infinity": {
      const number = value.type === "Infinity" ? (value.negative ? -Infinity : Infinity) : Number(value.value);
      out.put(4, 1);
      out.list.push(...new Uint8Array(new Float64Array([number]).buffer));
      return;
    }
    case "NaN":
      out.put(4, 1);
      out.list.push(...new Uint8Array(new Float64Array([NaN]).buffer));
      return;
    case "string":
      return void out.put(5, 1).put(text(value.value), 3);
    case "sequence":
      return void out.put(6, 1);
    case "dictionary":
      return void out.put(7, 1);
    case "undefined":
      return void out.put(0, 1);
    default:
      throw new Error(`default ${JSON.stringify(value)}`);
  }
};

const signatures = new Bytes();
const knownSignatures = new Map();

/** Stores bytes among the signatures and returns their place. */
const store = (bytes) => {
  const key = bytes.list.join();
  if (!knownSignatures.has(key)) {
    knownSignatures.set(key, signatures.length);
    for (const byte of bytes.list) signatures.list.push(byte);
  }
  return knownSignatures.get(key);
};

/**
 * Stores operations that share a name: their number, the fewest arguments any
 * needs, then of each whether it returns a promise, the number of parameters
 * and of each its flags (1 optional, 2 variadic), type and default.
 */
const signature = (operations) => {
  const out = new Bytes();
  const required = (item) => {
    const at = item.arguments.findIndex((entry) => entry.optional || entry.variadic);
    return at < 0 ? item.arguments.length : at;
  };
  out.put(operations.length, 1).put(Math.min(...operations.map(required)), 1);
  for (const item of operations) {
    const returns = item.idlType?.generic === "Promise" ? 1 : 0;
    out.put(returns, 1).put(item.arguments.length, 1);
    for (const entry of item.arguments) {
      out.put((entry.optional ? 1 : 0) | (entry.variadic ? 2 : 0), 1);
      putType(out, entry.idlType, entry);
      putDefault(out, entry.default);
    }
  }
  return store(out);
};

/** Returns a small hash of a name. */
const hash = (name) => {
  let sum = 0;
  for (const byte of Buffer.from(name)) sum = (sum * 31 + byte) & 0xffff;
  return (sum ^ (sum >> 8)) & 255;
};

const GETTER = 0;
const METHOD = 1;
const STATIC_METHOD = 2;
const STATIC_GETTER = 3;
const CONSTANT = 4;
const ITERABLE = 5;
const MAPLIKE = 6;
const SETLIKE = 7;
const ASYNC_ITERABLE = 8;
const STRINGIFIER = 9;
const INDEXED = 10;
const NAMED = 11;

const FLAG = {
  readonly: 1,
  replaceable: 2,
  unforgeable: 4,
  reactions: 8,
  secure: 16,
  forwards: 32,
  reflects: 64,
  unscopable: 128,
  promise: 256,
  lenientThis: 512,
  lenientSetter: 1024,
  reflectsSetter: 2048,
  hidden: 4096,
};

/** Returns the flags of a member that its extended attributes ask for. */
const flags = (member, secure) => {
  let sum = 0;
  const names = {
    Replaceable: FLAG.replaceable,
    LegacyUnforgeable: FLAG.unforgeable,
    CEReactions: FLAG.reactions,
    SecureContext: FLAG.secure,
    PutForwards: FLAG.forwards,
    Unscopable: FLAG.unscopable,
    LegacyLenientThis: FLAG.lenientThis,
    LegacyLenientSetter: FLAG.lenientSetter,
    ReflectSetter: FLAG.reflectsSetter,
  };
  for (const entry of member.extAttrs) sum |= names[entry.name] ?? 0;
  if (secure) sum |= FLAG.secure;
  if (member.readonly) sum |= FLAG.readonly;
  return sum;
};

/** Attributes of all elements that reflect though the standard says so only in its text. */
const ELEMENT = { id: "id", className: "class", slot: "slot", classList: "class", part: "part" };
/** Attributes of any element with a few known values. */
const FEW_VALUES = {
  dir: "dir",
  autocapitalize: "autocapitalize",
  inputMode: "inputmode",
  enterKeyHint: "enterkeyhint",
  crossOrigin: "crossorigin",
  referrerPolicy: "referrerpolicy",
  fetchPriority: "fetchpriority",
  formMethod: "formmethod",
  formEnctype: "formenctype",
  popoverTargetAction: "popovertargetaction",
  as: "as",
  kind: "kind",
  scope: "scope",
  shadowRootMode: "shadowrootmode",
  method: "method",
  enctype: "enctype",
  encoding: "enctype",
  autocomplete: "autocomplete",
  colorSpace: "colorspace",
  loading: "loading",
  decoding: "decoding",
};
/** Attributes named `type` of elements whose types are known. */
const TYPED_ELEMENTS = ["HTMLInputElement", "HTMLButtonElement"];
/** The interface whose members are being described. */
let owner = "";

/** Returns the name of the content attribute an attribute reflects. */
const reflected = (member) => {
  const entry = member.extAttrs.find((item) => /^Reflect(Setter|URL|NonNegative|Positive|PositiveWithFallback)?$/.test(item.name));
  if (!entry) {
    const name = (owner === "Element" && ELEMENT[member.name]) || (owner.endsWith("Element") && owner !== "HTMLSelectElement" && FEW_VALUES[member.name]) || (TYPED_ELEMENTS.includes(owner) && member.name === "type" && "type");
    return member.type === "attribute" && name ? { kind: "Reflect", name } : undefined;
  }
  return { kind: entry.name, name: argument(entry) ?? member.name.toLowerCase() };
};

const KINDS = ["Reflect", "ReflectSetter", "ReflectURL", "ReflectNonNegative", "ReflectPositive", "ReflectPositiveWithFallback"];

/**
 * Describes how an attribute is reflected: the place of its name, the kind,
 * then the default and the range as doubles or NaN.
 */
const reflection = (member) => {
  const found = reflected(member);
  const out = new Bytes();
  const range = [argument(attribute(member, "ReflectRange"))].flat();
  const fallback = attribute(member, "ReflectDefault");
  const numbers = [fallback ? Number(argument(fallback)) : NaN, ...(range[0] === undefined ? [NaN, NaN] : range.map(Number))];
  out.put(text(found.name), 3).put(KINDS.indexOf(found.kind), 1);
  out.list.push(...new Uint8Array(new Float64Array(numbers).buffer));
  putType(out, member.idlType, member);
  return store(out);
};

const members = new Bytes();
const records = new Bytes();
let memberCount = 0;

/**
 * Adds a member of 16 bytes: the place of its name (3), a hash, the kind, the
 * globals that see it, flags (2), the place of its signature or type (4) and
 * something else (4): what an attribute forwards to or reflects, or the value
 * of a constant.
 */
const putMember = (name, kind, seen, bits, place, extra) => {
  members.put(text(name), 3).put(hash(name), 1).put(kind, 1).put(seen, 1).put(bits, 2).put(place, 4).put(extra, 4);
  memberCount += 1;
};

for (const name of interfaceNames) {
  owner = name;
  const item = interfaces.get(name);
  const seen = item.seen ?? 1;
  const start = memberCount;
  const constructors = item.members.filter(({ member }) => member.type === "constructor").map(({ member }) => member);
  const operations = new Map();
  let order = 0;
  for (const entry of item.members) {
    const { member } = entry;
    if (member.type !== "operation" || !member.name) continue;
    const key = `${member.special === "static"} ${member.name}`;
    operations.set(key, [...(operations.get(key) ?? []), entry]);
    order += 1;
  }
  for (const entry of item.members) {
    const { member } = entry;
    const visible = exposure(member, entry.seen ?? seen) & seen;
    const bits = flags(member, entry.secure);
    const isStatic = member.special === "static";
    switch (member.type) {
      case "attribute": {
        const type = new Bytes();
        putType(type, member.idlType, member);
        let flagged = bits | (member.idlType.generic === "Promise" ? FLAG.promise : 0);
        let extra = 0;
        const forwards = attribute(member, "PutForwards");
        const mirror = reflected(member);
        if (mirror) {
          extra = reflection(member);
          flagged |= mirror.kind === "ReflectSetter" ? 0 : FLAG.reflects;
        }
        if (forwards && !mirror) extra = text(argument(forwards));
        putMember(member.name, isStatic ? STATIC_GETTER : GETTER, visible, flagged, store(type), extra);
        if (member.special === "stringifier") putMember("toString", STRINGIFIER, visible, 0, 0, text(member.name));
        break;
      }
      case "operation": {
        if (member.special === "stringifier" && !member.name) putMember("toString", STRINGIFIER, visible, 0, 0, 0);
        if (member.special === "getter" || member.special === "setter" || member.special === "deleter") {
          const isNamed = member.arguments[0]?.idlType.idlType === "DOMString" || member.arguments[0]?.idlType.idlType === "USVString" || member.arguments[0]?.idlType.idlType === "CSSOMString";
          const special = { getter: 0, setter: 1, deleter: 2 }[member.special];
          putMember("", isNamed ? NAMED : INDEXED, visible, bits, 0, special);
        }
        if (!member.name) break;
        const key = `${isStatic} ${member.name}`;
        const group = operations.get(key);
        if (!group || group[0].member !== member) break;
        const all = group.map((other) => other.member);
        const flagged = all.reduce((sum, other) => sum | flags(other, entry.secure), 0) & ~FLAG.readonly;
        const isPromise = all[0].idlType?.generic === "Promise";
        const everywhere = group.reduce((sum, other) => sum | exposure(other.member, other.seen ?? seen), 0) & seen;
        putMember(member.name, isStatic ? STATIC_METHOD : METHOD, everywhere, flagged | (isPromise ? FLAG.promise : 0), signature(all), 0);
        break;
      }
      case "const":
        putMember(member.name, CONSTANT, visible, 0, 0, (Number(member.value.value ?? 0) + (member.value.type === "boolean" ? Number(member.value.value) : 0)) >>> 0);
        break;
      case "iterable":
      case "maplike":
      case "setlike":
      case "async_iterable": {
        const type = new Bytes();
        type.put(member.idlType.length, 1);
        for (const part of member.idlType) putType(type, part);
        const kind = { iterable: ITERABLE, maplike: MAPLIKE, setlike: SETLIKE, async_iterable: ASYNC_ITERABLE }[member.type];
        putMember("", kind, visible, bits, store(type), 0);
        break;
      }
      default:
    }
  }
  const legacy = [argument(attribute(item, "LegacyWindowAlias"))].flat().filter(Boolean);
  const bits =
    (item.type === "namespace" ? 1 : 0) |
    (attribute(item, "LegacyNoInterfaceObject") ? 2 : 0) |
    (attribute(item, "Global") ? 4 : 0) |
    (attribute(item, "LegacyOverrideBuiltIns") ? 8 : 0) |
    (attribute(item, "SecureContext") ? 16 : 0) |
    (attribute(item, "LegacyUnenumerableNamedProperties") ? 32 : 0) |
    (constructors.length ? 64 : 0) |
    (attribute(item, "LegacyNamespace") ? 256 : 0) |
    (attribute(item, "HTMLConstructor") || item.members.some(({ member }) => member.type === "constructor" && attribute(member, "HTMLConstructor")) ? 128 : 0);
  const factory = attribute(item, "LegacyFactoryFunction");
  records
    .put(text(name), 4)
    .put(item.parent && interfaceNumbers.has(item.parent) ? interfaceNumbers.get(item.parent) : 0xffff, 2)
    .put(bits, 2)
    .put(start, 4)
    .put(memberCount - start, 2)
    .put(seen, 2)
    .put(constructors.length ? signature(constructors) : 0xffffffff, 4)
    .put(legacy.length ? text(legacy.join(" ")) : 0xffffffff, 4)
    .put(factory ? text(String(factory.rhs.value)) : 0xffffffff, 4)
    .put(factory ? signature([factory]) : 0, 4);
}

/**
 * Describes a dictionary: the number of the one it extends or 0xffff, how many
 * members it has and of each the name, whether it must be there, the type and
 * the default.
 */
const dictionaryPlaces = new Bytes();
for (const name of dictionaryNames) {
  const item = dictionaries.get(name);
  const out = new Bytes();
  const sorted = item.members.map(({ member }) => member).sort((a, b) => (a.name < b.name ? -1 : 1));
  out.put(item.parent && dictionaryNumbers.has(item.parent) ? dictionaryNumbers.get(item.parent) : 0xffff, 2).put(sorted.length, 1);
  for (const member of sorted) {
    out.put(text(member.name), 3).put(member.required ? 1 : 0, 1);
    putType(out, member.idlType, member);
    putDefault(out, member.default);
  }
  dictionaryPlaces.put(store(out), 4).put(text(name), 4);
}

/** Describes an enumeration: how many values it has and their places. */
const enumPlaces = new Bytes();
for (const name of enumNames) {
  const out = new Bytes();
  const values = enums.get(name);
  out.put(values.length, 1);
  for (const value of values) out.put(text(value), 3);
  enumPlaces.put(store(out), 4).put(text(name), 4);
}

const parts = [records, members, dictionaryPlaces, enumPlaces, signatures, texts];
const head = new Bytes();
let place = (parts.length + 1) * 4;
for (const part of parts) {
  head.put(place, 4);
  place += part.length;
}
head.put(interfaceNames.length, 4);
writeFileSync(output, Buffer.concat([head, ...parts].map((part) => Buffer.from(part.list))));
console.error(`${interfaceNames.length} interfaces, ${memberCount} members, ${place} bytes; unknown: ${[...unknown].join(" ")}`);
