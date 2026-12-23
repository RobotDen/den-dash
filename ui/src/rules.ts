// Scene rules (D34) on the screen. The server says which of the display's rules hold (it
// evaluates their CEL); the screen reports what only it knows (how long since it was last
// touched, and its local time) and moves itself: to a rule's scene when the rule holds, and back
// on a touch or when the rule stops holding.

/** GET /api/v0/displays/{display}/rules */
export interface RuleAnswer {
  holds: boolean[];
  show: { rule: number; scene: string; back: "touch" | "clear" } | null;
}

/** The scene a rule moved the screen to, and where to come back to. */
export interface Ruled {
  rule: number;
  from: string;
  back: "touch" | "clear";
}

/** What to do after an answer: move to `scene` (and remember `ruled`), or stay. */
export interface Move {
  scene: string;
  ruled: Ruled | null;
}

/** How long a scene chosen by hand holds after the screen was last used: a tap, a key, or an
 * assistant's reply still arriving. The same as the day board's picture show wait, so an idle
 * board goes on to the picture show (or the night clock) when it would have anyway. */
export const HOLD_MS = 5 * 60_000;

/** How long any scene holds after the screen was last used: no rule moves a screen someone is
 * using (typing to the assistant on the day board at 20:59 isn't cut off by the night rule). */
export const IN_USE_MS = 60_000;

/** Whether the scene showing holds against the rules at `now`: any scene for IN_USE_MS after the
 * screen's last use, and a scene chosen by hand (`pickedByHand`) for HOLD_MS after. */
export function holding(pickedByHand: boolean, lastUse: number, now: number): boolean {
  return now - lastUse < (pickedByHand ? HOLD_MS : IN_USE_MS);
}

/** Whether a scene chosen by hand still counts as chosen by hand at `now`: only until its hold
 * ends. After that it's like any scene, held only while the screen is in use. */
export function stillPicked(pickedByHand: boolean, lastUse: number, now: number): boolean {
  return pickedByHand && now - lastUse < HOLD_MS;
}

/** The screen is in use: anything that isn't a tap or a key says so here (an assistant's reply
 * arriving), so the hold and `idle_seconds` count it. */
export const screenUse = new EventTarget();
export function noteUse(): void {
  screenUse.dispatchEvent(new Event("use"));
}

/** Decide from an answer, given the scene showing, the rule that put it there (if any), and
 * whether the scene holds (`holding`: no rule moves it then, nor takes it back). */
export function afterAnswer(
  current: string,
  ruled: Ruled | null,
  a: RuleAnswer,
  held = false,
): Move | null {
  if (held) return null;
  if (ruled) {
    // An earlier rule that now holds and shows another scene wins over the one that brought us
    // here: the idle picture show gives way to the night clock at 21:00. Where to come back to
    // stays the scene the first rule left (the board), not the scene this one leaves.
    if (a.show && a.show.rule < ruled.rule && a.show.scene !== current) {
      return {
        scene: a.show.scene,
        ruled: { rule: a.show.rule, from: ruled.from, back: a.show.back },
      };
    }
    // Back once the rule that brought us here stops holding, for back = "clear".
    if (ruled.back === "clear" && !a.holds[ruled.rule]) {
      return { scene: ruled.from, ruled: null };
    }
    return null;
  }
  if (a.show && a.show.scene !== current) {
    return {
      scene: a.show.scene,
      ruled: { rule: a.show.rule, from: current, back: a.show.back },
    };
  }
  return null;
}

/** On a touch: back to where the rule came from, whichever its `back`. A back = "clear" rule that
 * still holds moves the screen there again once the screen is no longer in use (IN_USE_MS): a
 * touch on the night clock shows the board for a minute. But a touch on a control of a back =
 * "clear" scene (`onControl`: a timer's Pause on the night clock) is for that control: it acts, and
 * the screen stays. In the picture show (back = "touch") a touch on a picture enlarges it
 * (`onPicture`), and closing it comes back; any other touch comes back at once. */
export function afterTouch(ruled: Ruled | null, onControl = false, onPicture = false): Move | null {
  if (!ruled || onPicture) return null;
  if (ruled.back === "clear" && onControl) return null;
  return { scene: ruled.from, ruled: null };
}

/** What counts as a control on a scene: something a tap or a key presses. A disabled one (a
 * locked screen's timer button) presses nothing, so a tap on it is like a tap anywhere else. */
