// Markdown in the chat's answers, as on the Mac (ChatMarkdown.swift and
// ChatMarkdownView.swift): headings, paragraphs, fenced code with a copy button,
// bullet and numbered lists, quotes and rules, with bold, italic, `code` and
// links inside the text.
//
// Everything is built as DOM nodes with textContent, never as HTML, so nothing
// a model writes can inject markup. Links open only when they are http(s), and
// even then through Rust, which checks the scheme again.

import { Bridge } from "../core/bridge";
import { h, svg } from "./dom";
import { ICONS } from "./icons";
import { isDiffLang, tokenize, tokenLang, type Lang } from "../core/highlight";
import { N_, t } from "../i18n/i18n";

const STRINGS = {
  copy: N_("Copy"),
  copied: N_("Copied"),
};

export type Block =
  | { kind: "heading"; level: number; text: string }
  | { kind: "paragraph"; text: string }
  | { kind: "code"; lang: string; code: string }
  /** `prefix` is "•" or "1."; `indent` the nesting level, from 0. */
  | { kind: "item"; prefix: string; text: string; indent: number }
  | { kind: "quote"; text: string }
  | { kind: "rule" };

const isRule = (s: string) => s === "---" || s === "***" || s === "___";
const isBullet = (s: string) => /^[-*+] /.test(s);
const ordered = (s: string) => /^(\d+)\.\s+/.exec(s);
const isQuote = (s: string) => s.startsWith("> ") || s === ">";

/** Same rules as the Mac's parser, line by line. */
export function parseMarkdown(input: string): Block[] {
  const blocks: Block[] = [];
  const lines = input.replace(/\r\n?/g, "\n").split("\n");
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];

    if (line.startsWith("```")) {
      const lang = line.slice(3).trim();
      const code: string[] = [];
      for (i++; i < lines.length && !lines[i].startsWith("```"); i++) code.push(lines[i]);
      blocks.push({ kind: "code", lang, code: code.join("\n") });
      i++;
      continue;
    }

    // A heading needs a space after the #s; "#hashtag" stays a paragraph.
    const hashes = /^#+/.exec(line)?.[0].length ?? 0;
    if (hashes && (line.length === hashes || line[hashes] === " ")) {
      const text = line.slice(hashes).trim();
      if (text) blocks.push({ kind: "heading", level: Math.min(hashes, 6), text });
      i++;
      continue;
    }

    const stripped = line.trim();
    if (isRule(stripped)) {
      blocks.push({ kind: "rule" });
      i++;
      continue;
    }
    if (isQuote(stripped)) {
      blocks.push({ kind: "quote", text: stripped.startsWith("> ") ? stripped.slice(2) : "" });
      i++;
      continue;
    }

    const indent = Math.floor((line.length - line.trimStart().length) / 2);
    if (isBullet(stripped)) {
      blocks.push({ kind: "item", prefix: "•", text: stripped.slice(2), indent });
      i++;
      continue;
    }
    const number = ordered(stripped);
    if (number) {
      blocks.push({ kind: "item", prefix: `${number[1]}.`, text: stripped.slice(number[0].length), indent });
      i++;
      continue;
    }
    if (!stripped) {
      i++;
      continue;
    }

    // A paragraph runs until a blank line or the start of another block.
    const para = [line];
    for (i++; i < lines.length; i++) {
      const next = lines[i];
      const s = next.trim();
      if (!s || next.startsWith("#") || next.startsWith("```") || isQuote(s) || isBullet(s) || isRule(s) || ordered(s)) break;
      para.push(next);
    }
    blocks.push({ kind: "paragraph", text: para.join("\n") });
  }
  return blocks;
}

// ── Inline ────────────────────────────────────────────────────────────────────

export type Inline =
  | { kind: "text"; text: string }
  | { kind: "code"; text: string }
  | { kind: "strong"; children: Inline[] }
  | { kind: "em"; children: Inline[] }
  /** `url` is null when the target is not a web address: the text stays, the link goes. */
  | { kind: "link"; url: string | null; children: Inline[] };

/**
 * `code`, **bold**, __bold__, *italic*, _italic_ and [text](url), whichever
 * comes first. No lookbehind: older WebKitGTK builds reject it, and one bad
 * regex literal would take the whole island down with it.
 */
