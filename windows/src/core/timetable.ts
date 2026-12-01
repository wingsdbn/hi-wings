// The university timetable as dated sessions: a second source for the
// calendar, beside Cal.com and never in its place.
//
// The registry keeps a course's whole term in one string —
// `[1-4周,6-17周] 星期一 第3-5节 南院-博学东楼-404;[12周] 星期一 第11-12节 …` —
// which weeks, which weekday, which periods, which room, several slots
// separated by `;`. StudyHub reads the same string with `parse_schedule`
// (studyhub.py), and this is a faithful port of it, down to what it refuses:
//
// - `单周` / `双周` (odd/even weeks) are not understood. No real schedule has
//   them, and inventing a meaning would quietly put lessons on wrong days.
// - A segment that does not match the shape is dropped without a word.
// - `第3节` with no second number means first and last are both 3.
// - A room may hold further hyphens: `南湖南-南湖副田径场-飞镖室`.
//
// One difference, deliberate: StudyHub raises on a period outside 1–13 and on
// a week range that is not a number, because it runs in a terminal where an
// exception is the message. The island has no such luxury — a lesson it cannot
// place is left out, and the rest of the term still shows.
//
// The reader (src-tauri/src/etudes.rs) hands over the two registry tables
// unchanged and does not date anything: the dating is here, where it is
// tested.

/** `PERIODS`, studyhub.py:40 — when each of the day's thirteen periods runs. */
const PERIODS: Readonly<Record<number, readonly [string, string]>> = {
  1: ["08:00", "08:45"], 2: ["08:50", "09:35"], 3: ["09:55", "10:40"], 4: ["10:45", "11:30"],
  5: ["11:35", "12:20"], 6: ["14:00", "14:45"], 7: ["14:50", "15:35"], 8: ["15:40", "16:25"],
  9: ["16:45", "17:30"], 10: ["17:35", "18:20"], 11: ["19:00", "19:45"], 12: ["19:50", "20:35"],
  13: ["20:40", "21:25"],
};

/** `WEEKDAY`, studyhub.py:43 — Monday is 0, and Sunday is written either way. */
const WEEKDAY: Readonly<Record<string, number>> = {
  "一": 0, "二": 1, "三": 2, "四": 3, "五": 4, "六": 5, "日": 6, "天": 6,
};

/** The pattern of `parse_schedule`: anchored at the start, open at the end. */
const SEGMENT = /^\s*\[([^\]]+)\]\s*星期(.)\s*第(\d+)-?(\d+)?节\s*(.*)/;

export interface Slot {
  /** Week numbers, as the term's `jw_weeks` numbers them. Ascending. */
  weeks: number[];
  /** Monday is 0; −1 when the character is not a weekday StudyHub knows. */
  weekday: number;
  first: number;
  last: number;
  place: string;
}

export interface Session {
  id: string;
  kind: "class" | "exam" | "lab";
  start: Date;
  end: Date;
  course: string;
  place: string;
  /** A lab's own title, and the seat it was booked with. Empty otherwise. */
  title: string;
  seat: string;
}

/** `'[1-4周,6-17周] 星期一 第3-5节 南院-博学东楼-404'` → one slot. `''` → none. */
export function parseSchedule(text: unknown): Slot[] {
  const out: Slot[] = [];
  for (const segment of String(text ?? "").split(";")) {
    if (segment === "") continue; // `filter(None, …)`: an empty schedule is no slot, not an error
    const m = SEGMENT.exec(segment);
    if (!m) continue;
    const weeks = new Set<number>();
    for (const part of m[1].replace(/周/g, "").split(",")) {
      // `partition("-")`: the first hyphen only, so `1-4` is a range and a
      // lone `12` is a single week.
      const cut = part.indexOf("-");
      const from = (cut < 0 ? part : part.slice(0, cut)).trim();
      const to = (cut < 0 ? "" : part.slice(cut + 1)).trim();
      if (!/^\d+$/.test(from) || (to !== "" && !/^\d+$/.test(to))) continue;
      for (let n = Number(from); n <= Number(to === "" ? from : to); n++) weeks.add(n);
    }
    out.push({
      weeks: [...weeks].sort((a, b) => a - b),
      weekday: WEEKDAY[m[2]] ?? -1,
      first: Number(m[3]),
      last: Number(m[4] ?? m[3]),
      place: m[5].trim(),
    });
  }
  return out;
}

function rows(value: unknown): Record<string, unknown>[] {
  return Array.isArray(value) ? value.filter((row) => row !== null && typeof row === "object") : [];
}

function text(value: unknown): string {
  return typeof value === "string" ? value : "";
}

/** `2026-11-30` as a local midnight, `days` later. Anything else is nothing. */
function day(value: unknown, days = 0): Date | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text(value));
  if (!m) return null;
  const date = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]) + days);
  return Number.isFinite(date.getTime()) ? date : null;
}

/** That day at `09:55`. A time the registry wrote oddly places nothing. */
function at(date: Date, time: unknown): Date | null {
  const m = /^(\d{1,2}):(\d{2})$/.exec(text(time));
  if (!m) return null;
  const hour = Number(m[1]), minute = Number(m[2]);
  if (hour > 23 || minute > 59) return null;
  return new Date(date.getFullYear(), date.getMonth(), date.getDate(), hour, minute);
}

function session(kind: Session["kind"], start: Date, end: Date, course: string,
                 place: string, title = "", seat = ""): Session {
  return { id: `${kind}:${course}:${start.getTime()}`, kind, start, end, course, place, title, seat };
}

/**
 * The `timetable` block of the Études reader → every lesson, exam and booked
 * lab of the term, earliest first.
 *
 * Nothing here trusts its input. The weeks table comes from the registry, the
 * labs from a file another program writes, and either can be absent, short or
 * misshapen; a row that cannot be placed on a date is left out and the rest
 * still shows.
 */
export function timetable(value: unknown): Session[] {
  const block = (value ?? {}) as Record<string, unknown>;
  const mondays = new Map<number, Date>();
  for (const week of rows(block.weeks)) {
    const n = Number(week.n), monday = day(week.start);
    if (Number.isInteger(n) && monday) mondays.set(n, monday);
  }

  const out: Session[] = [];
  for (const course of rows(block.courses)) {
    const name = text(course.name);
    for (const slot of parseSchedule(course.schedule)) {
      const from = PERIODS[slot.first], until = PERIODS[slot.last];
      // 第14节 does not exist, and neither does 星期X; neither may throw either.
      if (!from || !until || slot.weekday < 0) continue;
      for (const n of slot.weeks) {
        const monday = mondays.get(n);
        if (!monday) continue;
        const date = new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + slot.weekday);
        const start = at(date, from[0]), end = at(date, until[1]);
        if (start && end) out.push(session("class", start, end, name, slot.place));
      }
    }
  }

  // Exams are already parsed out of the registry's Chinese text by the reader
  // (`2026年12月05日 19:00-21:00` → `when` and `end`), which is the one place
  // that reads that shape.
  for (const exam of rows(block.exams)) {
    const when = text(exam.when).split(" ");
    const date = day(when[0]);
    const start = date && at(date, when[1]), end = date && at(date, exam.end);
    if (start && end) out.push(session("exam", start, end, text(exam.course), text(exam.place)));
  }

  for (const lab of rows(block.labs)) {
    const date = day(lab.date);
    const start = date && at(date, lab.start), end = date && at(date, lab.end);
    if (start && end) {
      out.push(session("lab", start, end, text(lab.course), text(lab.room), text(lab.title), text(lab.seat)));
    }
  }

  return out.sort((a, b) => a.start.getTime() - b.start.getTime());
}
