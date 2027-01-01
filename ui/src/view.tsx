import { createContext } from "preact";
import { useContext, useEffect, useMemo, useRef, useState } from "preact/hooks";
import type { ActNote, ActRequest, ConfirmOffer, PlanRoom, UndoOffer, View } from "./types";
import { FitList } from "./fit";
import { Chat } from "./chat";
import { Slides } from "./slides";
import { Sketch } from "./sketch";
import { Icon } from "./icons";
import { useLeaving } from "./motion";
import { Clip, clipOf, clipsMove } from "./clip";

// One widget per view-tree node (D13, D42). Every string is rendered as text, never as markup,
// and class names come from this file only, so a card's data cannot inject anything.

export function ViewNode({ view }: { view: View }) {
  switch (view.type) {
    case "stack":
      if (view.sheet) return <SheetStack view={view} />;
      return (
        <div class={`v-stack v-${view.direction === "row" ? "row" : "column"}`}>
          {view.children.slice(0, together(view)).map((child, i) => (
            <ViewNode key={i} view={child} />
          ))}
          {together(view) < view.children.length && (
            <span class="v-acts">
              {view.children.slice(together(view)).map((child, i) => (
                <ViewNode key={i} view={child} />
              ))}
            </span>
          )}
        </div>
      );
    case "text":
      return <p class={`v-text v-${textStyle(view.style)}`}>{view.text}</p>;
    case "badge":
      return <span class={`v-badge v-${tone(view.tone)}`}>{view.text}</span>;
    case "icon":
      return <Icon name={view.name} />;
    case "countdown":
      return <Countdown until={view.until} leftMs={view.left_ms} chime={view.chime} />;
    case "chime":
      // Played by the screen when the key appears between two refreshes (chimesToPlay), not here.
      return null;
    case "chat":
      return <Chat name={view.name} binding={view.binding} />;
    case "button":
      return <ActButton view={view} />;
    case "slider":
      return <ActSlider view={view} />;
    case "entry":
      return <ActEntry view={view} />;
    case "choose":
      return <ChooseButton view={view} />;
    case "image":
      // Only the portal's own media route, whatever the server sent (the page's policy allows
      // nothing else either).
      if (!mediaPath(view.src)) return null;
      // A clip (D52) plays over its still where the screen lets things move; else the still.
      if (clipOf(view.video, view.src) && clipsMove()) {
        return <Clip key={view.video} src={view.src} video={view.video as string} alt={view.alt} fit={view.fit} />;
      }
      return <Picture key={view.src} src={view.src} alt={view.alt} fit={view.fit} />;
    case "list":
      return (
        <FitList
          keys={rowKeys(view.items)}
          items={view.items.map((item, i) => (
            <ViewNode key={i} view={item} />
          ))}
        />
      );
    case "slides":
      return <Slides every={view.every_secs} items={view.items} />;
    case "plan":
      return <FloorPlan view={view} />;
    case "sketch":
      return <Sketch view={view} />;
    default:
      // A widget this build doesn't know yet (from a newer server or pack): draw nothing
      // rather than fail the whole card.
      return null;
  }
}

/** Where the buttons that end a row begin (Pause and Cancel after a timer's words): they are drawn as one
 * group, so that they stay together when they don't fit beside the words. The row's length when there are
 * none to keep together. */
function together(v: Extract<View, { type: "stack" }>): number {
  const n = v.children.length;
  if (v.direction !== "row") return n;
  let i = n;
  while (i > 0 && v.children[i - 1].type === "button") i--;
  return i > 0 && n - i > 1 ? i : n;
}

/** What a row is about: what its first button acts on, or else its first words. */
function rowName(v: View): string | null {
  const find = (v: View, pick: (v: View) => string | null): string | null => {
    const own = pick(v);
    if (own !== null) return own;
    if (v.type !== "stack") return null;
    for (const c of v.children) {
      const found = find(c, pick);
      if (found !== null) return found;
    }
    return null;
  };
  return (
    find(v, (n) => (n.type === "button" && n.params && Object.keys(n.params).length ? JSON.stringify(n.params) : null)) ??
    find(v, (n) => (n.type === "text" && n.style !== "caption" ? n.text : null))
  );
}