const INLINE = /`([^`\n]+)`|\*\*([^*]+?)\*\*|__([^_]+?)__|\*([^*\s][^*]*?)\*|_([^_\s][^_]*?)_(?!\w)|\[([^\]\n]+)\]\(([^)\s]+)\)/g;

const isWordChar = (c: string | undefined) => c != null && /\w/.test(c);

/** The address if it is an http(s) one; anything else (javascript:, file:, data:…) is not a link. */
export function safeWebUrl(raw: string): string | null {
  try {
    const url = new URL(raw.trim());
    return url.protocol === "http:" || url.protocol === "https:" ? url.href : null;
  } catch {
    return null;
  }
}

export function parseInline(text: string): Inline[] {
  const out: Inline[] = [];
  const pushText = (t: string) => {
    if (!t) return;
    const last = out[out.length - 1];
    if (last?.kind === "text") last.text += t;
    else out.push({ kind: "text", text: t });
  };
  const re = new RegExp(INLINE.source, "g");
  let at = 0;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text))) {
    // snake_case_words are not italics: an opening _ must not follow a letter.
    if (m[5] != null && isWordChar(text[m.index - 1])) {
      re.lastIndex = m.index + 1;
      continue;
    }
    pushText(text.slice(at, m.index));
    at = m.index + m[0].length;
    if (m[1] != null) out.push({ kind: "code", text: m[1] });
    else if (m[6] != null) out.push({ kind: "link", url: safeWebUrl(m[7]), children: parseInline(m[6]) });
    else if (m[2] != null || m[3] != null) out.push({ kind: "strong", children: parseInline(m[2] ?? m[3]) });
    else out.push({ kind: "em", children: parseInline(m[4] ?? m[5]) });
  }
  pushText(text.slice(at));
  return out;
}

function appendInline(into: HTMLElement, nodes: Inline[]) {
  for (const node of nodes) {
    switch (node.kind) {
      case "text":
        into.append(document.createTextNode(node.text));
        break;
      case "code":
        into.append(h("code", { class: "md-code", text: node.text }));
        break;
      case "strong":
      case "em": {
        const el = h(node.kind === "strong" ? "strong" : "em");
        appendInline(el, node.children);
        into.append(el);
        break;
      }
      case "link": {
        if (!node.url) {
          appendInline(into, node.children);
          break;
        }
        const url = node.url;
        const a = h("a", { class: "md-link", href: url, title: url });
        a.addEventListener("click", (e) => {
          e.preventDefault();
          void Bridge.openUrl(url);
        });
        appendInline(a, node.children);
        into.append(a);
        break;
      }
    }
  }
}

function inline(text: string, into: HTMLElement) {
  appendInline(into, parseInline(text));
}

// ── Blocks ────────────────────────────────────────────────────────────────────

export async function writeClipboard(text: string) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // No clipboard API (or no permission): the old way, through a hidden field.
    const area = h("textarea", { style: "position:fixed;opacity:0" }) as HTMLTextAreaElement;
    area.value = text;
    document.body.append(area);
    area.select();
    document.execCommand("copy");
    area.remove();
  }
}

/**
 * Puts what `text()` returns on the clipboard; the check mark shows for a
 * moment. Null (nothing to copy yet) does nothing. The chat's "copy the last
 * answer" is the same control with another class.
 */
export function copyControl(cls: string, label: string, text: () => string | null): HTMLElement {
  const btn = h("button", { class: cls, title: label, "aria-label": label }, svg(ICONS.copy, 11));
  btn.addEventListener("click", async (e) => {
    e.stopPropagation();
    const value = text();
    if (value == null) return;
    await writeClipboard(value);
    btn.replaceChildren(svg(ICONS.check, 11, { stroke: 2.2 }));
    btn.classList.add("done");
    btn.title = t(STRINGS.copied);
    window.setTimeout(() => {
      btn.replaceChildren(svg(ICONS.copy, 11));
      btn.classList.remove("done");
      btn.title = label;
    }, 1500);
  });
  return btn;
}

const copyButton = (text: string) => copyControl("md-copy", t(STRINGS.copy), () => text);

// ── Code blocks ────────────────────────────────────────────────────────────────

/**
 * Above this, no colours: a 20 000-character block is a dump, and tokenizing it
 * buys nothing a reader can see.
 * ponytail: one flat limit, measure before making it cleverer.
 */
const PAINT_LIMIT = 20_000;

const TOKEN_CLASS: Record<string, string> = {
  comment: "tok-c", string: "tok-s", number: "tok-n", keyword: "tok-k",
};

/** Colours a finished block in place: one pass, then the nodes are left alone. */
function paint(pre: HTMLElement, lang: Lang, code: string) {
  const nodes = tokenize(lang, code).map((tk) =>
    tk.kind === "plain" ? document.createTextNode(tk.text) : h("span", { class: TOKEN_CLASS[tk.kind], text: tk.text }),
  );
  pre.replaceChildren(...nodes);
}

/**
 * A diff needs no tokenizer: one line, one colour. The newline stays inside
 * each piece and the spans stay inline, so a coloured line takes exactly the
 * height it would have as plain text.
 */
function paintDiff(pre: HTMLElement, code: string) {
  const lines = code.split("\n");
  pre.replaceChildren(
    ...lines.map((line, i) => {
      const text = i === lines.length - 1 ? line : `${line}\n`;
      const cls = line.startsWith("+") ? "dl-add" : line.startsWith("-") ? "dl-del" : null;
      return cls ? h("span", { class: cls, text }) : document.createTextNode(text);
    }),
  );
}

/**
 * Colours the block when the browser is next idle, and not at all if by then
 * the transcript has been redrawn and this block is off the page: that redraw
 * built a new one, which schedules its own pass.
 *
 * An IntersectionObserver would also work, and would skip blocks nobody
 * scrolled to — but the transcript is rebuilt whole on every new message, and
 * an observer holds its targets, so each redraw would leave its discarded
 * blocks behind for ever. Idle time needs no bookkeeping.
 */
function paintWhenIdle(pre: HTMLElement, run: () => void) {
  const once = () => {
    if (pre.isConnected !== false) run();
  };
  const idle = (window as unknown as { requestIdleCallback?: (cb: () => void, o?: object) => void }).requestIdleCallback;
  if (typeof idle === "function") idle(once, { timeout: 1000 });
  else window.setTimeout(once, 0);
}

/**
 * A fenced block: monospace, the fence's language when it named one, a copy
 * button, and the code itself, which wraps inside the block rather than widen
 * the transcript (style.css). `finished` is false while the answer streams:
 * colours then would be recomputed on every token.
 */
function codeBlock(lang: string, code: string, finished: boolean): HTMLElement {
  const pre = h("pre", { text: code });
  const head = h("div", { class: "md-pre-head" }, lang ? h("span", { class: "md-lang", text: lang }) : null, copyButton(code));
  const box = h("div", { class: "md-pre" }, head, pre);
  if (!finished || code.length > PAINT_LIMIT) return box;
  const known = tokenLang(lang);
  if (known) paintWhenIdle(pre, () => paint(pre, known, code));
  else if (isDiffLang(lang)) paintWhenIdle(pre, () => paintDiff(pre, code));
  return box;
}

function render(block: Block, finished = false): HTMLElement {
  switch (block.kind) {
    case "heading": {
      const el = h("div", { class: block.level <= 2 ? "md-h md-h1" : "md-h" });
      inline(block.text, el);
      return el;
    }
    case "paragraph": {
      const el = h("div", { class: "md-p" });
      inline(block.text, el);
      return el;
    }
    case "code":
      return codeBlock(block.lang, block.code, finished);
    case "item": {
      const text = h("span", { class: "md-p" });
      inline(block.text, text);
      const item = h("div", { class: "md-item" }, h("span", { class: "md-bullet", text: block.prefix }), text);
      if (block.indent) item.style.paddingLeft = `${block.indent * 12}px`;
      return item;
    }
    case "quote": {
      const text = h("span", { class: "md-p" });
      inline(block.text, text);
      return h("div", { class: "md-quote" }, h("i"), text);
    }
    case "rule":
      return h("hr", { class: "md-rule" });
  }
}

/**
 * Replaces what `into` shows with the Markdown rendered. Nothing is arriving
 * any more, so its code blocks are finished and may be coloured.
 */
export function renderMarkdown(into: HTMLElement, markdown: string) {
  streamed.delete(into);
  into.replaceChildren(...parseMarkdown(markdown).map((block) => render(block, true)));
}

/** What a streaming answer's nodes were last built from. */
const streamed = new WeakMap<HTMLElement, { keys: string[]; blocks: Block[] }>();

/** How many leading entries `a` and `b` share. */
export function sameUntil(a: readonly string[], b: readonly string[]): number {
  let i = 0;
  while (i < a.length && i < b.length && a[i] === b[i]) i++;
  return i;
}

/**
 * The plain text `next` adds to the end of `prev`, or null when it is not
 * simply more of the same paragraph: a rewrite, another kind of block, or text
 * carrying something Markdown reads (`*`, a backtick, a bracket), which could
 * turn what is already on screen into markup.
 */
export function appendedText(prev: Block | undefined, next: Block): string | null {
  if (prev?.kind !== "paragraph" || next.kind !== "paragraph") return null;
  if (!next.text.startsWith(prev.text)) return null;
  const extra = next.text.slice(prev.text.length);
  return /[`*_[\]]/.test(extra) ? null : extra;
}

