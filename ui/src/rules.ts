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

/** Decide from an answer, given the scene showing and the rule that put it there, if any. */
export function afterAnswer(current: string, ruled: Ruled | null, a: RuleAnswer): Move | null {
  if (ruled) {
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

/** On a touch: back to where the rule came from, for back = "touch". */
export function afterTouch(ruled: Ruled | null): Move | null {
  return ruled && ruled.back === "touch" ? { scene: ruled.from, ruled: null } : null;
}

/** The query a screen asks with: its scene, idle seconds and local time. */
export function ruleQuery(scene: string, idleMs: number, now: Date): string {
  const q = new URLSearchParams({
    scene,
    idle: String(Math.max(0, Math.floor(idleMs / 1000))),
    hour: String(now.getHours()),
    minute: String(now.getMinutes()),
    weekday: String(now.getDay()),
  });
  return q.toString();
}
