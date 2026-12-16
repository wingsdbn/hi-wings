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
import {
  applyMention, composerAction, dropQueued, matchCommands, matchFiles, mentionQuery, moveHighlight,
  nextInQueue, queued, recallIndex, slashQuery, type MentionFile,
} from "../core/composer";
import { calendarDetail } from "./calendar";
import { OPEN_URLS, etudesCard, hasIntegrationData } from "./integrations";
import { arrived, resumed, scrolled, type FollowState, FOLLOWING } from "../core/follow";
import { PANEL, clampAgainstCentre, stepped } from "../core/panes";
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
  panelWidth: N_("Panel width"),
};

/**
 * Where the panel's width is kept.
 *
 * `localStorage` and not `settings.json`: it is a preference of this window and
 * nothing in Rust reads it, and `save_settings` copies its thirteen fields over
 * by hand — a key the webview writes and that list does not name is lost at the
 * next change of any setting.
 */
const PANEL_W_KEY = "hiwings.chat.panelWidth";

function storedPanelWidth(): number {
  // `?.()` on the method, not just the object: a webview with storage switched
  // off has a `localStorage` without the methods, and a pane width that cannot
  // be kept should simply come back at its default.
  const raw = Number(window.localStorage?.getItem?.(PANEL_W_KEY));
  return Number.isFinite(raw) && raw >= PANEL.min && raw <= PANEL.max ? raw : PANEL.def;
}

/** The composer grows to this many lines, then scrolls inside itself. */
const COMPOSER_MAX_LINES = 8;
/** One line of the composer, in step with `.chat-input` in style.css. */
const COMPOSER_LINE_H = 18;

const CALCOM = "integration_calcom";
const ETUDES = "integration_etudes";

/** What the side panel is showing. */
type PanelTab = "calendar" | "etudes";

// Outside the view on purpose: the panel is where you left it the next time you
// open the chat. Three values are the whole memory — nothing is stored on disk.
let panelOpen = false;
let panelTab: PanelTab = "calendar";
/** The Études switch, the way `MailChat.on` carries the Mail one. */
let etudesOn = false;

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
  // Stopped by Escape: say so, under whatever had arrived.
  if (message.stopped) reply.append(h("div", { class: "reply-stopped", text: t("Cancelled") }));
  // Somebody else answered: the chosen provider gave nothing and the chain went
  // on. The name alone, under the answer — the chip above says what was chosen,
  // so the arrow reads as "and this is who answered" in any language, which is
  // also why it needs no string of its own.
  if (message.via) reply.append(h("div", { class: "reply-via", text: `↳ ${message.via}` }));
  if (!message.tools?.length) return h("div", { class: "chat-row" }, reply);
  // What the answer did, above what it says.
  return h("div", { class: "chat-row" }, h("div", { class: "reply-stack" }, ...message.tools.map(toolRow), reply));
}

/**
 * Where Rust says the turn in flight is working, or null.
 *
 * It is never worked out here. Whether the folder applies to a turn depends on
 * the rung, on whether a file was dropped and on the provider — all of which
 * live in cli_relay.rs, so a line drawn from the settings alone would be right
 * most of the time and wrong exactly when it mattered.
 */
let workingIn: { dir: string; rung: string } | null = null;

/** The folder in plain sight while something is happening in it. */
function whereRow(): HTMLElement | null {
  if (!workingIn) return null;
  const folder = workingIn.dir;
  const text =
    workingIn.rung === "all"
      ? t("Working in {folder}, and asking you before each command", { folder })
      : workingIn.rung === "work"
        ? t("Working in {folder}", { folder })
        : t("Reading in {folder}", { folder });
  return h("div", { class: "tool-row chat-where", text });
}

