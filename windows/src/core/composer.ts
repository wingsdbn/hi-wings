// What the composer decides, with no DOM in sight: the send queue, the recall
// of one's own earlier messages, the two menus (`/` and `@`) and which key
// does what.
//
// Keyboard logic fails in silence — a shortcut that quietly eats another one's
// key looks like nothing at all. So every rule here is data in, data out and
// tested as such (tests/composer.test.mjs); views/chat.ts only moves the
// answer onto the screen.

import { N_ } from "../i18n/i18n";

// ── The queue ─────────────────────────────────────────────────────────────────
//
// Typing and sending while the model answers must lose nothing: the messages
// stack up and leave one after another, as they do in Claude Code.

/** `text` behind what is already waiting; an empty message is not a message. */
export function queued(pending: readonly string[], text: string): string[] {
  const trimmed = text.trim();
  return trimmed ? [...pending, trimmed] : [...pending];
}

/** The next message to send and what stays behind it. */
export function nextInQueue(pending: readonly string[]): { text: string | null; rest: string[] } {
  if (pending.length === 0) return { text: null, rest: [] };
  return { text: pending[0], rest: pending.slice(1) };
}

/** Drops the one at `index`; out of range leaves the queue as it is. */
export function dropQueued(pending: readonly string[], index: number): string[] {
  if (index < 0 || index >= pending.length) return [...pending];
  return [...pending.slice(0, index), ...pending.slice(index + 1)];
}

// ── Recalling one's own messages ──────────────────────────────────────────────

/**
 * Up and down through the messages already sent, as a shell does. `at` is the
 * one being shown, `null` the draft the user was typing; `count` is how many
 * there are. Going down past the newest comes back to the draft, going up past
 * the oldest stays on it.
 */
export function recallIndex(count: number, at: number | null, step: -1 | 1): number | null {
  if (count === 0) return null;
  if (at === null) return step === -1 ? count - 1 : null;
  if (step === -1) return Math.max(0, at - 1);
  return at + 1 >= count ? null : at + 1;
}

// ── The `/` menu ──────────────────────────────────────────────────────────────

export interface SlashCommand {
  /** What is typed after the slash. */
  id: string;
  /** The translation key for what the command does (labels are looked up in the view). */
  label: string;
}

/**
 * A deliberately short list: every one of these works today. A menu that
 * offers what the app cannot do is worse than no menu, so nothing goes in
 * here before the thing it names exists.
 */
export const COMMANDS: readonly SlashCommand[] = [
  { id: "clear", label: N_("Clear history") },
  { id: "model", label: N_("Switch provider or model") },
  { id: "fullscreen", label: N_("Full screen") },
];

/**
 * What the `/` menu is filtering on, or null when it has no business being
 * open. A slash only counts at the very start of the composer, and only while
 * the one word after it is still being typed — "/clear the log" is a question,
 * not a command.
 */
export function slashQuery(text: string): string | null {
  const m = /^\/([a-z]*)$/i.exec(text);
  return m ? m[1].toLowerCase() : null;
}

/** The commands whose name starts with what has been typed. */
export function matchCommands(query: string, list: readonly SlashCommand[] = COMMANDS): SlashCommand[] {
  return list.filter((c) => c.id.startsWith(query));
}

// ── The `@` menu ──────────────────────────────────────────────────────────────

export interface MentionFile {
  name: string;
  path: string;
}

/** How many files the menu offers at once: a list nobody scrolls. */
export const MENTION_LIMIT = 8;

/**
 * What the `@` menu is filtering on, or null when it should be closed. The `@`
 * must start a word — `plume@example.com` is an address, not a mention — and
 * the mention ends at the first space.
 */
export function mentionQuery(text: string, caret: number): string | null {
  const before = text.slice(0, Math.max(0, Math.min(caret, text.length)));
  const at = before.lastIndexOf("@");
  if (at < 0) return null;
  if (at > 0 && !/\s/.test(before[at - 1])) return null;
  const query = before.slice(at + 1);
  return /\s/.test(query) ? null : query;
}

/** The files whose name holds what has been typed, whatever the case. */
export function matchFiles(query: string, files: readonly MentionFile[]): MentionFile[] {
  const needle = query.toLowerCase();
  return files.filter((f) => f.name.toLowerCase().includes(needle)).slice(0, MENTION_LIMIT);
}

/**
 * The chosen file's name in place of the `@…` being typed, and where the caret
 * lands after it. The trailing space is what lets the menu close: the mention
 * is finished, so `mentionQuery` stops matching.
 */
export function applyMention(text: string, caret: number, name: string): { text: string; caret: number } {
  const cut = Math.max(0, Math.min(caret, text.length));
  const before = text.slice(0, cut);
  const at = before.lastIndexOf("@");
  if (at < 0) return { text, caret: cut };
  const head = `${before.slice(0, at)}@${name} `;
  return { text: head + text.slice(cut), caret: head.length };
}

// ── Which key does what ───────────────────────────────────────────────────────

export type ComposerAction =
  | "send"
  | "newline"
  | "interrupt"
  | "leaveFullScreen"
  | "closeMenu"
  | "closePicker"
  | "menuUp"
  | "menuDown"
  | "menuPick"
  | "recallUp"
  | "recallDown"
  | "pass";

export interface ComposerKeys {
  key: string;
  shift: boolean;
  /** A `/` or `@` menu is open: the arrows, Enter and Tab are its own. */
  menu: boolean;
  /** The model picker is open over the transcript. */
  picker: boolean;
  /** Nothing typed. */
  empty: boolean;
  /** An earlier message is being shown, so the arrows keep walking the history. */
  recalling: boolean;
  /** An answer is on its way. */
  sending: boolean;
  /** The chat has the whole screen. */
  full: boolean;
}

/**
 * One key, one thing. The two cases worth stating out loud:
 *
 * - Escape interrupts the answer **and leaves the draft alone**. Losing what
 *   you were typing to the key that stops the model is the oldest annoyance in
 *   this kind of interface, and it is the one thing this must not do.
 * - The arrows belong to whatever is open: a menu while there is one, the
 *   history while the composer is empty (or already walking it), and the caret
 *   the rest of the time — a draft of several lines keeps its own arrows.
 */
export function composerAction(k: ComposerKeys): ComposerAction {
  switch (k.key) {
    case "Enter":
      if (k.shift) return "newline";
      if (k.menu) return "menuPick";
      return "send";
    case "Tab":
      return k.menu ? "menuPick" : "pass";
    case "Escape":
      if (k.menu) return "closeMenu";
      if (k.picker) return "closePicker";
      if (k.sending) return "interrupt";
      if (k.full && k.empty) return "leaveFullScreen";
      return "pass";
    case "ArrowUp":
      if (k.menu) return "menuUp";
      return k.empty || k.recalling ? "recallUp" : "pass";
    case "ArrowDown":
      if (k.menu) return "menuDown";
      return k.empty || k.recalling ? "recallDown" : "pass";
    default:
      return "pass";
  }
}

/** Keeps a menu's highlighted row inside the list, with no wrap-around. */
export function moveHighlight(count: number, index: number, step: -1 | 1): number {
  if (count === 0) return 0;
  return Math.max(0, Math.min(count - 1, index + step));
}
