import { createContext } from "preact";
import { useContext, useEffect, useRef, useState } from "preact/hooks";
import type { View } from "./types";
import { ViewNode, mediaPath, pictureMisses } from "./view";

// A picture show (a list the server sends as "slides"): one item at a time, the next every few
// seconds, in order, wrapping. The next picture is loaded before it shows, so the screen is never
// blank, and it fades in over the last one (not where the screen asks for less motion). A list
// that comes again (the scene is read every few seconds, the photos change on every poll) carries
// on from the picture showing, not from the first.

/** How long the next picture fades in over the last. Keep in step with `.v-slide-in` in style.css. */
export const FADE_MS = 600;

/** How long the next picture may take to load before the show waits for the next turn. */
export const PRELOAD_TIMEOUT_MS = 10_000;

/** How a picture show learns that the next picture is ready: "loaded", "missed" (it can't be loaded:
 * skip it, and tell the screen, as a picture that fails to show does) or "slow" (not yet). */
export type Preload = (src: string) => Promise<"loaded" | "missed" | "slow">;

/** The first picture in a slide, if it has one. */
export function slideSrc(view: View): string | undefined {
  switch (view.type) {
    case "image":
      return mediaPath(view.src) ? view.src : undefined;
    case "stack":
      for (const c of view.children) {
        const s = slideSrc(c);
        if (s !== undefined) return s;
      }
      return undefined;
    case "list":
    case "slides":
      for (const c of view.items) {
        const s = slideSrc(c);
        if (s !== undefined) return s;
      }
      return undefined;
    default:
      return undefined;
  }
}

/** A photo as a screen reports it: its binding and its id, both read from its /media path. */
export type ShownPhoto = { binding: string; photo: string };

/** The photo a /media path names (`/media/{binding}/{photo}`), or null for anything else. */
export function mediaPhoto(src: string | undefined): ShownPhoto | null {
  if (!src || !mediaPath(src)) return null;
  const parts = src.slice("/media/".length).split("?")[0].split("/");
  if (parts.length !== 2 || !parts[0] || !parts[1]) return null;
  return { binding: parts[0], photo: parts[1] };
}

/** Told which photo is on screen (null: none), so "this picture" means it. Only a paired screen
 * provides it; the admin's preview reports nothing. */
export const Showing = createContext<((s: ShownPhoto | null) => void) | null>(null);

/** The first wait before a report that didn't arrive is sent again; it doubles up to a minute. */
export const SHOWING_RETRY_MS = 5_000;

/** Sends one report with `post` (a fetch's Response, or a rejection when it didn't get through).
 * It rejects, so the reporter sends it again, when the server couldn't be reached or failed (5xx),
 * or asked to be tried later (408, 429). Any other refusal (4xx) resolves: the same report would be
 * refused again, so sending it again every minute does nothing. */
export function showingSend(post: (body: ShownPhoto | Record<string, never>) => Promise<{ ok: boolean; status: number }>) {
  return async (body: ShownPhoto | Record<string, never>) => {
    const r = await post(body);
    if (r.ok) return;
    if (r.status >= 500 || r.status === 408 || r.status === 429) throw new Error(`showing: ${r.status}`);
    console.warn(`showing: refused (${r.status}), not sent again`);
  };
}

/** Tells the server what a screen shows: in order, and only when it changed. `send` posts it and
 * rejects when it didn't arrive (an HTTP error too). A report that didn't arrive is sent again,
 * after 5 s, then 10, 20, up to a minute, until it does or a newer one replaces it: "this picture"
 * must never mean the photo before. */
export function showingReporter(send: (body: ShownPhoto | Record<string, never>) => Promise<unknown>) {
  let last = "{}";
  let current: ShownPhoto | Record<string, never> = {};
  let queue: Promise<unknown> = Promise.resolve();
  let retry: ReturnType<typeof setTimeout> | undefined;
  let wait = SHOWING_RETRY_MS;
  const push = (body: ShownPhoto | Record<string, never>) => {
    queue = queue.then(() => send(body)).then(
      () => {
        if (body === current) wait = SHOWING_RETRY_MS;
      },
      () => {
        if (body !== current) return; // a newer report is on its way
        clearTimeout(retry);
        retry = setTimeout(() => {
          if (body === current) push(body);
        }, wait);
        wait = Math.min(wait * 2, 60_000);
      },
    );
  };
  return (s: ShownPhoto | null) => {
    const body = s ?? {};
    const key = JSON.stringify(body);
    if (key === last) return;
    last = key;
    current = body;
    clearTimeout(retry);
    wait = SHOWING_RETRY_MS;
    push(body);
  };
}

/** What a slide is known by across refreshes: its picture, else what it shows. */
export function slideKey(view: View): string {
  return slideSrc(view) ?? JSON.stringify(view);
}

/** Loads a picture in the background (the browser keeps it, so it shows at once when its turn
 * comes). */
