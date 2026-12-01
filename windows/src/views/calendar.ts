import { readBookings, dayKey, monthDays, monthIndex } from "../core/calendar";
import { State } from "../core/state";
import { timetable, type Session } from "../core/timetable";
import { h, clear } from "./dom";
import { language, t } from "../i18n/i18n";

/**
 * One line of the calendar, whatever it came from: a Cal.com booking or a
 * lesson, exam or lab of the university timetable. The two sources share this
 * card rather than each having one — a day is a day.
 */
interface Entry {
  id: string;
  title: string;
  start: Date;
  end: Date;
  /** Shown under the times, one line each, empty ones left out. */
  lines: string[];
}

const ETUDES = "integration_etudes";

/** Lessons, exams and booked labs, read from the Études pill's own data. */
function etudesEntries(): Entry[] {
  const data = State.integrations[ETUDES]?.data as { timetable?: unknown } | undefined;
  return timetable(data?.timetable).map((session) => ({
    id: session.id,
    title: sessionTitle(session),
    start: session.start,
    end: session.end,
    lines: [session.place, session.seat && t("Seat {seat}", { seat: session.seat })],
  }));
}

function sessionTitle(session: Session): string {
  if (session.kind === "exam") return `${t("Exam")} · ${session.course}`;
  return session.title || session.course;
}

/** Month → day → event, inside the existing integration detail card. */
export function calendarDetail(data: Record<string, unknown>, close: () => void, open: () => void): HTMLElement {
  const root = h("div", { class: "int-card cal-card" });
  const bookings = readBookings(data.bookings);
  if (!bookings) {
    root.append(h("div", { class: "int-status", text: t("Unexpected API response.") }), h("button", { class: "link-btn", text: t("Back"), onclick: close }));
    return root;
  }
  const entries: Entry[] = [
    ...bookings.map((b) => ({ id: b.id, title: b.title, start: b.start, end: b.end,
      lines: [b.attendeeName, b.attendeeEmail, b.attendeeNotes] })),
    ...etudesEntries(),
  ].sort((a, b) => a.start.getTime() - b.start.getTime());
  // Cal.com's range is the months it was asked for; the timetable runs to the
  // end of term, so the months it reaches are walkable too — otherwise a
  // second source would be there and unreachable.
  const times = entries.flatMap((entry) => [entry.start.getTime(), entry.end.getTime()]);
  const from = new Date(Math.min(Number(data.rangeStart), ...times));
  const until = new Date(Math.max(Number(data.rangeEnd), ...times));
  if (!Number.isFinite(from.getTime()) || !Number.isFinite(until.getTime())) {
    root.append(h("div", { class: "int-status", text: t("Unexpected API response.") }), h("button", { class: "link-btn", text: t("Back"), onclick: close }));
    return root;
  }
  const firstDay = dayKey(from), lastDay = dayKey(until);
  // Cal.com's range starts at today, so its first month is the one to open on
  // and the one "Today" goes back to — not `from`, which the term drags back
  // to September.
  const anchor = new Date(Number(data.rangeStart));
  let month = new Date(anchor.getFullYear(), anchor.getMonth(), 1);
  let selectedDay: Date | null = null;
  let selectedEntry: Entry | null = null;
  const dateText = (date: Date) => date.toLocaleDateString(language(), { weekday: "long", day: "numeric", month: "long", year: "numeric" });
  const timeText = (date: Date) => date.toLocaleTimeString(language(), { hour: "2-digit", minute: "2-digit" });
  const onDay = (day: Date) => entries.filter((e) => dayKey(e.start) === dayKey(day));
  function goToday() {
    month = new Date(anchor.getFullYear(), anchor.getMonth(), 1);
    render();
  }
  function back() {
    if (selectedEntry) selectedEntry = null;
    else if (selectedDay) selectedDay = null;
    else { close(); return; }
    render();
  }
  function render() {
    clear(root);
    const backButton = h("button", { class: "link-btn cal-back", text: t("Back"), onclick: back });
    const title = selectedEntry?.title || (selectedDay ? dateText(selectedDay) : month.toLocaleDateString(language(), { month: "long", year: "numeric" }));
    root.append(h("div", { class: "int-head" }, backButton, h("b", { text: title, style: "overflow:hidden;text-overflow:ellipsis;white-space:nowrap" })));
    // The only part that scrolls: the head, the month's navigation and the Open action always fit the card.
    const body = h("div", { class: "int-detail-body cal-body" });
    if (selectedEntry) {
      const entry = selectedEntry;
      body.append(h("div", { class: "int-status", text: dateText(entry.start) }),
        h("div", { class: "int-status", text: `${timeText(entry.start)} – ${dayKey(entry.start) === dayKey(entry.end) ? "" : `${dateText(entry.end)} `}${timeText(entry.end)}` }));
      for (const text of entry.lines) {
        if (text) body.append(h("div", { class: "int-status", style: "white-space:pre-wrap;overflow-wrap:anywhere", text }));
      }
    } else if (selectedDay) {
      const dayEntries = onDay(selectedDay);
      if (!dayEntries.length) body.append(h("div", { class: "int-empty", text: t("No calls scheduled") }));
      for (const entry of dayEntries) body.append(h("button", { class: "int-row cal-booking", style: "width:100%;text-align:start",
        "data-booking": entry.id, onclick: () => { selectedEntry = entry; render(); } },
        h("span", { class: "int-time", text: timeText(entry.start) }), h("span", { class: "int-name", text: entry.title || t("Meeting") })));
    } else {
      const previous = h("button", { class: "link-btn cal-previous", text: t("Previous"), onclick: () => { month = new Date(month.getFullYear(), month.getMonth() - 1, 1); render(); } });
      const next = h("button", { class: "link-btn cal-next", text: t("Next"), onclick: () => { month = new Date(month.getFullYear(), month.getMonth() + 1, 1); render(); } });
      previous.disabled = monthIndex(month) <= monthIndex(from);
      next.disabled = monthIndex(month) >= monthIndex(until);
      const weekdays = h("div", { class: "cal-weekdays" });
      for (let day = 0; day < 7; day++) weekdays.append(h("span", { text: new Date(2024, 0, 1 + day).toLocaleDateString(language(), { weekday: "short" }) }));
      root.append(h("div", { class: "int-actions cal-nav", style: "justify-content:space-between" }, previous,
        h("button", { class: "link-btn", text: t("Today"), onclick: goToday }), next), weekdays);
      const grid = h("div", { class: "cal-grid" });
      for (const date of monthDays(month)) {
        const key = dayKey(date), count = onDay(date).length;
        const button = h("button", { class: "link-btn cal-day", "data-day": key, "aria-label": `${dateText(date)} · ${count}`,
          style: count ? "background:#C9956A25;color:#C9956A" : undefined,
          text: `${date.getDate()}${count ? " •" : ""}`, onclick: () => { selectedDay = date; render(); } });
        button.disabled = date.getMonth() !== month.getMonth() || key < firstDay || key > lastDay;
        grid.append(button);
      }
      body.append(grid);
    }
    root.append(body, h("div", { class: "int-actions" }, h("button", { class: "link-btn", text: t("Open {name}", { name: "Cal.com" }), onclick: open })));
  }
  root.addEventListener("keydown", (event) => { if (event.key === "Escape") { event.stopPropagation(); back(); } });
  render();
  return root;
}
