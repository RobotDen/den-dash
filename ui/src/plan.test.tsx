import { describe, expect, it } from "vitest";
import { renderToString } from "preact-render-to-string";
import { Act, ViewNode, roomShape } from "./view";
import type { View } from "./types";

const plan: View = {
  type: "plan",
  width: 160,
  height: 90,
  binding: "ha",
  rooms: [
    { name: "Kitchen", rect: [0, 0, 60, 45], lit: true, motion: false, here: false, intent: "lights.turn_off", lights: ["kitchen-ceiling"] },
    { name: "Living room", points: [[90, 0], [160, 0], [160, 90], [120, 90], [120, 50], [90, 50]], lit: false, motion: true, here: true, intent: "lights.turn_on", lights: ["sofa-lamp"] },
    { name: "Study", rect: [30, 45, 30, 45], lit: false, motion: false, here: false },
  ],
};

describe("a floor plan", () => {
  it("draws each room to scale: lit, motion, the display's own; rooms with lights are buttons", () => {
    const out = renderToString(
      <Act.Provider value={{ tap: async () => null, enabled: true }}>
        <ViewNode view={plan} />
      </Act.Provider>,
    );
    expect(out).toContain('viewBox="0 0 160 90"');
    expect(out).toContain('<rect x="0" y="0" width="60" height="45"');
    expect(out).toContain('points="90,0 160,0 160,90 120,90 120,50 90,50"');
    expect(out).toContain('aria-label="Kitchen: lights on"');
    expect(out).toContain("aria-label=\"Living room: lights off, motion, this display's room\"");
    expect(out).toContain("v-plan-room v-plan-lit v-plan-button");
    expect(out).toContain("v-plan-room v-plan-here v-plan-button");
    expect(out.match(/role="button"/g)?.length).toBe(2);
    expect(out).toContain('role="img" aria-label="Study: lights off"');
    expect(out.match(/v-plan-motion/g)?.length).toBe(1);
    expect(out).not.toContain("aria-disabled");
  });

  it("is a picture, not buttons, without a screen; disabled while the screen is locked", () => {
    expect(renderToString(<ViewNode view={plan} />)).not.toContain('role="button"');
    const locked = renderToString(
      <Act.Provider value={{ tap: async () => null, enabled: false }}>
        <ViewNode view={plan} />
      </Act.Provider>,
    );
    expect(locked.match(/aria-disabled="true"/g)?.length).toBe(2);
  });

  it("puts a room's name inside it, even an L-shaped one", () => {
    expect(roomShape(plan.type === "plan" ? plan.rooms[0] : (null as never))?.centre).toEqual([30, 22.5]);
    const [x, y] = roomShape({ name: "L", points: [[90, 0], [160, 0], [160, 90], [120, 90], [120, 50], [90, 50]], lit: false, motion: false, here: false })!.centre;
    expect(x).toBeGreaterThan(120);
    expect(y).toBeLessThan(50);
    expect(roomShape({ name: "x", points: [[0, 0], [1, 1]], lit: false, motion: false, here: false })).toBeNull();
  });
});
