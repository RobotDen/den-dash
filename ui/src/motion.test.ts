import { describe, expect, it } from "vitest";
import { SWIPE_PX, moveBetween, moves, swipeTo } from "./motion";
import type { View } from "./types";
import { rowKeys } from "./view";

const scenes = [{ id: "board" }, { id: "music" }, { id: "night" }];

describe("moving between screens", () => {
  it("slides the way the buttons lie", () => {
    expect(moveBetween(scenes, "board", "music", false)).toBe("next");
    expect(moveBetween(scenes, "music", "board", false)).toBe("back");
  });
  it("fades to and from a dim screen, or one it doesn't know", () => {
    expect(moveBetween(scenes, "music", "night", true)).toBe("fade");
    expect(moveBetween(scenes, "gone", "music", false)).toBe("fade");
  });
  it("moves nothing where it can't ask about reduced motion", () => {
    expect(moves()).toBe(false);
  });
});

describe("a drag across the board", () => {
  it("goes to the next screen to the left, and back to the right", () => {
    expect(swipeTo(scenes, "music", -200, 10)).toBe("night");
    expect(swipeTo(scenes, "music", 200, 10)).toBe("board");
  });
  it("stays for a short or steep drag, and at either end", () => {
    expect(swipeTo(scenes, "music", -(SWIPE_PX - 1), 0)).toBeNull();
    expect(swipeTo(scenes, "music", -200, 180)).toBeNull();
    expect(swipeTo(scenes, "board", 300, 0)).toBeNull();
    expect(swipeTo(scenes, "night", -300, 0)).toBeNull();
    expect(swipeTo(scenes, "gone", -300, 0)).toBeNull();
  });
});

describe("a list's rows", () => {
  const row = (name: string, task?: string): View =>
    ({
      type: "stack",
      direction: "row",
      children: [
        { type: "text", style: "body", text: name },
        ...(task ? [{ type: "button", text: "Done", intent: "tasks.complete", params: { task } }] : []),
      ],
    }) as View;
  it("keep their names when one above goes", () => {
    const before = rowKeys([row("Feed the cat", "a"), row("Feed the fish", "b"), row("Set the table", "c")]);
    const after = rowKeys([row("Feed the cat", "a"), row("Set the table", "c")]);
    expect(after).toEqual([before[0], before[2]]);
  });
  it("never share a name", () => {
    const keys = rowKeys([row("Oats"), row("Oats"), { type: "badge", tone: "neutral", text: "x" } as View, { type: "badge", tone: "neutral", text: "y" } as View]);
    expect(new Set(keys).size).toBe(4);
  });
});
