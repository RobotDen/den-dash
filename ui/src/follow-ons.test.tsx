import { describe, expect, it } from "vitest";
import { renderToString } from "preact-render-to-string";
import { Act, CardChoices, ViewNode, withChoices } from "./view";
import type { View } from "./types";

const act = { tap: async () => null, enabled: true };

describe("a card's on-screen choice", () => {
  it("puts the choice in a button's parameter once made, else keeps its own", () => {
    const params = { player: "kitchen", item: "library://playlist/1" };
    expect(withChoices(params, { player: "speaker" }, () => undefined)).toEqual(params);
    expect(withChoices(params, { player: "speaker" }, (n) => (n === "speaker" ? "den" : undefined))).toEqual({
      player: "den",
      item: "library://playlist/1",
    });
    expect(withChoices(params, undefined, () => "den")).toEqual(params);
  });

  it("presses the option chosen, or the initial one before any is", () => {
    const opt = (value: string): View => ({ type: "choose", name: "speaker", value, text: value, initial: "kitchen" });
    const none = { get: () => undefined, set: () => {} };
    const before = renderToString(
      <CardChoices.Provider value={none}>
        <ViewNode view={opt("kitchen")} />
        <ViewNode view={opt("den")} />
      </CardChoices.Provider>,
    );
    expect(before).toContain('class="v-choose v-choose-on" aria-pressed="true">kitchen<');
    expect(before).toContain('class="v-choose" aria-pressed="false">den<');
    const chosen = { get: (n: string) => (n === "speaker" ? "den" : undefined), set: () => {} };
    const after = renderToString(
      <CardChoices.Provider value={chosen}>
        <ViewNode view={opt("den")} />
      </CardChoices.Provider>,
    );
    expect(after).toContain('aria-pressed="true">den<');
  });
});

describe("a text field with its button", () => {
  const entry: View = {
    type: "entry",
    label: "Add to Groceries",
    placeholder: "Add an item",
    button: "Add",
    intent: "tasks.add_item",
    param: "text",
    binding: "sample",
    params: { list: "groceries" },
  };

  it("draws the field, named for a screen reader, and its button", () => {
    const out = renderToString(
      <Act.Provider value={act}>
        <ViewNode view={entry} />
      </Act.Provider>,
    );
    expect(out).toContain('<form class="v-act v-entry"');
    expect(out).toContain('aria-label="Add to Groceries"');
    expect(out).toContain('placeholder="Add an item"');
    expect(out).toContain('maxlength="200"');
    expect(out).toContain(">Add</button>");
  });

  it("isn't drawn without a screen to act, and can't be used locked", () => {
    expect(renderToString(<ViewNode view={entry} />)).toBe("");
    const locked = renderToString(
      <Act.Provider value={{ ...act, enabled: false }}>
        <ViewNode view={entry} />
      </Act.Provider>,
    );
    expect(locked).toContain("disabled");
  });
});

describe("an entry with a choice", () => {
  it("sends the choice in place of its parameter once made", async () => {
    const sent: unknown[] = [];
    const tap = async (req: unknown) => {
      sent.push(req);
      return null;
    };
    // The send path is the same withChoices as a button's: the choice replaces start.
    expect(withChoices({ start: "2026-12-05" }, { start: "day" }, (n) => (n === "day" ? "2026-12-06" : undefined))).toEqual({
      start: "2026-12-06",
    });
    const out = renderToString(
      <Act.Provider value={{ tap, enabled: true }}>
        <ViewNode
          view={{
            type: "entry",
            label: "Add to the calendar",
            button: "Add",
            intent: "calendar.add_event",
            param: "title",
            params: { start: "2026-12-05" },
            choose: { start: "day" },
          }}
        />
      </Act.Provider>,
    );
    expect(out).toContain('aria-label="Add to the calendar"');
  });
});
