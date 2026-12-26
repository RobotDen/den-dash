import type { RefObject } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { swallowNextClick } from "./rules";

// How the board moves: screens slide the way their buttons lie, a finger can drag the board to the next one,
// and what closes leaves rather than vanishes. Only transforms and opacity move, so a small board keeps up,
// and nothing moves for someone who asks for less motion.

/** Whether to move at all. */
export function moves(): boolean {
  return typeof matchMedia !== "undefined" && !matchMedia("(prefers-reduced-motion: reduce)").matches;
}

export type Move = "next" | "back" | "fade";

/** How the board goes from one scene to another: along the row of buttons, or, to or from a dim scene
 * (whose colours all change), a fade. */
export function moveBetween(scenes: { id: string }[], from: string, to: string, dim: boolean): Move {
  const a = scenes.findIndex((s) => s.id === from);
  const b = scenes.findIndex((s) => s.id === to);
  if (dim || a < 0 || b < 0) return "fade";
  return b > a ? "next" : "back";
}

let latest = 0;

/** Draw a new scene (`update`) with its move, where the browser can; at once where it can't. */
export function transit(move: Move, update: () => void): void {
  const doc = document as Document & {
    startViewTransition?: (f: () => Promise<void>) => { ready: Promise<void>; finished: Promise<void> };
  };
  if (!doc.startViewTransition || !moves() || document.visibilityState !== "visible") {
    update();
    return;
  }
  const turn = ++latest;
  const root = document.documentElement;
  root.dataset.move = move;
  const t = doc.startViewTransition(async () => {
    update();
    // Preact draws in a microtask: the new board is there by the next task.
    await new Promise((r) => setTimeout(r, 0));
  });
  // Another move began first: that one shows, and this one is over.
  t.ready.catch(() => {});
  t.finished
    .catch(() => {})
    .then(() => {
      if (turn === latest) delete root.dataset.move;
    });
}

/** The least a finger must travel to change the screen, in px, and how much more sideways than up or down. */
export const SWIPE_PX = 90;
const SLOP_PX = 14;

/** The scene a drag of (dx, dy) goes to: the next one for a drag to the left. Null for a short or steep
 * drag, or at either end. */
export function swipeTo(scenes: { id: string }[], at: string, dx: number, dy: number): string | null {
  if (Math.abs(dx) < SWIPE_PX || Math.abs(dx) < 1.5 * Math.abs(dy)) return null;
  const i = scenes.findIndex((s) => s.id === at);
  return i < 0 ? null : (scenes[i + (dx < 0 ? 1 : -1)]?.id ?? null);
}

/** What a drag belongs to rather than to the board: a slider, a field, a drawing, a scrolling
 * conversation, a card opened over the board. */
const OWN_DRAG = "input, textarea, .v-pad, .v-chat, .card-open";