function typingDots(): HTMLElement {
  const dots = h("div", { class: "typing" }, h("i"), h("i"), h("i"));
  const where = whereRow();
  // Above the dots, in the same stack a tool row uses: one more thing the
  // turn is doing, and it reads as one.
  return where
    ? h("div", { class: "chat-row" }, h("div", { class: "reply-stack" }, where, dots))
    : h("div", { class: "chat-row" }, dots);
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
  // What is waiting to be sent, and the `/` or `@` menu, both directly above
  // the composer: the two things that answer "what happens when I press Enter".
  const queueRow = h("div", { class: "queue-row" });
  const menu = h("div", { class: "cmd-menu" });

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
  // The Études switch, beside it: on, the question is answered out of the
  // user's own course documents (etudes.rs looks them up before the model is
  // asked). A question that reads like a graded test in progress comes back
  // refused — an ordinary answer, not a turn that failed.
  const etudesBtn = h("button", {
    class: "etudes-toggle",
    title: tl("Lets the AI answer out of your course documents. A question that looks like a graded test in progress is refused."),
  }, h("span", { text: "★" }), h("span", { text: "Études" }));
  etudesBtn.addEventListener("click", () => {
    etudesOn = !etudesOn;
    etudesBtn.classList.toggle("on", etudesOn);
  });
  etudesBtn.classList.toggle("on", etudesOn);
  // The way in and out of full screen, in the chat's own chrome (Ctrl+F too).
  const fullBtn = h("button", { class: "full-btn" }, svg(ICONS.expand, 12, { stroke: 1.9 }));
  fullBtn.addEventListener("click", () => State.toggleChatFull());
  // The most-used action in every comparable tool, so it gets its own control
  // rather than a hunt through the answer's blocks.
  const copyLast = copyControl("copy-btn", t(STRINGS.copyAnswer), () => {
    const last = [...State.chatHistory].reverse().find((m) => m.role === "assistant");
    return last ? splitPlan(last.content).prose : null;
  });
  // The side panel's switch. It belongs to the full screen only: in the small
  // panel there is nowhere to put it.
  const panelBtn = h("button", { class: "panel-btn", title: tl("Schedule") }, svg(ICONS.stack, 11, { stroke: 1.9 }));
  panelBtn.addEventListener("click", () => {
    panelOpen = !panelOpen;
    Sound.play("pop");
    drawPanel();
    // The column shifts by the panel's width, and Plume stands in its gutter:
    // wake the island so he moves with it instead of staying over the text.
    State.notify();
  });
  const modelRow = h("div", { class: "model-row" }, modelBtn);
  modelRow.prepend(etudesBtn);
  if (HOST_OS === "windows") modelRow.prepend(mailBtn);
  modelRow.prepend(h("div", { class: "chat-chrome" }, fullBtn, panelBtn, copyLast));

  const body = h("div", { class: "chat-body" });
  const panel = h("div", { class: "chat-panel" });
  // A separator, not a button: it has a value and a range, and a screen reader
  // should say so rather than announce something to press.
  const grip = h("div", {
    class: "pane-grip",
    role: "separator",
    "aria-orientation": "vertical",
    "aria-label": tl(STRINGS.panelWidth),
    "aria-valuemin": String(PANEL.min),
    "aria-valuemax": String(PANEL.max),
    tabindex: "0",
    title: tl(STRINGS.panelWidth),
  });
  const picker = buildPicker(() => {
    body.classList.toggle("picking", picker.isOpen);
    drawModelButton();
  });
  // The pill floats over the transcript, so the two share a positioned box.
  body.append(chipRow, h("div", { class: "chat-scroll" }, log, jump), picker.el, queueRow, modelRow, menu, bar);
  void loadSubscriptions().then(() => drawModelButton());

  const el = h("div", { class: "view" }, h("div", { class: "card wash chat-card" }, body, grip, panel));
  const card = el.querySelector(".card") as HTMLElement;
  card.style.setProperty("--wash", "rgba(99,102,241,0.5)");

  // ── The grip between the conversation and the panel ──────────────────────────
  //
  // The window cannot be resized, so this is the only thing in the full screen
  // the user can size. The width goes on the card as a CSS variable, which both
  // the card's own width and the panel's `flex-basis` read: one write per move,
  // and the browser does the laying out.
  let panelW = storedPanelWidth();
  /** The panel's last drawn state, so the width is re-checked only when it opens. */
  let panelWasOpen = false;

  function applyPanelWidth(save: boolean) {
    // The width was stored on whatever screen the user last sized it on. The
    // window cannot be resized, but the work area can be a different one, so
    // the stored width is checked against the room there is before it is used:
    // the conversation keeps its measure even on a smaller screen. A card that
    // is not laid out yet measures zero, and zero is not room to share.
    const total = room();
    if (total > 0) panelW = clampAgainstCentre(panelW, PANEL.min, PANEL.max, total, 0);
    card.style.setProperty("--panel-w", `${panelW}px`);
    grip.setAttribute("aria-valuenow", String(panelW));
    if (save) window.localStorage?.setItem?.(PANEL_W_KEY, String(panelW));
  }

  /** The card's own width is the room to share — not the window's. */
  function room(): number {
    return card.getBoundingClientRect().width;
  }

  function dragTo(clientX: number) {
    const box = card.getBoundingClientRect();
    // The panel is on the right, so its width is measured from the card's right
    // edge inwards. `other` is 0: there is no rail yet to take its share.
    panelW = clampAgainstCentre(box.right - clientX, PANEL.min, PANEL.max, box.width, 0);
    applyPanelWidth(false);
  }

  grip.addEventListener("pointerdown", (e) => {
    const ev = e as PointerEvent;
    if (ev.button !== 0) return;
    // Without this the drag selects the transcript's text on its way past.
    ev.preventDefault();
    grip.setPointerCapture?.(ev.pointerId);
    grip.setAttribute("data-dragging", "");
    dragTo(ev.clientX);
  });

  grip.addEventListener("pointermove", (e) => {
    if (!grip.hasAttribute("data-dragging")) return;
    dragTo((e as PointerEvent).clientX);
  });

  const endDrag = (e: Event) => {
    if (!grip.hasAttribute("data-dragging")) return;
    const id = (e as PointerEvent).pointerId;
    if (grip.hasPointerCapture?.(id)) grip.releasePointerCapture(id);
    grip.removeAttribute("data-dragging");
    // Nothing touched the disk while it moved — one write at the end. And one
    // wake for Plume: he stands in the column's gutter, which has just shifted.
    applyPanelWidth(true);
    State.notify();
  };
  grip.addEventListener("pointerup", endDrag);
  grip.addEventListener("pointercancel", endDrag);

  // Back to the width the Cal.com cards were drawn for.
  grip.addEventListener("dblclick", () => {
    panelW = PANEL.def;
    applyPanelWidth(true);
    State.notify();
  });

  grip.addEventListener("keydown", (e) => {
    const ev = e as KeyboardEvent;
    const arrow = ev.key === "ArrowLeft" ? -1 : ev.key === "ArrowRight" ? 1 : 0;
    if (arrow === 0) return;
    ev.preventDefault();
    // `-1`: the panel grows leftwards, so one arrow means the opposite to it
    // than it would to a rail on the other side (core/panes.ts).
    panelW = stepped(panelW, arrow, -1, PANEL, room(), 0);
    applyPanelWidth(true);
    State.notify();
  });

  applyPanelWidth(false);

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
  /** The streamed answer as text, so an interrupted turn can keep what arrived. */
  let streamed = "";
  /**
   * The tool calls of the turn being answered, as they arrive. Kept because a
   * turn Escape ends still ran them: a row taken back off the screen would say
   * the app had not touched what it had.
   */
  let liveTools: ToolCall[] = [];
  /** Their rows while they are in the log, so a stop can take them out again. */
  let liveRows: HTMLElement[] = [];

  // ── The composer ────────────────────────────────────────────────────────────

  /** Questions typed while an answer was coming, in the order they were sent. */
  let queue: string[] = [];
  /** Which earlier message of one's own is in the field; null is the live draft. */
  let recallAt: number | null = null;
  /** The draft the recall put aside, given back on the way down past the newest. */
  let savedDraft = "";
  /** A file an `@` mention attached: it rides with the next question. */
  let attached: MentionFile | null = null;
  /** What the `@` menu offers, and whether this mention has asked for it yet. */
  let files: MentionFile[] = [];
  let filesAsked = false;
  /** The turn being awaited, and the one Escape abandoned. */
  let turnId = 0;
  let stopped = -1;
  /** Which menu is open, what is in it, and the highlighted row. */
  let menuKind: "slash" | "mention" | null = null;
  let menuRows: { label: string; hint: string; run: () => void }[] = [];
  let menuAt = 0;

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
      streamed = ready;
      streamMarkdown(live, splitPlan(ready).prose);
      stick();
    });
  });

  // One tool call, the moment it finishes and while the answer is still being
  // written. It goes in straight away rather than with the message: what the
  // answer is touching is the one thing worth seeing before it is over, and
  // the end of the turn is too late to interrupt. The same calls come back
  // kept with the message, which is what every later redraw draws.
  // The folder this turn works in, the moment Rust knows it, and null when
  // the turn is over however it ended.
  void onEvent<{ dir: string; rung: string } | null>("chat-where", (where) => {
    workingIn = where;
    // No dots means the answer is already being written, and on this path
    // (cli_relay.rs, the only one that emits a folder) that is the end of the
    // work in it. The dots carry the line, so they are taken out and made
    // again at the end of the log, exactly as a tool row does below.
    if (!dots) return;
    dots.remove();
    dots = typingDots();
    log.append(dots);
    stick();
  });

  void onEvent<ToolCall>("chat-tool", (call) => {
    if (!sending) return;
    liveTools.push(call);
    // Above the dots, or above the text being streamed: taken out and put
    // back, so appending stays the only thing this view does to the log.
    const below = live?.parentElement ?? dots;
    below?.remove();
    const row = toolRow(call);
    liveRows.push(row);
    log.append(row);
    if (below) log.append(below);
    stick();
  });

  // ── Sending, and the queue behind it ────────────────────────────────────────

  /**
   * One question goes out, or joins the queue when an answer is still coming.
   * Nothing typed is ever lost: the field is never disabled, and what it held
   * is either sent or waiting in a row above it.
   */
  function submit() {
    const query = input.value.trim();
    if (!query) return;
    if (picker.isOpen) picker.close();
    closeMenu();
    input.value = "";
    recallAt = null;
    savedDraft = "";
    grow();
    if (sending) {
      queue = queued(queue, query);
      drawQueue();
      Sound.play("blip");
      return;
    }
    void drain(query);
  }

  /** `query`, then whatever queued up while it was being answered. */
  async function drain(query: string) {
    let next: string | null = query;
    while (next !== null) {
      const id = await turn(next);
      // Escape ended this run, and the queue went with it. Whatever was typed
      // since belongs to the turn the user started after, not to this loop.
      if (stopped === id) return;
      const taken = nextInQueue(queue);
      queue = taken.rest;
      drawQueue();
      next = taken.text;
    }
  }

  /** One turn, start to finish; the id lets the caller see it was stopped. */
  async function turn(query: string): Promise<number> {
    const id = ++turnId;
    sending = true;
    // A folder from the turn before must not sit under the new one's dots.
    workingIn = null;
    streamed = "";
    liveTools = [];
    liveRows = [];
    // Sending is the reader coming back: the view follows the answer again.
    follow = resumed();
    drawModelButton();
    Sound.play("send");

    State.chatHistory.push({ id: nextId++, role: "user", content: query });
    State.stateOverride = "thinking";
    State.notify();
    onHeightChange();

    // A file the user attached on purpose (an `@` mention) rides with this
    // question; a dropped file rides with the first one, as it always has.
    // Rust checks the path again either way (chat.rs, checked_context).
    const file = attached ?? (State.chatHistory.length === 1 ? State.droppedFile : null);
    const context: ChatContext | null = file ? { kind: "file", name: file.name, path: file.path } : null;
    attached = null;

    try {
      const reply = await Bridge.chatSend(query, context, MailChat.on && HOST_OS === "windows", etudesOn);
      if (stopped === id) return id; // Escape got here first: the answer is dropped
      // The rows shown live are replaced by the ones kept with the message, so
      // they survive every later redraw of the transcript.
      State.chatHistory.push({
        id: nextId++,
        role: "assistant",
        content: reply.text,
        tools: reply.tools,
        via: reply.via,
      });
      State.stateOverride = null;
      Sound.play("finish");
    } catch (err) {
      if (stopped === id) return id;
      State.stateOverride = null;
      State.noteMessage = String(err).replace(/^Error:\s*/, "");
      State.view = "note";
      Sound.play("error");
    } finally {
      if (stopped !== id) {
        sending = false;
        live = null;
        pendingText = null;
        // The rows live with the message from here on: the redraw below draws
        // them again. An answer that failed has no message to carry them, and
        // a row left over would hang above the next question.
        for (const row of liveRows) row.remove();
        liveRows = [];
        renderedCount = -1; // the finished answer replaces the streamed one
        stale = true; // ...so that one redraw, and only that one, rebuilds the log
        drawModelButton();
        State.notify();
        onHeightChange();
        if (State.view === "prompt") input.focus();
      }
    }
    return id;
  }

  /**
   * Escape while an answer is coming. What arrived is kept — a half-written
   * answer is still an answer — and so is the draft in the field, which is the
   * whole point: the key that stops the model must not take your text with it.
   */
  function interrupt() {
    if (!sending) return;
    stopped = turnId;
    // Rust forgets the turn too. Without this the page dropped a half-written
    // answer while the conversation kept the whole of it, and the next question
    // was answered on top of what had just been rejected.
    void Bridge.chatStop();
    sending = false;
    pendingText = null;
    // The streamed row goes; the message that replaces it is drawn by the
    // ordinary append, so the log is never rebuilt for a stop.
    if (live) {
      live.parentElement?.remove();
      live = null;
      shown = Math.max(0, shown - 1);
    }
    // The rows go with it: a stop appends its message rather than rebuilding
    // the log, so a row left behind would be drawn a second time under it.
    for (const row of liveRows) row.remove();
    liveRows = [];
    dots?.remove();
    dots = null;
    State.chatHistory.push({ id: nextId++, role: "assistant", content: streamed, stopped: true, tools: liveTools });
    streamed = "";
    liveTools = [];
    queue = [];
    drawQueue();
    State.stateOverride = null;
    renderedCount = -1;
    drawModelButton();
    Sound.play("pop");
    State.notify();
    onHeightChange();
  }

  /** What is waiting its turn, each row with the way to take it back out. */
  function drawQueue() {
    clear(queueRow);
    queue.forEach((text, i) => {
      queueRow.append(h(
        "div",
        { class: "queued" },
        h("span", { class: "queued-text", text }),
        h("button", {
          class: "queued-drop",
          title: tl("Cancel"),
          onclick: () => {
            queue = dropQueued(queue, i);
            drawQueue();
          },
        }, svg(ICONS.xmark, 8, { stroke: 2.4 })),
      ));
    });
  }

  // ── Recall ──────────────────────────────────────────────────────────────────

  /** Up and down through one's own earlier messages, as a shell does. */
  function recall(step: -1 | 1) {
    const mine = State.chatHistory.filter((m) => m.role === "user").map((m) => m.content);
    const next = recallIndex(mine.length, recallAt, step);
    if (next === recallAt) return;
    if (recallAt === null) savedDraft = input.value;
    recallAt = next;
    input.value = next === null ? savedDraft : mine[next];
    grow();
  }

  // ── The `/` and `@` menus ───────────────────────────────────────────────────

  /** `/clear`, `/model`, `/fullscreen`: three commands, all of which work. */
  function runCommand(id: string) {
    closeMenu();
    input.value = "";
    grow();
    if (id === "clear") {
      queue = [];
      drawQueue();
      attached = null;
      recallAt = null;
      State.chatHistory = [];
      void Bridge.chatReset();
      renderedCount = -1;
      shown = 0;
      State.notify();
      onHeightChange();
      return;
    }
    if (id === "model") {
      if (!sending && !picker.isOpen) picker.open();
      return;
    }
    if (id === "fullscreen") State.toggleChatFull();
  }

  /** The chosen file's name into the text, and the file onto the next question. */
  function pickFile(f: MentionFile) {
    const caret = input.selectionStart ?? input.value.length;
    const next = applyMention(input.value, caret, f.name);
    input.value = next.text;
    input.selectionStart = next.caret;
    input.selectionEnd = next.caret;
    attached = f;
    closeMenu();
    grow();
    Sound.play("blip");
  }

  /**
   * Which menu the text calls for, if any. `/` only at the start of the line,
   * `@` on a word of its own (core/composer.ts decides, this only draws).
   */
  function refreshMenu() {
    const text = input.value;
    const slash = slashQuery(text);
    if (slash !== null) {
      const found = matchCommands(slash);
      if (found.length) {
        return showMenu("slash", found.map((c) => ({
          label: `/${c.id}`, hint: t(c.label), run: () => runCommand(c.id),
        })));
      }
    }
    const mention = mentionQuery(text, input.selectionStart ?? text.length);
    if (mention === null) {
      filesAsked = false;
      return closeMenu();
    }
    // Asked for once per mention, and never before one is typed: a chat
    // nobody mentions a file in reads no folder at all.
    if (!filesAsked) {
      filesAsked = true;
      void Bridge.chatFiles().then((list) => {
        files = list ?? [];
        if (filesAsked) refreshMenu();
      });
    }
    const found = matchFiles(mention, files);
    if (found.length) {
      return showMenu("mention", found.map((f) => ({
        label: f.name, hint: "", run: () => pickFile(f),
      })));
    }
    closeMenu();
  }

  function showMenu(kind: "slash" | "mention", rows: typeof menuRows) {
    const fresh = menuKind !== kind;
    menuKind = kind;
    menuRows = rows;
    menuAt = fresh ? 0 : Math.min(menuAt, rows.length - 1);
    drawMenu();
  }

  function closeMenu() {
    if (menuKind === null && menu.childNodes.length === 0) return;
    menuKind = null;
    menuRows = [];
    menuAt = 0;
    clear(menu);
  }

  function drawMenu() {
    clear(menu);
    menuRows.forEach((row, i) => {
      const item = h(
        "button",
        { class: i === menuAt ? "cmd-row on" : "cmd-row" },
        svg(menuKind === "slash" ? ICONS.terminal : ICONS.doc, 10, { stroke: 1.9 }),
        h("span", { class: "cmd-label", text: row.label }),
        row.hint ? h("span", { class: "cmd-hint", text: row.hint }) : null,
      );
      item.addEventListener("click", () => row.run());
      menu.append(item);
    });
  }

  function moveMenu(step: -1 | 1) {
    menuAt = moveHighlight(menuRows.length, menuAt, step);
    drawMenu();
  }

  // ── The side panel ──────────────────────────────────────────────────────────

  /** What the panel last drew, so an unchanged tick costs nothing. */
  let panelDrawn = "";
  let panelData: unknown = null;

  /**
   * One panel, showing the calendar or Études and never both: the screen is
   * small and the processor is from 2017. Closed, it holds nothing — no
   * element, no listener, no timer — which is the rule, not a preference.
   */
  function drawPanel() {
    panelBtn.hidden = !State.chatFull;
    panelBtn.classList.toggle("on", panelOpen && State.chatFull);
    const open = panelOpen && State.chatFull;
    panel.classList.toggle("on", open);
    // The grip exists only while the panel is open, and the card's own width
    // only changes with the full screen — so this is the one moment the stored
    // width has to be measured against the room again.
    if (open && !panelWasOpen) applyPanelWidth(false);
    panelWasOpen = open;
    if (!open) {
      if (panelDrawn !== "") {
        clear(panel);
        panelDrawn = "";
        panelData = null;
      }
      return;
    }
    const data = State.integrations[panelTab === "calendar" ? CALCOM : ETUDES]?.data;
    if (panelDrawn === panelTab && panelData === data) return;
    panelDrawn = panelTab;
    panelData = data ?? null;
    clear(panel);
    panel.append(panelTabs(), panelBody());
  }

  function panelTabs(): HTMLElement {
    const tab = (id: PanelTab, name: string) => {
      const b = h("button", { class: id === panelTab ? "panel-tab on" : "panel-tab", text: name });
      b.addEventListener("click", () => {
        if (id === panelTab) return;
        panelTab = id;
        drawPanel();
      });
      return b;
    };
    // Cal.com and Études are names, not words: they read the same everywhere.
    return h("div", { class: "panel-tabs" }, tab("calendar", "Cal.com"), tab("etudes", "Études"));
  }

  function panelBody(): HTMLElement {
    if (panelTab === "etudes") {
      return h("div", { class: "panel-body" }, etudesCard());
    }
    if (!hasIntegrationData(CALCOM)) {
      return h("div", { class: "panel-body" }, h("div", { class: "int-empty", text: t("No calls scheduled") }));
    }
    const data = (State.integrations[CALCOM]?.data ?? {}) as Record<string, unknown>;
    return h("div", { class: "panel-body" }, calendarDetail(
      data,
      () => {
        panelOpen = false;
        drawPanel();
      },
      () => void Bridge.openUrl(OPEN_URLS[CALCOM]),
    ));
  }

  /** The field grows with the text, up to COMPOSER_MAX_LINES, then scrolls. */
  function grow() {
    input.style.height = "auto";
    const wanted = input.scrollHeight || COMPOSER_LINE_H;
    input.style.height = `${Math.min(wanted, COMPOSER_LINE_H * COMPOSER_MAX_LINES)}px`;
  }

  send.addEventListener("click", () => submit());
  input.addEventListener("input", () => {
    // Typing is leaving the history behind: the arrows go back to the caret.
    recallAt = null;
    grow();
    refreshMenu();
  });
  input.addEventListener("keydown", (e) => {
    const event = e as KeyboardEvent;
    const action = composerAction({
      key: event.key,
      shift: event.shiftKey,
      menu: menuKind !== null && menuRows.length > 0,
      picker: picker.isOpen,
      empty: input.value.trim() === "",
      recalling: recallAt !== null,
      sending,
      full: State.chatFull,
    });
    switch (action) {
      case "send": e.preventDefault(); submit(); break;
      case "menuPick": e.preventDefault(); menuRows[menuAt]?.run(); break;
      case "menuUp": e.preventDefault(); moveMenu(-1); break;
      case "menuDown": e.preventDefault(); moveMenu(1); break;
      case "closeMenu": e.preventDefault(); closeMenu(); break;
      case "closePicker": e.preventDefault(); picker.close(); break;
      case "interrupt": e.preventDefault(); interrupt(); break;
      case "recallUp": e.preventDefault(); recall(-1); break;
      case "recallDown": e.preventDefault(); recall(1); break;
      // Empty field in full screen: Escape reaches the island, which steps back
      // to the panel. With text in it, Escape must not close anything.
      case "leaveFullScreen": return;
      case "newline": case "pass": break;
    }
    e.stopPropagation(); // Escape closes the island, not the chat
  });

  return {
    el,
    sync() {
      // A file an `@` mention attached comes first: it is the one riding with
      // the next question.
      const file = attached ?? State.droppedFile;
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

      // Leaving the chat folds the picker and the menu away.
      if (State.view !== "prompt") {
        if (picker.isOpen) picker.close();
        closeMenu();
      }
      drawPanel();
      drawModelButton();
      // Nothing to copy before the first answer.
      copyLast.hidden = !State.chatHistory.some((m) => m.role === "assistant");
      // No course documents to answer out of, no switch — and a switch that
      // goes away goes off with it, so no turn carries a flag nobody can see.
      const canEtudes = hasIntegrationData(ETUDES);
      etudesBtn.hidden = !canEtudes;
      if (!canEtudes && etudesOn) {
        etudesOn = false;
        etudesBtn.classList.remove("on");
      }
      fullBtn.replaceChildren(svg(State.chatFull ? ICONS.shrink : ICONS.expand, 12, { stroke: 1.9 }));
      fullBtn.title = t(State.chatFull ? STRINGS.leaveFullScreen : STRINGS.fullScreen);

      // Never disabled, not even mid-answer: typing and sending while the model
      // writes is the whole point of the queue.
      input.placeholder = t(State.chatHistory.length === 0 ? STRINGS.placeholderFirst : STRINGS.placeholderNext);
    },
    focus() {
      input.focus();
      input.select();
    },
  };
}
