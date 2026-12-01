// Chat view — DOM port of PromptView / ChatBubble / TypingDotsView /
// ModelPickerView from IslandViewContent.swift.
//
// Answers are rendered as Markdown (markdown.ts). A local model streams its
// answer: Rust sends `chat-delta` events with the text visible so far. The
// model name above the text field opens the picker: provider chips, then the
// models of the chosen provider, asked for only once it is picked.

import { h, svg, clear } from "./dom";
import { ICONS } from "./icons";
import { copyControl, renderMarkdown, streamMarkdown } from "./markdown";
import { BODY_LINES, capLines, restLines, toolLabel, type ToolCall } from "../core/tools";
import { arrived, resumed, scrolled, type FollowState, FOLLOWING } from "../core/follow";
import { Bridge, onEvent, type ChatContext, type ModelInfo } from "../core/bridge";
import {
  activeModel, pickModel, providerDef, visibleProviders, withModel, type ProviderDef,
} from "../core/providers";
import { Sound } from "../core/sound";
import { chipLabel, loadSubscriptions, subscribedProviders, subscription } from "../core/subscriptions";
import { State, type ChatMessage } from "../core/state";
import type { ViewHost } from "./views";
import { N_, t, tl, tn } from "../i18n/i18n";
import { HOST_OS } from "../core/pills";
import { MailChat, splitPlan } from "../core/mail";
import { mailPlanCard } from "./mailplan";

const STRINGS = {
  placeholderFirst: N_("Ask me anything…"),
  placeholderNext: N_("Continue…"),
  send: N_("Send"),
  switchModel: N_("Switch provider or model"),
  noModel: N_("Choose a model"),
  loading: N_("Loading models…"),
  noKey: N_("No API key — add it in Settings."),
  openSettings: N_("Open Settings"),
  fullScreen: N_("Full screen"),
  leaveFullScreen: N_("Leave full screen"),
  jumpToLatest: N_("Jump to the latest message"),
  copyAnswer: N_("Copy the last answer"),
};

/** The composer grows to this many lines, then scrolls inside itself. */
const COMPOSER_MAX_LINES = 8;
/** One line of the composer, in step with `.chat-input` in style.css. */
const COMPOSER_LINE_H = 18;

let nextId = 1;

/**
 * A tool call the answer used: one line naming the verb and its target, which
 * opens its body on a click (core/tools.ts). The line never becomes a count —
 * what was touched is the whole reason the row is there.
 */
function toolRow(call: ToolCall): HTMLElement {
  const body = h("div", { class: "tool-body" });
  const row = h(
    "button",
    { class: "tool-row", "aria-expanded": "false" },
    svg(ICONS.chevronRight, 9, { stroke: 2.2 }),
    h("span", { class: "tool-label", text: toolLabel(call) }),
  );
  let open = false;
  let filled = false;
  row.addEventListener("click", () => {
    open = !open;
    row.setAttribute("aria-expanded", String(open));
    row.classList.toggle("open", open);
    body.classList.toggle("on", open);
    // The body is built on the first open: a transcript of closed rows costs nothing.
    if (open && !filled) {
      filled = true;
      fillBody(body, call.output ?? "");
    }
  });
  return h("div", { class: "tool-call" }, row, body);
}

/** The head of an output, and the rest behind one click. */
function fillBody(body: HTMLElement, output: string) {
  const { shown, more } = capLines(output);
  body.append(h("pre", { text: shown }));
  if (!more) return;
  const rest = h("button", { class: "tool-more", text: tn("{count} more line", "{count} more lines", more) });
  rest.addEventListener("click", () => {
    rest.remove();
    body.append(h("pre", { text: restLines(output, BODY_LINES) }));
  });
  body.append(rest);
}

function bubble(message: ChatMessage): HTMLElement {
  if (message.role === "user") {
    return h(
      "div",
      { class: "chat-row user" },
      h("div", { class: "bubble", text: message.content }),
    );
  }
  const reply = h("div", { class: "reply" });
  // A mail plan (```hiwings-mail) is never shown as raw JSON: its card goes under the answer.
  const { prose, plan } = splitPlan(message.content);
  renderMarkdown(reply, prose);
  if (plan) reply.append(mailPlanCard(`chat-${message.id}-${message.content.length}`, "", message.content));
  if (!message.tools?.length) return h("div", { class: "chat-row" }, reply);
  // What the answer did, above what it says.
  return h("div", { class: "chat-row" }, h("div", { class: "reply-stack" }, ...message.tools.map(toolRow), reply));
}

