// The university timetable (src/core/timetable.ts): the one piece of Études
// that can be wrong in silence. Every schedule string below is a real one,
// copied out of the registry's own `jw_courses.schedule`, and the week
// boundaries are the term's real `jw_weeks`.

import test from "node:test";
import assert from "node:assert/strict";
import { parseSchedule, timetable } from "../src/core/timetable.ts";
import { calendarDetail } from "../src/views/calendar.ts";
import { State } from "../src/core/state.ts";
import { installFakeDom } from "./fakedom.mjs";

installFakeDom();

/** The real term: week 13 is 2026-11-30 (a Monday) to 2026-12-06. */
const WEEKS = [
  { n: 1, start: "2026-09-07", end: "2026-09-13" },
  { n: 2, start: "2026-09-14", end: "2026-09-20" },
  { n: 12, start: "2026-11-23", end: "2026-11-29" },
  { n: 13, start: "2026-11-30", end: "2026-12-06" },
  { n: 18, start: "2027-01-04", end: "2027-01-10" },
];

const range = (from, to) => Array.from({ length: to - from + 1 }, (_, i) => from + i);
const stamp = (date) =>
  `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}` +
  ` ${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;

// ── The parser ────────────────────────────────────────────────────────────────

test("one slot: weeks, weekday, periods and room, as parse_schedule reads them", () => {
  // 编译原理
  assert.deepEqual(parseSchedule("[1-4周,6-17周] 星期一 第3-5节 南院-博学东楼-404"), [
    { weeks: [...range(1, 4), ...range(6, 17)], weekday: 0, first: 3, last: 5, place: "南院-博学东楼-404" },
  ]);
});

test("several slots separated by a semicolon are several slots", () => {
  // 网络、群体与市场: Tuesday for some weeks, Thursday for others, two rooms.
  assert.deepEqual(
    parseSchedule("[1-4周,6-9周] 星期二 第9-10节 南院-博学主楼-208;[1-3周,5-9周] 星期四 第11-12节 南院-博学主楼-108"),
    [
      { weeks: [...range(1, 4), ...range(6, 9)], weekday: 1, first: 9, last: 10, place: "南院-博学主楼-208" },
      { weeks: [...range(1, 3), ...range(5, 9)], weekday: 3, first: 11, last: 12, place: "南院-博学主楼-108" },
    ],
  );
  // 初级武术: three slots, and a room that is not on the usual campus.
  const wushu = parseSchedule(
    "[1-2周,5-6周,8-16周] 星期五 第11-12节 南湖南-南湖主田径场1;" +
      "[16-17周] 星期四 第6-7节 南湖南-南湖主田径场1;" +
      "[18周] 星期二 第11-12节 南湖南-南湖主田径场1",
  );
  assert.equal(wushu.length, 3);
  assert.deepEqual(wushu.map((s) => s.weekday), [4, 3, 1]);
  assert.deepEqual(wushu.map((s) => s.place), Array(3).fill("南湖南-南湖主田径场1"));
  assert.deepEqual(wushu[2].weeks, [18], "a lone week number is one week, not a range");
});

test("a room keeps every hyphen it was written with", () => {
  // 软式飞镖文化与身心统合训练(GX): three hyphens in the room alone.
  const [first, second] = parseSchedule(
    "[1-4周,6-11周] 星期二 第11-13节 南湖南-南湖副田径场-飞镖室;[12周] 星期二 第11-12节 南湖南-南湖副田径场-飞镖室",
  );
  assert.equal(first.place, "南湖南-南湖副田径场-飞镖室");
  assert.equal(second.place, "南湖南-南湖副田径场-飞镖室");
});

test("a period with no second number begins and ends in the same period", () => {
  const [slot] = parseSchedule("[13周] 星期三 第3节 南院-博学东楼-404");
  assert.equal(slot.first, 3);
  assert.equal(slot.last, 3);
});

test("an empty schedule is no slot at all, not an error", () => {
  // Three courses of the real term have one: 操作系统课程设计,
  // 编译原理课程设计, 大学生劳动教育.
  assert.deepEqual(parseSchedule(""), []);
  assert.deepEqual(parseSchedule(null), []);
  assert.deepEqual(parseSchedule(undefined), []);
  assert.deepEqual(parseSchedule(";;"), []);
});

test("a segment that does not match the shape is dropped in silence", () => {
  assert.deepEqual(parseSchedule("星期一 第3-5节 南院"), [], "no week list");
  assert.deepEqual(parseSchedule("[1-4周] 第3-5节 南院"), [], "no weekday");
  assert.deepEqual(parseSchedule("[1-4周] 星期一 南院"), [], "no periods");
  assert.deepEqual(parseSchedule("rien du tout"), []);
  // The good slot of a half-broken string still comes through.
  assert.deepEqual(
    parseSchedule("n'importe quoi;[13周] 星期三 第6-8节 南院-博学西楼-211").map((s) => s.place),
    ["南院-博学西楼-211"],
  );
});

test("odd and even weeks are not understood, and are not guessed at", () => {
  // 单周 / 双周 would mean every other week. StudyHub does not read them and
  // no real schedule has them; a week list it cannot count yields no week.
  assert.deepEqual(parseSchedule("[单周] 星期一 第3-5节 南院-博学东楼-404"), [
    { weeks: [], weekday: 0, first: 3, last: 5, place: "南院-博学东楼-404" },
  ]);
  assert.deepEqual(parseSchedule("[1-4周,双周] 星期一 第3-5节 南院")[0].weeks, range(1, 4));
  assert.deepEqual(
    timetable({ weeks: WEEKS, courses: [{ name: "x", schedule: "[单周] 星期一 第3-5节 南院" }] }),
    [],
    "no week means no lesson, rather than every week",
  );
});

// ── Dating ────────────────────────────────────────────────────────────────────

test("a slot is dated from its week's Monday and the period table", () => {
  // 操作系统, Tuesday of week 13: 2026-11-30 is the Monday, so Tuesday is the
  // 1st, and periods 6 to 8 run 14:00–16:25.
  const sessions = timetable({
    weeks: WEEKS,
    courses: [{ name: "操作系统", schedule: "[13周] 星期二 第6-8节 南院-博学西楼-211" }],
  });
  assert.equal(sessions.length, 1);
  assert.equal(stamp(sessions[0].start), "2026-12-01 14:00");
  assert.equal(stamp(sessions[0].end), "2026-12-01 16:25");
  assert.equal(sessions[0].kind, "class");
  assert.equal(sessions[0].course, "操作系统");
  assert.equal(sessions[0].place, "南院-博学西楼-211");
});

test("week 13 covers 2026-11-30 to 2026-12-06, Monday through Sunday", () => {
  const on = (weekday) =>
    stamp(timetable({ weeks: WEEKS, courses: [{ name: "x", schedule: `[13周] 星期${weekday} 第1节 ici` }] })[0].start);
  assert.equal(on("一"), "2026-11-30 08:00");
  assert.equal(on("三"), "2026-12-02 08:00", "today, the day the spec was written against");
  assert.equal(on("日"), "2026-12-06 08:00", "the week ends on Sunday");
  assert.equal(on("天"), "2026-12-06 08:00", "Sunday is written either way");
  // 机器学习 really is taught on the Sunday of week 2.
  assert.equal(
    stamp(timetable({ weeks: WEEKS, courses: [{ name: "机器学习", schedule: "[2周] 星期日 第3-5节 南院-博学主楼-502" }] })[0].start),
    "2026-09-20 09:55",
  );
});

test("a week the term does not have, and a weekday nobody wrote, place nothing", () => {
  const courses = [{ name: "x", schedule: "[7周] 星期一 第1节 ici" }];
  assert.deepEqual(timetable({ weeks: WEEKS, courses }), [], "week 7 is not in this table");
  assert.deepEqual(
    timetable({ weeks: WEEKS, courses: [{ name: "x", schedule: "[13周] 星期X 第1节 ici" }] }),
    [],
    "星期X is not a day",
  );
  assert.deepEqual(timetable({ courses }), [], "no weeks table at all");
  assert.deepEqual(timetable({ weeks: "pas une liste", courses: "non plus" }), []);
});

test("a period outside 1 to 13 is left out instead of throwing", () => {
  // StudyHub raises here; the island has no console to raise into.
  for (const schedule of ["[13周] 星期一 第14节 ici", "[13周] 星期一 第0节 ici", "[13周] 星期一 第3-14节 ici"]) {
    assert.deepEqual(timetable({ weeks: WEEKS, courses: [{ name: "x", schedule }] }), [], schedule);
  }
  assert.deepEqual(
    timetable({ weeks: WEEKS, courses: [{ name: "x", schedule: "[13周] 星期一 第99999999节 ici" }] }),
    [],
  );
});

test("every slot of every course is dated, and the whole term comes out sorted", () => {
  const sessions = timetable({
    weeks: WEEKS,
    courses: [
      { name: "编译原理", schedule: "[1-4周,6-17周] 星期一 第3-5节 南院-博学东楼-404" },
      { name: "网络、群体与市场", schedule: "[1-4周,6-9周] 星期二 第9-10节 南院-博学主楼-208;[1-3周,5-9周] 星期四 第11-12节 南院-博学主楼-108" },
      { name: "操作系统课程设计", schedule: "" },
    ],
  });
  // Of the week numbers this table holds: 编译原理 in weeks 1, 2, 12, 13;
  // 网络 on the Tuesday of 1 and 2 and the Thursday of 1, 2.
  assert.equal(sessions.length, 4 + 2 + 2);
  assert.deepEqual(
    sessions.map((s) => s.start.getTime()),
    [...sessions].sort((a, b) => a.start - b.start).map((s) => s.start.getTime()),
  );
  assert.equal(new Set(sessions.map((s) => s.id)).size, sessions.length, "each lesson is its own line");
});

// ── Exams and labs ────────────────────────────────────────────────────────────

test("an exam becomes a dated event, from the date the reader already parsed", () => {
  // The registry writes '2026年12月05日 19:00-21:00' and never parses it; the
  // reader (src-tauri/src/etudes.rs) does, once, and hands over the pieces.
  const [exam] = timetable({
    exams: [{ course: "UML建模技术", when: "2026-12-05 19:00", end: "21:00", place: "南院-博学主楼-107(NN026010017)" }],
  });
  assert.equal(exam.kind, "exam");
  assert.equal(stamp(exam.start), "2026-12-05 19:00");
  assert.equal(stamp(exam.end), "2026-12-05 21:00");
  assert.equal(exam.place, "南院-博学主楼-107(NN026010017)");
  // The two real January exams, including the morning one.
  assert.deepEqual(
    timetable({
      exams: [
        { course: "编译原理", when: "2027-01-10 19:00", end: "21:00", place: "南院-博学主楼-102" },
        { course: "操作系统", when: "2027-01-09 08:30", end: "10:30", place: "南院-博学主楼-102" },
      ],
    }).map((e) => `${e.course} ${stamp(e.start)}–${stamp(e.end).slice(11)}`),
    ["操作系统 2027-01-09 08:30–10:30", "编译原理 2027-01-10 19:00–21:00"],
  );
});

test("an exam whose date the reader could not parse is left out", () => {
  assert.deepEqual(timetable({ exams: [{ course: "x", when: "2026年12月05日 19:00-21:00", end: "21:00" }] }), []);
  assert.deepEqual(timetable({ exams: [{ course: "x", when: "", end: "" }] }), []);
  assert.deepEqual(timetable({ exams: [{ course: "x", when: "2026-12-05 19:00" }] }), [], "no end time");
});

test("labs.json is optional, and what it holds is checked before it is believed", () => {
  assert.deepEqual(timetable({}), [], "the file does not exist yet, and that is normal");
  assert.deepEqual(timetable(null), []);
  assert.deepEqual(timetable({ labs: null }), []);
  assert.deepEqual(timetable({ labs: [null, 7, "x", {}] }), [], "nothing a stray file can do raises");
  const [lab] = timetable({
    labs: [{ date: "2026-12-03", start: "14:00", end: "16:25", room: "北院-学海楼-103", seat: "B12",
      course: "数据库系统综合实验", title: "TP 4 — index" }],
  });
  assert.equal(lab.kind, "lab");
  assert.equal(stamp(lab.start), "2026-12-03 14:00");
  assert.equal(stamp(lab.end), "2026-12-03 16:25");
  assert.equal(lab.place, "北院-学海楼-103");
  assert.equal(lab.seat, "B12");
  assert.equal(lab.title, "TP 4 — index");
});

// ── In the calendar, beside Cal.com ───────────────────────────────────────────

test("the timetable is a second source of the calendar and does not replace Cal.com", () => {
  const call = { id: "1", title: "Planning", start: new Date(2026, 11, 2, 9).toISOString(),
    end: new Date(2026, 11, 2, 10).toISOString(), attendeeName: "Guest", attendeeEmail: "guest@example.com",
    attendeeNotes: "" };
  const data = { rangeStart: new Date(2026, 11, 1).getTime(), rangeEnd: new Date(2026, 11, 31).getTime(), bookings: [call] };
  const etudes = {
    weeks: WEEKS,
    courses: [{ name: "操作系统", schedule: "[13周] 星期三 第6-8节 南院-博学西楼-211" }],
    exams: [{ course: "UML建模技术", when: "2026-12-05 19:00", end: "21:00", place: "南院-博学主楼-107" }],
    labs: [],
  };
  State.integrations.integration_etudes = { data: { timetable: etudes }, error: null, loaded: true, configured: true };
  try {
    const root = calendarDetail(data, () => {}, () => {});
    const day = (key) => {
      root.find(".cal-day").find((el) => el.getAttribute("data-day") === key).fire("click");
      const rows = root.find(".cal-booking").map((el) => el.textContent);
      root.querySelector(".cal-back").fire("click");
      return rows;
    };
    const second = day("2026-12-02");
    assert.equal(second.length, 2, "the call and the lesson, on the same day");
    assert.ok(second.some((text) => /Planning/.test(text)), "Cal.com is still there");
    assert.ok(second.some((text) => /操作系统/.test(text) && /14:00|02:00/.test(text)), second.join(" | "));
    assert.ok(day("2026-12-05").some((text) => /UML建模技术/.test(text)), "the exam too");
    assert.deepEqual(day("2026-12-04"), [], "a day with neither stays empty");
    // The room is what the detail of a lesson is for.
    root.find(".cal-day").find((el) => el.getAttribute("data-day") === "2026-12-02").fire("click");
    root.find(".cal-booking").find((el) => /操作系统/.test(el.textContent)).fire("click");
    assert.match(root.textContent, /南院-博学西楼-211/);
  } finally {
    delete State.integrations.integration_etudes;
  }
});

test("a calendar the term drags back to September can still be walked back to", () => {
  const data = { rangeStart: new Date(2026, 11, 1).getTime(), rangeEnd: new Date(2026, 11, 31).getTime(), bookings: [] };
  State.integrations.integration_etudes = {
    data: { timetable: { weeks: WEEKS, courses: [{ name: "x", schedule: "[1周] 星期一 第1节 ici" }] } },
    error: null, loaded: true, configured: true,
  };
  try {
    const root = calendarDetail(data, () => {}, () => {});
    // Opens on Cal.com's own month, but September is no longer out of reach.
    assert.equal(root.querySelector(".cal-previous").disabled, false);
    assert.equal(root.querySelector(".cal-next").disabled, true);
  } finally {
    delete State.integrations.integration_etudes;
  }
});

test("without the Études pill the calendar is exactly Cal.com's own", () => {
  const data = { rangeStart: new Date(2026, 11, 1).getTime(), rangeEnd: new Date(2026, 11, 31).getTime(), bookings: [] };
  const root = calendarDetail(data, () => {}, () => {});
  assert.equal(root.querySelector(".cal-previous").disabled, true);
  assert.equal(root.find(".cal-day").filter((el) => el.textContent.includes("•")).length, 0);
});
