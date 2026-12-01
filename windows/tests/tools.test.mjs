// How a tool call reads in the transcript (src/core/tools.ts): the one line a
// collapsed row shows, and the cap on an expanded body. Both are pure, so they
// are tested as functions rather than scraped off a rendered row.

import { test } from "node:test";
import assert from "node:assert/strict";

const { BODY_LINES, TARGET_MAX, capLines, restLines, shortTarget, toolLabel, toolVerb } =
  await import("../src/core/tools.ts");

test("a row names the verb and what the call touched", () => {
  assert.equal(toolLabel({ tool: "Read", target: "src/app.ts" }), "Reads src/app.ts");
  assert.equal(toolLabel({ tool: "Edit", target: "foo.ts", added: 12, removed: 3 }), "Edits foo.ts +12 −3");
  assert.equal(toolLabel({ tool: "Bash", target: "npm test", ok: true, seconds: 4 }), "Runs npm test ✓ 4s");
  assert.equal(toolLabel({ tool: "Bash", target: "npm test", ok: false }), "Runs npm test ✗");
  // Only the side that moved is shown.
  assert.equal(toolLabel({ tool: "Write", target: "a.txt", added: 5, removed: 0 }), "Writes a.txt +5");
});

test("a call with no file still says what it is", () => {
  assert.equal(toolLabel({ tool: "TodoWrite" }), "Tasks");
  assert.equal(toolLabel({ tool: "Read", target: "   " }), "Reads");
  // An unknown tool keeps its own name rather than becoming a generic verb.
  assert.equal(toolLabel({ tool: "Zzz" }), "Zzz");
  // An MCP tool is named by its own last part.
  assert.equal(toolVerb("server:view_file"), "Reads");
});

test("a very long path keeps its end, never a count", () => {
  const path = `C:\\Users\\dav\\${"deep\\".repeat(20)}components\\Button.tsx`;
  const label = toolLabel({ tool: "Read", target: path });
  assert.ok(label.includes("Button.tsx"), label);
  assert.ok(label.length <= "Reads ".length + TARGET_MAX, label);
  assert.ok(label.startsWith("Reads …"), label);
  // Never a bare number: the name is the whole point of the row.
  assert.ok(!/^\D*\d+\s*(files?|lines?)$/.test(label), label);
  const short = shortTarget("src/app.ts");
  assert.equal(short, "src/app.ts");
  // Newlines in a command would break the one-line row.
  assert.equal(shortTarget("npm run\n  test"), "npm run test");
});

test("an expanded body stops at thirty lines and says how many are left", () => {
  const dump = Array.from({ length: 5000 }, (_, i) => `line ${i + 1}`).join("\n");
  const { shown, more } = capLines(dump);
  assert.equal(shown.split("\n").length, BODY_LINES);
  assert.equal(shown.split("\n")[0], "line 1");
  assert.equal(more, 5000 - BODY_LINES);
  // The rest is what the click reveals, and the two halves are the whole dump.
  assert.equal(`${shown}\n${restLines(dump)}`, dump);
});

test("a short body is shown whole, a trailing newline is not a line", () => {
  assert.deepEqual(capLines("a\nb\nc"), { shown: "a\nb\nc", more: 0 });
  assert.deepEqual(capLines(""), { shown: "", more: 0 });
  const exact = Array.from({ length: BODY_LINES }, (_, i) => i).join("\n");
  assert.equal(capLines(exact).more, 0);
  assert.equal(capLines(`${exact}\n`).more, 0);
  assert.equal(capLines(`${exact}\none more`).more, 1);
});