/** A finger dragging the board sideways: it follows a little, then goes to the next screen or springs back. */
export function useSwipe(
  ref: RefObject<HTMLElement | null>,
  scenes: { id: string }[],
  at: string,
  onScene: (id: string) => void,
) {
  const now = useRef({ scenes, at, onScene });
  now.current = { scenes, at, onScene };
  // The new scene is drawn: the board is back in its place.
  useLayoutEffect(() => {
    if (ref.current) ref.current.style.transform = "";
  }, [at]);
  useEffect(() => {
    const board = ref.current;
    if (!board) return;
    let from: { id: number; x: number; y: number; dragging: boolean } | null = null;
    let release: (() => void) | undefined;
    const back = () => {
      const was = board.style.transform;
      board.style.transform = "";
      if (was && moves()) board.animate?.([{ transform: was }, { transform: "none" }], { duration: 260, easing: "cubic-bezier(.2,.9,.3,1)" });
    };
    const down = (e: PointerEvent) => {
      if (from) {
        // A second finger: not a swipe.
        if (from.dragging) back();
        from = null;
        return;
      }
      if (e.pointerType === "mouse" || (e.target as Element | null)?.closest?.(OWN_DRAG)) return;
      if (board.querySelector(".card-open")) return;
      from = { id: e.pointerId, x: e.clientX, y: e.clientY, dragging: false };
    };
    const move = (e: PointerEvent) => {
      if (!from || e.pointerId !== from.id) return;
      const dx = e.clientX - from.x;
      const dy = e.clientY - from.y;
      if (!from.dragging) {
        if (Math.hypot(dx, dy) < SLOP_PX) return;
        if (Math.abs(dx) < 1.5 * Math.abs(dy)) {
          from = null;
          return;
        }
        from.dragging = true;
        // The finger is on something: its click isn't meant.
        release = swallowNextClick(document);
      }
      const { scenes, at } = now.current;
      const i = scenes.findIndex((s) => s.id === at);
      const more = scenes[i + (dx < 0 ? 1 : -1)] !== undefined;
      if (moves()) board.style.transform = `translateX(${Math.round(dx * (more ? 0.35 : 0.1))}px)`;
    };
    const up = (e: PointerEvent) => {
      if (!from || e.pointerId !== from.id) return;
      const { x, y, dragging } = from;
      from = null;
      if (!dragging) return;
      const { scenes, at, onScene } = now.current;
      const to = e.type === "pointerup" ? swipeTo(scenes, at, e.clientX - x, e.clientY - y) : null;
      if (e.type !== "pointerup") release?.();
      if (!to) {
        back();
        return;
      }
      onScene(to);
      // Should the new screen be slow to come, the board doesn't wait to one side.
      setTimeout(() => board.style.transform && back(), 700);
    };
    board.addEventListener("pointerdown", down);
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", up);
    return () => {
      board.removeEventListener("pointerdown", down);
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
    };
  }, []);
}

/** How long what closes takes to leave, in ms (style.css, dd-leaving). */
export const LEAVE_MS = 180;

/** `value` while there is one, and for LEAVE_MS after it has gone, so it can leave: `leaving` says so. */
export function useLeaving<T>(value: T | null): { shown: T | null; leaving: boolean } {
  const last = useRef<T | null>(value);
  const [, again] = useState(0);
  if (value !== null) last.current = value;
  useEffect(() => {
    if (value !== null || last.current === null) return;
    const t = setTimeout(() => {
      last.current = null;
      again((n) => n + 1);
    }, moves() ? LEAVE_MS : 0);
    return () => clearTimeout(t);
  }, [value]);
  return { shown: value ?? last.current, leaving: value === null && last.current !== null };
}

/** Where each row of a card was when the card was last laid out, from the top of its list. */
const rowTops = new WeakMap<Element, number>();
const laidOut = new WeakSet<Element>();
const running = new WeakMap<Element, Animation[]>();

/** Stop a card's rows where they belong, so that it can be measured. */
export function stopRows(card: HTMLElement): void {
  running.get(card)?.forEach((a) => a.cancel());
  running.delete(card);
}

/** A card has been laid out again: rows that moved glide from where they were, and new ones fade in. */
export function glideRows(card: HTMLElement): void {
  const first = !laidOut.has(card);
  laidOut.add(card);
  const going: Animation[] = [];
  const can = !first && moves();
  for (const row of card.querySelectorAll<HTMLElement>(".v-list > li:not(.v-more)")) {
    if (row.hidden || !row.parentElement) {
      rowTops.delete(row);
      continue;
    }
    const top = row.getBoundingClientRect().top - row.parentElement.getBoundingClientRect().top;
    const was = rowTops.get(row);
    rowTops.set(row, top);
    if (!can || !row.animate) continue;
    if (was === undefined) {
      going.push(row.animate([{ opacity: 0, transform: "translateX(1.5rem)" }, { opacity: 1, transform: "none" }], { duration: 260, easing: "ease-out" }));
    } else if (Math.abs(was - top) > 2) {
      going.push(row.animate([{ transform: `translateY(${was - top}px)` }, { transform: "none" }], { duration: 320, easing: "cubic-bezier(.2,.8,.2,1)" }));
    }
  }
  if (going.length) running.set(card, going);
}