/** A name for each row of a list, no two the same: a row keeps its own while others come and go, so it
 * can glide to its new place. */
export function rowKeys(items: View[]): string[] {
  const seen = new Map<string, number>();
  return items.map((v) => {
    const name = rowName(v) ?? "";
    const n = seen.get(name) ?? 0;
    seen.set(name, n + 1);
    return `${name}#${n}`;
  });
}

/** Pictures to enlarge: what each card showed of them (a slide, or the picture alone), and which first. */
export interface OpenPhotos {
  items: View[];
  first: number;
}

/** Where a tapped picture opens, over the screen ([`PhotoViewer`]). Null where nothing can enlarge one
 * (a string render, a test): pictures aren't buttons there. */
export const PhotoHost = createContext<((photos: OpenPhotos) => void) | null>(null);

/** Set inside a photo card's tile, which is itself the button that enlarges its picture. */
export const InTile = createContext(false);

/** What makes an element enlarge a picture when tapped: a button, marked so that a touch on it isn't
 * taken as a touch that only brings the board back (rules.ts). */
export function enlarges(alt: string, open: () => void) {
  return {
    role: "button" as const,
    tabIndex: 0,
    "aria-label": `Enlarge: ${alt}`,
    "data-dd-photo": "",
    onClick: open,
    onKeyDown: (e: KeyboardEvent) => {
      if (e.key !== "Enter" && e.key !== " ") return;
      e.preventDefault();
      open();
    },
  };
}

/** How long an open sheet stays up untouched. */
export const SHEET_MS = 30_000;

/** Whether a tap in a sheet closes it: one that worked does; a refusal stays, saying why. */
export function closesSheet(note: ActNote): boolean {
  return !note || note.tone !== "warning";
}

/** Where a sheet opens: the display keeps one, over its grid, so a card's size and clipping don't
 * cut it short. Null where nothing can open one (a string render, a test). */
export const SheetHost = createContext<((views: View[] | null) => void) | null>(null);

/** A stack with `sheet` (a person's chores on a small chores card, D64): its first child shows, as one
 * large target; a tap opens the others in the display's sheet ([`SheetLayer`]). */
function SheetStack({ view }: { view: Extract<View, { type: "stack" }> }) {
  const host = useContext(SheetHost);
  const [summary, ...rest] = view.children;
  if (!summary) return null;
  const open = () => host?.(rest);
  return (
    <div
      class="v-stack v-column v-sheet-opener"
      role="button"
      tabIndex={0}
      aria-haspopup="dialog"
      onClick={open}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          open();
        }
      }}
    >
      <ViewNode view={summary} />
    </div>
  );
}

/** The display's sheet, when a stack has opened one: its rows over the screen, with Close. It closes
 * after a tap in it that worked (a tick, whose Undo shows on the screen as for any tick), after 30
 * seconds, or on Close or a tap beside it; a refused tap keeps it open, saying why, as any button does. */
export function SheetLayer({ views: open, onClose }: { views: View[] | null; onClose: () => void }) {
  const { shown: views, leaving } = useLeaving(open);
  const outer = useContext(Act);
  // Each touch or letter typed starts its 30 seconds again.
  const [used, setUsed] = useState(0);
  const use = () => setUsed((n) => n + 1);
  useEffect(() => {
    if (!views) return;
    const t = setTimeout(onClose, SHEET_MS);
    return () => clearTimeout(t);
  }, [views, used]);
  // A sheet's own choices (who a note is for), new each time it opens.
  const [chosen, setChosen] = useState<Record<string, string>>({});
  useEffect(() => setChosen({}), [views]);
  const choices = {
    get: (name: string) => chosen[name],
    set: (name: string, value: string) => setChosen((c) => ({ ...c, [name]: value })),
  };
  const inSheet = useMemo(
    () =>
      outer && {
        enabled: outer.enabled,
        tap: async (req: ActRequest) => {
          const note = await outer.tap(req);
          if (closesSheet(note)) onClose();
          return note;
        },
      },
    [outer, onClose],
  );
  if (!views) return null;
  return (
    <div class={leaving ? "dd-sheet-backdrop dd-leaving" : "dd-sheet-backdrop"} onClick={(e) => e.target === e.currentTarget && onClose()}>
      <div class="dd-sheet v-stack v-column" role="dialog" aria-modal="true" onPointerDown={use} onInput={use}>
        <CardChoices.Provider value={choices}>
        <Act.Provider value={inSheet}>
          {views.map((child, i) => (
            <ViewNode key={i} view={child} />
          ))}
        </Act.Provider>
        </CardChoices.Provider>
        <button type="button" class="v-button dd-sheet-close" onClick={onClose}>
          Close
        </button>
      </div>
    </div>
  );
}