function typingDots(): HTMLElement {
  return h(
    "div",
    { class: "chat-row" },
    h("div", { class: "typing" }, h("i"), h("i"), h("i")),
  );
}

/** The coloured chip showing what the question is about (a dropped file). */
function contextChip(label: string): HTMLElement {
  const chip = h("div", { class: "chip" }, h("i", { class: "chip-dot" }), h("span", { text: label }));
  requestAnimationFrame(() => chip.classList.add("settled"));
  return chip;
}

function saveSettings() {
  void Bridge.saveSettings(State.settings);
}

// ── Model picker ──────────────────────────────────────────────────────────────

interface Picker {
  el: HTMLElement;
  open(): void;
  close(): void;
  readonly isOpen: boolean;
}

/** Provider chips, then the chosen provider's models — ModelPickerView. */
function buildPicker(onChange: () => void): Picker {
  const chips = h("div", { class: "picker-chips" });
  const list = h("div", { class: "picker-list" });
  const el = h("div", { class: "picker" }, chips, h("div", { class: "picker-rule" }), list);

  /** Models already asked for, by provider; a model server is asked again each time. */
  const cache = new Map<string, ModelInfo[]>();
  let isOpen = false;
  let request = 0;

  function drawChips() {
    clear(chips);
    for (const p of visibleProviders(State.settings, subscribedProviders())) {
      const on = p.id === State.settings.chatProvider;
      const chip = h(
        "button",
        { class: on ? "picker-chip on" : "picker-chip", style: `--accent:${p.accent}` },
        h("i", { class: "picker-dot" }),
        h("span", { text: t(p.name) }),
      );
      chip.addEventListener("click", () => {
        if (p.id === State.settings.chatProvider) return;
        State.settings = { ...State.settings, chatProvider: p.id };
        saveSettings();
        Sound.play("pop");
        drawChips();
        void loadModels();
        onChange();
      });
      chips.append(chip);
    }
  }

  function status(text: string, withSettings = false) {
    clear(list);
    const line = h("div", { class: "picker-status", text });
    if (withSettings) {
      line.append(
        h("button", {
          class: "picker-link",
          text: tl(STRINGS.openSettings),
          onclick: () => void Bridge.openSettingsWindow(),
        }),
      );
    }
    list.append(line);
  }

  function drawModels(p: ProviderDef, models: ModelInfo[]) {
    clear(list);
    // Through a subscription, a tool other than Claude Code uses its own model ("").
    const ownModel = subscription(p.id)?.on && p.id !== "anthropic";
    const current = ownModel ? "" : activeModel(State.settings);
    for (const m of models) {
      const on = m.id === current;
      const row = h(
        "button",
        { class: on ? "picker-model on" : "picker-model", style: `--accent:${p.accent}`, title: m.id },
        h("span", { class: "picker-model-name", text: m.label }),
        on ? svg(ICONS.check, 11, { stroke: 2.2 }) : null,
      );
      row.addEventListener("click", () => {
        if (!m.id) return close();
        State.settings = withModel(State.settings, p.id, m.id);
        saveSettings();
        Sound.play("blip");
        close();
      });
      list.append(row);
    }
    list.querySelector(".picker-model.on")?.scrollIntoView({ block: "nearest" });
  }

  async function loadModels() {
    const p = providerDef(State.settings.chatProvider);
    const ticket = ++request;
    const subscribed = subscription(p.id)?.on ?? false;
    const cacheKey = `${p.id}:${subscribed}`;
    const cached = p.urlField ? undefined : cache.get(cacheKey);
    if (cached) {
      drawModels(p, cached);
      return;
    }
    // Nothing is asked of a provider that has no key yet (its subscription needs none).
    if (!subscribed && p.key && !(await Bridge.keyReady(p.key))) {
      if (ticket === request) status(t(STRINGS.noKey), true);
      return;
    }
    if (ticket !== request) return;
    status(t(STRINGS.loading));
    try {
      const models = await Bridge.chatModels(p.id);
      if (ticket !== request) return;
      if (!p.urlField) cache.set(cacheKey, models);
      const keep = subscribed && p.id !== "anthropic" ? null : pickModel(p, models.map((m) => m.id), activeModel(State.settings));
      if (keep && keep !== activeModel(State.settings)) {
        State.settings = withModel(State.settings, p.id, keep);
        saveSettings();
        onChange();
      }
      drawModels(p, models);
    } catch (err) {
      if (ticket === request) status(String(err).replace(/^Error:\s*/, ""), Boolean(p.key));
    }
  }

  function open() {
    isOpen = true;
    el.classList.add("on");
    drawChips();
    onChange();
    // Which subscriptions are on may have changed in Settings: ask, then list.
    void loadSubscriptions().then(() => {
      if (!isOpen) return;
      drawChips();
      onChange();
      void loadModels();
    });
  }

  function close() {
    isOpen = false;
    request++;
    el.classList.remove("on");
    onChange();
  }

  return {
    el,
    open,
    close,
    get isOpen() {
      return isOpen;
    },
  };
}

