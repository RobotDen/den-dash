// The rewards card's taps (D50, ADR 0005): Ask, Withdraw, and an adult's Yes or No. Each goes to the
// display's rewards endpoints with a PIN typed for it (a person's own for Ask and Withdraw, the
// display's for a decision), never through the plain intents route.
//
// Dormant until the wall's intents land (D50 server part two): a template's button may name only a
// capability's intent until then, so the card has no such buttons yet and nothing calls this. Part
// two adds rewards.request, rewards.withdraw and rewards.decide, lets a template's button name them,
// puts the buttons on packs/ledger/cards/rewards.toml, and has the screen's onAct send these through
// `rewardsCall` with a PIN pad (as the ConfirmBar does for a proposal).
import type { ActRequest } from "./types";

/** The intents the rewards card's buttons name. */
export const REWARDS_INTENTS = ["rewards.request", "rewards.withdraw", "rewards.decide"] as const;

/** A rewards tap as the screen sends it: where (relative to /api/v0/displays/{id}/), what (without the
 * PIN, which the pad adds), whose PIN it takes, and what the pad says. */
export interface RewardsCall {
  path: string;
  body: Record<string, string | number>;
  pin: "own" | "display";
  words: string;
}

/** Whether a tap is one of the rewards card's. */
export function isRewardsTap(req: ActRequest): boolean {
  return (REWARDS_INTENTS as readonly string[]).includes(req.intent);
}

/** The call for a rewards tap, for the screen unlocked as `person` (D49), or null when it can't be
 * made: not a rewards tap, a missing or malformed parameter, or Ask and Withdraw with nobody unlocked
 * (they are a person's, with their own PIN). The reward's name, if the button gives one, is for the
 * pad's words only and is never sent. */
export function rewardsCall(req: ActRequest, person: string | null | undefined): RewardsCall | null {
  const p = req.params ?? {};
  const id = (k: string): number | null => {
    const v = p[k];
    const n = typeof v === "number" ? v : typeof v === "string" && /^[0-9]{1,15}$/.test(v) ? Number(v) : NaN;
    return Number.isSafeInteger(n) && n > 0 ? n : null;
  };
  const name = typeof p.name === "string" && p.name.trim() ? p.name.trim() : null;
  switch (req.intent) {
    case "rewards.request": {
      const reward = id("reward");
      if (!person || reward === null) return null;
      return {
        path: "rewards/ask",
        body: { person, reward },
        pin: "own",
        words: `Ask for ${name ?? "this reward"}: enter your own PIN.`,
      };
    }
    case "rewards.withdraw": {
      const request = id("request");
      if (!person || request === null) return null;
      return {
        path: "rewards/withdraw",
        body: { person, request },
        pin: "own",
        words: `Withdraw your request${name ? ` for ${name}` : ""}: enter your own PIN.`,
      };
    }
    case "rewards.decide": {
      const request = id("request");
      const answer = p.answer;
      if (request === null || (answer !== "yes" && answer !== "no")) return null;
      return {
        path: `rewards/requests/${request}/decide`,
        body: { answer },
        pin: "display",
        words: `${answer === "yes" ? "Yes" : "No"}${name ? ` to ${name}` : ""}: enter the display's PIN.`,
      };
    }
    default:
      return null;
  }
}