/** How a button asks, and whether it can now: `enabled` is false in the admin's preview. A locked
 * screen's buttons stay enabled (D59): the tap itself opens the PIN pad when it needs one. Null where there is no screen at all. */
export const Act = createContext<{
  tap: (req: ActRequest) => Promise<ActNote>;
  enabled: boolean;
} | null>(null);

/** A slider (a light's brightness): moves freely, and asks for its intent with the value when let go,
 * once at a time, saying why when it was refused. A new value from the server moves it there. */
function ActSlider({ view }: { view: Extract<View, { type: "slider" }> }) {
  const act = useContext(Act);
  const [value, setValue] = useState(view.value);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<ActNote>(null);
  useEffect(() => setValue(view.value), [view.value]);
  if (!act) return null;
  const send = async (v: number) => {
    if (busy || !act.enabled || v === view.value) return;
    setBusy(true);
    try {
      setNote(
        await act.tap({
          intent: view.intent,
          binding: view.binding,
          params: { ...(view.params ?? {}), [view.param]: v },
        }),
      );
    } catch {
      setNote({ text: "that didn't work", tone: "warning" });
    } finally {
      setBusy(false);
    }
  };
  return (
    <span class="v-act v-slider">
      <input
        type="range"
        min={0}
        max={100}
        step={view.step}
        value={value}
        style={{ "--v": `${value}%` }}
        aria-label={view.label}
        disabled={busy || !act.enabled}
        onInput={(e) => setValue(Number((e.target as HTMLInputElement).value))}
        onChange={(e) => void send(Number((e.target as HTMLInputElement).value))}
      />
      <span class="v-slider-value">{value}%</span>
      {note && <span class={`v-badge v-${tone(note.tone)}`}>{note.text}</span>}
    </span>
  );
}

/** A card's on-screen choices on this screen (which speaker to play on), by name. Each card has its
 * own; they last until the scene changes. Null outside a card. */
export const CardChoices = createContext<{
  get: (name: string) => string | undefined;
  set: (name: string, value: string) => void;
} | null>(null);

/** A button's parameters with the card's choices in: a parameter its `choose` names takes the
 * choice once one is made, else keeps its own value. */
export function withChoices(
  params: Record<string, string | number>,
  choose: Record<string, string> | undefined,
  get: (name: string) => string | undefined,
): Record<string, string | number> {
  const out = { ...params };
  for (const [param, name] of Object.entries(choose ?? {})) {
    const v = get(name);
    if (v !== undefined) out[param] = v;
  }
  return out;
}

/** One option of a card's on-screen choice: pressed while it is the choice (or, before one is made,
 * the initial one). Asks nothing of the server. */
function ChooseButton({ view }: { view: Extract<View, { type: "choose" }> }) {
  const choices = useContext(CardChoices);
  const now = choices?.get(view.name) ?? view.initial;
  const on = now === view.value;
  return (
    <button
      type="button"
      class={on ? "v-choose v-choose-on" : "v-choose"}
      aria-pressed={on}
      onClick={() => choices?.set(view.name, view.value)}
    >
      {view.text}
    </button>
  );
}

