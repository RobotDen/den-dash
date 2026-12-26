import { useContext, useEffect, useMemo, useRef, useState } from "preact/hooks";
import type { ActRequest, View } from "./types";
import { Act, type OpenPhotos, ViewNode, closesSheet, mediaPath } from "./view";
import { noteUse } from "./rules";

// A picture, enlarged: tapped on a card, it fills the screen. Pinch, double-tap or the buttons zoom;
// a drag moves a zoomed picture; a swipe goes to the next or the one before, or (down) closes.

/** How far a picture zooms in. */
export const MAX_ZOOM = 6;
/** What a double tap, and each press of +, zooms by. */
export const TAP_ZOOM = 2.5;
const STEP_ZOOM = 1.6;
/** How long an enlarged picture stays up untouched. */
export const VIEWER_MS = 2 * 60_000;
/** How often an open viewer says the screen is in use, so no scene rule moves it. */
const IN_USE_EVERY_MS = 20_000;
/** How far a swipe goes, and how little a tap may move, in px. */
const SWIPE = 80;
const TAP_SLOP = 12;
const DOUBLE_TAP_MS = 320;

/** A picture's zoom, and how far it is moved from the middle of the screen, in px. */
export interface Zoom {
  scale: number;
  x: number;
  y: number;
}
export const WHOLE: Zoom = { scale: 1, x: 0, y: 0 };

/** A picture's size on a `w` x `h` screen when it shows whole; the screen's while its own isn't known. */
export function wholeSize(w: number, h: number, ratio: number | undefined): { w: number; h: number } {
  if (!ratio || !(ratio > 0)) return { w, h };
  return ratio > w / h ? { w, h: w / ratio } : { w: h * ratio, h };
}

/** A zoom kept within bounds: between whole and MAX_ZOOM, and never dragged off the screen. */
export function bounded(z: Zoom, w: number, h: number, ratio: number | undefined): Zoom {
  const scale = Math.min(MAX_ZOOM, Math.max(1, z.scale));
  const size = wholeSize(w, h, ratio);
  const mx = Math.max(0, (size.w * scale - w) / 2);
  const my = Math.max(0, (size.h * scale - h) / 2);
  const keep = (v: number, m: number) => Math.min(m, Math.max(-m, v)) || 0;
  return { scale, x: keep(z.x, mx), y: keep(z.y, my) };
}

/** Zoomed by `by` about a point (px from the screen's middle), which stays under the finger. */
export function zoomAbout(z: Zoom, by: number, px: number, py: number): Zoom {
  const scale = Math.min(MAX_ZOOM, Math.max(1, z.scale * by));
  const k = scale / z.scale;
  return { scale, x: px - (px - z.x) * k, y: py - (py - z.y) * k };
}

/** The larger size of a picture, for zooming into (the /media route's `?size=large`). */
export const largeOf = (src: string): string => `${src.split("?")[0]}?size=large`;

/** What a finger's move on a whole picture asks for, once it lifts. */
export function swipe(dx: number, dy: number): "next" | "previous" | "close" | null {
  if (Math.abs(dx) >= SWIPE && Math.abs(dx) > Math.abs(dy)) return dx < 0 ? "next" : "previous";
  if (dy >= SWIPE && dy > Math.abs(dx)) return "close";
  return null;
}

type Kind<T extends View["type"]> = Extract<View, { type: T }>;

/** Every node of one kind in a view, in order. */
export function nodes<T extends View["type"]>(v: View, type: T): Kind<T>[] {
  if (v.type === type) return [v as Kind<T>];
  if (v.type === "stack") return v.children.flatMap((c) => nodes(c, type));
  if (v.type === "list" || v.type === "slides") return v.items.flatMap((c) => nodes(c, type));
  return [];
}