const CONTROLS = [
  "button:not(:disabled)",
  "a[href]",
  "input:not(:disabled)",
  "select:not(:disabled)",
  "textarea:not(:disabled)",
  '[role="button"]',
  '[role="slider"]',
  '[contenteditable="true"]',
]
  .map((c) => `${c}:not([aria-disabled="true"])`)
  .join(", ");

/** Whether an event's target is a control (or inside one). */
export function isControl(target: EventTarget | null): boolean {
  const t = target as { closest?: (s: string) => unknown } | null;
  return typeof t?.closest === "function" && t.closest(CONTROLS) != null;
}

/** Whether an event is for a picture: on one that a tap enlarges, or while one is enlarged. */
export function isPicture(target: EventTarget | null, enlarged: boolean): boolean {
  const t = target as { closest?: (s: string) => unknown } | null;
  return enlarged || (typeof t?.closest === "function" && t.closest("[data-dd-photo]") != null);
}

/** How long after the finger lifts (pointerup) the click of a touch that changed the scene may
 * still arrive. */
export const GHOST_CLICK_MS = 800;

/** The longest a touch that changed the scene is waited on to lift, should its pointerup never
 * come: after that, nothing is swallowed. */
export const GHOST_HOLD_MAX_MS = 10_000;

/** After a touch that changed the scene: the click that the same touch sends next must not press
 * what is now under the finger on the new scene. Swallows the next click on `target` (the
 * document, capturing) once: the click comes when the finger lifts, however long it was held, so
 * the window is GHOST_CLICK_MS from the pointerup. A pointercancel sends no click: nothing to
 * swallow then. Returns a function that cancels it. */
export function swallowNextClick(
  target: EventTarget,
  ms: number = GHOST_CLICK_MS,
  timer: (f: () => void, ms: number) => unknown = setTimeout,
): () => void {
  let done = false;
  const onUp = () => {
    target.removeEventListener("pointerup", onUp, true);
    if (!done) timer(stop, ms);
  };
  const onClick = (e: Event) => {
    // Once only, and not after its time, whether or not the listener has gone yet.
    if (done) return;
    e.preventDefault();
    e.stopPropagation();
    (e as Event & { stopImmediatePropagation?: () => void }).stopImmediatePropagation?.();
    stop();
  };
  const stop = () => {
    if (done) return;
    done = true;
    target.removeEventListener("click", onClick, true);
    target.removeEventListener("pointerup", onUp, true);
    target.removeEventListener("pointercancel", stop, true);
  };
  target.addEventListener("click", onClick, true);
  target.addEventListener("pointerup", onUp, true);
  target.addEventListener("pointercancel", stop, true);
  timer(stop, GHOST_HOLD_MAX_MS);
  return stop;
}

/** The hour, minute and weekday (0 = Sunday) of `now` in `timeZone`, or in the screen's own
 * zone when none is given or the browser doesn't know it. */
export function localTime(
  now: Date,
  timeZone?: string,
): { hour: number; minute: number; weekday: number } {
  if (timeZone) {
    try {
      const parts = new Intl.DateTimeFormat("en-US", {
        timeZone,
        hourCycle: "h23",
        hour: "numeric",
        minute: "numeric",
        weekday: "short",
      }).formatToParts(now);
      const get = (t: string) => parts.find((p) => p.type === t)?.value ?? "";
      const days = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
      const hour = Number(get("hour")) % 24;
      const minute = Number(get("minute"));
      const weekday = days.indexOf(get("weekday"));
      if (Number.isInteger(hour) && Number.isInteger(minute) && weekday >= 0) {
        return { hour, minute, weekday };
      }
    } catch {
      // An unknown zone: fall back to the screen's own.
    }
  }
  return { hour: now.getHours(), minute: now.getMinutes(), weekday: now.getDay() };
}

/** The query a screen asks with: its scene, idle seconds and the household's local time. */
export function ruleQuery(scene: string, idleMs: number, now: Date, timeZone?: string): string {
  const t = localTime(now, timeZone);
  const q = new URLSearchParams({
    scene,
    idle: String(Math.max(0, Math.floor(idleMs / 1000))),
    hour: String(t.hour),
    minute: String(t.minute),
    weekday: String(t.weekday),
  });
  return q.toString();
}