/** A text field and its button (an item for the groceries): asks for the intent with what was typed,
 * once at a time; empties the field when it was done, and says why when it was refused. */
function ActEntry({ view }: { view: Extract<View, { type: "entry" }> }) {
  const act = useContext(Act);
  const choices = useContext(CardChoices);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<ActNote>(null);
  if (!act) return null;
  const submit = async (e: Event) => {
    e.preventDefault();
    const t = text.trim();
    if (busy || !act.enabled || !t) return;
    setBusy(true);
    try {
      const n = await act.tap({
        intent: view.intent,
        binding: view.binding,
        params: { ...withChoices(view.params ?? {}, view.choose, (n) => choices?.get(n)), [view.param]: t },
      });
      setNote(n);
      if (!n || n.tone !== "warning") setText("");
    } catch {
      setNote({ text: "that didn't work", tone: "warning" });
    } finally {
      setBusy(false);
    }
  };
  return (
    <form class="v-act v-entry" onSubmit={submit}>
      <input
        type="text"
        maxLength={view.intent === "notes.write" ? 280 : 200}
        value={text}
        aria-label={view.label}
        placeholder={view.placeholder}
        disabled={!act.enabled}
        onInput={(e) => setText((e.target as HTMLInputElement).value)}
      />
      <button type="submit" class="v-button" disabled={busy || !act.enabled || !text.trim()}>
        {view.button}
      </button>
      {note && <span class={`v-badge v-${tone(note.tone)}`}>{note.text}</span>}
    </form>
  );
}

/** A button (D13): asks for its intent, once at a time, and says why when it was refused. */
function ActButton({ view }: { view: Extract<View, { type: "button" }> }) {
  const act = useContext(Act);
  const choices = useContext(CardChoices);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<ActNote>(null);
  if (!act) return null;
  const tap = async () => {
    if (busy || !act.enabled) return;
    setBusy(true);
    try {
      const params = withChoices(view.params ?? {}, view.choose, (n) => choices?.get(n));
      setNote(await act.tap({ intent: view.intent, binding: view.binding, params }));
    } catch {
      setNote({ text: "that didn't work", tone: "warning" });
    } finally {
      setBusy(false);
    }
  };
  return (
    <span class="v-act">
      <button type="button" class="v-button" disabled={busy || !act.enabled} onClick={tap}>
        {view.text}
      </button>
      {note && <span class={`v-badge v-${tone(note.tone)}`}>{note.text}</span>}
    </span>
  );
}

/** A room's shape in plan units, and the point its name sits at: a rectangle's centre, a polygon's
 * centroid (its vertices' mean when it has no area). Null when the server sent no usable shape. */
export function roomShape(room: PlanRoom): { rect?: [number, number, number, number]; points?: string; centre: [number, number] } | null {
  const ok = (n: unknown): n is number => typeof n === "number" && Number.isFinite(n);
  if (room.rect && room.rect.length === 4 && room.rect.every(ok)) {
    const [x, y, w, h] = room.rect;
    return { rect: room.rect, centre: [x + w / 2, y + h / 2] };
  }
  const pts = (room.points ?? []).filter((p) => Array.isArray(p) && ok(p[0]) && ok(p[1]));
  if (pts.length < 3) return null;
  let a = 0;
  let cx = 0;
  let cy = 0;
  pts.forEach(([x0, y0], i) => {
    const [x1, y1] = pts[(i + 1) % pts.length];
    const c = x0 * y1 - x1 * y0;
    a += c;
    cx += (x0 + x1) * c;
    cy += (y0 + y1) * c;
  });
  const centre: [number, number] =
    Math.abs(a) > 1e-9
      ? [cx / (3 * a), cy / (3 * a)]
      : [pts.reduce((s, p) => s + p[0], 0) / pts.length, pts.reduce((s, p) => s + p[1], 0) / pts.length];
  return { points: pts.map((p) => `${p[0]},${p[1]}`).join(" "), centre };
}

