import type { ComponentChildren } from "preact";
import { useLayoutEffect, useRef, useState } from "preact/hooks";
import { REFIT } from "./room";

// A wall display never scrolls (R8). A list longer than its card shows the items that fit whole,
// then "+N more". It is measured again whenever the card changes size, so it works at any screen
// geometry.

/**
 * How many items to show. `bottoms` are the items' bottom edges and `limit` the card's content
 * bottom, both measured from the same origin; `more` is the height of the "+N more" line, which
 * has to fit too whenever anything is left out.
 */
export function visibleCount(bottoms: number[], limit: number, more: number): number {
  const n = bottoms.length;
  if (n === 0 || bottoms[n - 1] <= limit) return n;
  let k = 0;
  while (k < n && bottoms[k] + more <= limit) k++;
  return k;
}

/** `keys` name the rows, so that a row stays itself when one above it goes. */
export function FitList({ items, keys }: { items: ComponentChildren[]; keys?: string[] }) {
  const listRef = useRef<HTMLUListElement>(null);
  const measureRef = useRef<() => void>(() => {});
  const [hidden, setHidden] = useState(0);

  measureRef.current = () => {
    const list = listRef.current;
    const card = list?.closest(".card") as HTMLElement | null;
    if (!list || !card) return;
    const rows = Array.from(list.children) as HTMLElement[];
    const more = rows.pop();
    if (!more) return;
    rows.forEach((r) => (r.hidden = false));
    more.hidden = false;
    const moreHeight = more.getBoundingClientRect().height;
    more.hidden = true;
    const limit =
      card.getBoundingClientRect().bottom - parseFloat(getComputedStyle(card).paddingBottom || "0");
    const k = visibleCount(
      rows.map((r) => r.getBoundingClientRect().bottom),
      limit,
      moreHeight,
    );
    rows.forEach((r, i) => (r.hidden = i >= k));
    more.hidden = k === rows.length;
    const left = rows.length - k;
    setHidden((prev) => (prev === left ? prev : left));
  };

  // After every render (new data can change what fits), and whenever the card is resized.
  useLayoutEffect(() => measureRef.current());
  useLayoutEffect(() => {
    const card = listRef.current?.closest(".card");
    if (!card) return;
    const observer = new ResizeObserver(() => measureRef.current());
    observer.observe(card);
    // The card's type changed size, not the card (room.ts).
    const again = () => measureRef.current();
    card.addEventListener(REFIT, again);
    return () => {
      observer.disconnect();
      card.removeEventListener(REFIT, again);
    };
  }, []);

  return (
    <ul class="v-list" ref={listRef}>
      {items.map((item, i) => (
        <li key={keys?.[i] ?? i}>{item}</li>
      ))}
      <li class="v-more" hidden>
        {`+${hidden} more`}
      </li>
    </ul>
  );
}
