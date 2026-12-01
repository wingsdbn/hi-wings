// A tokenizer for the code blocks in the chat's answers — hand-written, as the
// project's rules require, and deliberately small: comments, strings, numbers
// and a keyword set, one left-to-right pass, no backtracking.
//
// It is never run on a streamed token. Highlighting a block while it grows is
// what makes a chat crawl on a weak machine: the caller runs this once, when a
// block is finished, and only when it is on screen or the browser is idle
// (views/markdown.ts).
//
// Every branch consumes at least one character, so an unterminated string or
// comment ends the pass at the end of the text instead of hanging.

export type TokenKind = "comment" | "string" | "number" | "keyword" | "plain";

export interface Token {
  kind: TokenKind;
  text: string;
}

export type Lang = "ts" | "rust" | "python" | "json" | "shell";

const ALIASES: Record<string, Lang> = {
  ts: "ts", tsx: "ts", typescript: "ts",
  js: "ts", jsx: "ts", javascript: "ts", mjs: "ts", cjs: "ts",
  rs: "rust", rust: "rust",
  py: "python", python: "python",
  json: "json", jsonc: "json",
  sh: "shell", bash: "shell", shell: "shell", zsh: "shell",
};

/** The language a fence named, when it is one we tokenize. */
export function tokenLang(label: string): Lang | null {
  return ALIASES[label.trim().toLowerCase()] ?? null;
}

/** A diff needs no tokenizer: its lines are coloured by their first character. */
export function isDiffLang(label: string): boolean {
  const l = label.trim().toLowerCase();
  return l === "diff" || l === "patch";
}

interface Rules {
  /** Line-comment openers. */
  line: string[];
  /** C-style block comments. */
  block: boolean;
  /** String delimiters. */
  quotes: string[];
  /** Python's ''' and """. */
  triple: boolean;
  words: Set<string>;
}

const words = (list: string) => new Set(list.split(" "));

const RULES: Record<Lang, Rules> = {
  ts: {
    line: ["//"], block: true, quotes: ['"', "'", "`"], triple: false,
    words: words(
      "const let var function return if else for while do break continue switch case default" +
      " class extends new this super typeof instanceof in of delete void yield await async" +
      " import export from as type interface enum implements readonly private public protected static" +
      " try catch finally throw null undefined true false"),
  },
  rust: {
    line: ["//"], block: true, quotes: ['"'], triple: false,
    words: words(
      "fn let mut const static struct enum union trait impl dyn pub use mod crate super self Self" +
      " match if else for while loop break continue return as where ref move box" +
      " async await unsafe extern type true false Some None Ok Err"),
  },
  python: {
    line: ["#"], block: false, quotes: ['"', "'"], triple: true,
    words: words(
      "def class return if elif else for while break continue pass with as import from" +
      " try except finally raise assert lambda yield global nonlocal del" +
      " and or not in is None True False async await match case"),
  },
  json: { line: [], block: false, quotes: ['"'], triple: false, words: words("true false null") },
  shell: {
    line: ["#"], block: false, quotes: ['"', "'"], triple: false,
    words: words(
      "if then elif else fi for while until do done case esac in function return" +
      " export local readonly declare set unset source shift exit trap echo cd"),
  },
};

const isWord = (c: string | undefined) => c != null && /[A-Za-z0-9_$]/.test(c);
const isWordStart = (c: string) => /[A-Za-z_$]/.test(c);

/** One pass over `code`. Adjacent uncoloured text comes back as one token. */
export function tokenize(lang: Lang, code: string): Token[] {
  const rules = RULES[lang];
  const out: Token[] = [];
  let plain = "";
  const flush = () => {
    if (plain) out.push({ kind: "plain", text: plain });
    plain = "";
  };
  const push = (kind: TokenKind, text: string) => {
    flush();
    out.push({ kind, text });
  };
  /** Where a run that was never closed stops: the end of the text. */
  const toEnd = (found: number, width: number) => (found < 0 ? code.length : found + width);

  let i = 0;
  while (i < code.length) {
    const c = code[i];

    const opener = rules.line.find((s) => code.startsWith(s, i));
    if (opener) {
      const stop = toEnd(code.indexOf("\n", i), 0);
      push("comment", code.slice(i, stop));
      i = stop;
      continue;
    }
    if (rules.block && code.startsWith("/*", i)) {
      const stop = toEnd(code.indexOf("*/", i + 2), 2);
      push("comment", code.slice(i, stop));
      i = stop;
      continue;
    }
    if (rules.triple && (code.startsWith('"""', i) || code.startsWith("'''", i))) {
      const quote = code.slice(i, i + 3);
      const stop = toEnd(code.indexOf(quote, i + 3), 3);
      push("string", code.slice(i, stop));
      i = stop;
      continue;
    }
    if (rules.quotes.includes(c)) {
      let j = i + 1;
      while (j < code.length) {
        if (code[j] === "\\") {
          j += 2;
          continue;
        }
        if (code[j] === c) {
          j++;
          break;
        }
        // Only a template literal spans lines: elsewhere an unclosed quote is a
        // typo, and must not swallow the rest of the block.
        if (code[j] === "\n" && c !== "`") break;
        j++;
      }
      const stop = Math.min(j, code.length);
      push("string", code.slice(i, stop));
      i = stop;
      continue;
    }
    if (c >= "0" && c <= "9" && !isWord(code[i - 1])) {
      let j = i;
      while (j < code.length && /[0-9a-fA-FxXoObB_.]/.test(code[j])) j++;
      push("number", code.slice(i, j));
      i = j;
      continue;
    }
    if (isWordStart(c)) {
      let j = i;
      while (j < code.length && isWord(code[j])) j++;
      const word = code.slice(i, j);
      if (rules.words.has(word)) push("keyword", word);
      else plain += word;
      i = j;
      continue;
    }
    plain += c;
    i++;
  }
  flush();
  return out;
}