/** A floor plan (D58): each room to scale, filled when a light in it is on, a dot where there is
 * motion (never who), the display's own room outlined. A room with lights is a button: a tap asks
 * for its intent once per light (on, or the lit ones off), as the display; disabled while the screen
 * is locked, and not a button at all without a screen or where the display may not act. */
function FloorPlan({ view }: { view: Extract<View, { type: "plan" }> }) {
  const act = useContext(Act);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<ActNote>(null);
  const { width: w, height: h } = view;
  if (!(w > 0 && h > 0) || !Array.isArray(view.rooms)) return null;
  const size = Math.round(Math.min(w, h) * 6) / 100;
  const tap = async (room: PlanRoom) => {
    if (!act || !act.enabled || busy || !room.intent || !room.lights?.length) return;
    setBusy(true);
    try {
      let n: ActNote = null;
      for (const light of room.lights) {
        n = await act.tap({ intent: room.intent, binding: view.binding, params: { light } });
        if (n?.tone === "warning") break;
      }
      setNote(n);
    } catch {
      setNote({ text: "that didn't work", tone: "warning" });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="v-plan">
      <svg viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="xMidYMid meet" role="group" aria-label="Floor plan">
        {view.rooms.map((room, i) => {
          const shape = roomShape(room);
          if (!shape) return null;
          const button = !!(act && room.intent && room.lights?.length);
          const disabled = button && (busy || !act?.enabled);
          const state = [room.lit ? "lights on" : "lights off", room.motion ? "motion" : "", room.here ? "this display's room" : ""]
            .filter(Boolean)
            .join(", ");
          const cls = ["v-plan-room", room.lit && "v-plan-lit", room.here && "v-plan-here", button && "v-plan-button"]
            .filter(Boolean)
            .join(" ");
          const body = shape.rect ? (
            <rect x={shape.rect[0]} y={shape.rect[1]} width={shape.rect[2]} height={shape.rect[3]} />
          ) : (
            <polygon points={shape.points} />
          );
          const [x, y] = shape.centre;
          return (
            <g
              key={i}
              class={cls}
              role={button ? "button" : "img"}
              tabIndex={button && !disabled ? 0 : undefined}
              aria-label={`${room.name}: ${state}`}
              aria-pressed={button ? room.lit : undefined}
              aria-disabled={disabled ? true : undefined}
              onClick={button ? () => void tap(room) : undefined}
              onKeyDown={
                button
                  ? (e: KeyboardEvent) => {
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        void tap(room);
                      }
                    }
                  : undefined
              }
            >
              {body}
              <text x={x} y={y} font-size={size} text-anchor="middle" dominant-baseline="middle">
                {room.name}
              </text>
              {room.motion && <circle class="v-plan-motion" cx={x} cy={y + size * 1.3} r={size * 0.4} />}
            </g>
          );
        })}
      </svg>
      {note && <span class={`v-badge v-${tone(note.tone)}`}>{note.text}</span>}
    </div>
  );
}

/** What the server's answer to a tap says, to show beside the button (POST .../intents). */
export function actNote(status: number, body: unknown): ActNote {
  if (status === 200) return null;
  if (status === 202) return { text: "waiting for an adult", tone: "accent" };
  if (status === 401) return { text: "this screen is not paired", tone: "warning" };
  const b = (body ?? {}) as { reason?: unknown; error?: unknown };
  const text = typeof b.reason === "string" ? b.reason : typeof b.error === "string" ? b.error : "that didn't work";
  return { text, tone: "warning" };
}

/** The confirmation a tap's answer offers (D59), if it is well formed. */
export function confirmOffer(body: unknown): ConfirmOffer | null {
  const c = (body as { confirm?: unknown } | null)?.confirm as Partial<ConfirmOffer> | undefined;
  if (!c || typeof c.id !== "string" || typeof c.words !== "string" || typeof c.digest !== "string") return null;
  return {
    id: c.id,
    words: c.words,
    digest: c.digest,
    expires_at: typeof c.expires_at === "number" ? c.expires_at : 0,
    pin: c.pin === true,
  };
}

