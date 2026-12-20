import { describe, expect, it } from "vitest";
import { isRewardsTap, rewardsAnswer, rewardsCall, rewardsWords, takesOwnPin } from "./rewards";

describe("the rewards card's taps (D50)", () => {
  it("asks with the person's own PIN on the ask route", () => {
    expect(rewardsCall({ intent: "rewards.request", params: { reward: "7" } }, "pip")).toEqual({
      path: "rewards/ask",
      body: { person: "pip", reward: 7 },
      pin: "own",
    });
  });

  it("asks and withdraws only as a person: the screen's, or one chosen on the pad", () => {
    expect(rewardsCall({ intent: "rewards.request", params: { reward: "7" } }, null)).toBeNull();
    expect(rewardsCall({ intent: "rewards.withdraw", params: { request: "3" } }, undefined)).toBeNull();
    expect(rewardsCall({ intent: "rewards.withdraw", params: { request: 3 } }, "pip")).toEqual({
      path: "rewards/withdraw",
      body: { person: "pip", request: 3 },
      pin: "own",
    });
    expect(takesOwnPin({ intent: "rewards.request", params: {} })).toBe(true);
    expect(takesOwnPin({ intent: "rewards.withdraw", params: {} })).toBe(true);
    expect(takesOwnPin({ intent: "rewards.decide", params: {} })).toBe(false);
  });

  it("decides with the display's PIN, yes or no only, and sends no person", () => {
    const c = rewardsCall({ intent: "rewards.decide", params: { request: "3", answer: "yes" } }, "pip");
    expect(c).toEqual({ path: "rewards/requests/3/decide", body: { answer: "yes" }, pin: "display" });
    expect(rewardsCall({ intent: "rewards.decide", params: { request: "3", answer: "maybe" } }, null)).toBeNull();
  });

  it("refuses a malformed id rather than sending it", () => {
    for (const bad of ["", "0", "-1", "1.5", "7/../../x", "99999999999999999999"]) {
      expect(rewardsCall({ intent: "rewards.decide", params: { request: bad, answer: "no" } }, null)).toBeNull();
      expect(rewardsCall({ intent: "rewards.request", params: { reward: bad } }, "pip")).toBeNull();
    }
  });

  it("knows its own taps from any other, which go the plain way", () => {
    expect(isRewardsTap({ intent: "rewards.request", params: {} })).toBe(true);
    expect(isRewardsTap({ intent: "rewards.decide", params: {} })).toBe(true);
    expect(isRewardsTap({ intent: "lights.turn_on", params: {} })).toBe(false);
    expect(rewardsCall({ intent: "lights.turn_on", params: {} }, "pip")).toBeNull();
  });

  it("says on the pad whose PIN it takes", () => {
    expect(rewardsWords({ intent: "rewards.request", params: {} }, "Pip")).toBe("Ask as Pip: enter your own PIN.");
    expect(rewardsWords({ intent: "rewards.request", params: {} }, null)).toBe(
      "Choose who is asking, then enter your own PIN.",
    );
    expect(rewardsWords({ intent: "rewards.decide", params: { answer: "no" } }, null)).toBe(
      "No: enter the display's PIN.",
    );
  });

  it("puts the answers in words", () => {
    const ask = { intent: "rewards.request", params: {} };
    const decide = { intent: "rewards.decide", params: {} };
    expect(rewardsAnswer(ask, 200, { status: "executed", request: 3, state: "waiting" })).toEqual({
      ok: true,
      text: "Asked: it waits for an adult.",
    });
    expect(rewardsAnswer(decide, 200, { status: "spent", request: 3, posting: 9 }).text).toBe(
      "Yes: the coins are spent.",
    );
    expect(rewardsAnswer(decide, 200, { status: "declined", request: 3 }).text).toBe("No: the coins are free again.");
    expect(rewardsAnswer(ask, 403, {})).toEqual({ ok: false, text: "wrong PIN" });
    expect(rewardsAnswer(ask, 409, { status: "denied", reason: "That needs 40 coins; you have 25 free." })).toEqual({
      ok: false,
      text: "That needs 40 coins; you have 25 free.",
    });
    expect(rewardsAnswer(decide, 409, { error: "this display has no PIN: decide it in Settings" }).text).toBe(
      "this display has no PIN: decide it in Settings",
    );
    expect(rewardsAnswer(decide, 404, {}).text).toBe("that request isn't there any more");
    expect(rewardsAnswer(ask, 429, {}).text).toBe("too many wrong PINs: try again later");
    expect(rewardsAnswer(ask, 429, { error: "another PIN is being checked" }).text).toBe(
      "another PIN is being checked",
    );
  });
});
