import { useContext, useRef, useState } from "preact/hooks";
import type { ActNote, Stroke, View } from "./types";
import { Act } from "./view";

// The sketch card (D53, ADR 0006): finger strokes on a box of 0 to 1000 both ways, sent one by one as
// they are finished. Colours and widths are indexes into fixed lists (style.css), so nothing a stroke
// holds ever reaches a style.

const BOX = 1000;
/** The server's cap on one stroke's points. */
export const MAX_POINTS = 400;
/** Points closer than this to the last one are left out. */
const APART = 5;
const COLOURS = ["black", "red", "orange", "green", "blue", "purple"];
const WIDTHS = ["thin", "medium", "thick"];

/** Add a point to a stroke unless it is too close to the last; when the stroke is full, every other
 * point goes first, so a long scribble gets coarser rather than cut. */
export function addPoint(p: number[], x: number, y: number): number[] {
  const at = (n: number) => Math.min(BOX, Math.max(0, Math.round(n)));
  const [nx, ny] = [at(x), at(y)];
  const n = p.length;
  if (n && Math.hypot(nx - p[n - 2], ny - p[n - 1]) < APART) return p;
  const kept = n / 2 < MAX_POINTS ? p : p.filter((_, i) => Math.floor(i / 2) % 2 === 0);
  return [...kept, nx, ny];
}

function Line({ s }: { s: Stroke }) {
  if (!(s.c in COLOURS) || !(s.w in WIDTHS)) return null;
  // One point is a dot: a line that ends where it starts, with round ends.
  const p = s.p.length === 2 ? [...s.p, ...s.p] : s.p;
  const points = [];
  for (let i = 0; i + 1 < p.length; i += 2) points.push(`${p[i]},${p[i + 1]}`);
  return <polyline class={`v-ink-${s.c} v-pen-${s.w}`} points={points.join(" ")} vector-effect="non-scaling-stroke" />;
}

export function Sketch({ view }: { view: Extract<View, { type: "sketch" }> }) {
  const act = useContext(Act);
  const [colour, setColour] = useState(0);
  const [width, setWidth] = useState(1);
  const [note, setNote] = useState<ActNote>(null);
  // The line under the finger, and the ones sent whose drawing hasn't come back yet.
  const [live, setLive] = useState<Stroke | null>(null);
  const [sent, setSent] = useState<Stroke[]>([]);
  const drawing = useRef<{ finger: number; stroke: Stroke } | null>(null);
  // One at a time, so the strokes land in the order they were drawn.
  const queue = useRef<Promise<void>>(Promise.resolve());
  const can = !!act && act.enabled && view.draw;

  const place = (e: PointerEvent): [number, number] => {
    const r = (e.currentTarget as Element).getBoundingClientRect();
    return [((e.clientX - r.left) / (r.width || 1)) * BOX, ((e.clientY - r.top) / (r.height || 1)) * BOX];
  };
  const down = (e: PointerEvent) => {
    if (!can || drawing.current || e.button > 0) return;
    e.preventDefault();
    (e.currentTarget as Element).setPointerCapture?.(e.pointerId);
    const stroke = { c: colour, w: width, p: addPoint([], ...place(e)) };
    drawing.current = { finger: e.pointerId, stroke };
    setLive(stroke);
  };
  const move = (e: PointerEvent) => {
    const d = drawing.current;
    if (!d || d.finger !== e.pointerId) return;
    d.stroke = { ...d.stroke, p: addPoint(d.stroke.p, ...place(e)) };
    setLive(d.stroke);
  };
  const up = (e: PointerEvent) => {
    const d = drawing.current;
    if (!d || d.finger !== e.pointerId) return;
    drawing.current = null;
    setLive(null);
    const stroke = d.stroke;
    setSent((s) => [...s, stroke]);
    queue.current = queue.current.then(async () => {
      try {
        setNote((await act?.tap({ intent: "notes.sketch_stroke", params: { sketch: view.id, stroke } })) ?? null);
      } catch {
        setNote({ text: "that didn't work", tone: "warning" });
      }
      setSent((s) => s.filter((x) => x !== stroke));
    });
  };
  const clear = async () => {
    try {
      setNote((await act?.tap({ intent: "notes.sketch_clear", params: { sketch: view.id } })) ?? null);
    } catch {
      setNote({ text: "that didn't work", tone: "warning" });
    }
  };
  const lines = [...view.strokes, ...sent, ...(live ? [live] : [])];
  return (
    <div class="v-sketch">
      <svg
        class={can ? "v-pad v-pad-draw" : "v-pad"}
        viewBox={`0 0 ${BOX} ${BOX}`}
        preserveAspectRatio="none"
        role="img"
        aria-label={can ? "Sketch: draw with a finger" : "Sketch"}
        onPointerDown={down}
        onPointerMove={move}
        onPointerUp={up}
        onPointerCancel={up}
      >
        {lines.map((s, i) => (
          <Line key={i} s={s} />
        ))}
      </svg>
      {act && view.draw && (
        <div class="v-pens">
          {COLOURS.map((name, i) => (
            <button
              type="button"
              key={name}
              class={`v-pen v-ink-${i}${i === colour ? " v-pen-on" : ""}`}
              aria-label={name}
              aria-pressed={i === colour}
              onClick={() => setColour(i)}
            >
              <span class="v-pen-dot" />
            </button>
          ))}
          {WIDTHS.map((name, i) => (
            <button
              type="button"
              key={name}
              class={`v-pen v-tip-${i}${i === width ? " v-pen-on" : ""}`}
              aria-label={name}
              aria-pressed={i === width}
              onClick={() => setWidth(i)}
            >
              <span class="v-pen-dot" />
            </button>
          ))}
          <button type="button" class="v-button v-pen-clear" disabled={!can || !lines.length} onClick={() => void clear()}>
            Clear
          </button>
          {note && <span class={`v-badge v-${note.tone}`}>{note.text}</span>}
        </div>
      )}
    </div>
  );
}