/** Whether a tap's refusal says the screen must be unlocked first (D59: nothing until the PIN). */
export function needsUnlock(status: number, body: unknown): boolean {
  return status === 403 && (body as { unlock?: unknown } | null)?.unlock === true;
}

/** The undo a tick's answer offers, if it is well formed. */
export function undoOffer(body: unknown): UndoOffer | null {
  const u = (body as { undo?: unknown } | null)?.undo as Partial<UndoOffer> | undefined;
  if (!u || typeof u.intent !== "string" || typeof u.params !== "object" || u.params === null) return null;
  const params: Record<string, string> = {};
  for (const [k, v] of Object.entries(u.params)) {
    if (typeof v !== "string") return null;
    params[k] = v;
  }
  const seconds = typeof u.seconds === "number" && Number.isFinite(u.seconds) ? Math.min(Math.max(u.seconds, 0), 60) : 0;
  if (seconds === 0) return null;
  return {
    intent: u.intent,
    binding: typeof u.binding === "string" ? u.binding : null,
    params,
    label: typeof u.label === "string" ? u.label : null,
    seconds,
  };
}

function textStyle(s: string): string {
  // A list's empty line is a caption a theme may rename or decorate (format 1).
  if (s === "empty") return "caption v-empty";
  return s === "display" || s === "title" || s === "caption" ? s : "body";
}

function tone(t: string): string {
  return t === "accent" || t === "warning" ? t : "neutral";
}

/** A path on the portal's media route: /media/..., nothing that could leave the portal. */
export function mediaPath(src: string): boolean {
  return MEDIA_PATH.test(src);
}

/** The /media route's exact shape: `/media/<binding>/<id>`, at most `?size=<size>`. Nothing
 * encoded, no dot segment and no other query can get through. Same rule as the server's
 * `is_media_path`. */
const MEDIA_PATH =
  /^\/media\/[a-z0-9][a-z0-9-]{0,63}\/[A-Za-z0-9_-]{1,100}(\?size=[a-z0-9_-]{1,32})?$/;

/** The chime keys in a set of card views, in order. */
export function chimeKeys(views: (View | null)[]): string[] {
  const out: string[] = [];
  const walk = (v: View) => {
    if (v.type === "chime") out.push(v.key);
    else if (v.type === "stack") v.children.forEach(walk);
    else if (v.type === "list") v.items.forEach(walk);
  };
  views.forEach((v) => v && walk(v));
  return out;
}

/**
 * Which chimes to play after a refresh: the keys that weren't there the refresh before. Nothing on
 * the first load (a timer that was already done, or one a provider reports as done while idle,
 * stays quiet), and a key that went away (the timer started again) plays again when it comes back.
 */
export function chimesToPlay(before: Set<string> | null, now: string[]): string[] {
  if (before === null) return [];
  return [...new Set(now)].filter((k) => !before.has(k));
}

/** How long after a countdown chimed on time the same key's chime at a refresh is left out (the
 * server says "done" at its next read, up to a poll later). */
export const ON_TIME_CHIME_MS = 5 * 60_000;

/** How long after an on-time chime a refresh that no longer shows its key (the timer runs again,
 * or is gone) may still be the server catching up, rather than a new run. */
export const CHIME_CATCH_UP_MS = 60_000;

/** One on-time chime: when it played, and for which end (one run of the timer). */
export type OnTimeChime = { playedAt: number; until: string };

/** The chimes countdowns played on time, by key. */
const chimedOnTime = new Map<string, OnTimeChime>();

/** Whether `key`'s chime already played on time, at a countdown's zero, in `log` (the page's own
 * by default), within ON_TIME_CHIME_MS of `now`: the refresh that brings "done" doesn't play it
 * again. */
export function chimedRecently(key: string, now: number, log: Map<string, OnTimeChime> = chimedOnTime): boolean {
  const c = log.get(key);
  return c !== undefined && now - c.playedAt < ON_TIME_CHIME_MS;
}

/** A countdown to `until` reached zero: play `key`'s chime now, once for that end, and remember
 * it. A timer run again (the same key, a new end) chimes again. Returns whether it played. */
