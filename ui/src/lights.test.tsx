import { describe, expect, it } from "vitest";
import { renderToString } from "preact-render-to-string";
import { Act, ViewNode } from "./view";
import type { View } from "./types";

const slider: View = {
  type: "slider",
  label: "Kitchen ceiling brightness",
  value: 80,
  step: 5,
  intent: "lights.set_brightness",
  param: "brightness",
  binding: "ha",
  params: { light: "kitchen-ceiling" },
};

describe("a slider", () => {
  it("draws a range at the light's brightness, named for a screen reader", () => {
    const out = renderToString(
      <Act.Provider value={{ tap: async () => null, enabled: true }}>
        <ViewNode view={slider} />
      </Act.Provider>,
    );
    expect(out).toContain('type="range"');
    expect(out).toContain('aria-label="Kitchen ceiling brightness"');
    expect(out).toContain('value="80"');
    expect(out).toContain('step="5"');
    expect(out).toContain(">80%<");
    expect(out).not.toContain("disabled");
  });

  it("can't be moved on a locked screen, and isn't drawn without one", () => {
    const locked = renderToString(
      <Act.Provider value={{ tap: async () => null, enabled: false }}>
        <ViewNode view={slider} />
      </Act.Provider>,
    );
    expect(locked).toContain("disabled");
    expect(renderToString(<ViewNode view={slider} />)).toBe("");
  });
});
