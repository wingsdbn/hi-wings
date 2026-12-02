// The chat view (src/views/chat.ts) on a fake DOM, through the real bridge:
// the model switcher asks for a provider's models only once it is picked and
// has a key, picking saves the settings, and a streamed answer grows in place.

import { beforeEach, test } from "node:test";
import assert from "node:assert/strict";
import { installFakeDom } from "./fakedom.mjs";
import { calls, emit, internals, sent } from "./tauri.mjs";

installFakeDom();
const { buildPrompt } = await import("../src/views/chat.ts");
const { DEFAULT_SETTINGS, State } = await import("../src/core/state.ts");

/** What the mocked Rust side answers, by command. */
let answers;
const plainInvoke = internals.invoke;
internals.invoke = async (cmd, args) => {
  const result = await plainInvoke(cmd, args);
  if (cmd in answers) return typeof answers[cmd] === "function" ? answers[cmd](args) : answers[cmd];
  return result;
};

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

let view;
beforeEach(() => {
  calls.length = 0;
  answers = {};
  State.settings = { ...DEFAULT_SETTINGS, chatModels: {} };
  State.chatHistory = [];
  State.stateOverride = null;
  State.view = "prompt";
  State.droppedFile = null;
  view = buildPrompt(() => {});
  view.sync();
});

const $ = (cls) => view.el.querySelector(cls);
const chips = () => view.el.find(".picker-chip").map((c) => c.textContent);
const models = () => view.el.find(".picker-model").map((m) => m.textContent);

test("the model button shows the active provider's model", () => {
  assert.equal($(".model-name").textContent, "claude-opus-5");
  State.settings = { ...State.settings, chatProvider: "google" };
  view.sync();
  assert.equal($(".model-name").textContent, "gemini-2.0-flash");
  State.settings = { ...State.settings, chatProvider: "ollama" };
  view.sync();
  assert.equal($(".model-name").textContent, "Choose a model");
});

test("a provider without a key is never asked for its models", async () => {
  answers.secret_present = false;
  answers.claude_ready = false;
  $(".model-btn").fire("click");
  await flush();
  assert.ok($(".chat-body").classList.contains("picking"));
  assert.deepEqual(chips(), ["Anthropic", "Google", "OpenAI", "OpenRouter", "Mistral", "Groq", "DeepSeek", "Qwen (DashScope)", "Zhipu GLM"]);
  assert.equal(sent("claude_ready").length, 1);
  assert.deepEqual(sent("chat_models"), []);
  assert.match($(".picker-status").textContent, /No API key/);
});

test("without a key, Claude Code standing in still lists Claude's models", async () => {
  answers.secret_present = false;
  answers.claude_ready = true;
  answers.chat_models = [{ id: "claude-opus-5", label: "Claude Opus 5" }];
  $(".model-btn").fire("click");
  await flush();
  assert.deepEqual(sent("secret_present"), []);
  assert.deepEqual(sent("chat_models"), [{ provider: "anthropic" }]);
  assert.deepEqual(models(), ["Claude Opus 5"]);
});

test("with a key, the models are listed and picking one saves it", async () => {
  answers.secret_present = true;
  answers.claude_ready = true;
  answers.chat_models = [
    { id: "claude-opus-5", label: "Claude Opus 5" },
    { id: "claude-sonnet-5", label: "Claude Sonnet 5" },
  ];
  $(".model-btn").fire("click");
  await flush();
  assert.deepEqual(sent("chat_models"), [{ provider: "anthropic" }]);
  assert.deepEqual(models(), ["Claude Opus 5", "Claude Sonnet 5"]);
  view.el.find(".picker-model")[1].fire("click");
  assert.equal(State.settings.model, "claude-sonnet-5");
  assert.equal(sent("save_settings").at(-1).settings.model, "claude-sonnet-5");
  assert.ok(!$(".chat-body").classList.contains("picking"));
  assert.equal($(".model-name").textContent, "claude-sonnet-5");
});

test("switching provider saves it and asks the new provider only", async () => {
  answers.secret_present = (args) => args.key === "google-api-key";
  answers.chat_models = (args) => (args.provider === "google" ? [{ id: "gemini-2.5-flash", label: "gemini-2.5-flash" }] : []);
  $(".model-btn").fire("click");
  await flush();
  assert.deepEqual(sent("chat_models"), []);
  view.el.find(".picker-chip")[1].fire("click");
  await flush();
  assert.equal(State.settings.chatProvider, "google");
  assert.deepEqual(sent("chat_models"), [{ provider: "google" }]);
  // The saved model was not offered: the flash one is kept instead, and saved.
  assert.equal(State.settings.chatModels.google, "gemini-2.5-flash");
  assert.equal(sent("save_settings").at(-1).settings.chatModels.google, "gemini-2.5-flash");
  assert.deepEqual(models(), ["gemini-2.5-flash"]);
});

