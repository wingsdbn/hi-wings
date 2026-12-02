// Revision mode in the island (the ★ cards block of the Études card,
// src/views/integrations.ts): one card at a time, « See », then the grade that
// goes to StudyHub. Which date that grade earns is SM-2's and StudyHub's
// (next_review, studyhub.py); all that is checked here is that the island
// sends the right card with the right grade and then moves on.

import test from "node:test";
import assert from "node:assert/strict";
import { calls, sent } from "./tauri.mjs";
import { installFakeDom } from "./fakedom.mjs";

installFakeDom();

const { renderIntegrationCard } = await import("../src/views/integrations.ts");
const { State } = await import("../src/core/state.ts");

const ETUDES = "integration_etudes";
const TASK = { id: ETUDES };
const HOOKS = { detailOpen: false, openDetail() {}, closeDetail() {}, openSettings() {} };

/** The reader's answer, with two cards due (src-tauri/src/etudes.rs). */
function withCards(cards) {
  State.integrations = {
    [ETUDES]: {
      configured: true,
      loaded: true,
      error: null,
      data: { deadlines: [], exams: [], news: [], stale: [], cards },
    },
  };
}

const CARDS = [
  { id: 7, course: "操作系统", chapter: "第3章", front: "银行家算法", back: "Un algorithme d'évitement" },
  { id: 8, course: "编译原理", chapter: "第2章", front: "NFA", back: "Automate fini non déterministe" },
];

const button = (card, label) => card.find("BUTTON").find((b) => b.textContent === label);

test("a card shows its question alone, and its answer only once « See » is clicked", () => {
  withCards(CARDS);
  calls.length = 0;
  const card = renderIntegrationCard(TASK, HOOKS);
  assert.ok(card.textContent.includes("银行家算法"), "the question is up");
  assert.ok(!card.textContent.includes("Un algorithme d'évitement"), "the answer is not given away");
  assert.ok(!button(card, "Easy"), "nothing to grade before one has tried to remember");

  button(card, "See").fire("click");
  assert.ok(card.textContent.includes("Un algorithme d'évitement"));
  assert.ok(button(card, "Easy") && button(card, "Medium") && button(card, "Hard"));
  assert.deepEqual(calls, [], "looking at an answer tells StudyHub nothing");
});

test("a grade goes to StudyHub as its number and the next card comes up", () => {
  withCards(CARDS);
  calls.length = 0;
  const card = renderIntegrationCard(TASK, HOOKS);
  button(card, "See").fire("click");
  button(card, "Medium").fire("click");
  assert.deepEqual(sent("etudes_review"), [{ card: 7, grade: 2 }], "Moyen is 2, as next_review grades it");

  // The next card, with its answer hidden again.
  assert.ok(card.textContent.includes("NFA"));
  assert.ok(!card.textContent.includes("Automate fini non déterministe"));
  button(card, "See").fire("click");
  button(card, "Hard").fire("click");
  assert.deepEqual(sent("etudes_review"), [{ card: 7, grade: 2 }, { card: 8, grade: 1 }]);

  // Nothing left: the sitting is over rather than starting again at the top.
  assert.ok(!card.textContent.includes("银行家算法"));
  assert.ok(!button(card, "See"));
});

test("a card graded in this sitting is not asked again when the card is redrawn", () => {
  // The reader runs again every time StudyHub writes, and answers with the
  // same twenty cards until it has: the one just graded must not come back.
  withCards(CARDS);
  const again = renderIntegrationCard(TASK, HOOKS);
  assert.ok(again.textContent.includes("NFA") === false && again.textContent.includes("银行家算法") === false);
});

test("a card that falls due again tomorrow is asked again, not skipped", () => {
  // « Difficile » brings a card back as soon as the next day (next_review,
  // studyhub.py). The reader drops it from today's list first, and that is
  // what makes the island forget it was graded.
  withCards([]);
  renderIntegrationCard(TASK, HOOKS);
  withCards([CARDS[1]]);
  const card = renderIntegrationCard(TASK, HOOKS);
  assert.ok(card.textContent.includes("NFA"), "the card comes back rather than staying graded");
});

test("no cards at all adds no revision block, and no error either", () => {
  withCards([]);
  const card = renderIntegrationCard(TASK, HOOKS);
  assert.ok(!card.textContent.includes("Revision"));
  assert.ok(!button(card, "See"));
});
