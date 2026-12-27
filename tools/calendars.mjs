// Writes `crates/time/src/calendars.bin`: the lengths of months in calendars
// that follow the moon as it is seen. Needs Node.js with `Temporal`.
//
// The file holds the years 1900 to 2102 of the Chinese and then the Korean
// calendar with three bytes each: 13 bits for months of 30 days, 4 bits for the
// number of the leap month and 6 bits for the days from January 1 to the first
// day. The years 1300 to 1600 of the calendar of Umm al-Qura follow with two
// bytes each: 12 bits for months of 30 days.
import { writeFileSync } from "node:fs";

/** Returns the first day of a year of a calendar. */
const firstDay = (calendar, year) => Temporal.PlainDate.from({ calendar, year, month: 1, day: 1 });

/** Returns the bits of the months of a year that have 30 days. */
const longMonths = (first) => {
  let bits = 0;
  for (let month = 1; month <= first.monthsInYear; month++) {
    if (first.with({ month }).daysInMonth === 30) bits |= 1 << (month - 1);
  }
  return bits;
};

const bytes = [];
for (const calendar of ["chinese", "dangi"]) {
  for (let year = 1900; year <= 2102; year++) {
    const first = firstDay(calendar, year);
    let leap = 0;
    for (let month = 1; month <= first.monthsInYear; month++) {
      if (first.with({ month }).monthCode.endsWith("L")) leap = month;
    }
    const start = first.withCalendar("iso8601").dayOfYear - 1;
    const packed = longMonths(first) | (leap << 13) | (start << 17);
    bytes.push(packed & 255, (packed >> 8) & 255, packed >> 16);
  }
}
for (let year = 1300; year <= 1600; year++) {
  const bits = longMonths(firstDay("islamic-umalqura", year));
  bytes.push(bits & 255, bits >> 8);
}
writeFileSync(new URL("../crates/time/src/calendars.bin", import.meta.url), Uint8Array.from(bytes));
