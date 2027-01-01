import { createContext } from "preact";
import { useContext, useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import type { View } from "./types";
import { InTile, PhotoHost, ViewNode, enlarges, mediaPath, pictureMisses } from "./view";
import { MAX_TOGETHER, type Room, arrange, together } from "./arrange";
import { CLIP_MAX_S, clipEnds, clipOf, clipsMove } from "./clip";

// A picture show (a list the server sends as "slides"): one item at a time, the next every few
// seconds, in order, wrapping. The next picture is loaded before it shows, so the screen is never
// blank, and it fades in over the last one (not where the screen asks for less motion). A list
// that comes again (the scene is read every few seconds, the photos change on every poll) carries
// on from the picture showing, not from the first.
//
// On a photo card, a picture that leaves much of the card empty is joined by the next ones, as many
// as fill it best (arrange.ts), each whole; the show then moves on by as many. A tap enlarges one.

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

/** Whether a slide is a clip that plays here (D52): a picture with its clip, on a screen that lets
 * things move. */
export function slideClip(view: View): boolean {
  switch (view.type) {
    case "image":
      return clipsMove() && clipOf(view.video, view.src);
    case "stack":
      return view.children.some(slideClip);
    default:
      return false;
  }
}

/** The clip a slide plays here, if it is one (its address, as the Clip element has it). */
export function slideVideo(view: View): string | undefined {
  switch (view.type) {
    case "image":
      return clipsMove() && clipOf(view.video, view.src) ? view.video : undefined;
    case "stack":
      for (const c of view.children) {
        const v = slideVideo(c);
        if (v !== undefined) return v;
      }
      return undefined;
    default:
      return undefined;
  }
}

/** How long a slide stays: `every` seconds, and a playing clip at most CLIP_MAX_S (D52). A clip
 * that ends sooner moves the show on when it ends (`clipEnds`); this is the longest it waits. */
export function slideStay(view: View | undefined, every: number): number {
  return view && slideClip(view) && every > 0 ? Math.min(every, CLIP_MAX_S) : every;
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

/** Each picture's shape (width / height), by its address, once it has loaded on this screen. */
const shapes = new Map<string, number>();

/** Remembers a loaded picture's shape. */
export function noteShape(src: string, width: number, height: number) {
  if (width > 0 && height > 0) shapes.set(src, width / height);
}

/** A slide's shape, when it is a picture shown whole whose shape is known: only those are put together
 * with others. One that fills its space by cropping (`fit = "cover"`) needs no company. */
export function slideShape(view: View): number | undefined {
  const crops = (v: View): boolean =>
    v.type === "image" ? v.fit === "cover" : v.type === "stack" && v.children.some(crops);
  const src = slideSrc(view);
  return src === undefined || crops(view) ? undefined : shapes.get(src);
}

/** A slide without its buttons (Hide photo): on a screen that enlarges pictures, they are there. */
export function withoutButtons(view: View): View {
  if (view.type !== "stack") return view;
  return { ...view, children: view.children.filter((c) => c.type !== "button").map(withoutButtons) };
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
      noteShape(src, img.naturalWidth, img.naturalHeight);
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
  shapes.clear();
}

/** The picture show's state and its clock, apart from drawing it. */
export class SlideShow {
  private items: View[];
  private every: number;
  private current: string | undefined;
  private index = 0;
  private previous: string | undefined;
  /** The pictures beside the one showing, and those that were beside the last. */
  private beside: string[] = [];
  private besideWas: string[] = [];
  private room: Room | undefined;
  /** Counts what the show turned to, so a slow answer about an earlier turn is dropped. */
  private turn = 0;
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

  /** How many times the clip showing has started again: a show with nowhere else to go (its only
   * slide, or one that stays put) plays it again rather than hold its last frame. */
  plays = 0;
  /** The plays of the slide fading out, as it was drawn: its fade keeps its key, so a clip that
   * played again isn't mounted afresh (restarting) for the fade. */
  private wasPlays = 0;

  /** The key the slide showing is drawn with: a clip played again is drawn afresh. */
  nowKey(): string | undefined {
    const now = this.shown();
    return now && drawnKey(now.key, this.plays);
  }

  /** The key the slide fading out is drawn with: the one it had while it showed. */
  wasKey(): string | undefined {
    const was = this.fading();
    return was && drawnKey(was.key, this.wasPlays);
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

  /** The slides showing now: the one the show is at, and any beside it. */
  together(): { view: View; key: string }[] {
    const now = this.shown();
    return now ? this.withBeside(now, this.beside) : [];
  }

  /** The slides they fade in over, while they do. */
  togetherWas(): { view: View; key: string }[] {
    const was = this.fading();
    return was ? this.withBeside(was, this.besideWas) : [];
  }

  private withBeside(lead: { view: View; key: string }, keys: string[]) {
    const found = keys
      .filter((k) => k !== lead.key)
      .flatMap((key) => {
        const view = this.items.find((v) => slideKey(v) === key);
        return view ? [{ view, key }] : [];
      });
    return [{ view: lead.view, key: lead.key }, ...found];
  }

  /** The space the show has (undefined: one picture at a time, wherever it is). */
  setRoom(room: Room | undefined) {
    const same = room?.w === this.room?.w && room?.h === this.room?.h && room?.gap === this.room?.gap;
    if (same) return;
    this.room = room;
    void this.fill();
  }

  /** Finds the pictures to go beside the one showing (the room, the list or the picture changed). */
  private async fill() {
    const now = this.shown();
    if (!now) return;
    const turn = ++this.turn;
    const src = slideSrc(now.view);
    if (!this.room || src === undefined || (await this.preload(src)) !== "loaded") return;
    if (turn !== this.turn) return;
    const beside = await this.company(now.view, now.index);
    if (turn !== this.turn) return;
    this.beside = beside;
    this.changed();
  }

  /** The next pictures that fill the room best beside `lead`, loaded: none when it fills it alone. */
  private async company(lead: View, at: number): Promise<string[]> {
    const room = this.room;
    const first = slideShape(lead);
    // A clip plays alone (D52).
    if (!room || first === undefined || slideClip(lead)) return [];
    // Would even the best company help? A picture that nearly fills the room asks for no others.
    if (together(room, [first, first]) === 1 && together(room, [first, 0.75, 0.75]) === 1) return [];
    const items = this.items;
    const ratios = [first];
    const keys = [slideKey(lead)];
    for (let step = 1; step < items.length && ratios.length < MAX_TOGETHER; step++) {
      const next = items[(at + step) % items.length];
      const src = slideSrc(next);
      if (src === undefined || keys.includes(slideKey(next)) || slideClip(next)) continue;
      const ready = await this.preload(src);
      if (ready === "slow") break;
      const shape = ready === "loaded" ? slideShape(next) : undefined;
      if (shape === undefined) continue;
      ratios.push(shape);
      keys.push(slideKey(next));
    }
    return keys.slice(1, together(room, ratios));
  }

  /** The fade is over: only the slide showing is drawn. */
  settle() {
    if (this.previous === undefined) return;
    this.previous = undefined;
    this.wasPlays = 0;
    this.changed();
  }

  /** A new list (or a new pace): the show carries on from the slide showing, and keeps its clock. */
  update(items: View[], every: number) {
    if (items.length > 0) this.index = this.position();
    this.items = items;
    // One of the pictures showing is gone (hidden, say): others may take its place.
    const keys = this.room ? items.map(slideKey) : [];
    if (this.room && [this.current, ...this.beside].some((k) => k !== undefined && !keys.includes(k))) {
      this.beside = this.beside.filter((k) => keys.includes(k));
      if (this.current !== undefined && !keys.includes(this.current)) {
        this.current = items.length > 0 ? slideKey(items[this.position()]) : undefined;
      }
      void this.fill();
    }
    if (every !== this.every) {
      this.every = every;
      if (this.running) this.schedule();
    }
  }

  start() {
    this.running = true;
    clipEnds.addEventListener("ended", this.clipEnded);
    this.schedule();
  }

  stop() {
    this.running = false;
    clipEnds.removeEventListener("ended", this.clipEnded);
    clearTimeout(this.timer);
    this.timer = undefined;
  }

  /** The clip showing is done (it ended, or played its most): the show moves on now, not when the
   * slide's time is up, so a short clip isn't held on its last frame. Only while the show waits on
   * its timer (not mid-move), and only for the clip this show is showing. */
  private clipEnded = (e: Event) => {
    const video = (e as CustomEvent<string>).detail;
    const now = this.shown();
    if (!this.running || !now || slideVideo(now.view) !== video) return;
    // A show that stays put (every 0) has no timer: it plays the clip again.
    if (this.every <= 0) return this.replay();
    if (this.timer === undefined) return;
    clearTimeout(this.timer);
    this.timer = undefined;
    void this.advance();
  };

  /** The clip showing starts again (the show's slide is drawn afresh). */
  private replay() {
    const now = this.shown();
    if (!this.running || !now || !slideClip(now.view)) return;
    this.plays++;
    this.changed();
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
    // A clip showing stays at most CLIP_MAX_S, then the show moves on as for a photo (D52).
    this.timer = setTimeout(() => {
      this.timer = undefined;
      void this.advance();
    }, slideStay(this.shown()?.view, this.every) * 1000);
  }

  /** Moves on to the next slide whose picture loads, skipping ones that can't be loaded. */
  private async advance() {
    const n = this.items.length;
    const from = this.shown();
    const showing = this.together().map((t) => t.key);
    // Past the pictures showing together, not only the first of them.
    const last = Math.max(0, ...showing.map((k) => this.items.findIndex((v) => slideKey(v) === k)).map((i) => (i - (from?.index ?? 0) + n) % n));
    const turn = ++this.turn;
    let moved = false;
    for (let step = 1; from && n > showing.length && step < n && this.running; step++) {
      const next = this.items[(from.index + last + step) % this.items.length];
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
      const found = this.items.findIndex((v) => slideKey(v) === key);
      const beside = found < 0 ? [] : await this.company(this.items[found], found);
      if (!this.running) return;
      if (turn !== this.turn) break; // the list or the room changed meanwhile: next turn
      const at = this.items.findIndex((v) => slideKey(v) === key);
      if (at < 0) break; // gone from the list while it loaded: try again next turn
      this.previous = this.shown()?.key;
      this.besideWas = this.beside;
      this.beside = beside;
      this.current = key;
      this.index = at;
      lastShown.set(this.every, key);
      this.wasPlays = this.plays; // the slide leaving fades under the key it was drawn with
      this.plays = 0;
      this.changed();
      moved = true;
      break;
    }
    // Nowhere else to go (a show of one clip, say): the clip plays again, not frozen on its end.
    if (!moved) this.replay();
    this.schedule();
  }
}

/** A slide's key as drawn: `key`, or `key#n` once its clip has played again n times. */
function drawnKey(key: string, plays: number): string {
  return plays > 0 ? `${key}#${plays}` : key;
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
  // A photo card's room, measured: only there are pictures put together and drawn as tiles.
  const box = useRef<HTMLDivElement>(null);
  const [room, setRoom] = useState<Room | undefined>(undefined);
  const none = items.length === 0;
  useLayoutEffect(() => {
    const el = box.current;
    if (!el || !el.closest(".card-photo")) return;
    const measure = () => {
      const next = { w: el.clientWidth, h: el.clientHeight, gap: parseFloat(getComputedStyle(el).columnGap) || 0 };
      const ok = next.w > 0 && next.h > 0 ? next : undefined;
      s.setRoom(ok);
      setRoom((r) => (r?.w === ok?.w && r?.h === ok?.h && r?.gap === ok?.gap ? r : ok));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [s, none]);
  const now = s.shown();
  const was = s.fading();
  // What this screen shows, for "this picture" (photos.hide): on every change, and none once the
  // show is gone (another scene). Several at once: none, as "this picture" could be any of them,
  // until one is enlarged.
  const report = useContext(Showing);
  const shownNow = s.together();
  const showingSrc = now && shownNow.length === 1 ? slideSrc(now.view) : undefined;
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
  const draw = (slides: { view: View; key: string }[]) =>
    room ? <Tiles room={room} slides={slides} all={items} /> : <ViewNode view={slides[0].view} />;
  return (
    <div class="v-slides" ref={box}>
      {was && (
        <div key={s.wasKey()} class="v-slide v-slide-was">
          {draw(s.togetherWas())}
        </div>
      )}
      <div key={s.nowKey()} class={`v-slide${was ? " v-slide-in" : ""}`}>
        {draw(shownNow)}
      </div>
    </div>
  );
}

/** The pictures showing together, each in its place, whole; a tap on one enlarges it, with the rest
 * of the show to swipe through. */
function Tiles({ room, slides, all }: { room: Room; slides: { view: View; key: string }[]; all: View[] }) {
  const host = useContext(PhotoHost);
  const ratios = slides.map((t) => slideShape(t.view));
  // Shapes not known yet (the first picture still loading), or a cropped one: it has all the room.
  const places = ratios.every((r) => r !== undefined) ? arrange(room, ratios as number[]) : null;
  return (
    <InTile.Provider value={true}>
      {(places ? slides : slides.slice(0, 1)).map((t, i) => {
        const p = places?.[i];
        const alt = pictureAlt(t.view);
        const open = () => {
          const pictures = all.filter((v) => slideSrc(v) !== undefined);
          host?.({ items: pictures, first: Math.max(0, pictures.findIndex((v) => slideKey(v) === t.key)) });
        };
        return (
          <div
            key={t.key}
            class="v-tile"
            style={p ? { left: `${p.x}px`, top: `${p.y}px`, width: `${p.w}px`, height: `${p.h}px` } : undefined}
            {...(host && slideSrc(t.view) !== undefined ? enlarges(alt, open) : {})}
          >
            <ViewNode view={host ? withoutButtons(t.view) : t.view} />
          </div>
        );
      })}
    </InTile.Provider>
  );
}

/** What a slide's picture is called. */
function pictureAlt(view: View): string {
  if (view.type === "image") return view.alt;
  if (view.type === "stack") return view.children.map(pictureAlt).find(Boolean) ?? "";
  return "";
}
