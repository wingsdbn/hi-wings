// Auto-follow for a scrolling transcript — the pure part, no DOM.
//
// While an answer streams the view rides the bottom. The moment the user
// scrolls up it stops, and it stays stopped after the answer is finished:
// nothing drags the reader back to the bottom but the reader. Following comes
// back when they return to the bottom themselves, or click the pill, which is
// what the count of missed messages is for.

/** How far above the bottom still counts as "at the bottom", in CSS px. */
export const BOTTOM_SLOP = 40;

/** The three numbers a scroller is judged on (an HTMLElement has them all). */
export interface Scrolled {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
}

export interface FollowState {
  following: boolean;
  /** Messages that arrived since following stopped — the pill's number. */
  pending: number;
}

export const FOLLOWING: FollowState = { following: true, pending: 0 };

export function atBottom(s: Scrolled, slop = BOTTOM_SLOP): boolean {
  return s.scrollHeight - s.scrollTop - s.clientHeight <= slop;
}

/**
 * The user scrolled. Leaving the bottom stops following; coming back to it
 * resumes, and clears what was missed on the way.
 */
export function scrolled(state: FollowState, s: Scrolled, slop = BOTTOM_SLOP): FollowState {
  return atBottom(s, slop) ? FOLLOWING : { following: false, pending: state.pending };
}

/** `count` messages went into the transcript. Only a paused reader is counting. */
export function arrived(state: FollowState, count = 1): FollowState {
  if (state.following || count <= 0) return state;
  return { following: false, pending: state.pending + count };
}

/** The pill was clicked (or the chat moved on): follow the bottom again. */
export function resumed(): FollowState {
  return FOLLOWING;
}