/** The enlarged picture over the screen. `onClose` says whether a person closed it (or its time ran out). */
export function PhotoViewer({
  photos,
  onClose,
  onShow,
}: {
  photos: OpenPhotos;
  onClose: (byHand: boolean) => void;
  /** Which picture is up, by its address, whenever it changes. */
  onShow?: (src: string) => void;
}) {
  const [at, setAt] = useState(photos.first);
  const n = photos.items.length;
  const item = photos.items[at];
  const image = item ? nodes(item, "image")[0] : undefined;
  const words = item ? nodes(item, "text").map((t) => t.text) : [];
  const buttons = item ? nodes(item, "button") : [];
  const src = image && mediaPath(image.src) ? image.src : undefined;

  const root = useRef<HTMLDivElement>(null);
  const img = useRef<HTMLImageElement>(null);
  const zoom = useRef<Zoom>(WHOLE);
  const [zoomed, setZoomed] = useState(false);
  const [used, setUsed] = useState(0);
  // The larger size, once it has loaded: a zoomed picture asks for it, and one without it stays as it is.
  const [large, setLarge] = useState<{ of: string; src: string } | null>(null);

  const draw = (z: Zoom, held = false) => {
    const box = root.current;
    const el = img.current;
    if (!box || !el) return;
    const ratio = el.naturalWidth && el.naturalHeight ? el.naturalWidth / el.naturalHeight : undefined;
    // A whole picture being swiped follows the finger; anything else stays within bounds.
    zoom.current = held ? z : bounded(z, box.clientWidth, box.clientHeight, ratio);
    const c = zoom.current;
    el.style.transform = `translate(${c.x}px, ${c.y}px) scale(${c.scale})`;
    setZoomed(c.scale > 1.01);
  };
  // Which side the next picture comes in from.
  const way = useRef("");
  const go = (by: number) => {
    if (n < 2) return;
    way.current = by > 0 ? "dd-from-right" : "dd-from-left";
    setAt((i) => (i + by + n) % n);
  };

  // Each picture starts whole.
  useEffect(() => {
    draw(WHOLE);
    if (src) onShow?.(src);
  }, [src]);
  useEffect(() => {
    if (!zoomed || !src || large?.of === src) return;
    const next = new Image();
    let gone = false;
    next.onload = () => !gone && setLarge({ of: src, src: next.src });
    next.src = largeOf(src);
    return () => {
      gone = true;
    };
  }, [zoomed, src]);
  useEffect(() => {
    root.current?.focus();
    noteUse();
    const t = setInterval(noteUse, IN_USE_EVERY_MS);
    return () => clearInterval(t);
  }, []);
  useEffect(() => {
    const t = setTimeout(() => onClose(false), VIEWER_MS);
    return () => clearTimeout(t);
  }, [used, at]);

  // Fingers down, by pointer id, and where a one-finger move began.
  const fingers = useRef(new Map<number, { x: number; y: number }>());
  const from = useRef<{ x: number; y: number; z: Zoom; moved: boolean; pinched: boolean } | null>(null);
  const lastTap = useRef<{ when: number; x: number; y: number } | null>(null);
  const middle = (x: number, y: number) => {
    const r = root.current!.getBoundingClientRect();
    return { x: x - r.left - r.width / 2, y: y - r.top - r.height / 2 };
  };
  const onDown = (e: PointerEvent) => {
    setUsed((u) => u + 1);
    (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
    fingers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    const first = fingers.current.size === 1;
    from.current = {
      x: e.clientX,
      y: e.clientY,
      z: zoom.current,
      moved: !first,
      pinched: !first,
    };
  };
  const onMove = (e: PointerEvent) => {
    const was = fingers.current.get(e.pointerId);
    const f = from.current;
    if (!was || !f) return;
    const now = { x: e.clientX, y: e.clientY };
    if (fingers.current.size === 2) {
      const other = [...fingers.current].find(([id]) => id !== e.pointerId)![1];
      const d0 = Math.hypot(was.x - other.x, was.y - other.y);
      const d1 = Math.hypot(now.x - other.x, now.y - other.y);
      const c = middle((now.x + other.x) / 2, (now.y + other.y) / 2);
      const z = zoomAbout(zoom.current, d0 > 0 ? d1 / d0 : 1, c.x, c.y);
      draw({ ...z, x: z.x + (now.x - was.x) / 2, y: z.y + (now.y - was.y) / 2 });
    } else if (!f.pinched) {
      const dx = now.x - f.x;
      const dy = now.y - f.y;
      if (Math.hypot(dx, dy) > TAP_SLOP) f.moved = true;
      if (f.z.scale > 1) draw({ ...f.z, x: f.z.x + dx, y: f.z.y + dy });
      else if (f.moved) draw({ scale: 1, x: dx, y: Math.max(0, dy) }, true);
    }
    fingers.current.set(e.pointerId, now);
  };
  const onUp = (e: PointerEvent) => {
    const f = from.current;
    if (!fingers.current.delete(e.pointerId) || !f) return;
    if (fingers.current.size > 0) return;
    from.current = null;
    draw(zoom.current);
    if (e.type === "pointercancel" || f.pinched) return;
    if (f.moved) {
      if (f.z.scale > 1) return;
      const s = swipe(e.clientX - f.x, e.clientY - f.y);
      if (s === "close") onClose(true);
      else if (s) go(s === "next" ? 1 : -1);
      return;
    }
    const last = lastTap.current;
    const now = Date.now();
    if (last && now - last.when < DOUBLE_TAP_MS && Math.hypot(e.clientX - last.x, e.clientY - last.y) < 40) {
      lastTap.current = null;
      const c = middle(e.clientX, e.clientY);
      draw(zoom.current.scale > 1.01 ? WHOLE : zoomAbout(zoom.current, TAP_ZOOM, c.x, c.y));
    } else {
      lastTap.current = { when: now, x: e.clientX, y: e.clientY };
    }
  };
  const by = (k: number) => {
    setUsed((u) => u + 1);
    draw(zoomAbout(zoom.current, k, 0, 0));
  };
  const onKey = (e: KeyboardEvent) => {
    setUsed((u) => u + 1);
    if (e.key === "Escape") onClose(true);
    else if (e.key === "ArrowRight") go(1);
    else if (e.key === "ArrowLeft") go(-1);
    else if (e.key === "+" || e.key === "=") by(STEP_ZOOM);
    else if (e.key === "-") by(1 / STEP_ZOOM);
    else return;
    e.preventDefault();
    e.stopPropagation();
  };

  // A button here (Hide photo) that worked closes the viewer: that picture is gone from the cards.
  const outer = useContext(Act);
  const act = useMemo(
    () =>
      outer && {
        enabled: outer.enabled,
        tap: async (req: ActRequest) => {
          const note = await outer.tap(req);
          if (closesSheet(note)) onClose(true);
          return note;
        },
      },
    [outer, onClose],
  );

  if (!src) return null;
  return (
    <div
      class="dd-viewer"
      ref={root}
      role="dialog"
      aria-modal="true"
      aria-label={image!.alt}
      tabIndex={-1}
      onKeyDown={onKey}
    >
      <div
        class="dd-viewer-stage"
        onPointerDown={onDown}
        onPointerMove={onMove}
        onPointerUp={onUp}
        onPointerCancel={onUp}
        onWheel={(e) => {
          const c = middle(e.clientX, e.clientY);
          setUsed((u) => u + 1);
          draw(zoomAbout(zoom.current, e.deltaY < 0 ? 1.2 : 1 / 1.2, c.x, c.y));
        }}
      >
        <img key={src} ref={img} class={way.current} src={large?.of === src ? large.src : src} alt={image!.alt} draggable={false} />
      </div>
      {n > 1 && !zoomed && (
        <>
          <button type="button" class="dd-viewer-button dd-viewer-previous" aria-label="Previous picture" onClick={() => go(-1)}>
            ‹
          </button>
          <button type="button" class="dd-viewer-button dd-viewer-next" aria-label="Next picture" onClick={() => go(1)}>
            ›
          </button>
        </>
      )}
      <div class="dd-viewer-bar">
        <button type="button" class="dd-viewer-button" aria-label="Zoom out" disabled={!zoomed} onClick={() => by(1 / STEP_ZOOM)}>
          −
        </button>
        <button type="button" class="dd-viewer-button" aria-label="Zoom in" onClick={() => by(STEP_ZOOM)}>
          +
        </button>
        <Act.Provider value={act}>
          {buttons.map((b, i) => (
            <ViewNode key={`${src}-${i}`} view={b} />
          ))}
        </Act.Provider>
        <button type="button" class="dd-viewer-button dd-viewer-close" onClick={() => onClose(true)}>
          Close
        </button>
      </div>
      {words.length > 0 && !zoomed && <p class="dd-viewer-words">{words.join(" · ")}</p>}
    </div>
  );
}
