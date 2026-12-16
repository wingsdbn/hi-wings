// The full-screen chat's three columns — the pure part, no DOM.
//
// The window itself cannot be resized: it is declared `resizable: false` and
// Rust places it, so full screen is the whole work area and nothing else. What
// the user can size is the space *inside* it, and that is what this module is
// about: a history rail on the left, the conversation in the middle, a panel of
// things to do on the right, with a grip between each.
//
// Only `clampAgainstCentre`, `tooNarrow` and `folded` have any thinking in them,
// which is why they live here and not in the view. Everything else — the pointer
// capture, the CSS variable, the double-click — is DOM work, and belongs in
// chat.ts.

/** A column that can be sized: its default, and the range a grip may reach. */
export interface Pane {
  def: number;
  min: number;
  max: number;
}

/**
 * The history rail. 280 holds a 34-character title on two lines; below 220 the
 * titles break at one word, above 420 the conversation goes under its measure.
 */
export const RAIL: Pane = { def: 280, min: 220, max: 420 };

/**
 * The side panel. 278 is what it is today, and the Cal.com cards are drawn for
 * it — a different default would redraw them for nothing. 240 is the narrowest
 * of those cards.
 */
export const PANEL: Pane = { def: 278, min: 240, max: 420 };

/**
 * What the conversation keeps for itself, whatever the grips are dragged to:
 * 84 of gutter for Plume, 412 of text, 24 of padding.
 */
export const CENTRE_MIN = 520;

/** Both grips together, 6 CSS px each. */
export const GRIPS = 12;

/** Below this the rail folds itself; below `FOLD_PANEL`, the panel too. */
export const FOLD_RAIL = 1120;
export const FOLD_PANEL = 900;

/**
 * How far a grip may be dragged, once the other column has had its share.
 *
 * `total` is the width of `#island`, not of the window: in full screen the card
 * is centred and narrower than the screen, and sizing against the screen would
 * let a grip push the conversation under its measure on a wide monitor.
 * `other` is the other column's width, 0 when it is folded. `grips` is the two
 * grips, which take their room whether or not they are being dragged.
 *
 * When the window is too narrow to hold even `min`, this returns `min` — see
 * `tooNarrow`, which the view asks first so it can fold the column instead.
 */
export function clampAgainstCentre(
  wanted: number,
  min: number,
  max: number,
  total: number,
  other: number,
  centreMin = CENTRE_MIN,
  grips = GRIPS,
): number {
  const hard = Math.min(max, total - other - grips - centreMin);
  return Math.max(min, Math.min(hard, Math.round(wanted)));
}

/**
 * True when `total` leaves no room for this column at even its minimum. The
 * view folds it rather than let it squeeze the conversation.
 */
export function tooNarrow(
  min: number,
  total: number,
  other: number,
  centreMin = CENTRE_MIN,
  grips = GRIPS,
): boolean {
  return total - other - grips - centreMin < min;
}

/** What the user asked for, column by column. */
export interface Wanted {
  rail: boolean;
  panel: boolean;
}

/**
 * Which columns are actually open at this width.
 *
 * A column the width folded must come back when the width does; a column the
 * user put away must not. Without that distinction, plugging in a second screen
 * reopens panels somebody had deliberately tidied away — which is why the view
 * keeps `data-open` (what is) beside `data-user-open` (what was asked for), and
 * why this takes the wish and returns the fact.
 */
export function folded(total: number, wanted: Wanted): Wanted {
  return {
    rail: wanted.rail && total >= FOLD_RAIL,
    panel: wanted.panel && total >= FOLD_PANEL,
  };
}

/** A grip moved by the keyboard: one press, one step. */
export const STEP = 16;

/**
 * Where a grip goes when an arrow key moves it.
 *
 * The rail grows to the right and the panel to the left, so one arrow means
 * opposite things to the two of them. `dir` is `1` for the rail and `-1` for the
 * panel, and this is the only place that asymmetry is written down.
 */
export function stepped(
  current: number,
  arrow: -1 | 1,
  dir: -1 | 1,
  pane: Pane,
  total: number,
  other: number,
): number {
  return clampAgainstCentre(current + arrow * dir * STEP, pane.min, pane.max, total, other);
}
