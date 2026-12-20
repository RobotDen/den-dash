import { describe, expect, it } from "vitest";
import { renderToString } from "preact-render-to-string";
import { SHEET_MS, SheetLayer, ViewNode, closesSheet } from "./view";
import type { View } from "./types";

const person: View = {
  type: "stack",
  direction: "column",
  sheet: true,
  children: [
    {
      type: "stack",
      direction: "row",
      children: [
        { type: "text", text: "Pip", style: "body" },
        { type: "badge", text: "1 of 7 done", tone: "accent" },
        { type: "text", text: "Feed the cat (late) · Make the bed", style: "caption" },
      ],
    },
    { type: "text", text: "Pip", style: "title" },
    { type: "text", text: "Feed the cat", style: "body" },
  ],
};

describe("a person's chores on a small card (D64)", () => {
  it("shows their line as one target, closed, and not the sheet's rows", () => {
    const html = renderToString(<ViewNode view={person} />);
    expect(html).toContain('role="button"');
    expect(html).toContain('aria-haspopup="dialog"');
    expect(html).toContain("Feed the cat (late) · Make the bed");
    expect(html).not.toContain('role="dialog"');
    expect(html.match(/Pip/g)?.length).toBe(1);
  });

  it("closes after a tick that worked, stays open on a refusal, and after 30 seconds anyway", () => {
    expect(closesSheet(null)).toBe(true);
    expect(closesSheet({ text: "done", tone: "accent" })).toBe(true);
    expect(closesSheet({ text: "not allowed here", tone: "warning" })).toBe(false);
    expect(SHEET_MS).toBe(30_000);
  });

  it("draws the open sheet's rows with Close, and nothing when none is open", () => {
    const open = renderToString(<SheetLayer views={person.type === "stack" ? person.children.slice(1) : []} onClose={() => {}} />);
    expect(open).toContain('role="dialog"');
    expect(open).toContain("Feed the cat");
    expect(open).toContain(">Close<");
    expect(renderToString(<SheetLayer views={null} onClose={() => {}} />)).toBe("");
  });

  it("draws a plain stack as before", () => {
    const html = renderToString(<ViewNode view={{ ...person, sheet: false } as View} />);
    expect(html).not.toContain('role="button"');
    expect(html).toContain("Feed the cat");
  });
});
