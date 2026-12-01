// The dashboard (dashboard.html): what is waiting for you, without asking.
//
// It draws nothing of its own. The island composes the picture — it is the
// page that already holds the agents, the integrations and the mail — and
// sends it through Rust (dashboard.rs) as a `dashboard` event. This page only
// renders what arrives, and says so plainly while nothing has.

import "./dashboard.css";
import { Bridge, onEvent } from "../core/bridge";
import { t } from "../i18n/i18n";
import { h, clear } from "../views/dom";

/** One line of the day. */
interface Event {
  /** Already written out by the island, in the user's own time zone. */
  at: string;
  title: string;
}

interface Agent {
  id: string;
  name: string;
  /** "working", "waiting" (for you), or "idle". */
  state: string;
}

interface Snapshot {
  events: Event[];
  unread: number;
  /** The senders of the newest unread, longest-waiting first. */
  from: string[];
  agents: Agent[];
}

const root = document.getElementById("dashboard")!;
const EMPTY: Snapshot = { events: [], unread: 0, from: [], agents: [] };

function section(title: string, ...rows: HTMLElement[]): HTMLElement {
  return h("section", {}, h("h2", { text: title }), ...rows);
}

function line(left: string, right?: string): HTMLElement {
  const row = h("div", { class: "row" }, h("span", { class: "what", text: left }));
  if (right) row.append(h("span", { class: "when", text: right }));
  return row;
}

function quiet(text: string): HTMLElement {
  return h("div", { class: "quiet", text });
}

function draw(view: Snapshot) {
  clear(root);
  const card = h("div", { class: "card" });

  card.append(
    section(
      t("Today"),
      ...(view.events.length
        ? view.events.map((e) => line(e.title, e.at))
        : [quiet(t("Nothing on the agenda."))]),
    ),
  );

  card.append(
    section(
      t("Mail"),
      ...(view.unread
        ? [line(t("Unread"), String(view.unread)), ...view.from.slice(0, 3).map((who) => quiet(who))]
        : [quiet(t("Nothing unread."))]),
    ),
  );

  card.append(
    section(
      t("Agents"),
      ...(view.agents.length
        ? view.agents.map((a) => {
            // Only the one state that asks something of the user is spelled
            // out; the others are the agent's own words and are left as they
            // come.
            const waiting = a.state === "waiting";
            const row = line(a.name, waiting ? t("waiting for you") : a.state);
            if (waiting) row.classList.add("wants-you");
            return row;
          })
        : [quiet(t("None running."))]),
    ),
  );

  root.append(card);
}

// Dragged by its body: Rust then follows the pointer, because the pointer
// leaves this window the moment the drag starts and the page stops hearing
// about it. A click on a row is left alone — only empty space carries.
root.addEventListener("mousedown", (e) => {
  if (e.button !== 0) return;
  if ((e.target as Element | null)?.closest(".row")) return;
  e.preventDefault();
  void Bridge.dashboardDrag();
});

void onEvent<Snapshot>("dashboard", draw);

draw(EMPTY);