test("a local answer streams into one reply, then the finished text replaces it", async () => {
  let finish;
  answers.chat_send = () => new Promise((resolve) => (finish = resolve));
  const input = $(".chat-input");
  input.value = "hello";
  $(".send-btn").fire("click");
  await flush();
  view.sync(); // what State.notify() does in the island
  assert.ok($(".model-btn").disabled, "no switching mid-answer");
  assert.ok($(".typing"), "dots until the first visible text");

  emit("chat-delta", ""); // still thinking
  assert.ok($(".typing"));
  emit("chat-delta", "Hel");
  emit("chat-delta", "Hello **there**");
  view.sync(); // another view update mid-stream must not wipe the live answer
  assert.equal($(".typing"), null);
  const replies = view.el.find(".reply");
  assert.equal(replies.length, 1);
  assert.equal(replies[0].find("STRONG")[0].textContent, "there");

  finish({ text: "Hello **there**!" });
  await flush();
  view.sync();
  assert.equal(view.el.find(".reply").length, 1);
  assert.equal(view.el.find(".reply")[0].textContent, "Hello there!");
  assert.deepEqual(State.chatHistory.map((m) => m.role), ["user", "assistant"]);
  assert.ok(!$(".model-btn").disabled);
});

test("the field stays usable mid-answer and takes the focus back after it", async () => {
  let finish;
  answers.chat_send = () => new Promise((resolve) => (finish = resolve));
  const input = $(".chat-input");
  const focused = [];
  input.focus = () => focused.push(true);
  input.value = "hello";
  $(".send-btn").fire("click");
  await flush();
  view.sync(); // mid-answer: typing on is what makes the queue possible
  assert.ok(!input.disabled);

  finish({ text: "Hi!" });
  await flush(); // no sync yet: in the island it runs on the next frame
  assert.ok(!input.disabled);
  assert.deepEqual(focused, [true]);
});

// ── The queue, Escape, and the menus ─────────────────────────────────────────

const type = (text) => {
  const input = $(".chat-input");
  input.value = text;
  input.selectionStart = text.length;
  input.fire("input");
  return input;
};
const press = (key, extra) => $(".chat-input").fire("keydown", { key, shiftKey: false, ...extra });

test("a question typed while the model answers waits its turn, then goes", async () => {
  const finishers = [];
  answers.chat_send = () => new Promise((resolve) => finishers.push(resolve));
  type("first");
  press("Enter");
  await flush();
  type("second");
  press("Enter");
  await flush();
  // Still one turn out; the second is visibly waiting and nothing was lost.
  assert.equal(sent("chat_send").length, 1);
  assert.deepEqual(view.el.find(".queued-text").map((q) => q.textContent), ["second"]);
  assert.equal($(".chat-input").value, "");

  finishers[0]({ text: "one" });
  await flush();
  await flush();
  assert.equal(sent("chat_send").length, 2);
  assert.equal(sent("chat_send")[1].query, "second");
  assert.deepEqual(view.el.find(".queued-text"), []);
  finishers[1]({ text: "two" });
  await flush();
  view.sync();
  assert.deepEqual(State.chatHistory.map((m) => m.content), ["first", "one", "second", "two"]);
});

// ── What the answer did ───────────────────────────────────────────────────────
//
// The end-to-end check: a tool call Rust runs reaches the transcript, as a row
// that names what it touched, and is still there after the redraw at the end
// of the turn. Every piece of this existed and was tested on its own while
// nothing ever wrote `message.tools`, which is the failure these two cover.

