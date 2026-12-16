// The full-screen chat's three columns (src/core/panes.ts): how far a grip may
// be dragged, when a column folds itself, and which arrow key grows which side.

import { test } from "node:test";
import assert from "node:assert/strict";

const {
  CENTRE_MIN,
  FOLD_PANEL,
  FOLD_RAIL,
  GRIPS,
  PANEL,
  RAIL,
  STEP,
  clampAgainstCentre,
  folded,
  stepped,
  tooNarrow,
} = await import("../src/core/panes.ts");

/** A wide screen: both columns at their widest still leave the centre room. */
const WIDE = 1920;

test("a grip stays inside its own range on a screen with room to spare", () => {
  const at = (wanted) => clampAgainstCentre(wanted, RAIL.min, RAIL.max, WIDE, PANEL.def);
  assert.equal(at(RAIL.def), RAIL.def);
  assert.equal(at(RAIL.min - 100), RAIL.min, "it went under the minimum");
  assert.equal(at(RAIL.max + 100), RAIL.max, "it went over the maximum");
  // A fractional pointer position is a whole pixel of column.
  assert.equal(at(300.4), 300);
  assert.equal(at(300.5), 301);
});

test("the conversation keeps its measure, so the grip stops before taking it", () => {
  // Just enough for the rail's default, the panel, the grips and the centre.
  const total = RAIL.def + PANEL.def + GRIPS + CENTRE_MIN;
  const at = (wanted) => clampAgainstCentre(wanted, RAIL.min, RAIL.max, total, PANEL.def);
  assert.equal(at(RAIL.def), RAIL.def, "the default did not fit its own window");
  // Dragged further, it stops where the centre would start shrinking — not at
  // RAIL.max, which this window cannot afford.
  assert.equal(at(RAIL.max), RAIL.def);
  assert.equal(at(10_000), RAIL.def);
});

test("the other column's width is taken out first, whoever is being dragged", () => {
  const total = 1200;
  const wide = clampAgainstCentre(RAIL.max, RAIL.min, RAIL.max, total, 0);
  const tight = clampAgainstCentre(RAIL.max, RAIL.min, RAIL.max, total, PANEL.max);
  assert.ok(wide > tight, "a wide panel did not narrow what the rail may take");
  assert.equal(wide, Math.min(RAIL.max, total - 0 - GRIPS - CENTRE_MIN));
  assert.equal(tight, Math.max(RAIL.min, total - PANEL.max - GRIPS - CENTRE_MIN));
});

test("a window too narrow for the minimum gives the minimum, and says so", () => {
  // Not one pixel to spare: the centre alone fills it.
  const total = CENTRE_MIN + GRIPS;
  assert.ok(tooNarrow(RAIL.min, total, 0), "it claimed there was room");
  assert.equal(
    clampAgainstCentre(RAIL.def, RAIL.min, RAIL.max, total, 0),
    RAIL.min,
    "it returned something other than the minimum, which the view cannot lay out",
  );
  // With room, it does not cry wolf.
  assert.equal(tooNarrow(RAIL.min, WIDE, PANEL.def), false);
});

test("a column the width folded comes back; one the user put away does not", () => {
  const both = { rail: true, panel: true };
  assert.deepEqual(folded(WIDE, both), both, "a wide screen folded something");

  // Narrow enough for the rail to fold, not the panel.
  assert.deepEqual(folded(FOLD_RAIL - 1, both), { rail: false, panel: true });
  // Narrower still: the panel goes too.
  assert.deepEqual(folded(FOLD_PANEL - 1, both), { rail: false, panel: false });

  // Widening brings back only what the user still wants. This is the check that
  // matters: plugging in a second screen must not reopen a tidied-away panel.
  const tidied = { rail: true, panel: false };
  assert.deepEqual(folded(WIDE, tidied), tidied, "it reopened the panel the user closed");
});

test("one arrow key grows the rail and narrows the panel, by one step", () => {
  const rail = stepped(RAIL.def, 1, 1, RAIL, WIDE, PANEL.def);
  assert.equal(rail, RAIL.def + STEP, "the right arrow did not widen the rail");
  const panel = stepped(PANEL.def, 1, -1, PANEL, WIDE, RAIL.def);
  assert.equal(panel, PANEL.def - STEP, "the right arrow did not narrow the panel");
  // And a step never escapes the range.
  assert.equal(stepped(RAIL.min, -1, 1, RAIL, WIDE, PANEL.def), RAIL.min);
  assert.equal(stepped(PANEL.min, 1, -1, PANEL, WIDE, RAIL.def), PANEL.min);
});

test("the defaults fit together on the narrowest screen that keeps them", () => {
  // 280 + 278 + 12 + 520 = 1090, under both fold thresholds — so whenever both
  // columns are open, their defaults fit without touching the centre.
  const needed = RAIL.def + PANEL.def + GRIPS + CENTRE_MIN;
  assert.ok(needed <= FOLD_RAIL, `${needed} does not fit under ${FOLD_RAIL}`);
  assert.ok(
    PANEL.def + GRIPS / 2 + CENTRE_MIN <= FOLD_PANEL,
    "the panel alone does not fit at its own fold threshold",
  );
});

test("a width stored on a wide screen comes back inside the room a narrow one has", () => {
  // 420 was saved on a big monitor; the work area here leaves the card 872.
  const narrow = clampAgainstCentre(420, PANEL.min, PANEL.max, 872, 0);
  assert.equal(narrow, 340);
  assert.ok(872 - narrow - GRIPS >= CENTRE_MIN, "the conversation keeps its measure");
  // Back on the wide screen the same stored width is handed back untouched.
  assert.equal(clampAgainstCentre(420, PANEL.min, PANEL.max, 1338, 0), 420);
});
