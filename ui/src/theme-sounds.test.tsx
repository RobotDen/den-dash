import { describe, expect, it } from "vitest";
import { themeSound } from "./view";
import { voiceCue } from "./voice";

describe("a theme's sounds (format 1)", () => {
  it("plays only Den Dash's own /theme/ addresses", () => {
    const sounds = { "timer-done": "/theme/7/sound/timer-done" };
    expect(themeSound(sounds, "timer-done")).toBe("/theme/7/sound/timer-done");
    expect(themeSound(sounds, "turn-start")).toBeNull();
    expect(themeSound(undefined, "timer-done")).toBeNull();
    for (const url of [
      "https://example.com/a.wav",
      "//example.com/theme/1/sound/x",
      "/theme/7/sound/../../media/x",
      "/theme/7/art/card-top",
      "javascript:alert(1)",
    ]) {
      expect(themeSound({ "timer-done": url }, "timer-done")).toBeNull();
    }
  });

  it("cues a turn when the ear starts listening and when its answer is done", () => {
    expect(voiceCue("idle", "listening")).toBe("turn-start");
    expect(voiceCue("listening", "listening")).toBeNull();
    expect(voiceCue("listening", "processing")).toBeNull();
    expect(voiceCue("responding", "idle")).toBe("turn-end");
    expect(voiceCue("processing", "idle")).toBe("turn-end");
    // Listening that hears nothing and goes quiet is not an answer.
    expect(voiceCue("listening", "idle")).toBeNull();
    expect(voiceCue("unavailable", "idle")).toBeNull();
  });
});
