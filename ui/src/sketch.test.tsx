import { describe, expect, it } from "vitest";
import { renderToString } from "preact-render-to-string";
import { addPoint, MAX_POINTS } from "./sketch";
import { Act, ViewNode } from "./view";
import type { View } from "./types";

const pad = (draw: boolean): View => ({
  type: "sketch",
  id: "pad",
  draw,
  strokes: [
    { c: 1, w: 2, p: [10, 20, 30, 40] },
    { c: 0, w: 0, p: [500, 500] },
    { c: 77, w: 0, p: [1, 1, 2, 2] },
  ],
});
const act = { enabled: true, tap: async () => null };

describe("the sketch pad", () => {
  it("draws its strokes, a dot for a tap, and nothing in a colour it doesn't know", () => {
    const html = renderToString(<ViewNode view={pad(true)} />);
    expect(html).toContain('points="10,20 30,40"');
    expect(html).toContain('points="500,500 500,500"');
    expect(html.match(/<polyline/g)).toHaveLength(2);
    expect(html).not.toContain("77");
  });

  it("offers its pens and Clear only where the display may draw", () => {
    const at = (draw: boolean) =>
      renderToString(
        <Act.Provider value={act}>
          <ViewNode view={pad(draw)} />
        </Act.Provider>,
      );
    expect(at(true)).toContain("Clear");
    expect(at(true)).toContain('aria-label="purple"');
    expect(at(false)).not.toContain("Clear");
  });

  it("thins points close together, and keeps them whole and on the pad", () => {
    let p = addPoint([], 100.4, 100.4);
    p = addPoint(p, 102, 102);
    expect(p).toEqual([100, 100]);
    expect(addPoint(p, 5000, -3)).toEqual([100, 100, 1000, 0]);
  });

  it("makes a long scribble coarser, never over the cap, with its ends kept", () => {
    let p: number[] = [];
    for (let i = 0; i < 5000; i++) p = addPoint(p, (i * 37) % 1000, (i * 91) % 1000);
    expect(p.length / 2).toBeLessThanOrEqual(MAX_POINTS);
    expect(p.length % 2).toBe(0);
    expect(p.slice(0, 2)).toEqual([0, 0]);
    expect(p.slice(-2)).toEqual([(4999 * 37) % 1000, (4999 * 91) % 1000]);
  });
});
