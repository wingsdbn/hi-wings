// What the dashboard shows (dashboard.html), composed here.
//
// The picture is the island's: it holds the agent sessions (`State.tasks`)
// and every integration's data, which Rust pushes to this window and nowhere
// else. So the island builds the snapshot and sends it through Rust, rather
// than a second window rebuilding a copy that would always be a little
// behind.
//
// Nothing is built while the panel is closed. Rust says when it opens
// (`dashboard-wanted`), and `Bridge.dashboardOpen()` is asked once at
// startup, for the case where it was already open.

import { Bridge, onEvent } from "../core/bridge";
import { dayKey, readBookings } from "../core/calendar";
import { MAIL_ID } from "../core/mail";
import { State } from "../core/state";
import { timetable } from "../core/timetable";

const CALENDAR_ID = "integration_calcom";
const ETUDES_ID = "integration_etudes";
/** Senders shown under the unread count. */
const SENDERS = 3;

interface Snapshot {
  events: { at: string; title: string }[];
  unread: number;
  from: string[];
  agents: { id: string; name: string; state: string }[];
}

let wanted = false;
/** The last picture sent, as JSON: an unchanged one is not sent again. */
let last = "";
/** Beats only while the panel is open; nothing runs at all while it is not. */
let beat: ReturnType<typeof setInterval> | null = null;
const BEAT_MS = 5000;

/**
 * Today, from both calendars: Cal.com's bookings and the university timetable
 * the Études pill reads. Earliest first, so the next class is the first of its
 * lines, with its time and its room.
 *
 * A class already over is left out — unlike a booking, which the panel has
 * always listed for the whole day: what is wanted here is what is still
 * ahead, and a lesson that ended at 11:30 is not.
 */
function today(): { at: string; title: string }[] {
  const bookings = readBookings((State.integrations[CALENDAR_ID]?.data as { bookings?: unknown })?.bookings);
  const now = new Date();
  const mine = dayKey(now);
  const lines = (bookings ?? [])
    .filter((b) => dayKey(b.start) === mine)
    .map((b) => ({ start: b.start, title: b.title }));
  const etudes = State.integrations[ETUDES_ID]?.data as { timetable?: unknown } | undefined;
  for (const session of timetable(etudes?.timetable)) {
    if (dayKey(session.start) !== mine || session.end < now) continue;
    const name = session.title || session.course;
    lines.push({ start: session.start, title: session.place ? `${name} · ${session.place}` : name });
  }
  return lines
    .sort((a, b) => a.start.getTime() - b.start.getTime())
    .map(({ start, title }) => ({
      at: start.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" }),
      title,
    }));
}

function mail(): { unread: number; from: string[] } {
  const d = (State.integrations[MAIL_ID]?.data ?? {}) as {
    unread?: number;
    messages?: { unread?: boolean; from?: string }[];
  };
  const messages = Array.isArray(d.messages) ? d.messages : [];
  const from = messages
    .filter((m) => m.unread)
    .map((m) => m.from ?? "")
    .filter((who) => who !== "")
    .slice(0, SENDERS);
  return { unread: d.unread ?? 0, from };
}

/** An agent that cannot go on without you comes first; idle ones are left out. */
function agents(): Snapshot["agents"] {
  const waiting = (s: string) => s === "approval" || s === "question";
  return State.tasks
    .filter((t) => t.state !== "idle" && t.state !== "sleeping")
    .map((t) => ({ id: t.id, name: t.name, state: waiting(t.state) ? "waiting" : t.state }))
    .sort((a, b) => Number(b.state === "waiting") - Number(a.state === "waiting"));
}

/** Builds and sends, unless nothing changed or nobody is watching. */
export function publishDashboard() {
  if (!wanted) return;
  const { unread, from } = mail();
  const snapshot: Snapshot = { events: today(), unread, from, agents: agents() };
  const json = JSON.stringify(snapshot);
  if (json === last) return;
  last = json;
  void Bridge.dashboardPublish(snapshot);
}

/**
 * Opened: send at once rather than leaving the panel empty, then keep it
 * current. Closed: stop the beat entirely — a dashboard nobody is looking at
 * must cost nothing, which is the rule the whole app is held to.
 */
function watch(open: boolean) {
  wanted = open;
  if (beat !== null) {
    clearInterval(beat);
    beat = null;
  }
  if (!open) return;
  last = "";
  publishDashboard();
  beat = setInterval(publishDashboard, BEAT_MS);
}

export function startDashboard() {
  void onEvent<boolean>("dashboard-wanted", (open) => watch(open));
  void Bridge.dashboardOpen().then((open) => watch(open ?? false));
}