export function preloadImage(src: string, timeoutMs = PRELOAD_TIMEOUT_MS): ReturnType<Preload> {
  return new Promise((resolve) => {
    const img = new Image();
    const timer = setTimeout(() => resolve("slow"), timeoutMs);
    img.onload = () => {
      clearTimeout(timer);
      resolve("loaded");
    };
    img.onerror = () => {
      clearTimeout(timer);
      resolve("missed");
    };
    img.src = src;
  });
}

/** Where each picture show on this screen was, by how often it moves on, so a show that comes back
 * (the board idles into its picture show again) carries on rather than starting over. */
const lastShown = new Map<number, string>();

/** Forgets where every picture show was (for tests). */
export function forgetShows() {
  lastShown.clear();
}

/** The picture show's state and its clock, apart from drawing it. */
export class SlideShow {
  private items: View[];
  private every: number;
  private current: string | undefined;
  private index = 0;
  private previous: string | undefined;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private running = false;

  constructor(
    every: number,
    items: View[],
    private readonly changed: () => void,
    private readonly preload: Preload = preloadImage,
  ) {
    this.items = items;
    this.every = every;
    const was = lastShown.get(every);
    this.current = was !== undefined && items.some((v) => slideKey(v) === was) ? was : undefined;
  }

  /** The slide showing now, and its place in the list. */
  shown(): { view: View; key: string; index: number } | undefined {
    if (this.items.length === 0) return undefined;
    const i = this.position();
    return { view: this.items[i], key: slideKey(this.items[i]), index: i };
  }

  /** The slide the one showing fades in over, while it does. */
  fading(): { view: View; key: string } | undefined {
    if (this.previous === undefined) return undefined;
    const view = this.items.find((v) => slideKey(v) === this.previous);
    return view && slideKey(view) !== this.shown()?.key ? { view, key: this.previous } : undefined;
  }

  /** The fade is over: only the slide showing is drawn. */
  settle() {
    if (this.previous === undefined) return;
    this.previous = undefined;
    this.changed();
  }

  /** A new list (or a new pace): the show carries on from the slide showing, and keeps its clock. */
  update(items: View[], every: number) {
    if (items.length > 0) this.index = this.position();
    this.items = items;
    if (every !== this.every) {
      this.every = every;
      if (this.running) this.schedule();
    }
  }

  start() {
    this.running = true;
    this.schedule();
  }

  stop() {
    this.running = false;
    clearTimeout(this.timer);
    this.timer = undefined;
  }

  private position(): number {
    const n = this.items.length;
    if (this.current !== undefined) {
      const i = this.items.findIndex((v) => slideKey(v) === this.current);
      if (i >= 0) return i;
    }
    return this.index % n;
  }

  private schedule() {
    clearTimeout(this.timer);
    this.timer = undefined;
    if (!this.running || this.every <= 0) return;
    this.timer = setTimeout(() => void this.advance(), this.every * 1000);
  }

  /** Moves on to the next slide whose picture loads, skipping ones that can't be loaded. */
  private async advance() {
    const n = this.items.length;
    const from = this.shown();
    for (let step = 1; from && n > 1 && step < n && this.running; step++) {
      const next = this.items[(from.index + step) % this.items.length];
      if (!next) break;
      const key = slideKey(next);
      const src = slideSrc(next);
      const ready = src === undefined ? "loaded" : await this.preload(src);
      if (!this.running) return;
      if (ready === "slow") break;
      if (ready === "missed") {
        pictureMisses.dispatchEvent(new Event("missed"));
        continue;
      }
      const at = this.items.findIndex((v) => slideKey(v) === key);
      if (at < 0) break; // gone from the list while it loaded: try again next turn
      this.previous = this.shown()?.key;
      this.current = key;
      this.index = at;
      lastShown.set(this.every, key);
      this.changed();
      break;
    }
    this.schedule();
  }
}

/** The items one at a time, the next every `every` seconds (0: stays on the first). */
export function Slides({ every, items }: { every: number; items: View[] }) {
  const [, setDrawn] = useState(0);
  const show = useRef<SlideShow | null>(null);
  if (show.current === null) show.current = new SlideShow(every, items, () => setDrawn((n) => n + 1));
  const s = show.current;
  s.update(items, every);
  useEffect(() => {
    s.start();
    return () => s.stop();
  }, [s]);
  const now = s.shown();
  const was = s.fading();
  // What this screen shows, for "this picture" (photos.hide): on every change, and none once the
  // show is gone (another scene).
  const report = useContext(Showing);
  const showingSrc = now ? slideSrc(now.view) : undefined;
  useEffect(() => {
    report?.(mediaPhoto(showingSrc));
  }, [showingSrc, report]);
  useEffect(() => () => report?.(null), [report]);
  useEffect(() => {
    if (!was) return;
    const timer = setTimeout(() => s.settle(), FADE_MS + 100);
    return () => clearTimeout(timer);
  }, [now?.key, was?.key]);
  if (!now) return null;
  return (
    <div class="v-slides">
      {was && (
        <div key={was.key} class="v-slide v-slide-was">
          <ViewNode view={was.view} />
        </div>
      )}
      <div key={now.key} class={`v-slide${was ? " v-slide-in" : ""}`}>
        <ViewNode view={now.view} />
      </div>
    </div>
  );
}
