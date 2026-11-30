// The bubble (bubble.html): what you have selected, answered where you are
// looking. hi-wings's own — the Mac has nothing like it.
//
// Everything it shows comes whole from Rust in `bubble` events (bubble.rs).
// The page never asks a question of its own: it draws the selection, then the
// answer, and closes itself on Escape or on a click outside the card. One
// question, one bubble.

import "./bubble.css";
import { Bridge, onEvent } from "../core/bridge";
import { t } from "../i18n/i18n";
import { h, clear } from "../views/dom";

interface BubbleView {
  selection: string;
  answer: string;
  trouble: string;
}

const root = document.getElementById("bubble")!;

/** The selection, shortened: the bubble shows what it took, not a wall of it. */
const SHOWN_SELECTION = 160;

function quote(text: string): string {
  const flat = text.replace(/\s+/g, " ").trim();
  return flat.length > SHOWN_SELECTION ? `${flat.slice(0, SHOWN_SELECTION)}…` : flat;
}

/**
 * True once there is something to read. Until then the bubble stays put even
 * when the user clicks back to their work: the answer takes as long as their
 * model takes, and losing it to a stray click would be the worst of both.
 */
let answered = false;

function draw(view: BubbleView) {
  answered = Boolean(view.answer || view.trouble);
  clear(root);
  const card = h("div", { class: "card" });
  if (view.selection) {
    card.append(h("div", { class: "quote", text: quote(view.selection) }));
  }
  if (view.trouble) {
    card.append(h("div", { class: "trouble", text: view.trouble }));
  } else if (view.answer) {
    card.append(h("div", { class: "answer", text: view.answer }));
  } else {
    // The answer is being written.
    card.append(h("div", { class: "dots" }, h("i", {}), h("i", {}), h("i", {})));
  }
  card.append(h("div", { class: "hint", text: t("Esc to close") }));
  root.append(card);
}

function close() {
  void Bridge.bubbleClose();
}

// Escape closes it, and so does a click anywhere that is not the card: the
// bubble sits over what the user was doing, so it must be easy to be rid of.
window.addEventListener("keydown", (e) => {
  if (e.key === "Escape") close();
});
window.addEventListener("mousedown", (e) => {
  if (!(e.target as Element | null)?.closest(".card")) close();
});
// Clicked back into their own work: once the answer is there, the bubble has
// said what it had to say and gets out of the way. Escape would not reach it
// any more anyway — the window no longer has the keyboard.
window.addEventListener("blur", () => {
  if (answered) close();
});

void onEvent<BubbleView>("bubble", draw);

draw({ selection: "", answer: "", trouble: "" });
