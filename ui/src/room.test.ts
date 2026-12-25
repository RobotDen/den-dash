// The server's list, as text.
import rust from "../../src/pack/view.rs?raw";
import { describe, expect, it } from "vitest";
import { ICON_NAMES } from "./icons";
import { type Fit, largest, stillFits } from "./room";

const fit = (bottom: number, f: Partial<Fit> = {}): Fit => ({ bottom, out: 0, cut: 0, wraps: 0, spills: false, ...f });

describe("a card's type", () => {
  it("grows to the largest step that still fits", () => {
    expect(largest((g) => fit(100 * g), 1000)).toBe(1.7);
    expect(largest((g) => fit(100 * g), 140)).toBe(1.35);
    expect(largest((g) => fit(100 * g), 105)).toBe(1);
  });
  it("stays as it is on a card that is already full", () => {
    expect(largest((g) => fit(50 * g, { out: 2 }), 1000)).toBe(1);
    expect(largest(() => fit(200), 100)).toBe(1);
    expect(largest((g) => fit(50 * g, { spills: true }), 1000)).toBe(1);
  });
  it("never grows into leaving out, cutting or wrapping what was whole", () => {
    for (const worse of [{ out: 1 }, { cut: 1 }, { wraps: 1 }, { spills: true }]) {
      expect(stillFits(fit(10), fit(20, worse), 100)).toBe(false);
      expect(largest((g) => fit(10, g > 1.2 ? worse : {}), 100)).toBe(1.2);
    }
    expect(stillFits(fit(10, { cut: 1 }), fit(20, { cut: 1 }), 100)).toBe(true);
  });
});

it("draws every icon the server lets a card name", () => {
  const names = [...(/ICONS: &\[&str\] = &\[([^\]]*)\]/.exec(rust)?.[1] ?? "").matchAll(/"(\w+)"/g)].map((m) => m[1]);
  expect(names.length).toBeGreaterThan(0);
  expect([...ICON_NAMES].sort()).toEqual(names.sort());
});
