// The full-screen chat on a real page: the transcript, the composer with its
// queue and its two menus, and the side panel beside it. `npm run dev`, then
// open /dev/chat-preview.html. Not shipped in the app.
//
// It is the chat view itself, not a copy: what looks wrong here is wrong in
// the app, and the 1366×728 box is the work area of the smallest screen
// hi-wings runs on.

import "../src/style.css";
import { State } from "../src/core/state";
import { buildPrompt } from "../src/views/chat";

const now = Date.now();
const day = 86_400_000;
const iso = (ms: number) => new Date(ms).toISOString();

State.view = "prompt";
State.chatFull = true;
State.integrations = {
  integration_calcom: {
    data: {
      rangeStart: now,
      rangeEnd: now + 60 * day,
      bookings: [
        { id: "1", title: "Design review", start: iso(now + 2 * 3600_000), end: iso(now + 3 * 3600_000), attendeeName: "David" },
        { id: "2", title: "Standup", start: iso(now + day), end: iso(now + day + 1800_000), attendeeName: "Team" },
      ],
    },
    error: null, loaded: true, configured: true,
  },
  integration_etudes: {
    data: {
      exams: [{ course: "Analysis II", when: iso(now + 3 * day) }],
      deadlines: [
        { course: "Physics", title: "Lab report 4", due: iso(now + day) },
        { course: "Algebra", title: "Exercise sheet 7", due: iso(now + 5 * day) },
      ],
      news: [{ course: "Physics", kind: "new grade" }],
      cards: [
        { id: 7, course: "Analysis II", front: "What does the mean value theorem say?", back: "There is a c in (a, b) with f'(c) = (f(b) − f(a)) / (b − a)." },
        { id: 8, course: "Physics", front: "Units of thermal expansion?", back: "K⁻¹." },
      ],
    },
    error: null, loaded: true, configured: true,
  },
};
State.chatHistory = [
  { id: 1, role: "user", content: "What is left this week?" },
  {
    id: 2,
    role: "assistant",
    content: "Two things are due:\n\n- the **physics** lab report, tomorrow\n- exercise sheet 7, Friday\n\nAnalysis II is in three days.",
    // What the answer did on the way, so a row can be looked at for real.
    tools: [
      { tool: "etudes_bilan", seconds: 2, output: "# Bilan du mardi 02/12/2026\n\n## Cours — Aujourd'hui (semaine 12)\n- 14:00–15:40 操作系统 · 南院-博学东楼-404" },
      { tool: "etudes_cherche", target: "热膨胀", output: "[1] Physics · ChO4.pdf · 12 : 热膨胀系数 α …\n[2] Physics · TP4.docx · 3 : mesure de l'allongement …" },
    ],
  },
  { id: 3, role: "user", content: "Draft the report's introduction." },
  { id: 4, role: "assistant", content: "Here is a start:\n\n```ts\nconst thermalExpansion = (l0: number, a: number, dt: number) => l0 * (1 + a * dt);\n```\n\nIt stops there — the stop is kept, not thrown away.", stopped: true },
];

const view = buildPrompt(() => {});
const island = document.createElement("div");
island.id = "island";
island.className = "full";
view.el.classList.add("on");
island.append(view.el);
document.getElementById("root")!.append(island);
view.sync();
// Open the side panel, the way the user does.
(view.el.querySelector(".panel-btn") as HTMLElement).click();