/** The text node a block ends with, if it ends with one. */
function tailText(node: ChildNode | undefined): Text | null {
  const last = node?.lastChild;
  return last && last.nodeType === 3 ? (last as Text) : null;
}

/**
 * Markdown for an answer still arriving. Blocks that have not changed keep the
 * nodes they already have, and the usual case — a few more words at the end —
 * grows the text node itself. So a long answer costs what was added, never the
 * whole message again.
 */
export function streamMarkdown(into: HTMLElement, markdown: string) {
  const blocks = parseMarkdown(markdown);
  const keys = blocks.map((b) => JSON.stringify(b));
  const was = streamed.get(into);
  const same = sameUntil(was?.keys ?? [], keys);
  streamed.set(into, { keys, blocks });

  // Only the last block changed, and only by growing: append and stop.
  if (was && same === was.keys.length - 1 && same === keys.length - 1 && into.childNodes.length === keys.length) {
    const extra = appendedText(was.blocks[same], blocks[same]);
    const node = extra == null ? null : tailText(into.childNodes[same]);
    if (node && extra != null) {
      node.data += extra;
      return;
    }
  }

  while (into.childNodes.length > same) into.removeChild(into.childNodes[into.childNodes.length - 1]);
  for (let i = same; i < blocks.length; i++) into.append(render(blocks[i]));
}
