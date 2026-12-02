// The composer's own logic (src/core/composer.ts): the send queue, the recall
// of earlier messages, the `/` and `@` menus and the key routing. All of it is
// plain functions, so none of it needs a DOM.

import { test } from "node:test";
import assert from "node:assert/strict";

const {
  COMMANDS, MENTION_LIMIT, applyMention, composerAction, dropQueued, matchCommands, matchFiles,
  mentionQuery, moveHighlight, nextInQueue, queued, recallIndex, slashQuery,
} = await import("../src/core/composer.ts");

// ── The queue ─────────────────────────────────────────────────────────────────

test("messages typed while the model answers stack up in order", () => {
  let pending = queued([], "first");
  pending = queued(pending, "second");
  assert.deepEqual(pending, ["first", "second"]);
  const { text, rest } = nextInQueue(pending);
  assert.equal(text, "first");
  assert.deepEqual(rest, ["second"]);
  assert.deepEqual(nextInQueue(rest), { text: "second", rest: [] });
  assert.deepEqual(nextInQueue([]), { text: null, rest: [] });
});

test("a blank message is never queued, and the text is trimmed", () => {
  assert.deepEqual(queued([], "   "), []);
  assert.deepEqual(queued([], "\n\t"), []);
  assert.deepEqual(queued(["a"], "  b  "), ["a", "b"]);
});

test("one waiting message can be taken back out", () => {
  assert.deepEqual(dropQueued(["a", "b", "c"], 1), ["a", "c"]);
  assert.deepEqual(dropQueued(["a"], 0), []);
  assert.deepEqual(dropQueued(["a"], 3), ["a"]);
  assert.deepEqual(dropQueued(["a"], -1), ["a"]);
});

test("queueing never writes over the array it was given", () => {
  const pending = ["a"];
  queued(pending, "b");
  dropQueued(pending, 0);
  nextInQueue(pending);
  assert.deepEqual(pending, ["a"]);
});

// ── Recall ────────────────────────────────────────────────────────────────────

test("the arrows walk one's own messages and come back to the draft", () => {
  // Three sent messages; null is the draft being typed.
  assert.equal(recallIndex(3, null, -1), 2); // up: the newest first
  assert.equal(recallIndex(3, 2, -1), 1);
  assert.equal(recallIndex(3, 1, -1), 0);
  assert.equal(recallIndex(3, 0, -1), 0); // the oldest holds
  assert.equal(recallIndex(3, 0, 1), 1);
  assert.equal(recallIndex(3, 2, 1), null); // down past the newest: the draft
  assert.equal(recallIndex(3, null, 1), null); // already on the draft
  assert.equal(recallIndex(0, null, -1), null); // nothing sent yet
});

// ── The `/` menu ──────────────────────────────────────────────────────────────

test("the slash menu opens only on a slash at the start of the line", () => {
  assert.equal(slashQuery("/"), "");
  assert.equal(slashQuery("/cl"), "cl");
  assert.equal(slashQuery("/CLE"), "cle");
  assert.equal(slashQuery(""), null);
  assert.equal(slashQuery("what is /clear"), null);
  assert.equal(slashQuery("/clear the log"), null); // a question, not a command
  assert.equal(slashQuery(" /clear"), null);
});

test("the commands filter as they are typed, and every one of them does something", () => {
  assert.deepEqual(matchCommands("").map((c) => c.id), ["clear", "model", "fullscreen"]);
  assert.deepEqual(matchCommands("m").map((c) => c.id), ["model"]);
  assert.deepEqual(matchCommands("cl").map((c) => c.id), ["clear"]);
  assert.deepEqual(matchCommands("zz"), []);
  // The list stays minimal on purpose: three commands the chat can really run.
  assert.equal(COMMANDS.length, 3);
});

// ── The `@` menu ──────────────────────────────────────────────────────────────

const FILES = [
  { name: "notes.md", path: "C:/inbox/notes.md" },
  { name: "Report.pdf", path: "C:/inbox/Report.pdf" },
  { name: "shot.png", path: "C:/inbox/shot.png" },
];

test("the mention menu opens on an @ that starts a word", () => {
  assert.equal(mentionQuery("@", 1), "");
  assert.equal(mentionQuery("look at @not", 12), "not");
  assert.equal(mentionQuery("mail plume@example.com", 22), null); // an address
  assert.equal(mentionQuery("@notes.md and then", 18), null); // the mention is over
  assert.equal(mentionQuery("nothing here", 12), null);
  // The caret is what counts, not the end of the text.
  assert.equal(mentionQuery("@no rest of the line", 3), "no");
});