// ── View ──────────────────────────────────────────────────────────────────────

export function buildPrompt(onHeightChange: () => void): ViewHost {
  const chipRow = h("div", { class: "chip-row" });
  const log = h("div", { class: "chat-log" });
  // Over the transcript, only while following is paused: how many messages came
  // in since, and the way back to the bottom.
  const jumpCount = h("span", { class: "jump-count" });
  const jump = h(
    "button",
    { class: "jump-pill", title: tl(STRINGS.jumpToLatest), "aria-label": tl(STRINGS.jumpToLatest) },
    svg(ICONS.chevronDown, 11, { stroke: 2.2 }),
    jumpCount,
  );
  // A textarea, not a field: Shift+Enter is a newline, and it grows with the text.
  const input = h("textarea", {
    class: "chat-input",
    rows: 1,
    placeholder: t(STRINGS.placeholderFirst),
    spellcheck: "false",
  }) as HTMLTextAreaElement;
  const send = h("button", { class: "send-btn", title: tl(STRINGS.send) }, svg(ICONS.arrowUp, 11));
  const bar = h("div", { class: "chat-bar" }, input, send);

  const modelDot = h("i", { class: "model-dot" });
  const modelName = h("span", { class: "model-name" });
  const modelBtn = h(
    "button",
    { class: "model-btn", title: tl(STRINGS.switchModel) },
    modelDot,
    modelName,
    svg(ICONS.chevronUpDown, 9, { stroke: 2 }),
  );
  // The Mail switch (classic Outlook, Windows): on, the AI sees the latest messages and may
  // prepare actions on them, which run only after a click on the plan's card.
  const mailBtn = h("button", { class: "mail-toggle", title: tl("Lets the AI see your latest messages and prepare actions on them. Nothing happens until you click Run.") },
    h("span", { text: "✉" }), h("span", { text: tl("Mail") }));
  mailBtn.addEventListener("click", () => {
    MailChat.on = !MailChat.on;
    mailBtn.classList.toggle("on", MailChat.on);
  });
  // The way in and out of full screen, in the chat's own chrome (Ctrl+F too).
  const fullBtn = h("button", { class: "full-btn" }, svg(ICONS.expand, 12, { stroke: 1.9 }));
  fullBtn.addEventListener("click", () => State.toggleChatFull());
  // The most-used action in every comparable tool, so it gets its own control
  // rather than a hunt through the answer's blocks.
  const copyLast = copyControl("copy-btn", t(STRINGS.copyAnswer), () => {
    const last = [...State.chatHistory].reverse().find((m) => m.role === "assistant");
    return last ? splitPlan(last.content).prose : null;
  });
  const modelRow = h("div", { class: "model-row" }, modelBtn);
  if (HOST_OS === "windows") modelRow.prepend(mailBtn);
  modelRow.prepend(h("div", { class: "chat-chrome" }, fullBtn, copyLast));

  const body = h("div", { class: "chat-body" });
  const picker = buildPicker(() => {
    body.classList.toggle("picking", picker.isOpen);
    drawModelButton();
  });
  // The pill floats over the transcript, so the two share a positioned box.
  body.append(chipRow, h("div", { class: "chat-scroll" }, log, jump), picker.el, modelRow, bar);
  void loadSubscriptions().then(() => drawModelButton());

  const el = h("div", { class: "view" }, h("div", { class: "card wash chat-card" }, body));
  (el.querySelector(".card") as HTMLElement).style.setProperty("--wash", "rgba(99,102,241,0.5)");

  let sending = false;
  let renderedCount = -1;
  /** The messages the log holds, in order, so a tick can append only what is new. */
  let drawn: number[] = [];
  /** The typing dots while they sit in the log, so they can be taken out again. */
  let dots: HTMLElement | null = null;
  /** The log must be rebuilt whole: a streamed answer is giving way to the real one. */
  let stale = false;
  // A local model answers token by token: where its text so far is shown.
  let live: HTMLElement | null = null;
  // Does the view ride the bottom, and what has the reader missed (core/follow.ts).
  let follow: FollowState = FOLLOWING;
  /** Messages the log is showing, so a redraw can tell how many are new. */
  let shown = 0;
  /** The answer so far, and the frame that will show it (null = none asked for). */
  let pendingText: string | null = null;

  /** Rides the bottom while following; the pill says what was missed otherwise. */
  function stick() {
    if (follow.following) log.scrollTop = log.scrollHeight;
    drawJump();
  }

  function drawJump() {
    jump.classList.toggle("on", !follow.following);
    jumpCount.textContent = follow.pending > 0 ? String(follow.pending) : "";
  }

  log.addEventListener("scroll", () => {
    follow = scrolled(follow, log);
    drawJump();
  });

  jump.addEventListener("click", () => {
    follow = resumed();
    // Jumped, not smooth-scrolled: every frame of a smooth scroll is "not at
    // the bottom" and would stop following again on the way there.
    log.scrollTop = log.scrollHeight;
    drawJump();
  });

  function drawModelButton() {
    const p = providerDef(State.settings.chatProvider);
    modelDot.style.background = p.accent;
    modelName.textContent = chipLabel(State.settings, activeModel(State.settings)) || t(STRINGS.noModel);
    modelBtn.classList.toggle("open", picker.isOpen);
    modelBtn.disabled = sending;
  }

  modelBtn.addEventListener("click", () => {
    if (sending) return;
    if (picker.isOpen) picker.close();
    else picker.open();
  });

  // Rust sends the whole answer so far on every token. Showing it is put off to
  // the next frame, so a fast model costs one flush a frame, not one a token.
  void onEvent<string>("chat-delta", (text) => {
    if (!sending || !text) return; // nothing visible yet: the dots stay
    const first = pendingText == null;
    pendingText = text;
    if (!first) return;
    requestAnimationFrame(() => {
      const ready = pendingText;
      pendingText = null;
      if (!sending || ready == null) return;
      if (!live) {
        live = h("div", { class: "reply" });
        log.querySelector(".typing")?.parentElement?.remove();
        log.append(h("div", { class: "chat-row" }, live));
        // The answer is a message arriving: it counts towards the pill.
        shown++;
        follow = arrived(follow);
      }
      streamMarkdown(live, splitPlan(ready).prose);
      stick();
    });
  });

  async function submit() {
    const query = input.value.trim();
    if (!query || sending) return;
    if (picker.isOpen) picker.close();
    input.value = "";
    grow();
    sending = true;
    // Sending is the reader coming back: the view follows the answer again.
    follow = resumed();
    drawModelButton();
    Sound.play("send");

    State.chatHistory.push({ id: nextId++, role: "user", content: query });
    State.stateOverride = "thinking";
    State.notify();
    onHeightChange();

    const file = State.droppedFile;
    const context: ChatContext | null =
      State.chatHistory.length === 1 && file ? { kind: "file", name: file.name, path: file.path } : null;

    try {
      const reply = await Bridge.chatSend(query, context, MailChat.on && HOST_OS === "windows");
      State.chatHistory.push({ id: nextId++, role: "assistant", content: reply.text });
      State.stateOverride = null;
      Sound.play("finish");
    } catch (err) {
      State.stateOverride = null;
      State.noteMessage = String(err).replace(/^Error:\s*/, "");
      State.view = "note";
      Sound.play("error");
    } finally {
      sending = false;
      live = null;
      pendingText = null;
      renderedCount = -1; // the finished answer replaces the streamed one
      stale = true; // ...so that one redraw, and only that one, rebuilds the log
      drawModelButton();
      State.notify();
      onHeightChange();
      // Back to typing without a click. The field was disabled while the
      // answer came, which took the focus away, and the sync that enables it
      // again is a frame away: a disabled field can't take the focus.
      if (State.view === "prompt") {
        input.disabled = false;
        input.focus();
      }
    }
  }

  /** The field grows with the text, up to COMPOSER_MAX_LINES, then scrolls. */
  function grow() {
    input.style.height = "auto";
    const wanted = input.scrollHeight || COMPOSER_LINE_H;
    input.style.height = `${Math.min(wanted, COMPOSER_LINE_H * COMPOSER_MAX_LINES)}px`;
  }

  send.addEventListener("click", () => void submit());
  input.addEventListener("input", () => grow());
  input.addEventListener("keydown", (e) => {
    const event = e as KeyboardEvent;
    const key = event.key;
    if (key === "Enter" && !event.shiftKey) {
      e.preventDefault();
      void submit();
    } else if (key === "Escape" && picker.isOpen) {
      e.preventDefault();
      picker.close();
    } else if (key === "Escape" && State.chatFull && !input.value) {
      // Empty field: Escape reaches the island, which leaves full screen. With
      // text in it, Escape must not close anything.
      return;
    }
    e.stopPropagation(); // Escape closes the island, not the chat
  });

  return {
    el,
    sync() {
      const file = State.droppedFile;
      const wantChip = file?.name ?? "";
      if (chipRow.dataset.label !== wantChip) {
        chipRow.dataset.label = wantChip;
        clear(chipRow);
        if (wantChip) chipRow.append(contextChip(wantChip));
      }

      const thinking = State.stateOverride === "thinking";
      const count = State.chatHistory.length + (thinking ? 0.5 : 0);
      if (count !== renderedCount && !live) {
        renderedCount = count;
        const ids = State.chatHistory.map((m) => m.id);
        // Appending is the ordinary case: a turn ends and a message or two
        // arrive. Rebuilding the log whole would re-parse every earlier
        // message's markdown on every single turn — the one cost a long
        // transcript on a slow machine cannot carry. So the log is cleared
        // only when the history is no longer what is drawn plus more.
        if (stale || ids.length < drawn.length || !drawn.every((id, i) => id === ids[i])) {
          clear(log);
          drawn = [];
          dots = null;
          stale = false;
        }
        dots?.remove();
        dots = null;
        for (const m of State.chatHistory.slice(drawn.length)) log.append(bubble(m));
        drawn = ids;
        if (thinking) log.append((dots = typingDots()));
        // What the log did not have yet feeds the pill while the reader is away.
        const added = State.chatHistory.length - shown;
        shown = State.chatHistory.length;
        if (added > 0) follow = arrived(follow, added);
        stick();
      }

      // Leaving the chat folds the picker away.
      if (State.view !== "prompt" && picker.isOpen) picker.close();
      drawModelButton();
      // Nothing to copy before the first answer.
      copyLast.hidden = !State.chatHistory.some((m) => m.role === "assistant");
      fullBtn.replaceChildren(svg(State.chatFull ? ICONS.shrink : ICONS.expand, 12, { stroke: 1.9 }));
      fullBtn.title = t(State.chatFull ? STRINGS.leaveFullScreen : STRINGS.fullScreen);

      input.placeholder = t(State.chatHistory.length === 0 ? STRINGS.placeholderFirst : STRINGS.placeholderNext);
      input.disabled = sending;
    },
    focus() {
      input.focus();
      input.select();
    },
  };
}
