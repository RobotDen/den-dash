import { describe, expect, it } from "vitest";
import { isRewardsTap, rewardsCall } from "./rewards";

describe("the rewards card's taps (D50)", () => {
  it("asks with the unlocked person's own PIN, and never sends the reward's name", () => {
    const c = rewardsCall({ intent: "rewards.request", params: { reward: "7", name: "Cinema night" } }, "pip");
    expect(c).toEqual({
      path: "rewards/ask",
      body: { person: "pip", reward: 7 },
      pin: "own",
      words: "Ask for Cinema night: enter your own PIN.",
    });
  });

  it("asks and withdraws only as a person unlocked on this screen", () => {
    expect(rewardsCall({ intent: "rewards.request", params: { reward: "7" } }, null)).toBeNull();
    expect(rewardsCall({ intent: "rewards.withdraw", params: { request: "3" } }, undefined)).toBeNull();
    expect(rewardsCall({ intent: "rewards.withdraw", params: { request: "3" } }, "pip")?.body).toEqual({
      person: "pip",
      request: 3,
    });
  });

  it("decides with the display's PIN, yes or no only", () => {
    const c = rewardsCall({ intent: "rewards.decide", params: { request: "3", answer: "yes" } }, null);
    expect(c?.path).toBe("rewards/requests/3/decide");
    expect(c?.body).toEqual({ answer: "yes" });
    expect(c?.pin).toBe("display");
    expect(rewardsCall({ intent: "rewards.decide", params: { request: "3", answer: "maybe" } }, null)).toBeNull();
  });

  it("refuses a malformed id rather than sending it", () => {
    for (const bad of ["", "0", "-1", "1.5", "7/../../x", "99999999999999999999"]) {
      expect(rewardsCall({ intent: "rewards.decide", params: { request: bad, answer: "no" } }, null)).toBeNull();
      expect(rewardsCall({ intent: "rewards.request", params: { reward: bad } }, "pip")).toBeNull();
    }
  });

  it("knows its own taps from any other", () => {
    expect(isRewardsTap({ intent: "rewards.request", params: {} })).toBe(true);
    expect(isRewardsTap({ intent: "lights.turn_on", params: {} })).toBe(false);
    expect(rewardsCall({ intent: "lights.turn_on", params: {} }, "pip")).toBeNull();
  });
});
