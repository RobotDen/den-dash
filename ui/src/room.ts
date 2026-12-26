import type { RefObject } from "preact";
import { useLayoutEffect } from "preact/hooks";
import { glideRows, stopRows } from "./motion";

// A card's box is fixed by its scene, but what it has to say isn't: a dinner is one line on a card made for
// six. So after a card is drawn, its type grows by steps while everything still fits as it did, and the
// height left under it is written on the card (data-room, --dd-room), which is the only place a theme's
// ornament may go: art can never sit over or under words.

/** Tells a card's lists that its type changed size, so they count what fits again (fit.tsx). */
export const REFIT = "dd-refit";

/** How much larger the type may get, the largest first. Not by much: a board whose cards each speak at their
 * own size looks unsettled. */
export const STEPS = [1.4, 1.3, 1.2, 1.1];

/** The least height left over that is worth an ornament, in px. */
export const LEAST_ROOM = 56;

/** Cards whose type doesn't grow: they fill their card already, or lay themselves out. */
const FIXED = new Set(["clock", "photo", "music", "sketch", "chat", "floor-plan", "month", "week", "practice"]);

export interface Fit {
  /** The bottom of the lowest thing drawn, in px. */
  bottom: number;
  /** How many list items are left out, how many texts are cut short or run out of their row, and how many
   * things in a row fell to its next line. */
  out: number;
  cut: number;
  wraps: number;
  /** Whether what's in the card runs past the card itself: a box can, when its words don't. */
  spills: boolean;
}

/** Whether a larger size says at least as much as the plain one, inside the card. */
export function stillFits(plain: Fit, larger: Fit, limit: number): boolean {
  if (larger.spills) return false;
  return larger.bottom <= limit && larger.out <= plain.out && larger.cut <= plain.cut && larger.wraps <= plain.wraps;
}

/** The largest step that still fits, measured by `at` (which draws the card at a size). */
export function largest(at: (grow: number) => Fit, limit: number): number {
  const plain = at(1);
  if (plain.out > 0 || plain.spills || plain.bottom > limit) return 1;
  for (const g of STEPS) if (stillFits(plain, at(g), limit)) return g;
  return 1;
}

const DRAWN = ".v-text, .v-badge, .v-button, .v-choose, .v-icon, .v-countdown, .v-act, .v-slider-value, .v-more, .dd-unbound, input, textarea, img, svg, canvas";

function measure(card: HTMLElement): Fit {
  let bottom = card.getBoundingClientRect().top;
  let cut = 0;
  let wraps = 0;
  // A title may be painted to the card's own edge: it takes no room from what's under it.
  const title = card.querySelector(":scope > .v-stack > .v-title:first-child");
  for (const e of card.querySelectorAll<HTMLElement>(DRAWN)) {
    if (e === title) continue;
    const r = e.getBoundingClientRect();
    if (r.height > 0 && r.width > 0) bottom = Math.max(bottom, r.bottom);
    if (e.scrollWidth > e.clientWidth + 1 && e.classList.contains("v-text")) cut++;
    const row = e.closest(".v-row");
    if (row && r.right > row.getBoundingClientRect().right + 1) cut++;
  }
  for (const row of card.querySelectorAll(".v-row")) {
    for (const e of row.children) {
      const last = e.previousElementSibling;
      if (last && e.getBoundingClientRect().top >= last.getBoundingClientRect().bottom) wraps++;
    }
  }
  const spills = card.scrollHeight > card.clientHeight + 1 || card.scrollWidth > card.clientWidth + 1;
  return { bottom, out: card.querySelectorAll("li[hidden]:not(.v-more)").length, cut, wraps, spills };
}

function lay(card: HTMLElement, kind: string) {
  stopRows(card);
  const limit = card.getBoundingClientRect().bottom - parseFloat(getComputedStyle(card).paddingBottom || "0");
  let now = NaN;
  const at = (grow: number): Fit => {
    if (grow !== now) {
      card.style.setProperty("--dd-grow", String(grow));
      card.dispatchEvent(new Event(REFIT));
      now = grow;
    }
    return measure(card);
  };
  const fit = at(FIXED.has(kind) ? 1 : largest(at, limit));
  const room = Math.floor(limit - fit.bottom);
  if (room >= LEAST_ROOM) {
    card.style.setProperty("--dd-room", `${room}px`);
    card.dataset.room = "";
  } else {
    card.style.removeProperty("--dd-room");
    delete card.dataset.room;
  }
  glideRows(card);
}

/** Fits a card's type and measures its room: when it is drawn or resized, when what it holds changes, and
 * once the theme's fonts have loaded. */
export function useRoom(ref: RefObject<HTMLElement | null>, kind: string) {
  useLayoutEffect(() => {
    const card = ref.current;
    if (!card || typeof ResizeObserver === "undefined") return;
    let frame = 0;
    const soon = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => lay(card, kind));
    };
    lay(card, kind);
    const size = new ResizeObserver(soon);
    size.observe(card);
    // Its words, its rows and its buttons' answers; not its attributes, which laying it out changes.
    const words = new MutationObserver((all) => {
      if (all.some((m) => !(m.target.parentElement ?? card).closest?.(".v-countdown, .v-more"))) soon();
    });
    words.observe(card, { childList: true, subtree: true, characterData: true });
    void document.fonts?.ready.then(soon);
    return () => {
      cancelAnimationFrame(frame);
      size.disconnect();
      words.disconnect();
    };
  }, [kind]);
}