test("files are matched anywhere in the name, whatever the case, and capped", () => {
  assert.deepEqual(matchFiles("rep", FILES).map((f) => f.name), ["Report.pdf"]);
  assert.deepEqual(matchFiles("", FILES).map((f) => f.name), ["notes.md", "Report.pdf", "shot.png"]);
  assert.deepEqual(matchFiles("zzz", FILES), []);
  const many = Array.from({ length: 20 }, (_, i) => ({ name: `f${i}.txt`, path: `/i/f${i}.txt` }));
  assert.equal(matchFiles("f", many).length, MENTION_LIMIT);
});

test("choosing a file puts its name where the mention was being typed", () => {
  assert.deepEqual(applyMention("look at @not", 12, "notes.md"),
    { text: "look at @notes.md ", caret: 18 });
  // Mid-line: what follows the caret stays put.
  assert.deepEqual(applyMention("see @re later", 7, "Report.pdf"),
    { text: "see @Report.pdf  later", caret: 16 });
  assert.deepEqual(applyMention("no mention", 5, "x.txt"), { text: "no mention", caret: 5 });
});

// ── Which key does what ───────────────────────────────────────────────────────

const KEYS = {
  key: "", shift: false, menu: false, picker: false, empty: true, recalling: false,
  sending: false, full: false,
};
const act = (over) => composerAction({ ...KEYS, ...over });

test("Enter sends, Shift+Enter is a newline, Enter picks from an open menu", () => {
  assert.equal(act({ key: "Enter" }), "send");
  assert.equal(act({ key: "Enter", shift: true }), "newline");
  assert.equal(act({ key: "Enter", menu: true }), "menuPick");
  assert.equal(act({ key: "Enter", menu: true, shift: true }), "newline");
  // Sending does not block the field: the message joins the queue.
  assert.equal(act({ key: "Enter", sending: true }), "send");
});

test("Tab picks from an open menu and is left alone otherwise", () => {
  assert.equal(act({ key: "Tab", menu: true }), "menuPick");
  assert.equal(act({ key: "Tab" }), "pass");
});

test("Escape interrupts the answer and never touches the draft", () => {
  assert.equal(act({ key: "Escape", sending: true, empty: false }), "interrupt");
  assert.equal(act({ key: "Escape", sending: true, full: true, empty: false }), "interrupt");
  // Nothing running, a draft in the field: Escape must not close anything.
  assert.equal(act({ key: "Escape", full: true, empty: false }), "pass");
  assert.equal(act({ key: "Escape", full: true, empty: true }), "leaveFullScreen");
  assert.equal(act({ key: "Escape", empty: true }), "pass");
});

test("Escape closes what is open before it stops anything", () => {
  assert.equal(act({ key: "Escape", menu: true, sending: true }), "closeMenu");
  assert.equal(act({ key: "Escape", picker: true, sending: true }), "closePicker");
});

test("the arrows belong to the menu, then to the history, then to the caret", () => {
  assert.equal(act({ key: "ArrowUp", menu: true }), "menuUp");
  assert.equal(act({ key: "ArrowDown", menu: true }), "menuDown");
  assert.equal(act({ key: "ArrowUp", empty: true }), "recallUp");
  assert.equal(act({ key: "ArrowDown", empty: true }), "recallDown");
  // A draft of its own keeps its arrows…
  assert.equal(act({ key: "ArrowUp", empty: false }), "pass");
  // …but once the history is being walked, they keep walking it.
  assert.equal(act({ key: "ArrowUp", empty: false, recalling: true }), "recallUp");
  assert.equal(act({ key: "ArrowDown", empty: false, recalling: true }), "recallDown");
});

test("no shortcut steals a key another one needs", () => {
  assert.equal(act({ key: "a" }), "pass");
  assert.equal(act({ key: "ArrowLeft", empty: true }), "pass");
  assert.equal(act({ key: "Backspace", menu: true }), "pass");
});

test("a highlighted row stays inside its list and does not wrap", () => {
  assert.equal(moveHighlight(3, 0, -1), 0);
  assert.equal(moveHighlight(3, 0, 1), 1);
  assert.equal(moveHighlight(3, 2, 1), 2);
  assert.equal(moveHighlight(0, 0, 1), 0);
});
