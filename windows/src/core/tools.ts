// How one tool call reads in a transcript: a single line that always names what
// the call touched, and a body that cannot flood the view.
//
// The naming is not decoration. A row collapsed to a count ("Read 3 files")
// hides what is being pulled into the model's context and leaves no moment to
// interrupt — the one failure this is written against. The verb may be
// translated, the target never is, and it is never replaced by a number.
//
// No DOM here: the label and the cap are plain functions, so they are tested
// as such (tests/tools.test.mjs) rather than scraped off a rendered row.

import { N_, t } from "../i18n/i18n";

export interface ToolCall {
  /** The tool as the agent names it: Read, Edit, Bash… */
  tool: string;
  /** The file, command or query the call is about. */
  target?: string;
  /** Lines an edit added and removed. */
  added?: number;
  removed?: number;
  /** Whether a command succeeded, and how long it took. */
  ok?: boolean;
  seconds?: number;
  /** What the call printed. Shown capped; see capLines. */
  output?: string;
}

/**
 * localizedStep() — the same verbs the island's ticker uses, so a tool call
 * reads the same wherever it shows. Keys are identifiers, not string literals:
 * the i18n test treats a quoted "Edit" in a view as English left outside t().
 */
export const TOOL_LABELS: Record<string, string> = {
  Bash: N_("Runs"),
  Read: N_("Reads"),
  Write: N_("Writes"),
  Edit: N_("Edits"),
  Glob: N_("Searches"),
  Grep: N_("Searches"),
  WebSearch: N_("Searches the web"),
  WebFetch: N_("Fetches"),
  TodoWrite: N_("Tasks"),
  Task: N_("Agent"),
  LS: N_("Lists"),
  MultiEdit: N_("Edits"),
  NotebookEdit: N_("Notebook"),
  PowerShell: N_("Runs"),
  // hi-wings's own tools, the ones the chat and the voice act with
  // (src-tauri/src/voice/mod.rs, src-tauri/src/etudes.rs). Each verb reuses a
  // word the app is already translated into: the row has to read in all 14
  // languages the day the tool ships, not the day a new string is translated.
  pills: N_("Active pills"),
  music: N_("Play"),
  service_info: N_("Reads"),
  open_app: N_("Open"),
  prepare_email: N_("New email"),
  etudes_bilan: N_("Today"),
  etudes_cherche: N_("Searches"),
  etudes_texte: N_("Reads"),
  // Antigravity's tools (#298).
  run_command: N_("Runs"),
  view_file: N_("Reads"),
  write_to_file: N_("Writes"),
  replace_file_content: N_("Edits"),
  read_url_content: N_("Fetches"),
  search_web: N_("Searches the web"),
  ask_question: N_("Needs input"),
};

/** An MCP tool arrives as "server:read_file": its own name is the last part. */
export function toolVerb(tool: string): string {
  const bare = tool.slice(tool.lastIndexOf(":") + 1);
  const key = TOOL_LABELS[tool] ?? TOOL_LABELS[bare];
  return key ? t(key) : tool || t(TOOL_LABELS.Task);
}

/** How much of a target a row shows before it is cut. */
export const TARGET_MAX = 52;

/**
 * A target too long for the row keeps its end: a path identifies the call by
 * its file name, and a command by what it does, both of which are at the end.
 */
export function shortTarget(target: string, max = TARGET_MAX): string {
  const one = target.replace(/\s+/g, " ").trim();
  return one.length <= max ? one : `…${one.slice(one.length - (max - 1))}`;
}

/** The one line a collapsed row shows: "Reads src/app.ts", "Edits foo.ts +12 −3". */
export function toolLabel(call: ToolCall): string {
  const parts = [toolVerb(call.tool)];
  if (call.target?.trim()) parts.push(shortTarget(call.target));
  if (call.added) parts.push(`+${call.added}`);
  if (call.removed) parts.push(`−${call.removed}`);
  if (call.ok != null) parts.push(call.ok ? "✓" : "✗");
  if (call.seconds != null) parts.push(`${call.seconds}s`);
  return parts.join(" ");
}

/** Lines of a tool's output shown before the rest has to be asked for. */
export const BODY_LINES = 30;

/**
 * The visible head of an output and how many lines are left. A test dump of
 * 5000 lines is the real performance risk in a transcript — far more than the
 * number of messages — so the body is capped at build time, not by CSS.
 */
export function capLines(text: string, max = BODY_LINES): { shown: string; more: number } {
  const lines = text.split("\n");
  // A trailing newline ends the last line; it is not a line of its own.
  if (lines.length > 1 && lines[lines.length - 1] === "") lines.pop();
  if (lines.length <= max) return { shown: lines.join("\n"), more: 0 };
  return { shown: lines.slice(0, max).join("\n"), more: lines.length - max };
}

/** The lines `capLines` held back, for the click that asks for them. */
export function restLines(text: string, max = BODY_LINES): string {
  return text.split("\n").slice(max).join("\n");
}
