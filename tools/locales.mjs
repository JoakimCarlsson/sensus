// Writes `crates/locale/src/locales.bin`: how languages and countries write
// numbers, dates, lists and names. Needs Node.js and the packages `cldr-core`,
// `cldr-bcp47` and `cldr-{numbers,dates,misc,units,localenames,cal-*}-full` of
// version 48 of CLDR, and the folder `common/collation` of that release.
//
//   node tools/locales.mjs <node_modules> <collation> <tags.json>
//
// `tags.json` lists the tags to support under `NumberFormat` and
// `DateTimeFormat`, and what `Intl.supportedValuesOf` returns.
//
// The file is a list of named texts, each compressed with Brotli: the number of
// texts, and for each its name after a byte with its length, where it starts
// and its length packed and unpacked. All numbers have four bytes. There are
//
// - `<section>` with the names of the values of a section, one per line,
// - `<section>/<tag>` with values of a language or of what all share (`und`),
//   as the difference to the next name with a value, a tab and the value, one
//   per line,
// - `<section>/<language>+` with the same for variants of a language, after a
//   line with a tab and the tag,
// - tables that hold for all languages, one entry per line.
import { existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { brotliCompressSync, constants } from "node:zlib";

const [, , packages, collations, tagsFile] = process.argv;
const wanted = JSON.parse(readFileSync(tagsFile, "utf8"));
const ORIGINS = { units: "units", localenames: "localenames", misc: "misc", numbers: "numbers", dates: "dates" };

/** Returns the parsed file, or nothing. */
const load = (path) => (existsSync(path) ? JSON.parse(readFileSync(path, "utf8")) : undefined);
/** Returns a table that holds for all languages. */
const shared = (name) => load(`${packages}/cldr-core/supplemental/${name}.json`).supplemental;
/** Returns a file about a language. */
const about = (part, tag, file) => {
  const all = load(`${packages}/cldr-${ORIGINS[part] ?? part}-full/main/${tag}/${file}.json`);
  return all?.main[tag];
};

/** All texts of the file by name. */
const texts = new Map();
const hasFolder = (tag) => existsSync(`${packages}/cldr-numbers-full/main/${tag}`);
const known = [...new Set([...wanted.NumberFormat, ...wanted.DateTimeFormat])].sort();
const likely = shared("likelySubtags").likelySubtags;

/** Returns the folder with the data of a tag. */
const folderOf = (tag) => {
  for (let at = tag; at; at = at.slice(0, Math.max(at.lastIndexOf("-"), 0))) {
    if (hasFolder(at)) return at;
  }
  return "und";
};

/** Clears what the browsers replace: spaces that old programs do not know. */
const plain = (text) => text.replaceAll("\u202f", " ");

/** Adds the entries of an object whose keys do not name variants. */
const each = (object, add) => {
  for (const [key, value] of Object.entries(object ?? {})) {
    if (!key.includes("-alt-")) add(key, value);
  }
};

const WIDTHS = { abbreviated: "a", wide: "w", narrow: "n", short: "s" };
const DAYS = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const LENGTHS = ["full", "long", "medium", "short"];

/** The symbols of CLDR's root that the packages leave out. All languages share
 * them unless they have their own. */
const ROOT_SYMBOLS = {
  arab: { decimal: "\u066b", group: "\u066c", percent: "\u066a\u061c", plus: "\u061c+", minus: "\u061c-", exponent: "\u0623\u0633", mille: "\u0609" },
  arabext: { decimal: "\u066b", group: "\u066c", percent: "\u066a", plus: "\u200e+\u200e", minus: "\u200e-\u200e", exponent: "\u00d7\u06f1\u06f0^", mille: "\u0609" },
};

/** Collects how numbers are written. */
const numbers = (tag, out) => {
  const all = about("numbers", tag, "numbers")?.numbers;
  if (!all) return;
  out["system"] = all.defaultNumberingSystem;
  each(all.otherNumberingSystems, (kind, system) => (out[`system/${kind}`] = system));
  out["grouping"] = all.minimumGroupingDigits;
  const SYMBOLS = {
    decimal: "decimal",
    group: "group",
    percentSign: "percent",
    plusSign: "plus",
    minusSign: "minus",
    approximatelySign: "approximately",
    exponential: "exponent",
    perMille: "mille",
    infinity: "infinity",
    nan: "nan",
    timeSeparator: "time",
    currencyDecimal: "decimal/currency",
    currencyGroup: "group/currency",
  };
  for (const [system, symbols] of Object.entries(ROOT_SYMBOLS)) each(symbols, (key, value) => (out[`${system}/${key}`] = value));
  for (const [name, part] of Object.entries(all)) {
    const [, kind, system] = name.match(/^(\w+?)-numberSystem-(\w+)$/) ?? [];
    if (kind === "symbols") {
      each(part, (key, value) => {
        if (SYMBOLS[key]) out[`${system}/${SYMBOLS[key]}`] = value;
      });
    } else if (kind === "decimalFormats") {
      out[`${system}/number`] = part.standard;
      for (const width of ["long", "short"]) {
        each(part[width]?.decimalFormat, (key, value) => {
          const [zeros, count] = key.split("-count-");
          out[`${system}/compact/${width}/${zeros.length - 1}/${count}`] = value;
        });
      }
    } else if (kind === "percentFormats") {
      out[`${system}/percentage`] = part.standard;
    } else if (kind === "scientificFormats") {
      out[`${system}/scientific`] = part.standard;
    } else if (kind === "currencyFormats") {
      out[`${system}/currency`] = part.standard;
      out[`${system}/accounting`] = part.accounting;
      each(part.short?.standard, (key, value) => {
        const [zeros, count] = key.split("-count-");
        out[`${system}/compact/currency/${zeros.length - 1}/${count}`] = value;
      });
      each(part, (key, value) => {
        if (key.startsWith("unitPattern-count-")) out[`${system}/money/${key.slice(18)}`] = value;
      });
    } else if (kind === "miscPatterns") {
      out[`${system}/range`] = part.range;
    }
  }
};

/** Collects the names of currencies. */
const currencies = (tag, out) => {
  const all = about("numbers", tag, "currencies")?.numbers.currencies;
  for (const [code, names] of Object.entries(all ?? {})) {
    if (names.symbol && names.symbol !== code) out[`${code}/symbol`] = names.symbol;
    if (names["symbol-alt-narrow"]) out[`${code}/narrow`] = names["symbol-alt-narrow"];
    if (names.displayName && names.displayName !== code) out[`${code}/name`] = names.displayName;
    each(names, (key, value) => {
      if (key.startsWith("displayName-count-")) out[`${code}/${key.slice(18)}`] = value;
    });
  }
};

/** Collects the names of units. */
const units = (tag, out) => {
  const all = about("units", tag, "units")?.units;
  for (const width of ["long", "short", "narrow"]) {
    const part = all?.[width];
    if (!part) continue;
    out[`${width}/per`] = part.per.compoundUnitPattern;
    for (const [key, unit] of Object.entries(part)) {
      const name = key.slice(key.indexOf("-") + 1);
      const isWanted = name.split("-per-").every((own) => wanted.unit.includes(own));
      if (!isWanted) continue;
      each(unit, (key, value) => {
        if (key.startsWith("unitPattern-count-") && !key.includes("case")) {
          out[`${width}/${name}/${key.slice(18)}`] = value;
        }
      });
      if (unit.perUnitPattern) out[`${width}/${name}/per`] = unit.perUnitPattern;
    }
  }
};

/** Collects what a calendar needs. */
const calendar = (all, prefix, out) => {
  if (!all) return;
  for (const [context, short] of [["format", "f"], ["stand-alone", "s"]]) {
    for (const [width, letter] of Object.entries(WIDTHS)) {
      each(all.months?.[context]?.[width], (month, value) => (out[`${prefix}month/${short}/${letter}/${month}`] = value));
      if (prefix !== "") continue;
      each(all.days?.[context]?.[width], (day, value) => {
        out[`${prefix}day/${short}/${letter}/${DAYS.indexOf(day)}`] = value;
      });
      each(all.dayPeriods?.[context]?.[width], (period, value) => {
        out[`${prefix}period/${short}/${letter}/${period}`] = plain(value);
      });
    }
    const leap = all.monthPatterns?.[context];
    for (const [width, value] of Object.entries(leap ?? {})) out[`${prefix}leap/${short}/${WIDTHS[width]}`] = value.leap;
  }
  if (all.monthPatterns) out[`${prefix}leap/number`] = all.monthPatterns.numeric.all.leap;
  const years = all.cyclicNameSets?.years?.format?.abbreviated;
  each(years, (year, value) => (out[`${prefix}cycle/${year}`] = value));
  for (const [key, letter] of [["eraNames", "w"], ["eraAbbr", "a"], ["eraNarrow", "n"]]) {
    each(all.eras?.[key], (era, value) => (out[`${prefix}era/${letter}/${era}`] = value));
  }
  const pattern = (value) => plain(value._value ?? value);
  for (const length of LENGTHS) {
    if (all.dateFormats?.[length]) {
      out[`${prefix}date/${length}`] = pattern(all.dateFormats[length]);
      if (all.dateFormats[length]._numbers) out[`${prefix}date/${length}/digits`] = all.dateFormats[length]._numbers;
    }
    if (all.timeFormats?.[length] && prefix === "") out[`time/${length}`] = pattern(all.timeFormats[length]);
    if (all.dateTimeFormats?.[length]) out[`${prefix}both/${length}`] = pattern(all.dateTimeFormats[length]);
    const at = all["dateTimeFormats-atTime"]?.standard?.[length];
    if (at) out[`${prefix}at/${length}`] = pattern(at);
  }
  each(all.dateTimeFormats?.availableFormats, (skeleton, value) => {
    if (!/count|w|W|Q|alt/.test(skeleton)) out[`${prefix}skeleton/${skeleton}`] = pattern(value);
  });
  if (prefix === "") {
    each(all.dateTimeFormats?.appendItems, (item, value) => (out[`append/${item}`] = plain(value)));
  }
  each(all.dateTimeFormats?.intervalFormats, (skeleton, parts) => {
    if (skeleton === "intervalFormatFallback") {
      out[`${prefix}interval`] = parts;
    } else {
      each(parts, (part, value) => (out[`${prefix}interval/${skeleton}/${part}`] = plain(value)));
    }
  });
};

/** Collects how dates are written. */
const dates = (tag, out) => calendar(about("dates", tag, "ca-gregorian")?.dates.calendars.gregorian, "", out);

/** The files with other calendars and the names in the file. */
const CALENDARS = {
  buddhist: "cal-buddhist",
  chinese: "cal-chinese",
  coptic: "cal-coptic",
  dangi: "cal-dangi",
  ethiopic: "cal-ethiopic",
  "ethiopic-amete-alem": "cal-ethiopic",
  hebrew: "cal-hebrew",
  indian: "cal-indian",
  islamic: "cal-islamic",
  japanese: "cal-japanese",
  persian: "cal-persian",
  roc: "cal-roc",
};

/** Collects how dates of other calendars are written. */
const otherDates = (tag, out) => {
  calendar(about("dates", tag, "ca-generic")?.dates.calendars.generic, "generic/", out);
  for (const [name, file] of Object.entries(CALENDARS)) {
    const own = {};
    calendar(about(file, tag, `ca-${name}`)?.dates.calendars[name], `${name}/`, own);
    for (const [key, value] of Object.entries(own)) {
      const generic = out[`generic/${key.slice(name.length + 1)}`];
      const isRecent = !key.includes("/era/") || name !== "japanese" || Number(key.split("/").pop()) >= 232;
      const isMoon = name === "chinese" || name === "dangi";
      if ((isMoon || value !== generic) && isRecent) out[key] = value;
    }
  }
};

/** Collects the names of time zones. */
const zones = (tag, out) => {
  const all = about("dates", tag, "timeZoneNames")?.dates.timeZoneNames;
  if (!all) return;
  out["hour"] = all.hourFormat;
  out["gmt"] = all.gmtFormat;
  out["zero"] = all.gmtZeroFormat;
  out["region"] = all.regionFormat;
  const names = (prefix, zone) => {
    for (const width of ["long", "short"]) {
      each(zone[width], (kind, name) => {
        if (name !== "∅∅∅") out[`${prefix}/${width}/${kind}`] = name;
      });
    }
  };
  const walk = (path, zone) => {
    if (typeof zone.exemplarCity === "string") out[`city/${path}`] = zone.exemplarCity;
    if (zone._type === "zone") return names(`zone/${path}`, zone);
    for (const [key, value] of Object.entries(zone)) if (typeof value === "object") walk(path ? `${path}/${key}` : key, value);
  };
  walk("", all.zone);
  for (const [name, zone] of Object.entries(all.metazone ?? {})) names(`meta/${name}`, zone);
};

/** Collects lists, relative times and the names of fields. */
const words = (tag, out) => {
  const lists = about("misc", tag, "listPatterns")?.listPatterns;
  for (const [key, list] of Object.entries(lists ?? {})) {
    const [, kind, width = "long"] = key.match(/^listPattern-type-(standard|or|unit)(?:-(\w+))?$/);
    each(list, (part, value) => (out[`list/${kind}/${width}/${part}`] = value));
  }
  const fields = about("dates", tag, "dateFields")?.dates.fields;
  for (const [key, field] of Object.entries(fields ?? {})) {
    const [, name, width = "long"] = key.match(/^(.+?)(?:-(short|narrow))?$/);
    if (field.displayName) out[`field/${name}/${width}`] = field.displayName;
    if (!/^(year|quarter|month|week|day|hour|minute|second)$/.test(name)) continue;
    each(field, (key, value) => {
      if (key.startsWith("relative-type-")) out[`relative/${name}/${width}/${key.slice(14)}`] = value;
      if (key.startsWith("relativeTime-type-")) {
        each(value, (count, own) => (out[`relative/${name}/${width}/${key.slice(18)}/${count.slice(26)}`] = own));
      }
    });
  }
};

/** Collects the names of languages, scripts, regions and calendars. */
const names = (tag, out) => {
  const get = (file) => about("localenames", tag, file)?.localeDisplayNames ?? {};
  const add = (prefix, list) => {
    for (const [key, value] of Object.entries(list ?? {})) {
      const [, code, variant] = key.match(/^(.+?)(?:-alt-(.+))?$/);
      if (value === code && !variant) continue;
      if (!variant) out[`${prefix}/${code}`] = value;
      if (variant === "short") out[`${prefix}/${code}/short`] = value;
      if (variant === "stand-alone") out[`${prefix}/${code}/alone`] = value;
    }
  };
  add("language", get("languages").languages);
  add("script", get("scripts").scripts);
  add("region", get("territories").territories);
  add("variant", get("variants").variants);
  const patterns = get("localeDisplayNames");
  add("calendar", patterns.types?.calendar);
  if (patterns.localeDisplayPattern) {
    out["pattern"] = patterns.localeDisplayPattern.localePattern;
    out["separator"] = patterns.localeDisplayPattern.localeSeparator;
  }
};

const SECTIONS = { numbers, currencies, units, dates, calendars: otherDates, zones, words, names };

/** Writes the entries in which one set of values differs from another. */
const difference = (keys, own, other) => {
  let last = 0;
  const lines = [];
  keys.forEach((key, at) => {
    const value = own[key] ?? "";
    if (String(value) === String(other[key] ?? "")) return;
    if (/[\n\t]/.test(value)) throw new Error(`${key}: ${value}`);
    lines.push(`${at - last}\t${value}`);
    last = at;
  });
  return lines.join("\n");
};

const languages = [...new Set(known.map((tag) => tag.split("-")[0]))];
for (const [section, collect] of Object.entries(SECTIONS)) {
  const all = new Map();
  for (const tag of ["und", ...languages, ...known]) {
    if (all.has(tag)) continue;
    const out = {};
    collect(folderOf(tag), out);
    all.set(tag, out);
  }
  const keys = [...new Set([...all.values()].flatMap(Object.keys))].sort();
  texts.set(section, keys.join("\n"));
  const root = all.get("und");
  texts.set(`${section}/und`, difference(keys, root, {}));
  for (const language of languages) {
    const base = all.get(language);
    texts.set(`${section}/${language}`, difference(keys, base, root));
    const others = known
      .filter((tag) => tag.startsWith(`${language}-`))
      .map((tag) => [tag, difference(keys, all.get(tag), base)])
      .filter(([, text]) => text);
    if (others.length) texts.set(`${section}/${language}+`, others.map(([tag, text]) => `\t${tag}\n${text}`).join("\n"));
  }
}

/** Returns the rules for plurals without examples. */
const plurals = (kind) =>
  Object.entries(shared(kind === "cardinal" ? "plurals" : "ordinals")[`plurals-type-${kind}`]).map(([language, rules]) => {
    const parts = Object.entries(rules).map(([key, rule]) => [key.slice(17), rule.replace(/@.*/, "").trim()]);
    return [language, ...parts.filter(([name]) => name !== "other").map((part) => part.join(":"))].join("\t");
  });
texts.set("cardinal", plurals("cardinal").join("\n"));
texts.set("ordinal", plurals("ordinal").join("\n"));
texts.set(
  "ranges",
  Object.entries(shared("pluralRanges").plurals)
    .map(([language, rules]) => [
      language,
      ...Object.entries(rules).map(([key, value]) => `${key.replace("pluralRange-start-", "").replace("-end-", ":")}:${value}`),
    ].join("\t"))
    .join("\n"),
);
texts.set("tags", known.join("\n"));
texts.set("likely", Object.entries(likely).map((pair) => pair.join("\t")).join("\n"));
const alias = shared("aliases").metadata.alias;
/** Writes the replacements of tags. */
const aliases = (list) => Object.entries(list).map(([from, to]) => `${from}\t${to._replacement}`).join("\n");
texts.set("alias/language", aliases(alias.languageAlias));
texts.set("alias/script", aliases(alias.scriptAlias));
texts.set("alias/region", aliases(alias.territoryAlias));
texts.set("alias/variant", aliases(alias.variantAlias));
texts.set("alias/subdivision", aliases(alias.subdivisionAlias));
const types = [];
const FILES = ["calendar", "collation", "currency", "measure", "number", "segmentation", "timezone", "variant"];
for (const file of [...FILES, "transform", "transform-destination", "transform_ime", "transform_keyboard", "transform_mt"]) {
  const { u, t } = load(`${packages}/cldr-bcp47/bcp47/${file}.json`).keyword;
  for (const [key, list] of Object.entries(u ?? t)) {
    for (const [type, about] of Object.entries(list)) {
      if (typeof about !== "object") continue;
      if (about._preferred) types.push(`${key}\t${type}\t${about._preferred}`);
      for (const other of (about._alias ?? "").toLowerCase().split(" ").filter(Boolean)) {
        if (/^[a-z0-9]{3,8}(-[a-z0-9]{3,8})*$/.test(other) && other !== type && other !== about._preferred) types.push(`${key}\t${other}\t${type}`);
      }
    }
  }
}
texts.set("alias/type", types.join("\n"));
const tz = [];
for (const [type, about] of Object.entries(load(`${packages}/cldr-bcp47/bcp47/timezone.json`).keyword.u.tz)) {
  if (typeof about === "object" && about._alias) tz.push(`${type}\t${about._alias}`);
}
texts.set("zone/ids", tz.join("\n"));
const week = shared("weekData").weekData;
const regionsOf = (list) => Object.entries(list).filter(([region]) => !region.includes("-alt-"));
/** Returns the number of a day of the week, Monday being 1. */
const dayNumber = (day) => DAYS.indexOf(day) || 7;
texts.set("week/first", regionsOf(week.firstDay).map(([region, day]) => `${region}\t${dayNumber(day)}`).join("\n"));
texts.set("week/start", regionsOf(week.weekendStart).map(([region, day]) => `${region}\t${dayNumber(day)}`).join("\n"));
texts.set("week/end", regionsOf(week.weekendEnd).map(([region, day]) => `${region}\t${dayNumber(day)}`).join("\n"));
texts.set("week/least", regionsOf(week.minDays).map((pair) => pair.join("\t")).join("\n"));
texts.set(
  "hours",
  Object.entries(shared("timeData").timeData)
    .map(([region, hours]) => `${region.replace("_", "-")}\t${hours._preferred}\t${hours._allowed}`)
    .join("\n"),
);
texts.set(
  "digits",
  Object.entries(shared("numberingSystems").numberingSystems)
    .filter(([, system]) => system._digits)
    .map(([name, system]) => `${name}\t${system._digits}`)
    .join("\n"),
);
texts.set(
  "fractions",
  Object.entries(shared("currencyData").currencyData.fractions)
    .map(([code, about]) => `${code}\t${about._digits}`)
    .join("\n"),
);
texts.set(
  "preferred",
  Object.entries(shared("calendarPreferenceData").calendarPreferenceData)
    .map(([region, list]) => `${region}\t${Object.values(list).join(" ")}`)
    .join("\n"),
);
texts.set(
  "periods",
  Object.entries(shared("dayPeriods").dayPeriodRuleSet)
    .map(([language, rules]) => [
      language,
      ...Object.entries(rules).map(([name, rule]) => `${name} ${rule._at ?? rule._from} ${rule._at ?? rule._before}`),
    ].join("\t"))
    .join("\n"),
);
const meta = [];
/** Collects which names the time zones use, and until when. */
const walkMeta = (path, zone) => {
  if (Array.isArray(zone)) {
    const spans = zone.map(({ usesMetazone: { _mzone, _to } }) => `${_mzone} ${_to ? Date.parse(`${_to.replace(" ", "T")}Z`) / 60000 : ""}`.trim());
    meta.push([path, ...spans].join("\t"));
    return;
  }
  for (const [key, value] of Object.entries(zone)) walkMeta(path ? `${path}/${key}` : key, value);
};
walkMeta("", shared("metaZones").metaZones.metazoneInfo.timezone);
texts.set("meta", meta.join("\n"));
const golden = shared("metaZones").metaZones.metazones;
texts.set(
  "golden",
  Object.values(golden).map(({ mapZone }) => [mapZone._other, mapZone._territory, mapZone._type].join("\t")).join("\n"),
);
texts.set("territories", Object.entries(shared("primaryZones").primaryZones).map((pair) => pair.join("\t")).join("\n"));
texts.set(
  "directions",
  Object.entries(load(`${packages}/cldr-core/scriptMetadata.json`).scriptMetadata).map(([script, { rtl }]) => `${script}\t${rtl}`).join("\n"),
);
wanted.calendar = wanted.calendar.filter((name) => !["islamic", "islamic-rgsa"].includes(name));
for (let hour = -14; hour <= 12; hour += 1) wanted.timeZone.push(`Etc/GMT${hour > 0 ? "+" : ""}${hour || ""}`);
const money = about("numbers", "en", "currencies").numbers.currencies;
wanted.currency = Object.keys(money).filter((code) => money[code].displayName !== code).sort();
wanted.timeZone.push("UTC");
wanted.timeZone = [...new Set(wanted.timeZone)].filter((name) => name !== "Etc/GMT").sort();
for (const key of ["calendar", "collation", "currency", "numberingSystem", "timeZone", "unit"]) {
  texts.set(`values/${key}`, wanted[key].join("\n"));
}

/** Writes the rules for sorting of a language without what does not matter. */
const tidy = (rules) =>
  rules
    .split("\n")
    .map((line) => line.replace(/(^|\s)#.*$/, "").trim())
    .filter(Boolean)
    .join(" ")
    .replace(/\s+/g, " ");
const sorts = [];
for (const file of readdirSync(collations).filter((name) => name.endsWith(".xml")).sort()) {
  const text = readFileSync(`${collations}/${file}`, "utf8");
  const tag = file.slice(0, -4).replace("root", "und").replace("_", "-");
  const kinds = new Map();
  for (const [whole, kind, rules] of text.matchAll(/<collation type=["']([\w-]+)["'][^>]*>[^]*?<cr><!\[CDATA\[([^]*?)\]\]><\/cr>/g)) {
    if (/^[^>]*draft="(provisional|unconfirmed)"/.test(whole)) continue;
    if (/^(big5han|gb2312|dict.*)$/.test(kind) || (tag === "und" && kind === "standard")) continue;
    const name = { phonebook: "phonebk", traditional: "trad" }[kind] ?? kind;
    const short = tidy(rules);
    if (!kinds.has(name) || kinds.get(name).length > short.length) kinds.set(name, short);
  }
  const usual = text.match(/<defaultCollation>(\w+)</)?.[1];
  if (!kinds.size && !usual) continue;
  sorts.push([tag, usual ?? "standard", ...kinds.keys()].join("\t"));
  if (kinds.size) texts.set(`sort/${tag}`, [...kinds].map((pair) => pair.join("\t")).join("\n"));
}
texts.set("sort", sorts.join("\n"));

/** The weights of characters, in the order of the characters: those that are the
 * only ones and their weights, as they follow from the ones before. */
const weights = [];
for (const line of readFileSync(`${collations}/allkeys_CLDR.txt`, "utf8").split("\n")) {
  const found = line.match(/^([0-9A-F ]+?)\s*;\s*((?:\[[^\]]+\])+)/);
  if (!found) continue;
  const elements = [...found[2].matchAll(/\[([.*])(\w+)\.(\w+)\.(\w+)\]/g)];
  weights.push([found[1], ...elements.map(([, kind, ...all]) => `${kind === "*" ? "*" : ""}${all.map((part) => parseInt(part, 16).toString(36)).join(".")}`)]);
}
const byPrimary = [];
let lastCode = 0;
let lastPrimary = 0;
for (const [codes, ...elements] of weights) {
  const [first, ...rest] = codes.split(" ").map((code) => parseInt(code, 16));
  if (String.fromCodePoint(first).normalize("NFD") !== String.fromCodePoint(first) && !rest.length) continue;
  const shown = elements.map((element) => {
    const [, mark, primary, second, third] = element.match(/^(\*?)(\w+)\.(\w+)\.(\w+)$/);
    const own = parseInt(primary, 36);
    const step = own === 0 ? "" : (own - lastPrimary).toString(36);
    if (own) lastPrimary = own;
    const tail = second === "w" && third === "2" ? "" : `.${second}.${third}`;
    return `${mark}${own === 0 ? "0" : `+${step}`}${tail}`;
  });
  byPrimary.push(`${(first - lastCode).toString(36)}${rest.map((code) => ` ${code.toString(36)}`).join("")}\t${shown.join(" ")}`);
  lastCode = first;
}
texts.set("sort/root", byPrimary.join("\n"));

const packed = [...texts].sort(([one], [two]) => (Buffer.compare(Buffer.from(one), Buffer.from(two)))).map(([name, text]) => {
  const raw = Buffer.from(text);
  const params = {
    [constants.BROTLI_PARAM_QUALITY]: 11,
    [constants.BROTLI_PARAM_LGWIN]: 24,
    [constants.BROTLI_PARAM_SIZE_HINT]: raw.length,
  };
  return [name, brotliCompressSync(raw, { params }), raw.length];
});
const head = packed.reduce((size, [name]) => size + 13 + Buffer.byteLength(name), 4);
/** Returns a number as four bytes. */
const number = (value) => {
  const bytes = Buffer.alloc(4);
  bytes.writeUInt32LE(value);
  return bytes;
};
const parts = [number(packed.length)];
let place = head;
for (const [name, bytes, length] of packed) {
  parts.push(Buffer.from([Buffer.byteLength(name)]), Buffer.from(name), number(place), number(bytes.length), number(length));
  place += bytes.length;
}
writeFileSync(new URL("../crates/locale/src/locales.bin", import.meta.url), Buffer.concat([...parts, ...packed.map(([, bytes]) => bytes)]));
const sizes = {};
for (const [name, bytes, length] of packed) {
  const key = name.split("/")[0];
  sizes[key] ??= [0, 0];
  sizes[key][0] += bytes.length;
  sizes[key][1] += length;
}
console.log(place, sizes);
