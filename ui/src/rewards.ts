// The rewards card's taps (D50, ADR 0005): Ask, Withdraw, and an adult's Yes or No. Each goes to the
// display's rewards routes with a PIN typed for it (a person's own for Ask and Withdraw, the display's
// for a decision), never through the plain intents route, which refuses them by the kind of actor.
import type { ActRequest } from "./types";

/** The intents the rewards card's buttons name. */
export const REWARDS_INTENTS = ["rewards.request", "rewards.withdraw", "rewards.decide"] as const;

/** A rewards tap as the screen sends it: where (relative to /api/v0/displays/{id}/), what (without the
 * PIN, which the pad adds), and whose PIN it takes. */
export interface RewardsCall {
  path: string;
  body: Record<string, string | number>;
  pin: "own" | "display";
}

/** Whether a tap is one of the rewards card's. */
export function isRewardsTap(req: ActRequest): boolean {
  return (REWARDS_INTENTS as readonly string[]).includes(req.intent);
}

/** Whether a rewards tap is a person's own (Ask, Withdraw), with their own PIN; else the display's. */
export function takesOwnPin(req: ActRequest): boolean {
  return req.intent === "rewards.request" || req.intent === "rewards.withdraw";
}

/** What the pad says for a rewards tap. */
export function rewardsWords(req: ActRequest, person: string | null): string {
  switch (req.intent) {
    case "rewards.request":
      return person ? `Ask as ${person}: enter your own PIN.` : "Choose who is asking, then enter your own PIN.";
    case "rewards.withdraw":
      return "Withdraw your request: enter your own PIN.";
    case "rewards.decide":
      return `${req.params.answer === "yes" ? "Yes" : "No"}: enter the display's PIN.`;
    default:
      return "";
  }
}

/** The call for a rewards tap, as `person` (Ask and Withdraw), or null when it can't be made: not a
 * rewards tap, a missing or malformed parameter, or Ask and Withdraw with nobody chosen. */
export function rewardsCall(req: ActRequest, person: string | null | undefined): RewardsCall | null {
  const p = req.params ?? {};
  const id = (k: string): number | null => {
    const v = p[k];
    const n = typeof v === "number" ? v : typeof v === "string" && /^[0-9]{1,15}$/.test(v) ? Number(v) : NaN;
    return Number.isSafeInteger(n) && n > 0 ? n : null;
  };
  switch (req.intent) {
    case "rewards.request": {
      const reward = id("reward");
      if (!person || reward === null) return null;
      return { path: "rewards/ask", body: { person, reward }, pin: "own" };
    }
    case "rewards.withdraw": {
      const request = id("request");
      if (!person || request === null) return null;
      return { path: "rewards/withdraw", body: { person, request }, pin: "own" };
    }
    case "rewards.decide": {
      const request = id("request");
      const answer = p.answer;
      if (request === null || (answer !== "yes" && answer !== "no")) return null;
      return { path: `rewards/requests/${request}/decide`, body: { answer }, pin: "display" };
    }
    default:
      return null;
  }
}

/** What a rewards call came to, in words: `ok` when it went through (the pad closes and the words say
 * what happened), else why not (the pad stays, for another PIN). */
export function rewardsAnswer(req: ActRequest, status: number, out: unknown): { ok: boolean; text: string } {
  const o = (out && typeof out === "object" ? out : {}) as Record<string, unknown>;
  const said = (k: string) => (typeof o[k] === "string" && (o[k] as string).trim() ? (o[k] as string) : null);
  if (status >= 200 && status < 300) {
    switch (req.intent) {
      case "rewards.request":
        return { ok: true, text: "Asked: it waits for an adult." };
      case "rewards.withdraw":
        return { ok: true, text: "Withdrawn: the coins are free again." };
      default:
        return o.status === "spent"
          ? { ok: true, text: "Yes: the coins are spent." }
          : { ok: true, text: "No: the coins are free again." };
    }
  }
  // Too many wrong PINs, or another PIN being checked right now: the server's words say which.
  if (status === 429) return { ok: false, text: said("error") ?? "too many wrong PINs: try again later" };
  if (status === 404) return { ok: false, text: "that request isn't there any more" };
  if (status === 403) return { ok: false, text: said("error") ?? "wrong PIN" };
  if (status === 409) return { ok: false, text: said("reason") ?? said("error") ?? "that can't be done now" };
  return { ok: false, text: said("error") ?? "that didn't work" };
}
