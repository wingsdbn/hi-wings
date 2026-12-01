// The hand-written tokenizer behind the chat's code blocks
// (src/core/highlight.ts): one pass per language, and text that never ends —
// an unterminated string or comment — must not hang or throw.

import { test } from "node:test";
import assert from "node:assert/strict";

const { isDiffLang, tokenize, tokenLang } = await import("../src/core/highlight.ts");

/** The tokens of one kind, in order. */
const only = (tokens, kind) => tokens.filter((t) => t.kind === kind).map((t) => t.text);
/** Every token back together must be the input, character for character. */
const whole = (tokens) => tokens.map((t) => t.text).join("");

function check(lang, code) {
  const tokens = tokenize(lang, code);
  assert.equal(whole(tokens), code, `${lang}: the pass lost or invented text`);
  return tokens;
}

test("a fence's language is mapped, and only the ones we colour", () => {
  assert.equal(tokenLang("TypeScript"), "ts");
  assert.equal(tokenLang("jsx"), "ts");
  assert.equal(tokenLang(" rs "), "rust");
  assert.equal(tokenLang("py"), "python");
  assert.equal(tokenLang("jsonc"), "json");
  assert.equal(tokenLang("bash"), "shell");
  assert.equal(tokenLang("haskell"), null);
  assert.equal(tokenLang(""), null);
  // A diff is coloured by line, without the tokenizer.
  assert.ok(isDiffLang("diff") && isDiffLang("Patch"));
  assert.equal(isDiffLang("ts"), false);
});

test("TypeScript: comments, strings, numbers and keywords", () => {
  const code = [
    "// why, not what",
    "const n = 0x1f; /* block */",
    "let s = `a ${n}`;",
    "export function f() { return null; }",
  ].join("\n");
  const tokens = check("ts", code);
  assert.deepEqual(only(tokens, "comment"), ["// why, not what", "/* block */"]);
  assert.deepEqual(only(tokens, "string"), ["`a ${n}`"]);
  assert.deepEqual(only(tokens, "number"), ["0x1f"]);
  assert.deepEqual(only(tokens, "keyword"), ["const", "let", "export", "function", "return", "null"]);
  // A word that merely contains a keyword is not one.
  assert.deepEqual(only(check("ts", "constant iffy"), "keyword"), []);
});

test("Rust, Python, JSON and shell each read their own way", () => {
  const rust = check("rust", 'pub fn main() { let x = 1_000; } // tail');
  assert.deepEqual(only(rust, "keyword"), ["pub", "fn", "let"]);
  assert.deepEqual(only(rust, "number"), ["1_000"]);
  assert.deepEqual(only(rust, "comment"), ["// tail"]);

  const py = check("python", '# head\ndef f(x):\n    """doc"""\n    return None if x else 42');
  assert.deepEqual(only(py, "comment"), ["# head"]);
  assert.deepEqual(only(py, "string"), ['"""doc"""']);
  assert.deepEqual(only(py, "keyword"), ["def", "return", "None", "if", "else"]);
  assert.deepEqual(only(py, "number"), ["42"]);
  // `//` is not a comment in Python: it is integer division.
  assert.deepEqual(only(check("python", "a = 7 // 2"), "comment"), []);

  const json = check("json", '{ "on": true, "n": -1.5, "x": null }');
  assert.deepEqual(only(json, "string"), ['"on"', '"n"', '"x"']);
  assert.deepEqual(only(json, "keyword"), ["true", "null"]);
  assert.deepEqual(only(json, "number"), ["1.5"]);
  // JSON has no comments: a slash stays plain text.
  assert.deepEqual(only(check("json", '{ "a": "b" } // no'), "comment"), []);

  const sh = check("shell", '# run\nif [ -f "a b" ]; then echo 1; fi');
  assert.deepEqual(only(sh, "comment"), ["# run"]);
  assert.deepEqual(only(sh, "string"), ['"a b"']);
  assert.deepEqual(only(sh, "keyword"), ["if", "then", "echo", "fi"]);
});

test("text that never ends cannot hang or throw", () => {
  // Each of these would loop forever on a tokenizer that does not always advance.
  const cases = [
    ["ts", '"unterminated'],
    ["ts", "/* unterminated"],
    ["ts", "`template\nover lines"],
    ["ts", '"ends with a backslash \\'],
    ["ts", "//"],
    ["rust", '"' + "x".repeat(5000)],
    ["python", '"""unterminated'],
    ["python", "'"],
    ["json", '"'],
    ["shell", "'unterminated"],
    ["shell", "#"],
    ["ts", ""],
  ];
  for (const [lang, code] of cases) {
    const tokens = tokenize(lang, code);
    assert.equal(whole(tokens), code, `${lang}: ${JSON.stringify(code)}`);
  }
  // An unclosed quote stops at the line's end; the next line is still read.
  const tokens = check("ts", '"oops\nconst a = 1');
  assert.deepEqual(only(tokens, "keyword"), ["const"]);
});
