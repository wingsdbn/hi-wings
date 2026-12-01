// Auto-follow for the chat transcript (src/core/follow.ts) and the cheap
// streaming of a growing answer (src/views/markdown.ts).

import { test } from "node:test";
import assert from "node:assert/strict";
import { installFakeDom } from "./fakedom.mjs";

installFakeDom();

const { BOTTOM_SLOP, FOLLOWING, arrived, atBottom, resumed, scrolled } =
  await import("../src/core/follow.ts");
const { appendedText, parseMarkdown, sameUntil, streamMarkdown } =
  await import("../src/views/markdown.ts");

/** A scroller showing the last `visible` px of `height`, scrolled to `top`. */
const at = (top, height = 1000, visible = 200) => ({
  scrollTop: top,
  scrollHeight: height,
  clientHeight: visible,
});

test("the bottom has ~40px of slack, so a hair off it still counts", () => {
  assert.equal(BOTTOM_SLOP, 40);
  assert.equal(atBottom(at(800)), true);
  assert.equal(atBottom(at(761)), true); // 39 px up
  assert.equal(atBottom(at(760)), true); // exactly the slack
  assert.equal(atBottom(at(759)), false);
  assert.equal(atBottom(at(0)), false);
  // Nothing to scroll: always at the bottom.
  assert.equal(atBottom(at(0, 120, 200)), true);
});

test("scrolling up stops following, and only the bottom starts it again", () => {
  let state = FOLLOWING;
  state = scrolled(state, at(400));
  assert.deepEqual(state, { following: false, pending: 0 });
  // Still away: what arrives in the meantime is counted, not followed.
  state = arrived(state);
  state = arrived(state, 2);
  assert.deepEqual(state, { following: false, pending: 3 });
  // Scrolling about up there changes nothing but keeps the count.
  state = scrolled(state, at(120));
  assert.deepEqual(state, { following: false, pending: 3 });
  // Back to the bottom: following again, nothing left to catch up on.
  state = scrolled(state, at(790));
  assert.deepEqual(state, { following: true, pending: 0 });
});

test("while following, nothing is ever counted as missed", () => {
  let state = FOLLOWING;
  state = arrived(state, 5);
  assert.deepEqual(state, { following: true, pending: 0 });
  // And a count of zero or less never moves the pill.
  state = scrolled(state, at(10));
  assert.deepEqual(arrived(state, 0), { following: false, pending: 0 });
  assert.deepEqual(arrived(state, -3), { following: false, pending: 0 });
});

test("the answer finishing does not resume following — only the reader does", () => {
  let state = scrolled(FOLLOWING, at(0));
  state = arrived(state); // the answer lands while the reader is up there
  assert.deepEqual(state, { following: false, pending: 1 });
  // The pill (or sending a message) is the way back.
  assert.deepEqual(resumed(), { following: true, pending: 0 });
});

// ── Streaming a growing answer ────────────────────────────────────────────────

test("sameUntil finds how much of the render still holds", () => {
  assert.equal(sameUntil([], ["a"]), 0);
  assert.equal(sameUntil(["a", "b"], ["a", "b", "c"]), 2);
  assert.equal(sameUntil(["a", "b"], ["a", "x"]), 1);
  assert.equal(sameUntil(["a"], []), 0);
});

test("more words in the same paragraph are text to append, markup is not", () => {
  const p = (text) => parseMarkdown(text)[0];
  assert.equal(appendedText(p("Hello"), p("Hello there")), " there");
  assert.equal(appendedText(p("Hello"), p("Hello\nagain")), "\nagain");
  // Markdown in what was added could change what is already on screen.
  assert.equal(appendedText(p("Hello"), p("Hello **there**")), null);
  assert.equal(appendedText(p("Hello"), p("Hello `x`")), null);
  // A rewrite, another kind of block, or nothing before: build it again.
  assert.equal(appendedText(p("Hello"), p("Goodbye")), null);
  assert.equal(appendedText(p("Hello"), p("# Hello")), null);
  assert.equal(appendedText(undefined, p("Hello")), null);
});

test("a streaming answer grows its own text node instead of being rebuilt", () => {
  const into = document.createElement("div");
  streamMarkdown(into, "Hello");
  const first = into.childNodes[0];
  const text = first.childNodes[0];
  streamMarkdown(into, "Hello there");
  // Same block element, same text node: the delta landed in it.
  assert.equal(into.childNodes.length, 1);
  assert.equal(into.childNodes[0], first);
  assert.equal(first.childNodes[0], text);
  assert.equal(into.textContent, "Hello there");

  // A new block leaves the finished one alone.
  streamMarkdown(into, "Hello there\n\n- one");
  assert.equal(into.childNodes.length, 2);
  assert.equal(into.childNodes[0], first);
  assert.match(into.textContent, /one$/);

  // Markup appearing in the last block rebuilds that block only.
  streamMarkdown(into, "Hello there\n\n- **one**");
  assert.equal(into.childNodes.length, 2);
  assert.equal(into.childNodes[0], first);
  assert.equal(into.find("STRONG")[0].textContent, "one");
});