test("a tool call the answer made shows up as a row while it happens", async () => {
  let finish;
  answers.chat_send = () => new Promise((resolve) => (finish = resolve));
  type("open Firefox");
  press("Enter");
  await flush();
  view.sync();
  assert.ok($(".typing"), "the dots are waiting at the end of the log");

  emit("chat-tool", { tool: "open_app", target: "Firefox", ok: true, output: "Firefox opened" });
  const rows = view.el.find(".tool-label").map((r) => r.textContent);
  assert.deepEqual(rows, ["Open Firefox ✓"]);
  assert.ok($(".typing"), "and the answer is still coming");
  // A second call reads under the first, in the order they ran.
  emit("chat-tool", { tool: "etudes_cherche", target: "死锁", output: "[1] 操作系统 · ChO3.pdf · 12 : …" });
  assert.deepEqual(view.el.find(".tool-label").map((r) => r.textContent), ["Open Firefox ✓", "Searches 死锁"]);

  // The finished turn rebuilds the log: the rows come back from the message,
  // which is where they live from now on.
  finish({
    text: "Done.",
    tools: [
      { tool: "open_app", target: "Firefox", ok: true, output: "Firefox opened" },
      { tool: "etudes_cherche", target: "死锁", output: "[1] 操作系统 · ChO3.pdf · 12 : …" },
    ],
  });
  await flush();
  view.sync();
  const last = State.chatHistory[State.chatHistory.length - 1];
  assert.equal(last.tools.length, 2);
  assert.deepEqual(view.el.find(".tool-label").map((r) => r.textContent), ["Open Firefox ✓", "Searches 死锁"]);
  assert.equal(view.el.find(".reply")[0].textContent, "Done.");
  // The body is behind the row until it is asked for, and names what the model
  // was handed rather than counting it.
  assert.deepEqual(view.el.find("PRE"), []);
  view.el.find(".tool-row")[0].fire("click");
  assert.equal(view.el.find("PRE")[0].textContent, "Firefox opened");
});

test("a turn Escape ends keeps the rows of the tools that did run", async () => {
  answers.chat_send = () => new Promise(() => {});
  type("open Firefox");
  press("Enter");
  await flush();
  view.sync();
  emit("chat-tool", { tool: "open_app", target: "Firefox", ok: true, output: "Firefox opened" });
  press("Escape");
  view.sync();
  const last = State.chatHistory[State.chatHistory.length - 1];
  assert.ok(last.stopped);
  assert.deepEqual(last.tools.map((c) => c.target), ["Firefox"]);
  assert.deepEqual(view.el.find(".tool-label").map((r) => r.textContent), ["Open Firefox ✓"]);
});

test("an answer of prose only has no rows at all", async () => {
  answers.chat_send = { text: "Bonjour." };
  type("salut");
  press("Enter");
  await flush();
  view.sync();
  assert.deepEqual(view.el.find(".tool-call"), []);
  assert.equal(State.chatHistory[1].tools, undefined);
});

test("a waiting question can be taken back out of the queue", async () => {
  answers.chat_send = () => new Promise(() => {});
  type("first");
  press("Enter");
  await flush();
  type("second");
  press("Enter");
  await flush();
  assert.equal(view.el.find(".queued").length, 1);
  view.el.find(".queued-drop")[0].fire("click");
  assert.deepEqual(view.el.find(".queued"), []);
});

test("Escape stops the answer, keeps what arrived, and never touches the draft", async () => {
  answers.chat_send = () => new Promise(() => {}); // never answers
  type("why");
  press("Enter");
  await flush();
  view.sync();
  emit("chat-delta", "Because");
  type("my next thought"); // typed while the answer was coming

  const event = press("Escape");
  assert.ok(event.defaultPrevented);
  assert.equal($(".chat-input").value, "my next thought", "the draft survives the stop");
  view.sync();
  const last = State.chatHistory[State.chatHistory.length - 1];
  assert.equal(last.role, "assistant");
  assert.equal(last.content, "Because");
  assert.ok(last.stopped);
  assert.equal(view.el.find(".reply-stopped").length, 1);
  assert.equal($(".typing"), null);
  // And the next question goes straight out rather than queueing behind a
  // turn nobody is waiting for any more.
  press("Enter");
  await flush();
  assert.equal(sent("chat_send").length, 2);
});

test("an answer that lands after Escape is dropped", async () => {
  let finish;
  answers.chat_send = () => new Promise((resolve) => (finish = resolve));
  type("why");
  press("Enter");
  await flush();
  press("Escape");
  finish({ text: "too late" });
  await flush();
  assert.equal(State.chatHistory.filter((m) => m.content === "too late").length, 0);
});

test("the arrows walk one's own messages when the field is empty", async () => {
  answers.chat_send = () => Promise.resolve({ text: "ok" });
  type("one");
  press("Enter");
  await flush();
  type("two");
  press("Enter");
  await flush();
  const input = type("");
  press("ArrowUp");
  assert.equal(input.value, "two");
  press("ArrowUp");
  assert.equal(input.value, "one");
  press("ArrowUp");
  assert.equal(input.value, "one", "the oldest holds");
  press("ArrowDown");
  assert.equal(input.value, "two");
  press("ArrowDown");
  assert.equal(input.value, "", "back to the draft");
});

