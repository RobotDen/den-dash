import { describe, expect, it, vi } from "vitest";
import { renderToString } from "preact-render-to-string";
import { Display, emptyView, gridRows } from "./display";
import { UnlockPad } from "./display";
import { ON_TIME_CHIME_MS, ViewNode, chimeOnTime, chimedRecently, chimesToPlay, remainingText } from "./view";
import type { DisplayInfo, Scene, View } from "./types";

describe("a timer counting down", () => {
  it("shows minutes and seconds left, hours when there are any, and nothing at zero", () => {
    expect(remainingText(60_000)).toBe("1:00");
    expect(remainingText(59_001)).toBe("1:00"); // rounded up: a whole second still to go
    expect(remainingText(59_000)).toBe("0:59");
    expect(remainingText(9_000)).toBe("0:09");
    expect(remainingText(1)).toBe("0:01");
    expect(remainingText(0)).toBeNull();
    expect(remainingText(-500)).toBeNull();
    expect(remainingText(3_723_000)).toBe("1:02:03");
    expect(remainingText(Number.NaN)).toBeNull();
  });

  it("draws the time left, and done once it's over", () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(Date.parse("2026-12-11T21:35:00Z"));
      const running = renderToString(<ViewNode view={{ type: "countdown", until: "2026-12-11T21:35:41Z", chime: "timer:t1" }} />);
      expect(running).toContain(">0:41<");
      expect(running).toContain('role="timer"');
      vi.setSystemTime(Date.parse("2026-12-11T21:35:42Z"));
      const done = renderToString(<ViewNode view={{ type: "countdown", until: "2026-12-11T21:35:41Z" }} />);
      expect(done).toContain(">done<");
      expect(renderToString(<ViewNode view={{ type: "countdown", until: "soon" }} />)).toBe("");
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("a chime on time", () => {
  it("plays once at zero, and the refresh that brings done doesn't play it again", () => {
    const log = new Map<string, number>();
    const play = vi.fn();
    const t = 1_000_000;
    expect(chimeOnTime("timer:t1", t, log, play)).toBe(true);
    expect(chimeOnTime("timer:t1", t + 100, log, play)).toBe(false); // the same zero, seen twice
    expect(play).toHaveBeenCalledTimes(1);
    // The next refresh, up to a poll later, says the timer is done: its chime key appears.
    const keys = chimesToPlay(new Set(), ["timer:t1"]);
    expect(keys.filter((k) => !chimedRecently(k, t + 30_000, log))).toEqual([]);
    // Long after, the same timer run again chimes again.
    expect(chimeOnTime("timer:t1", t + ON_TIME_CHIME_MS + 1, log, play)).toBe(true);
    expect(play).toHaveBeenCalledTimes(2);
  });
});

describe("a card with nothing to show", () => {
  it("is an empty stack", () => {
    expect(emptyView({ type: "stack", direction: "column", children: [] })).toBe(true);
    expect(emptyView({ type: "text", text: "No timers.", style: "caption" })).toBe(false);
  });

  it("gives its rows to the cards around it", () => {
    // The picture show: the picture in rows 1-5, the timers strip (hidden) in row 6.
    expect(gridRows(6, [{ y: 0, h: 5 }])).toBe(
      "minmax(0, 1fr) minmax(0, 1fr) minmax(0, 1fr) minmax(0, 1fr) minmax(0, 1fr) 0px",
    );
    expect(gridRows(6, [{ y: 0, h: 5 }, { y: 5, h: 1 }])).toBe(Array(6).fill("minmax(0, 1fr)").join(" "));
    expect(gridRows(2, [])).toBe("repeat(2, minmax(0, 1fr))");
  });

  it("isn't drawn, and the picture takes the strip's row", () => {
    const display = {
      id: "d",
      name: "Hall",
      home_scene: "pictures",
      safe_mode: false,
      locked: false,
      acts: true,
      rules: [],
      profile: { width: 1920, height: 860, orientation: "landscape", input: "touch" },
      scenes: [{ id: "pictures", name: "Picture show" }],
    } as unknown as DisplayInfo;
    const empty: View = { type: "stack", direction: "column", children: [] };
    const scene = {
      scene: "pictures",
      name: "Picture show",
      grid: { columns: 12, rows: 6 },
      cards: [
        { id: "show", kind: "photo", x: 0, y: 0, w: 12, h: 5, view: { type: "text", text: "a picture", style: "body" } },
        { id: "show-timers", kind: "timers", x: 0, y: 5, w: 12, h: 1, view: empty },
      ],
    } as unknown as Scene;
    const out = renderToString(<Display display={display} scene={scene} stale={false} onScene={() => {}} />);
    expect(out).not.toContain("card-timers");
    expect(out).toContain("minmax(0, 1fr) 0px");
  });
});

describe("safe mode", () => {
  it("says why when it's opened", () => {
    const out = renderToString(
      <UnlockPad pin="" error={null} onKey={() => {}} onBack={() => {}} onEnter={() => {}} onCancel={() => {}} />,
    );
    expect(out).toContain("Safe mode: this screen is read-only");
  });
});