export function chimeOnTime(
  key: string,
  until: string,
  now: number,
  log: Map<string, OnTimeChime> = chimedOnTime,
  play = playTimerChime,
): boolean {
  for (const [k, c] of log) if (now - c.playedAt >= ON_TIME_CHIME_MS) log.delete(k);
  if (log.get(key)?.until === until) return false;
  log.set(key, { playedAt: now, until });
  play();
  return true;
}

/** A refresh no longer shows `key`s that chimed on time a while ago: that run is over (the timer
 * runs again, or is gone), so its next "done" chimes as usual. A key that chimed in the last
 * CHIME_CATCH_UP_MS is kept: the server may not say "done" yet. */
export function forgetEndedChimes(present: Set<string>, now: number, log: Map<string, OnTimeChime> = chimedOnTime) {
  for (const [k, c] of log) if (!present.has(k) && now - c.playedAt >= CHIME_CATCH_UP_MS) log.delete(k);
}

/** What a countdown shows `ms` before its end: "4:05", "1:02:03", or null at zero (done). Whole
 * seconds, rounded up, so it shows "0:01" until the very end. */
export function remainingText(ms: number): string | null {
  const s = Math.ceil(ms / 1000);
  if (!(s > 0)) return null;
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const two = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${two(m)}:${two(s % 60)}` : `${m}:${two(s % 60)}`;
}

/** When a countdown ends by this screen's clock: from how long the server said was left when the
 * card came (`leftMs`, at `receivedAt`), so a screen whose clock is off still counts right; else
 * `until` by this screen's own clock. NaN when neither is usable. */
export function countdownEnd(until: string, leftMs: number | undefined, receivedAt: number): number {
  return typeof leftMs === "number" && Number.isFinite(leftMs) ? receivedAt + leftMs : Date.parse(until);
}

/** A running timer counting down, second by second. At zero it says "done" and plays its chime
 * then, on time, if this screen saw it running (a timer that ended before the page loaded stays
 * quiet, as a chime does on the first load). */
function Countdown({ until, leftMs, chime }: { until: string; leftMs?: number; chime?: string }) {
  // Worked out when the card's data comes (each read), not on every tick.
  const end = useMemo(() => countdownEnd(until, leftMs, Date.now()), [until, leftMs]);
  const [now, setNow] = useState(() => Date.now());
  const sawRunning = useRef(false);
  useEffect(() => {
    if (!Number.isFinite(end)) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = () => {
      const t = Date.now();
      setNow(t);
      if (t < end) {
        sawRunning.current = true;
        // On the next whole second of what is left, so the last one ends exactly at zero.
        const left = end - t;
        timer = setTimeout(tick, Math.max(20, left % 1000 || 1000));
      } else if (chime && sawRunning.current) {
        chimeOnTime(chime, until, t);
      }
    };
    tick();
    return () => clearTimeout(timer);
  }, [end, chime]);
  if (!Number.isFinite(end)) return null;
  const text = remainingText(end - now);
  return text ? (
    <span class="v-countdown" role="timer">
      {text}
    </span>
  ) : (
    <span class="v-badge v-warning">done</span>
  );
}

/**
 * Play a short two-note tone, made with WebAudio, so there is no sound file to fetch. A browser that
 * blocks sound until someone touches the page plays nothing: a kiosk needs sound allowed without a
 * gesture (docs/displays.md).
 */
export function playChime(): void {
  if (typeof window === "undefined") return;
  const Ctx = window.AudioContext;
  if (!Ctx) return;
  try {
    const ctx = new Ctx();
    const now = ctx.currentTime;
    [880, 660].forEach((freq, i) => {
      const osc = ctx.createOscillator();
      const gain = ctx.createGain();
      osc.frequency.value = freq;
      const start = now + i * 0.35;
      gain.gain.setValueAtTime(0.0001, start);
      gain.gain.exponentialRampToValueAtTime(0.3, start + 0.02);
      gain.gain.exponentialRampToValueAtTime(0.0001, start + 0.3);
      osc.connect(gain).connect(ctx.destination);
      osc.start(start);
      osc.stop(start + 0.32);
    });
    setTimeout(() => void ctx.close(), 1500);
  } catch {
    // No sound on this screen: the "done" badge still shows.
  }
}

/** The theme's sound for an event (format 1), when it has one: only ever Den Dash's own
 * /theme/ address, whatever the scene says. */
export function themeSound(
  sounds: Record<string, string> | undefined,
  event: "timer-done" | "turn-start" | "turn-end",
): string | null {
  const url = sounds?.[event];
  return typeof url === "string" && /^\/theme\/\d+\/sound\/[a-z-]+$/.test(url) ? url : null;
}

/** The theme's timer-done sound for this page (format 1), set by the app with each scene. */
let timerSound: string | null = null;
export function setTimerSound(url: string | null): void {
  timerSound = url;
}

/** A timer is done: the theme's sound, or the built-in chime. */
export function playTimerChime(): void {
  playThemeSound(timerSound, playChime);
}

/** Play the theme's sound for an event, or `fallback` (the built-in chime) when it has none or
 * the screen can't play it. */
export function playThemeSound(url: string | null, fallback?: () => void): void {
  if (!url || typeof Audio === "undefined") {
    fallback?.();
    return;
  }
  try {
    void new Audio(url).play().catch(() => fallback?.());
  } catch {
    fallback?.();
  }
}

/** Told when a picture couldn't be loaded: the screen reads its scene again (see `missRefreshDue`),
 * and the server, which now leaves that picture out for a while, sends the next one. */
export const pictureMisses = new EventTarget();

/** The least time between two refreshes asked for by missed pictures. */
export const MISS_REFRESH_MS = 5_000;

/** Whether a missed picture should make the screen read its scene again now: not more than once
 * every `MISS_REFRESH_MS`, however many pictures miss at once. */
export function missRefreshDue(last: number | undefined, now: number): boolean {
  return last === undefined || now - last >= MISS_REFRESH_MS;
}

/** How long a picture that failed to load stays hidden before the screen tries it again. A real
 * miss is gone from the scene by then (the server leaves it out); a passing one (the server busy or
 * restarting, the network down for a moment) shows again. */
export const MISS_RETRY_MS = 10_000;

/** Whether a picture that failed to load at `missedAt` should be tried again at `now`. */
export function retryDue(missedAt: number | undefined, now: number): boolean {
  return missedAt === undefined || now - missedAt >= MISS_RETRY_MS;
}

/** A picture from the portal's media route. One that can't be loaded is not drawn (no broken
 * image), and the screen is told, so it moves on to the next picture straight away; if the scene
 * still lists it, it is tried again after `MISS_RETRY_MS`. */
function Picture({ src, alt, fit }: { src: string; alt: string; fit?: string }) {
  const [missedAt, setMissedAt] = useState<number | undefined>(undefined);
  const host = useContext(PhotoHost);
  const inTile = useContext(InTile);
  useEffect(() => {
    if (missedAt === undefined) return;
    const timer = setTimeout(() => setMissedAt(undefined), MISS_RETRY_MS);
    return () => clearTimeout(timer);
  }, [missedAt]);
  if (!retryDue(missedAt, Date.now())) return null;
  return (
    <img
      class={`v-image v-${fit === "contain" ? "contain" : "cover"}`}
      src={src}
      alt={alt}
      {...(host && !inTile
        ? enlarges(alt, () => host({ items: [{ type: "image", src, alt, fit: "contain" }], first: 0 }))
        : {})}
      loading="lazy"
      draggable={false}
      onError={() => {
        setMissedAt(Date.now());
        pictureMisses.dispatchEvent(new Event("missed"));
      }}
    />
  );
}

/** The theme's style sheet for theme `id`: the same /theme.css, named by the theme so a browser loads
 * it again when the theme changes. Only an id of a-z, 0-9 and - is used. */
export function themeCssHref(id: string): string {
  return /^[a-z0-9-]{1,64}$/.test(id) ? `/theme.css?theme=${id}` : "/theme.css";
}