test("the slash menu filters as it is typed and Enter runs the command", () => {
  type("/");
  assert.deepEqual(view.el.find(".cmd-label").map((r) => r.textContent), ["/clear", "/model", "/fullscreen"]);
  type("/f");
  assert.deepEqual(view.el.find(".cmd-label").map((r) => r.textContent), ["/fullscreen"]);
  assert.equal(State.chatFull, false);
  press("Enter");
  assert.equal(State.chatFull, true);
  assert.deepEqual(view.el.find(".cmd-row"), []);
  assert.equal($(".chat-input").value, "");
  State.chatFull = false;
});

test("Escape closes the menu instead of sending anything", () => {
  type("/cl");
  assert.equal(view.el.find(".cmd-row").length, 1);
  press("Escape");
  assert.deepEqual(view.el.find(".cmd-row"), []);
  assert.equal($(".chat-input").value, "/cl", "the text is left alone");
});

test("/clear empties the conversation here and in Rust", async () => {
  answers.chat_send = () => Promise.resolve({ text: "ok" });
  type("hello");
  press("Enter");
  await flush();
  assert.equal(State.chatHistory.length, 2);
  type("/clear");
  press("Enter");
  await flush();
  assert.deepEqual(State.chatHistory, []);
  assert.equal(sent("chat_reset").length, 1);
  view.sync();
  assert.deepEqual(view.el.find(".chat-row"), []);
});

test("an @ mention offers the island's files and sends the one picked with the turn", async () => {
  answers.chat_files = [
    { name: "notes.md", path: "C:/inbox/notes.md" },
    { name: "shot.png", path: "C:/inbox/shot.png" },
  ];
  answers.chat_send = () => Promise.resolve({ text: "ok" });
  type("look at @");
  await flush();
  assert.deepEqual(view.el.find(".cmd-label").map((r) => r.textContent), ["notes.md", "shot.png"]);
  type("look at @sh");
  await flush();
  assert.deepEqual(view.el.find(".cmd-label").map((r) => r.textContent), ["shot.png"]);

  press("Tab");
  assert.equal($(".chat-input").value, "look at @shot.png ");
  view.sync();
  assert.equal($(".chip").textContent, "shot.png");

  press("Enter");
  await flush();
  assert.deepEqual(sent("chat_send")[0].context, { kind: "file", name: "shot.png", path: "C:/inbox/shot.png" });
  // Consumed: the next question carries nothing.
  type("and now?");
  press("Enter");
  await flush();
  assert.equal(sent("chat_send")[1].context, null);
});

test("no file is asked for until an @ is typed", async () => {
  type("plume@example.com");
  await flush();
  assert.deepEqual(sent("chat_files"), []);
  assert.deepEqual(view.el.find(".cmd-row"), []);
});

// ── The Études switch ────────────────────────────────────────────────────────

const withEtudes = (data) => {
  State.integrations = { integration_etudes: { data, error: null, loaded: true, configured: true } };
};

test("the Études switch rides with the question, and only when it is on", async () => {
  withEtudes({ deadlines: [], exams: [] });
  answers.chat_send = () => Promise.resolve({ text: "ok" });
  view.sync();
  assert.ok(!$(".etudes-toggle").hidden);

  type("what is due?");
  press("Enter");
  await flush();
  assert.equal(sent("chat_send")[0].etudes, false);

  $(".etudes-toggle").fire("click");
  assert.ok($(".etudes-toggle").classList.contains("on"));
  type("and the chapter?");
  press("Enter");
  await flush();
  assert.equal(sent("chat_send")[1].etudes, true);
  $(".etudes-toggle").fire("click");
  State.integrations = {};
});

test("no course documents, no switch — and it goes off with it", () => {
  withEtudes({});
  view.sync();
  $(".etudes-toggle").fire("click");
  assert.ok($(".etudes-toggle").classList.contains("on"));
  State.integrations = {};
  view.sync();
  assert.ok($(".etudes-toggle").hidden);
  assert.ok(!$(".etudes-toggle").classList.contains("on"), "nothing carries a flag nobody can see");
});

test("a refused question reads as an answer, not as a turn that failed", async () => {
  withEtudes({ deadlines: [] });
  const refusal = "This looks like a graded test in progress, and that is one thing I will not answer.";
  answers.chat_send = () => Promise.resolve({ text: refusal });
  view.sync();
  $(".etudes-toggle").fire("click");
  type("question 3 of the test: what is the derivative of x²?");
  press("Enter");
  await flush();
  view.sync();
  assert.equal(State.view, "prompt", "no note card");
  assert.equal(State.chatHistory[State.chatHistory.length - 1].content, refusal);
  assert.deepEqual(view.el.find(".reply-stopped"), [], "nothing was stopped");
  assert.ok($(".etudes-toggle").classList.contains("on"), "the switch stays as the user left it");
  $(".etudes-toggle").fire("click");
  State.integrations = {};
});

test("the folder is in plain sight while the turn works in it", async () => {
  let finish;
  answers.chat_send = () => new Promise((resolve) => (finish = resolve));
  type("tidy my project");
  press("Enter");
  await flush();
  view.sync();
  assert.ok($(".typing"), "the dots are waiting at the end of the log");
  // Nothing is claimed from the settings alone: only Rust knows whether the
  // folder really applies to this turn.
  assert.deepEqual(view.el.find(".chat-where"), [], "no folder before Rust names one");

  emit("chat-where", { dir: "D:\\repos\\mon-projet", rung: "work" });
  assert.deepEqual(
    view.el.find(".chat-where").map((r) => r.textContent),
    ["Working in D:\\repos\\mon-projet"],
  );
  assert.ok($(".typing"), "and the answer is still coming");

  // The top rung says so too: what may happen in the folder is not the same.
  emit("chat-where", { dir: "D:\\repos\\mon-projet", rung: "all" });
  assert.deepEqual(
    view.el.find(".chat-where").map((r) => r.textContent),
    ["Working in D:\\repos\\mon-projet, and asking you before each command"],
  );

  // The turn is over, however it ended: a line left behind would say work is
  // going on in a folder when none is.
  emit("chat-where", null);
  assert.deepEqual(view.el.find(".chat-where"), []);
  finish({ text: "Done." });
  await flush();
  view.sync();
});

// ── The side panel ───────────────────────────────────────────────────────────

test("the side panel belongs to the full screen and holds nothing when closed", () => {
  State.integrations = {
    integration_calcom: { data: { bookings: [], rangeStart: Date.now(), rangeEnd: Date.now() }, error: null, loaded: true, configured: true },
    integration_etudes: {
      data: {
        deadlines: [], exams: [],
        cards: [{ id: 7, course: "Analysis II", front: "Mean value theorem?", back: "f'(c) = …" }],
      },
      error: null, loaded: true, configured: true,
    },
  };
  view.sync();
  assert.ok($(".panel-btn").hidden, "no switch in the small panel");
  assert.deepEqual($(".chat-panel").childNodes, []);

  State.chatFull = true;
  view.sync();
  assert.ok(!$(".panel-btn").hidden);
  assert.deepEqual($(".chat-panel").childNodes, [], "shut until it is asked for");

  $(".panel-btn").fire("click");
  assert.ok($(".chat-panel").classList.contains("on"));
  assert.deepEqual(view.el.find(".panel-tab").map((t) => t.textContent), ["Cal.com", "Études"]);
  // One thing at a time: the calendar, or Études, never both.
  assert.equal(view.el.find(".cal-card").length, 1);
  assert.equal(view.el.find(".int-card").length, 1);

  view.el.find(".panel-tab")[1].fire("click");
  assert.equal(view.el.find(".cal-card").length, 0);
  assert.equal(view.el.find(".int-card").length, 1);

  // Études brings its ★ cards with it: the pill's own block, not a second one.
  // « Synchronise now » sits in the same card and is not one of them.
  assert.equal(view.el.find(".sync-btn").length, 1, "Synchronise now");
  const links = () => view.el.find(".link-btn").filter((b) => !b.classList.contains("sync-btn"));
  assert.equal(links().length, 1, "See");
  links()[0].fire("click");
  assert.equal(links().length, 3, "Easy, Medium, Hard");
  links()[0].fire("click");
  assert.deepEqual(sent("etudes_review")[0], { card: 7, grade: 3 });

  // Closed again, and on the way out of full screen: nothing left in the tree.
  $(".panel-btn").fire("click");
  assert.deepEqual($(".chat-panel").childNodes, []);
  $(".panel-btn").fire("click");
  assert.ok($(".chat-panel").childNodes.length > 0);
  State.chatFull = false;
  view.sync();
  assert.deepEqual($(".chat-panel").childNodes, []);
  assert.ok($(".panel-btn").hidden);
  State.integrations = {};
});

test("a failed answer leaves the chat for the note without taking the focus", async () => {
  answers.chat_send = () => Promise.reject(new Error("no key"));
  const input = $(".chat-input");
  const focused = [];
  input.focus = () => focused.push(true);
  input.value = "hello";
  $(".send-btn").fire("click");
  await flush();
  await flush();
  assert.equal(State.view, "note");
  assert.deepEqual(focused, []);
});
