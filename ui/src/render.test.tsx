import { themeCssHref } from "./view";
import { afterEach, describe, expect, it, vi } from "vitest";
import { renderToString } from "preact-render-to-string";
import { Display, RewardsPad, UnlockPad, WaitingNotice, canSubmit, choosePerson, cssIdent, minutesLeft, positive, safeModeLabel, unlockBody } from "./display";
import { visibleCount } from "./fit";
import type { ActNote, ActRequest, ConfirmOffer, DisplayInfo, Scene, UndoOffer, View } from "./types";
import {
  MISS_REFRESH_MS,
  MISS_RETRY_MS,
  ViewNode,
  actNote,
  chimeKeys,
  chimesToPlay,
  mediaPath,
  missRefreshDue,
  retryDue,
  undoOffer,
  confirmOffer,
  needsUnlock,
} from "./view";
import {
  Chat,
  ChatSession,
  PreviewNote,
  chatOpen,
  tidy,
  wantsRoom,
  EventSplitter,
  FORGET_MS,
  MAX_HISTORY,
  ProposalPin,
  ProposalView,
  proposalBadge,
  reasonText,
  chatSession,
  historyFor,
} from "./chat";
import {
  HOLD_MS,
  IN_USE_MS,
  afterAnswer,
  afterTouch,
  holding,
  isControl,
  swallowNextClick,
  GHOST_HOLD_MAX_MS,
  ruleQuery,
  stillPicked,
} from "./rules";
import { Keys, edited, layoutOf } from "./keyboard";
import { ServerWatch, UP_MS, act, afterRefresh, backoff, type Seen, type WatchEvent } from "./server";

const html = (v: View) => renderToString(<ViewNode view={v} />);

describe("visibleCount", () => {
  it("shows everything that fits", () => {
    expect(visibleCount([20, 40, 60], 60, 15)).toBe(3);
    expect(visibleCount([], 0, 15)).toBe(0);
  });
  it("leaves room for the +N more line when something is cut", () => {
    // Items end at 20, 40, 60, 80; the card ends at 70; "+N more" needs 15.
    expect(visibleCount([20, 40, 60, 80], 70, 15)).toBe(2);
  });
  it("can show nothing but the +N more line", () => {
    expect(visibleCount([50, 100], 40, 15)).toBe(0);
  });
});

describe("view tree", () => {
  it("draws each widget with its own classes", () => {
    const out = html({
      type: "stack",
      direction: "row",
      children: [
        { type: "text", text: "07:30", style: "display" },
        { type: "badge", text: "today", tone: "accent" },
      ],
    });
    expect(out).toBe(
      '<div class="v-stack v-row"><p class="v-text v-display">07:30</p>' +
        '<span class="v-badge v-accent">today</span></div>',
    );
  });

  it("renders data as text, never as markup", () => {
    const out = html({
      type: "text",
      text: '<img src=x onerror="alert(1)">',
      style: "body",
    });
    expect(out).not.toContain("<img");
    expect(out).toContain("&lt;img");
  });

  it("does not let data pick class names", () => {
    const out = html({
      type: "badge",
      text: "x",
      tone: 'warning" onclick="x' as "warning",
    });
    expect(out).toBe('<span class="v-badge v-neutral">x</span>');
  });

  it("skips a widget it does not know instead of failing the card", () => {
    const out = html({
      type: "stack",
      direction: "column",
      children: [
        { type: "hologram" } as unknown as View,
        { type: "text", text: "still here", style: "body" },
      ],
    });
    expect(out).toContain("still here");
    expect(out).not.toContain("hologram");
  });

  it("puts list items in a fitting list with a hidden +N more line", () => {
    const out = html({
      type: "list",
      items: [
        { type: "text", text: "Milk", style: "body" },
        { type: "text", text: "Bread", style: "body" },
      ],
    });
    expect(out).toContain('<ul class="v-list">');
    expect(out).toContain("Milk");
    expect(out).toContain('<li class="v-more" hidden>');
  });
});

const display: DisplayInfo = {
  id: "kitchen-panel",
  name: "Kitchen",
  home_scene: "day",
  safe_mode: true,
  locked: true,
  rules: [],
  profile: {
    width: 1920,
    height: 860,
    orientation: "landscape",
    input: "touch",
  },
  scenes: [
    { id: "day", name: "Day" },
    { id: "night", name: "Night" },
  ],
};

const scene: Scene = {
  display: "kitchen-panel",
  scene: "day",
  name: "Day",
  grid: { columns: 4, rows: 2 },
  cards: [
    {
      id: "clock",
      kind: "basic.clock",
      x: 0,
      y: 0,
      w: 2,
      h: 1,
      view: { type: "text", text: "07:30", style: "display" },
    },
    { id: "gone", kind: "missing/kind", x: 2, y: 0, w: 1, h: 2, view: null },
  ],
};

describe("display", () => {
  const out = renderToString(
    <Display
      display={display}
      scene={scene}
      stale={false}
      onScene={() => {}}
    />,
  );

  it("places cards on the scene's grid", () => {
    expect(out).toContain("grid-template-columns:repeat(4, minmax(0, 1fr))");
    expect(out).toContain("grid-column:1 / span 2");
    expect(out).toContain("grid-row:1 / span 2");
  });

  it("shows safe mode and a button per scene, the current one pressed", () => {
    expect(out).toContain('aria-label="Safe mode: read-only. Tap to unlock it with the PIN."');
    expect(out).not.toContain("safe mode: read-only"); // a padlock, not words on every screen
    expect(out).toContain('class="dd-scene current" aria-pressed="true"');
    expect(out).toContain(">Night</button>");
  });

  it("says when a card has no pack", () => {
    expect(out).toContain("This card is not available.");
    expect(out).toContain('class="card card-missing-kind"');
  });

  it("hints at a card with nothing connected, which only the admin's preview gets", () => {
    expect(out).not.toContain("dd-unbound");
    const preview = renderToString(
      <Display
        display={{ ...display, acts: false }}
        scene={{ ...scene, cards: [{ ...scene.cards[0], unbound: true }] }}
        stale={false}
        onScene={() => {}}
      />,
    );
    expect(preview).toContain('<p class="dd-unbound">');
    expect(preview).toContain("Connect it on Settings.");
    expect(preview).toContain("07:30");
  });

  it("marks a board whose refresh failed", () => {
    const staleOut = renderToString(
      <Display
        display={display}
        scene={scene}
        stale={true}
        onScene={() => {}}
      />,
    );
    expect(staleOut).toContain("not updated");
  });

  it("draws a dim scene dark, and a day scene as the theme has it", () => {
    expect(out).toContain('class="dd-display"');
    const night = renderToString(
      <Display
        display={display}
        scene={{ ...scene, scene: "night", name: "Night", dim: true }}
        stale={false}
        onScene={() => {}}
      />,
    );
    expect(night).toContain('class="dd-display dd-dim"');
  });

  it("draws a button that a paired screen can press, locked or not (D59), and the preview can't", () => {
    const tick: Scene = {
      ...scene,
      cards: [
        {
          id: "chores",
          kind: "tasks",
          x: 0,
          y: 0,
          w: 2,
          h: 2,
          view: {
            type: "button",
            text: "Done",
            intent: "tasks.complete_item",
            params: { list: "chores", item: "c1" },
          },
        },
      ],
    };
    const draw = (d: DisplayInfo, onAct?: (r: ActRequest) => Promise<ActNote>) =>
      renderToString(
        <Display display={d} scene={tick} stale={false} onScene={() => {}} onAct={onAct} />,
      );
    const act = async () => null;
    const pressable = draw({ ...display, acts: true, locked: false }, act);
    expect(pressable).toContain(">Done</button>");
    expect(pressable).not.toContain("disabled");
    // Locked in safe mode, the button isn't greyed: the tap works, or opens the PIN pad (D59).
    expect(draw({ ...display, acts: true, locked: true }, act)).not.toContain("disabled");
    expect(draw({ ...display, acts: true, locked: true, while_locked: "everyday" }, act)).not.toContain("disabled");
    // The admin's preview: shown, not pressable.
    expect(draw({ ...display, acts: false, locked: false }, act)).toContain("disabled");
    // Nowhere to send a tap: no button.
    expect(draw({ ...display, acts: true, locked: false })).not.toContain("Done");
  });

  it("keeps grid numbers and class names sane whatever the server sends", () => {
    expect(positive(0)).toBe(1);
    expect(positive(Number.NaN)).toBe(1);
    expect(positive(3.7)).toBe(3);
    expect(cssIdent('a"b c')).toBe("a-b-c");
  });
});

describe("a tick's undo", () => {
  const offer: UndoOffer = {
    intent: "tasks.reopen_item",
    binding: "sample-tasks",
    params: { list: "chores", item: "c1" },
    label: "Feed the cat",
    seconds: 10,
  };

  it("takes only a well-formed offer from the answer", () => {
    expect(undoOffer({ status: "executed", undo: offer })).toEqual(offer);
    expect(undoOffer({ status: "executed" })).toBeNull();
    expect(undoOffer({ undo: { ...offer, params: { item: 1 } } })).toBeNull();
    expect(undoOffer({ undo: { ...offer, seconds: 0 } })).toBeNull();
    expect(undoOffer({ undo: { ...offer, seconds: 9999 } })?.seconds).toBe(60);
    expect(undoOffer("<html>")).toBeNull();
  });

  it("shows under the bar where a tap works now: unlocked, or everyday taps while locked (D59)", () => {
    const draw = (d: DisplayInfo) =>
      renderToString(
        <Display
          display={d}
          scene={scene}
          stale={false}
          onScene={() => {}}
          onAct={async () => null}
          undo={offer}
          onUndo={async () => null}
        />,
      );
    const shown = draw({ ...display, acts: true, locked: false });
    expect(shown).toContain("Done: Feed the cat");
    expect(shown).toContain(">Undo</button>");
    expect(draw({ ...display, acts: true, locked: true })).not.toContain("Undo");
    expect(draw({ ...display, acts: true, locked: true, while_locked: "everyday" })).toContain(">Undo</button>");
    expect(draw({ ...display, acts: false, locked: false })).not.toContain("Undo");
  });
});

describe("a tap that needs an adult (D59)", () => {
  const offer: ConfirmOffer = {
    id: "p1",
    words: "Remove event (calendar): Dentist",
    digest: "abc",
    expires_at: 4_000_000_000,
    pin: true,
  };

  it("takes only a well-formed confirmation from the answer", () => {
    expect(confirmOffer({ status: "proposed", confirm: offer })).toEqual(offer);
    expect(confirmOffer({ status: "proposed" })).toBeNull();
    expect(confirmOffer({ confirm: { ...offer, digest: 1 } })).toBeNull();
    expect(confirmOffer({ confirm: { ...offer, pin: "yes" } })?.pin).toBe(false);
    expect(confirmOffer("<html>")).toBeNull();
  });

  it("knows a refusal that asks for the PIN first", () => {
    expect(needsUnlock(403, { status: "denied", unlock: true })).toBe(true);
    expect(needsUnlock(403, { status: "denied", reason: "not granted" })).toBe(false);
    expect(needsUnlock(200, { unlock: true })).toBe(false);
  });

  it("shows what it would do, with a PIN pad where the display has a PIN, else Settings", () => {
    const draw = (c: ConfirmOffer) =>
      renderToString(
        <Display
          display={{ ...display, acts: true, locked: true, while_locked: "everyday" }}
          scene={scene}
          stale={false}
          onScene={() => {}}
          onAct={async () => null}
          confirm={c}
          onConfirm={async () => null}
        />,
      );
    const withPin = draw(offer);
    expect(withPin).toContain("needs an adult");
    expect(withPin).toContain("Remove event (calendar): Dentist");
    expect(withPin).toContain("Confirm with the PIN");
    const noPin = draw({ ...offer, pin: false });
    expect(noPin).not.toContain("Confirm with the PIN");
    expect(noPin).toContain("An adult confirms it in Settings.");
  });

  it("is never offered in the admin's preview", () => {
    const out = renderToString(
      <Display
        display={{ ...display, acts: false }}
        scene={scene}
        stale={false}
        onScene={() => {}}
        onAct={async () => null}
        confirm={offer}
        onConfirm={async () => null}
      />,
    );
    expect(out).not.toContain("needs an adult");
  });
});

describe("a tap's answer", () => {
  it("says nothing when done, waits for an adult in accent, and refuses in warning", () => {
    expect(actNote(200, {})).toBeNull();
    expect(actNote(202, { status: "proposed" })).toEqual({ text: "waiting for an adult", tone: "accent" });
    expect(actNote(403, { status: "denied", reason: "not granted" })).toEqual({ text: "not granted", tone: "warning" });
    expect(actNote(502, { status: "failed", error: "unreachable" })).toEqual({ text: "unreachable", tone: "warning" });
    expect(actNote(500, "<html>")).toEqual({ text: "that didn't work", tone: "warning" });
    expect(actNote(500, { reason: { html: 1 } })).toEqual({ text: "that didn't work", tone: "warning" });
  });
});

describe("a quiet chat on a shared screen", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("forgets text typed but never sent after five quiet minutes", () => {
    vi.useFakeTimers();
    const s = new ChatSession();
    s.type("my bank pin is");
    vi.advanceTimersByTime(FORGET_MS - 1);
    expect(s.state.draft).toBe("my bank pin is");
    vi.advanceTimersByTime(1);
    expect(s.state.draft).toBe("");
  });

  it("counts typing as activity, so someone still typing keeps their text", () => {
    vi.useFakeTimers();
    const s = new ChatSession();
    s.type("add oats");
    vi.advanceTimersByTime(FORGET_MS - 1000);
    s.type("add oats and lemons");
    vi.advanceTimersByTime(FORGET_MS - 1000);
    expect(s.state.draft).toBe("add oats and lemons");
  });

  it("forgets the conversation and the draft together", () => {
    vi.useFakeTimers();
    const s = new ChatSession();
    s.set({ turns: [{ role: "user", text: "hello" }, { role: "assistant", text: "hi" }] });
    s.quiet();
    s.type("one more");
    vi.advanceTimersByTime(FORGET_MS);
    expect(s.state.turns).toEqual([]);
    expect(s.state.draft).toBe("");
  });

  it("forgets nothing while a reply is arriving", () => {
    vi.useFakeTimers();
    const s = new ChatSession();
    s.set({ turns: [{ role: "user", text: "hello" }] });
    s.quiet();
    vi.advanceTimersByTime(FORGET_MS - 1000);
    // A new turn starts: the earlier quiet timer must not fire under it.
    s.awake();
    s.set({ busy: true, turns: [...s.state.turns, { role: "assistant", text: "" }] });
    s.type("next");
    vi.advanceTimersByTime(FORGET_MS * 2);
    expect(s.state.turns.length).toBe(2);
    expect(s.state.draft).toBe("next");
  });
});

describe("a chat card that fits its cell", () => {
  it("shows a reply without its leading and trailing blank lines", () => {
    expect(tidy("\n\n  Added oats to the groceries.\n\n")).toBe("Added oats to the groceries.");
    const s = chatSession("tidy-helper");
    s.set({
      busy: false,
      turns: [
        { role: "user", text: "add oats" },
        { role: "assistant", text: "\n\nAdded oats.\n" },
      ],
    });
    const out = renderToString(<Chat name="Helper" binding="tidy-helper" />);
    expect(out).toContain(">Added oats.</p>");
  });

  it("shows no bubble of only blank lines: '…' while the reply arrives, nothing after", () => {
    const s = chatSession("blank-helper");
    s.set({ busy: true, turns: [{ role: "user", text: "hi" }, { role: "assistant", text: "\n\n" }] });
    expect(renderToString(<Chat name="Helper" binding="blank-helper" />)).toContain(">…</p>");
    s.set({ busy: false });
    const after = renderToString(<Chat name="Helper" binding="blank-helper" />);
    expect(after).not.toContain("v-chat-assistant");
  });

  it("keeps the box and Send below a long conversation, outside the part that scrolls", () => {
    const s = chatSession("long-helper");
    s.set({
      busy: false,
      turns: Array.from({ length: 12 }, (_, i) => ({
        role: i % 2 ? ("assistant" as const) : ("user" as const),
        text: "turn " + i,
      })),
    });
    const out = renderToString(<Chat name="Helper" binding="long-helper" />);
    // The turns are one scrolling list; the form comes after it, never inside it.
    const list = out.indexOf('class="v-chat-turns"');
    const form = out.indexOf('class="v-chat-form"');
    expect(list).toBeGreaterThan(-1);
    expect(form).toBeGreaterThan(out.lastIndexOf("turn 11"));
    expect(out.slice(list, form)).not.toContain("v-chat-input");
  });

  it("opens while in use and goes back a minute after its last use", () => {
    const t = 10_000_000;
    expect(chatOpen(0, t, false)).toBe(false);
    expect(chatOpen(t, t + 1000, false)).toBe(true);
    expect(chatOpen(t, t + IN_USE_MS - 1, false)).toBe(true);
    expect(chatOpen(t, t + IN_USE_MS, false)).toBe(false);
    // A reply still arriving keeps it open, however long ago the question was.
    expect(chatOpen(t, t + 10 * IN_USE_MS, true)).toBe(true);
    const s = chatSession("open-helper");
    s.set({ used: Date.now() });
    expect(renderToString(<Chat name="Helper" binding="open-helper" />)).toContain('class="v-chat v-chat-open"');
    s.set({ used: 0 });
    expect(renderToString(<Chat name="Helper" binding="open-helper" />)).toContain('class="v-chat"');
  });

  it("puts Done in the form row beside Send, never above the conversation", () => {
    const s = chatSession("done-helper");
    s.set({ used: Date.now(), turns: [{ role: "user", text: "hi" }] });
    const out = renderToString(<Chat name="Helper" binding="done-helper" />);
    const form = out.indexOf('class="v-chat-form"');
    const done = out.indexOf('class="v-chat-close"');
    expect(form).toBeGreaterThan(-1);
    expect(done).toBeGreaterThan(out.indexOf('class="v-chat-send"'));
    expect(out.slice(form, out.indexOf("</form>", form))).toContain("Done");
    // Not a submit: closing never sends what was typed.
    expect(out.slice(done - 40, done)).toContain('type="button"');
    s.set({ used: 0 });
    expect(renderToString(<Chat name="Helper" binding="done-helper" />)).not.toContain("v-chat-close");
  });

  it("opens larger only from a small card: a day board's cell, not the workshop's board", () => {
    const view = { width: 1920, height: 860 };
    expect(wantsRoom({ width: 470, height: 255 }, view)).toBe(true);
    expect(wantsRoom({ width: 470, height: 520 }, view)).toBe(true);
    expect(wantsRoom({ width: 1420, height: 780 }, view)).toBe(false);
  });
});

describe("the admin's preview", () => {
  const note = "This browser is signed in to Settings, so it shows a preview and can't be one of this display's screens.";
  it("says on the board why this browser can't be a screen, and nothing on a screen", () => {
    const base = { stale: false, onScene: () => {} };
    const scene = { scene: "s", name: "S", grid: { columns: 1, rows: 1 }, cards: [] } as unknown as Scene;
    const shown = { id: "d", name: "D", home_scene: "s", safe_mode: false, locked: false, rules: [], profile: { width: 1, height: 1, orientation: "landscape", input: "touch" }, scenes: [] } as unknown as DisplayInfo;
    const preview = renderToString(<Display display={{ ...shown, preview_note: note }} scene={scene} {...base} />);
    expect(preview).toContain('class="dd-preview-note"');
    expect(preview).toContain("signed in to Settings");
    const screen = renderToString(<Display display={{ ...shown, acts: true }} scene={scene} {...base} />);
    expect(screen).not.toContain("dd-preview-note");
  });

  it("has the chat card say why it can't send, with the box and Send disabled", () => {
    const out = renderToString(
      <PreviewNote.Provider value={note}>
        <Chat name="Helper" binding="preview-helper" />
      </PreviewNote.Provider>,
    );
    expect(out).toContain("signed in to Settings");
    expect(out).toMatch(/<input[^>]*disabled/);
    expect(out).toMatch(/<button class="v-chat-send"[^>]*disabled/);
    // On a screen: nothing of the kind.
    const screen = renderToString(<Chat name="Helper" binding="preview-helper" />);
    expect(screen).not.toContain("signed in to Settings");
  });
});

describe("a chat card across scene changes", () => {
  it("finds its typed text, turns and a reply still arriving after the card is drawn again", () => {
    const s = chatSession("house-helper");
    s.set({
      draft: "and some eggs",
      busy: true,
      turns: [
        { role: "user", text: "add milk to the groceries" },
        { role: "assistant", text: "Added milk" },
      ],
    });
    // The scene changed away and back: the card is a new one, drawn from the same conversation.
    const again = renderToString(<Chat name="House helper" binding="house-helper" />);
    expect(again).toContain('value="and some eggs"');
    expect(again).toContain("add milk to the groceries");
    expect(again).toContain("Added milk");
    // The reply is still arriving: the box waits for it.
    expect(again).toMatch(/<input[^>]*disabled/);
    // Another assistant's card has its own conversation.
    const other = renderToString(<Chat name="Workshop" binding="workshop-helper" />);
    expect(other).not.toContain("add milk");
    expect(other).not.toContain("and some eggs");
    expect(chatSession("house-helper")).toBe(s);
  });
});

describe("scene rules", () => {
  const show = { rule: 0, scene: "pictures", back: "touch" as const };

  it("moves to a rule's scene and remembers where it came from", () => {
    const m = afterAnswer("board", null, { holds: [true], show });
    expect(m).toEqual({
      scene: "pictures",
      ruled: { rule: 0, from: "board", back: "touch" },
    });
  });

  it("stays when nothing holds, or when already there", () => {
    expect(
      afterAnswer("board", null, { holds: [false], show: null }),
    ).toBeNull();
    expect(afterAnswer("pictures", null, { holds: [true], show })).toBeNull();
  });

  it("comes back on a touch for back = touch, and only then", () => {
    const ruled = { rule: 0, from: "board", back: "touch" as const };
    expect(
      afterAnswer("pictures", ruled, { holds: [false], show: null }),
    ).toBeNull();
    expect(afterTouch(ruled)).toEqual({ scene: "board", ruled: null });
    expect(afterTouch(null)).toBeNull();
  });

  it("comes back when the rule stops holding for back = clear", () => {
    const ruled = { rule: 1, from: "board", back: "clear" as const };
    expect(
      afterAnswer("night", ruled, { holds: [false, true], show: null }),
    ).toBeNull();
    expect(
      afterAnswer("night", ruled, { holds: [false, false], show: null }),
    ).toEqual({
      scene: "board",
      ruled: null,
    });
    // A touch brings it back too; the rule moves it there again once the screen is unused.
    expect(afterTouch(ruled)).toEqual({ scene: "board", ruled: null });
  });

  // Field case (a kitchen panel): rule 0 the night clock (hour >= 21 || hour < 6, back clear),
  // rule 1 the picture show (idle >= 300, back touch). The idle board went to the picture show at
  // 20:55 and stayed there all night.
  it("acts on a night control with one tap, and leaves the scene for a tap anywhere else", () => {
    const night = { rule: 0, from: "board", back: "clear" as const };
    // A timer's Pause on the night clock: it acts, and the screen stays on night.
    expect(afterTouch(night, true)).toBeNull();
    // Anywhere else on night: back to the board, as ruled.
    expect(afterTouch(night, false)).toEqual({ scene: "board", ruled: null });
    // The picture show has nothing to press: any touch comes back, a control's or not.
    const pictures = { rule: 1, from: "board", back: "touch" as const };
    expect(afterTouch(pictures, true)).toEqual({ scene: "board", ruled: null });
    // What counts as a control: the element or one of its ancestors matching a control.
    const el = (matches: boolean) => ({ closest: () => (matches ? {} : null) });
    expect(isControl(el(true) as unknown as EventTarget)).toBe(true);
    expect(isControl(el(false) as unknown as EventTarget)).toBe(false);
    expect(isControl(null)).toBe(false);
    expect(isControl({} as EventTarget)).toBe(false);
    // A disabled control (a locked screen's timer button) presses nothing: it isn't one.
    let asked = "";
    isControl({ closest: (s: string) => ((asked = s), null) } as unknown as EventTarget);
    const parts = asked.split(", ");
    expect(parts.every((p) => p.endsWith(':not([aria-disabled="true"])'))).toBe(true);
    for (const tag of ["button", "input", "select", "textarea"]) {
      expect(parts).toContain(`${tag}:not(:disabled):not([aria-disabled="true"])`);
    }
  });

  it("swallows the one click that follows a touch that changed the scene", () => {
    // The document, capturing: in a page it sees the click before the control under the finger.
    // Here the control's listener sits on the same target, after it.
    // A screen: the swallow on it first (capturing on the document), then the control's listener.
    let timers: [number, () => void][] = [];
    const timer = (f: () => void, ms: number) => {
      timers.push([ms, f]);
    };
    const expire = (ms: number) => timers.find(([m]) => m === ms)![1]();
    const screen = () => {
      timers = [];
      const doc = new EventTarget();
      const s = { pressed: 0 };
      swallowNextClick(doc, 800, timer);
      doc.addEventListener("click", () => s.pressed++);
      return {
        s,
        click: () => doc.dispatchEvent(new Event("click", { cancelable: true })),
        up: () => doc.dispatchEvent(new Event("pointerup")),
        cancel: () => doc.dispatchEvent(new Event("pointercancel")),
      };
    };
    // The ghost click from the same touch, as the finger lifts: swallowed, its default cancelled.
    let t = screen();
    t.up();
    expect(t.click()).toBe(false);
    expect(t.s.pressed).toBe(0);
    // The next, a real tap: it presses.
    expect(t.click()).toBe(true);
    expect(t.s.pressed).toBe(1);
    // No click within the time after the finger lifts: nothing is swallowed after it.
    t = screen();
    t.up();
    expire(800);
    expect(t.click()).toBe(true);
    expect(t.s.pressed).toBe(1);
    // A press held longer than the window: the window starts only when it lifts, so its click is
    // still swallowed.
    t = screen();
    expect(timers.map(([m]) => m)).toEqual([GHOST_HOLD_MAX_MS]);
    t.up();
    expect(timers.map(([m]) => m)).toEqual([GHOST_HOLD_MAX_MS, 800]);
    expect(t.click()).toBe(false);
    expect(t.s.pressed).toBe(0);
    // A cancelled touch sends no click: the next tap presses.
    t = screen();
    t.cancel();
    expect(t.click()).toBe(true);
    expect(t.s.pressed).toBe(1);
    // A finger that never lifts, as far as the screen knows: after the cap, nothing is swallowed.
    t = screen();
    expire(GHOST_HOLD_MAX_MS);
    expect(t.click()).toBe(true);
    expect(t.s.pressed).toBe(1);
  });

  it("lets an earlier rule win over the scene a later one moved to, and comes back to where it began", () => {
    const night = { rule: 0, scene: "night", back: "clear" as const };
    const pictures = { rule: 1, scene: "pictures", back: "touch" as const };
    // 20:55, idle: the picture show.
    const m1 = afterAnswer("board", null, { holds: [false, true], show: pictures });
    expect(m1).toEqual({ scene: "pictures", ruled: { rule: 1, from: "board", back: "touch" } });
    // 21:00, still untouched: night, remembering the board.
    const m2 = afterAnswer("pictures", m1!.ruled, { holds: [true, true], show: night });
    expect(m2).toEqual({ scene: "night", ruled: { rule: 0, from: "board", back: "clear" } });
    // All night: night stays (a later rule never takes over).
    expect(afterAnswer("night", m2!.ruled, { holds: [true, true], show: pictures })).toBeNull();
    // A touch at 21:30: the board; a minute unused (the server's show is night again): night.
    expect(afterTouch(m2!.ruled)).toEqual({ scene: "board", ruled: null });
    const held = holding(false, 0, IN_USE_MS - 1);
    expect(afterAnswer("board", null, { holds: [true, false], show: night }, held)).toBeNull();
    const m3 = afterAnswer("board", null, { holds: [true, false], show: night }, holding(false, 0, IN_USE_MS));
    expect(m3).toEqual({ scene: "night", ruled: { rule: 0, from: "board", back: "clear" } });
    // 06:00: night stops holding, and the screen goes back to the board, not the picture show.
    expect(afterAnswer("night", m2!.ruled, { holds: [false, true], show: pictures })).toEqual({
      scene: "board",
      ruled: null,
    });
    // A later rule never displaces an earlier one's scene, nor does the same rule move again.
    expect(afterAnswer("pictures", m1!.ruled, { holds: [false, true], show: null })).toBeNull();
  });

  it("leaves a scene chosen by hand while it holds, and moves once the hold ends", () => {
    const night = { rule: 0, scene: "night", back: "clear" as const };
    const t0 = 1_000_000;
    // Chosen by hand at t0, then used (typing) a minute later.
    const lastUse = t0 + 60_000;
    expect(holding(true, lastUse, lastUse + 10_000)).toBe(true);
    expect(afterAnswer("board", null, { holds: [true], show: night }, true)).toBeNull();
    // Still holding just before HOLD_MS after the last use; not at HOLD_MS.
    expect(holding(true, lastUse, lastUse + HOLD_MS - 1)).toBe(true);
    expect(holding(true, lastUse, lastUse + HOLD_MS)).toBe(false);
    // Once it ends, the rules take over again, remembering the chosen scene.
    expect(afterAnswer("board", null, { holds: [true], show: night }, false)).toEqual({
      scene: "night",
      ruled: { rule: 0, from: "board", back: "clear" },
    });
  });

  it("stops counting a scene as chosen by hand once its hold ends", () => {
    const lastUse = 3_000_000;
    expect(stillPicked(true, lastUse, lastUse + HOLD_MS - 1)).toBe(true);
    expect(stillPicked(true, lastUse, lastUse + HOLD_MS)).toBe(false);
    expect(stillPicked(false, lastUse, lastUse + 1)).toBe(false);
    // Then a later use holds it only as any scene in use: a minute, not five.
    const later = lastUse + HOLD_MS + 60_000;
    expect(holding(stillPicked(false, later, later), later, later + IN_USE_MS)).toBe(false);
  });

  it("holds any scene while the screen is in use, a minute after its last use", () => {
    const night = { rule: 0, scene: "night", back: "clear" as const };
    // Typing on the day board the rules showed, at 20:59; the night rule holds at 21:00.
    const lastUse = 2_000_000;
    expect(IN_USE_MS).toBe(60_000);
    expect(holding(false, lastUse, lastUse + 10_000)).toBe(true);
    expect(afterAnswer("board", null, { holds: [true], show: night }, true)).toBeNull();
    expect(holding(false, lastUse, lastUse + IN_USE_MS - 1)).toBe(true);
    expect(holding(false, lastUse, lastUse + IN_USE_MS)).toBe(false);
    // A scene chosen by hand holds longer.
    expect(holding(true, lastUse, lastUse + IN_USE_MS)).toBe(true);
  });

  it("holds for as long as the picture show waits, so idle still leads to the picture show", () => {
    expect(HOLD_MS).toBe(300_000);
    const pictures = { rule: 1, scene: "pictures", back: "touch" as const };
    const lastUse = 5_000_000;
    const now = lastUse + 300_000;
    expect(afterAnswer("board", null, { holds: [false, true], show: pictures }, holding(true, lastUse, now)))
      .toEqual({ scene: "pictures", ruled: { rule: 1, from: "board", back: "touch" } });
  });

  it("takes a screen in use back only once it's no longer in use", () => {
    const ruled = { rule: 0, from: "board", back: "clear" as const };
    expect(afterAnswer("night", ruled, { holds: [false], show: null }, true)).toBeNull();
    expect(afterAnswer("night", ruled, { holds: [false], show: null }, false)).toEqual({
      scene: "board",
      ruled: null,
    });
  });

  it("reports idle seconds and the screen's local time", () => {
    const q = new URLSearchParams(
      ruleQuery("board", 301_900, new Date(2026, 11, 4, 22, 5)),
    );
    expect(q.get("scene")).toBe("board");
    expect(q.get("idle")).toBe("301");
    expect(q.get("hour")).toBe("22");
    expect(q.get("minute")).toBe("5");
    expect(q.get("weekday")).toBe("5");
  });

  it("uses the household's time zone, across a daylight-saving change", () => {
    const at = (iso: string) =>
      new URLSearchParams(ruleQuery("board", 0, new Date(iso), "Pacific/Auckland"));
    // The night clocks go forward there (Sunday 27 September 2026): 01:30 (UTC+12), then 03:30 (UTC+13).
    const before = at("2026-09-26T13:30:00Z");
    expect([before.get("hour"), before.get("minute"), before.get("weekday")]).toEqual(["1", "30", "0"]);
    const after = at("2026-09-26T14:30:00Z");
    expect([after.get("hour"), after.get("minute"), after.get("weekday")]).toEqual(["3", "30", "0"]);
    // Midnight is hour 0, not 24.
    expect(at("2026-12-04T11:00:00Z").get("hour")).toBe("0");
  });

  it("falls back to the screen's own time for a zone the browser doesn't know", () => {
    const now = new Date(2026, 11, 4, 22, 5);
    expect(ruleQuery("board", 0, now, "Nowhere/Special")).toBe(ruleQuery("board", 0, now));
  });
});

describe("safe mode", () => {
  it("says what the PIN is for: everything, or changes that need an adult (D59)", () => {
    const base = {
      id: "panel",
      name: "Panel",
      home_scene: "board",
      safe_mode: true,
      profile: {
        width: 1,
        height: 1,
        orientation: "landscape" as const,
        input: "touch",
      },
      scenes: [{ id: "board", name: "Board" }],
      rules: [],
    };
    const scene = {
      display: "panel",
      scene: "board",
      name: "Board",
      grid: { columns: 1, rows: 1 },
      cards: [],
    };
    const locked = renderToString(
      <Display
        display={{ ...base, locked: true }}
        scene={scene}
        stale={false}
        onScene={() => {}}
      />,
    );
    expect(locked).toContain("Safe mode: read-only");
    const everyday = renderToString(
      <Display
        display={{ ...base, locked: true, while_locked: "everyday" }}
        scene={scene}
        stale={false}
        onScene={() => {}}
      />,
    );
    expect(everyday).toContain("Safe mode: the PIN is for changes that need an adult");
    expect(everyday).not.toContain("read-only");
    expect(safeModeLabel(true)).toBe("Safe mode: the PIN is for changes that need an adult");
    expect(safeModeLabel(false)).toBe("Safe mode: read-only");
    const open = renderToString(
      <Display
        display={{ ...base, locked: false }}
        scene={scene}
        stale={false}
        onScene={() => {}}
      />,
    );
    expect(open).toContain("Unlocked: tap to lock");
  });
});

describe("image", () => {
  it("draws a picture from the portal's media route", () => {
    const out = html({
      type: "image",
      src: "/media/photos/p1",
      alt: "First tomatoes",
      fit: "contain",
    });
    expect(out).toContain('class="v-image v-contain"');
    expect(out).toContain('src="/media/photos/p1"');
    expect(out).toContain('alt="First tomatoes"');
  });

  it("draws nothing for any other address, whatever the server sent", () => {
    for (const src of [
      "https://elsewhere.example/a.jpg",
      "//elsewhere.example/a.jpg",
      "/api/v0/people",
      "/media/../d/x",
      "/media/a\\b",
      "/media/%2F%2Felsewhere.example",
      "/media/a b",
      "javascript:alert(1)",
      "/media/%2e%2e/api/v0/people",
      "/media/.%2e/settings",
      "/media/%2E./x",
      "/media/..?x=1",
      "/media/..#x",
      "/media/a/.%2E",
      "/media/photos",
      "/media/photos/p1/x",
      "/media/photos/p1?x=1",
      "/media/photos/p1?size=small&x=1",
      "/media/photos/p1#f",
      "/media/Photos/p1",
      "/media/photos/p1.jpg",
      "/media/photos/p1?size=",
    ]) {
      expect(mediaPath(src)).toBe(false);
      expect(html({ type: "image", src, alt: "x", fit: "cover" })).toBe("");
    }
    expect(mediaPath("/media/music/kitchen-speaker")).toBe(true);
    expect(mediaPath("/media/immich-1/a_B-9?size=thumbnail")).toBe(true);
  });
});

describe("chime", () => {
  const timers = (keys: string[]): View => ({
    type: "list",
    items: keys.map((key) => ({ type: "stack", direction: "row", children: [{ type: "chime", key }] })),
  });

  it("draws nothing, and its keys are found in the views", () => {
    expect(html({ type: "chime", key: "timer:pasta" })).toBe("");
    expect(chimeKeys([timers(["timer:pasta", "timer:bread"]), null])).toEqual(["timer:pasta", "timer:bread"]);
  });

  it("plays when a key appears between refreshes, never on the first load", () => {
    // First load: a timer already done (or one a provider reports as done while idle) is quiet.
    expect(chimesToPlay(null, ["timer:pasta"])).toEqual([]);
    // The same again: quiet.
    expect(chimesToPlay(new Set(["timer:pasta"]), ["timer:pasta"])).toEqual([]);
    // Another timer finishes: it plays.
    expect(chimesToPlay(new Set(["timer:pasta"]), ["timer:pasta", "timer:bread"])).toEqual(["timer:bread"]);
  });

  it("plays again on the next cycle of the same timer", () => {
    // Done, then started again (no chime key while it runs), then done again: plays twice.
    let before: Set<string> | null = new Set<string>();
    const cycle = [["timer:pasta"], [], ["timer:pasta"]];
    const played = cycle.map((keys) => {
      const p = chimesToPlay(before, keys);
      before = new Set(keys);
      return p;
    });
    expect(played).toEqual([["timer:pasta"], [], ["timer:pasta"]]);
  });
});

describe("chat", () => {
  it("draws the box and nothing of a conversation yet", () => {
    const out = html({ type: "chat", name: "House helper", binding: "assistant-sample" });
    expect(out).toContain('placeholder="Ask House helper"');
    expect(out).toContain("v-chat-form");
    expect(out).not.toContain("v-chat-turn ");
  });

  it("escapes the assistant's name", () => {
    const out = html({ type: "chat", name: "<b>x</b>", binding: "b" });
    expect(out).not.toContain("<b>x</b>");
  });

  it("splits server-sent events however the chunks fall", () => {
    const s = new EventSplitter();
    expect(s.push('event: delta\ndata: {"text":"Hel')).toEqual([]);
    expect(s.push('lo"}\n\nevent: done\r\ndata: {}\r\n\n')).toEqual([
      { event: "delta", data: '{"text":"Hello"}' },
      { event: "done", data: "{}" },
    ]);
  });

  it("sends at most the latest turns, each within the limit", () => {
    const turns = Array.from({ length: 30 }, (_, i) => ({
      role: (i % 2 ? "assistant" : "user") as "user" | "assistant",
      text: i === 29 ? "x".repeat(3000) : `t${i}`,
    }));
    const h = historyFor(turns);
    expect(h).toHaveLength(MAX_HISTORY);
    expect(h[0].text).toBe("t10");
    expect(h[h.length - 1].text).toHaveLength(2000);
    expect(historyFor([{ role: "assistant", text: "" }])).toEqual([]);
  });
});

describe("waiting notice", () => {
  it("is nothing when nothing waits", () => {
    expect(renderToString(<WaitingNotice waiting={[]} />)).toBe("");
  });

  it("names the first proposal, how many more, and where to answer, with no buttons", () => {
    const out = renderToString(
      <WaitingNotice
        waiting={[
          { intent: "tasks.remove_item", from: "House helper", for: "Juniper", expires_at: 1 },
          { intent: "ledger.post", from: "<b>Bot</b>", expires_at: 2 },
        ]}
      />,
    );
    expect(out).toContain("tasks.remove_item");
    expect(out).toContain("from House helper for Juniper and 1 more");
    expect(out).toContain("Confirm or decline in Settings");
    expect(out).not.toContain("<button");
    expect(out).not.toContain("<b>Bot</b>");
  });
});

describe("server watch", () => {
  // A probe that answers from a script: a Seen, or "down" for a failed ask.
  const scripted = (answers: (Seen | "down")[]) => {
    let i = 0;
    return async () => {
      const a = answers[Math.min(i++, answers.length - 1)];
      if (a === "down") throw new Error("connection refused");
      return a;
    };
  };
  const run = async (answers: (Seen | "down")[]) => {
    const events: WatchEvent[] = [];
    const w = new ServerWatch(scripted(answers), (e) => events.push(e));
    const waits: number[] = [];
    for (let k = 0; k < answers.length; k++) waits.push(await w.tick());
    return { events, waits };
  };
  const v1a: Seen = { version: "0.1.0", start: "a" };

  it("says reconnecting while the server is away, backing off, and back when it answers", async () => {
    const { events, waits } = await run([v1a, "down", "down", "down", v1a]);
    expect(events).toEqual(["down", "back"]);
    expect(waits).toEqual([UP_MS, 2000, 4000, 8000, UP_MS]);
  });

  it("tells a restart (a new start, the same version) so the board reads everything again", async () => {
    const { events } = await run([v1a, "down", { version: "0.1.0", start: "b" }, { version: "0.1.0", start: "b" }]);
    expect(events).toEqual(["down", "restarted"]);
  });

  it("tells an upgrade (a new version) so the page reloads with the new script", async () => {
    const { events } = await run([v1a, "down", { version: "0.2.0", start: "b" }]);
    expect(events).toEqual(["down", "upgraded"]);
  });

  it("starts quietly, and waits out a server that was away from the first ask", async () => {
    expect((await run([v1a, v1a])).events).toEqual([]);
    expect((await run(["down", v1a])).events).toEqual(["down", "back"]);
  });

  it("reloads the page for a new version, and tells the board everything else", async () => {
    const reloads: number[] = [];
    const told: WatchEvent[] = [];
    const kept: string[] = [];
    const memo = { has: (v: string) => kept.includes(v), add: (v: string) => void kept.push(v) };
    const to = { reload: () => reloads.push(1), tell: (n: WatchEvent) => told.push(n), memo };
    const w = new ServerWatch(scripted([v1a, "down", { version: "0.2.0", start: "b" }]), (e, s) => act(e, s?.version, to));
    for (let k = 0; k < 3; k++) await w.tick();
    expect(reloads).toEqual([1]);
    expect(told).toEqual(["down"]);
    expect(kept).toEqual(["0.2.0"]);
  });

  it("reloads at most once per version, so two versions at one address can't loop", async () => {
    // Each page load is a new watch that first sees one version and then the other, as two servers
    // of different versions behind one address would answer; the tab's memo outlives the reloads.
    const kept: string[] = [];
    const memo = { has: (v: string) => kept.includes(v), add: (v: string) => void kept.push(v) };
    const reloads: string[] = [];
    const told: WatchEvent[] = [];
    for (let load = 0; load < 4; load++) {
      const [a, b] = load % 2 === 0 ? ["0.1.0", "0.2.0"] : ["0.2.0", "0.1.0"];
      const w = new ServerWatch(
        scripted([{ version: a, start: "x" }, { version: b, start: "y" }]),
        (e, s) => act(e, s?.version, { reload: () => reloads.push(s?.version ?? ""), tell: (n) => told.push(n), memo }),
      );
      await w.tick();
      await w.tick();
    }
    // One reload for 0.2.0, one for 0.1.0, then never again: the board just reads everything.
    expect(reloads).toEqual(["0.2.0", "0.1.0"]);
    expect(told).toEqual(["restarted", "restarted"]);
  });

  it("tells an upgrade once, even when the page doesn't reload for it", async () => {
    // The tab already reloaded for 0.2.0: the board is told "restarted" once, then nothing while
    // 0.2.0 keeps answering, rather than a re-read every 15 s for good.
    const kept = ["0.2.0"];
    const memo = { has: (v: string) => kept.includes(v), add: (v: string) => void kept.push(v) };
    const reloads: number[] = [];
    const told: WatchEvent[] = [];
    const w = new ServerWatch(
      scripted([v1a, { version: "0.2.0", start: "b" }, { version: "0.2.0", start: "b" }, { version: "0.2.0", start: "b" }]),
      (e, s) => act(e, s?.version, { reload: () => reloads.push(1), tell: (n) => told.push(n), memo }),
    );
    for (let k = 0; k < 4; k++) await w.tick();
    expect(reloads).toEqual([]);
    expect(told).toEqual(["restarted"]);
  });

  it("backs off to 30 seconds at most", () => {
    expect([1, 2, 3, 4, 5, 9].map(backoff)).toEqual([2000, 4000, 8000, 16000, 30000, 30000]);
  });
});

describe("a refresh after the server comes back", () => {
  const failing: Scene = {
    ...scene,
    cards: [{ id: "show", kind: "photo", x: 0, y: 0, w: 4, h: 2, view: { type: "text", text: "Immich answered with an error (HTTP 400).", style: "caption" } }],
  };
  const good: Scene = {
    ...scene,
    cards: [{ id: "show", kind: "photo", x: 0, y: 0, w: 4, h: 2, view: { type: "text", text: "Lanterns by the pond", style: "body" } }],
  };
  const draw = (s: Scene, stale: boolean) =>
    renderToString(<Display display={display} scene={s} stale={stale} onScene={() => {}} />);

  it("keeps the board, marked, while the data route fails, and clears a card's error on the next good data", () => {
    let b = { data: failing, stale: false };
    b = afterRefresh(b, { ok: false });
    expect(b.stale).toBe(true);
    expect(draw(b.data, b.stale)).toContain("HTTP 400");
    expect(draw(b.data, b.stale)).toContain("not updated");
    b = afterRefresh(b, { ok: true, data: good });
    expect(b.stale).toBe(false);
    const out = draw(b.data, b.stale);
    expect(out).not.toContain("HTTP 400");
    expect(out).not.toContain("not updated");
    expect(out).toContain("Lanterns by the pond");
  });

  it("says reconnecting, calmly, while the server is away", () => {
    const out = renderToString(
      <Display display={display} scene={failing} stale={true} reconnecting={true} onScene={() => {}} />,
    );
    expect(out).toContain("reconnecting");
    expect(out).not.toContain("not updated");
  });
});

describe("a picture that can't be loaded", () => {
  it("is drawn as a plain picture from the media route until it fails", () => {
    const out = renderToString(
      <ViewNode view={{ type: "image", src: "/media/family-photos/p-1", alt: "A photo", fit: "cover" }} />,
    );
    expect(out).toContain('src="/media/family-photos/p-1"');
    expect(out).toContain("v-image v-cover");
  });

  it("makes the screen read its scene again, at most once every few seconds", () => {
    expect(missRefreshDue(undefined, 1_000)).toBe(true);
    expect(missRefreshDue(1_000, 1_000 + MISS_REFRESH_MS - 1)).toBe(false);
    expect(missRefreshDue(1_000, 1_000 + MISS_REFRESH_MS)).toBe(true);
  });
});

describe("a picture that failed to load", () => {
  it("is tried again after a while, so a passing failure doesn't hide it for good", () => {
    expect(retryDue(undefined, 5_000)).toBe(true);
    expect(retryDue(5_000, 5_000 + MISS_RETRY_MS - 1)).toBe(false);
    expect(retryDue(5_000, 5_000 + MISS_RETRY_MS)).toBe(true);
    expect(MISS_RETRY_MS).toBeGreaterThan(5_000);
  });
});

describe("the on-screen keyboard", () => {
  it("draws a 3x4 digit pad with delete and the enter label", () => {
    const html = renderToString(<Keys layout="digits" onKey={() => {}} onBack={() => {}} onEnter={() => {}} enterLabel="Confirm" />);
    const keys = html.match(/<button/g) ?? [];
    expect(keys.length).toBe(12);
    for (const d of "0123456789") expect(html).toContain(">" + d + "</button>");
    expect(html).toContain('aria-label="Delete"');
    expect(html).toContain(">Confirm</button>");
    // Buttons only: never a submit, so a key can't send a form by itself.
    expect(html).not.toContain('type="submit"');
  });

  it("draws letters with shift, 123, space and send", () => {
    const html = renderToString(<Keys layout="text" onKey={() => {}} onBack={() => {}} onEnter={() => {}} />);
    for (const ch of "qwertyuiopasdfghjklzxcvbnm") expect(html).toContain(">" + ch + "</button>");
    expect(html).toContain('aria-label="Shift"');
    expect(html).toContain('aria-label="Numbers and symbols"');
    expect(html).toContain('aria-label="Space"');
    expect(html).toContain(">Send</button>");
  });

  it("edits a value as a key would, at the caret, within maxLength", () => {
    expect(edited("pas", 3, 3, "t")).toEqual({ value: "past", caret: 4 });
    expect(edited("past", 2, 2, "Backspace")).toEqual({ value: "pst", caret: 1 });
    expect(edited("past", 1, 3, "Backspace")).toEqual({ value: "pt", caret: 1 });
    expect(edited("", 0, 0, "Backspace")).toBeNull();
    expect(edited("1234", 4, 4, "5", 4)).toBeNull();
    expect(edited("ab", 1, 1, " ")).toEqual({ value: "a b", caret: 2 });
  });

  it("gives digits to a numeric field, letters to a text one, nothing to a field that opts out", () => {
    const f = { type: "text", inputMode: "", disabled: false, readOnly: false };
    expect(layoutOf(f)).toBe("text");
    expect(layoutOf({ ...f, type: "password", inputMode: "numeric" })).toBe("digits");
    // Once marked (inputMode set to "none" so no system keyboard shows), the mark decides.
    expect(layoutOf({ ...f, type: "password", inputMode: "none", layout: "digits" })).toBe("digits");
    expect(layoutOf({ ...f, keys: "off" })).toBeNull();
    expect(layoutOf({ ...f, disabled: true })).toBeNull();
    expect(layoutOf({ ...f, type: "checkbox" })).toBeNull();
  });
});

describe("a proposal confirmed on the display", () => {
  const p = {
    id: "p1",
    intent: "tasks.remove_item",
    message: "waiting",
    words: "Remove item (tasks): item \u201cg1\u201d",
    digest: "d",
    pin: true,
    expiresAt: 0,
  };
  it("offers the PIN, closed until asked for", () => {
    const html = renderToString(<ProposalPin p={p} onConfirm={async () => null} />);
    expect(html).toContain("Confirm with the PIN");
    expect(html).not.toContain("dd-keys");
  });
  it("says done once it is, with no PIN button", () => {
    const html = renderToString(<ProposalView p={{ ...p, outcome: "confirmed" }} onConfirm={async () => null} />);
    expect(html).toContain('<span class="v-badge v-accent">done</span>');
    expect(html).not.toContain(">proposed<");
    expect(html).not.toContain("Confirm with the PIN");
  });
  it("says it didn't work, and why, in the provider's words", () => {
    const failed = { ...p, outcome: "failed" as const, reason: reasonText("Home Assistant has no todo list \u201cErrands\u201d") };
    const html = renderToString(<ProposalView p={failed} onConfirm={async () => null} />);
    expect(html.replace(/&#39;/g, "'")).toContain('<span class="v-badge v-warning">didn\'t work</span>');
    expect(html).toContain("Home Assistant has no todo list \u201cErrands\u201d");
    expect(html).not.toContain("Confirm with the PIN");
  });
  it("keeps a waiting one as it was: proposed, with the PIN", () => {
    const html = renderToString(<ProposalView p={p} onConfirm={async () => null} />);
    expect(html).toContain('<span class="v-badge v-warning">proposed</span>');
    expect(html).toContain("Confirm with the PIN");
  });
  it("shows a provider's reason on one line, short, and something when it gave none", () => {
    expect(reasonText("  entity\n  not found  ")).toBe("entity not found");
    expect(reasonText("x".repeat(500)).length).toBe(300);
    expect(reasonText(undefined)).toBe("the provider gave no reason");
    expect(proposalBadge({})).toEqual({ text: "proposed", tone: "warning" });
  });
});

describe("a proposal under the turn that made it", () => {
  it("stays under its turn while later turns come after it", () => {
    const s = chatSession("order-helper");
    s.set({
      busy: false,
      turns: [
        { role: "user", text: "remove the oats" },
        { role: "assistant", text: "I've asked to remove them." },
        { role: "user", text: "and what's for dinner?" },
        { role: "assistant", text: "Lasagne." },
      ],
      proposed: [
        { id: "p9", intent: "tasks.remove_item", message: "waiting", words: "Remove item (tasks): oats", digest: "d", pin: false, expiresAt: 0, turn: 1 },
      ],
    });
    const out = renderToString(<Chat name="Helper" binding="order-helper" />).replace(/&#39;/g, "'");
    const reply = out.indexOf("I've asked to remove them.");
    const proposal = out.indexOf("Remove item (tasks): oats");
    const next = out.indexOf("and what's for dinner?");
    expect(reply).toBeGreaterThan(-1);
    expect(proposal).toBeGreaterThan(reply);
    expect(next).toBeGreaterThan(proposal);
  });
  it("goes with the conversation after five quiet minutes, confirmed or not", () => {
    vi.useFakeTimers();
    try {
      const s = new ChatSession();
      s.set({ turns: [{ role: "assistant", text: "ok" }], proposed: [{ id: "p", intent: "i", message: "", words: "w", digest: "", pin: false, expiresAt: 0, turn: 0, outcome: "confirmed" }] });
      s.quiet();
      vi.advanceTimersByTime(FORGET_MS);
      expect(s.state.proposed).toEqual([]);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("the safe-mode unlock pad", () => {
  const noop = () => {};
  it("is the digit keys, with no text field a browser could offer to save", () => {
    const out = renderToString(
      <UnlockPad pin="1234" error={null} onKey={noop} onBack={noop} onEnter={noop} onCancel={noop} />,
    );
    expect(out).not.toContain("<input");
    expect(out).not.toContain("password");
    expect(out).not.toContain("<form");
    // The digits entered show as dots, never as digits.
    expect(out).toContain("\u2022\u2022\u2022\u2022");
    for (const d of "0123456789") expect(out).toContain(">" + d + "</button>");
    expect(out).toContain(">Unlock</button>");
    expect(out).toContain(">Cancel</button>");
    expect((out.match(/<button/g) ?? []).length).toBe(13);
  });

  it("says PIN before a digit, and shows an error", () => {
    const out = renderToString(
      <UnlockPad pin="" error="wrong PIN" onKey={noop} onBack={noop} onEnter={noop} onCancel={noop} />,
    );
    expect(out).toContain(">PIN</p>");
    expect(out).toContain("wrong PIN");
  });
});

describe("unlocking as a person (D49)", () => {
  const noop = () => {};
  const people = [
    { id: "pip", name: "Pip" },
    { id: "sam", name: "<b>Sam</b>" },
  ];

  it("offers no one when nobody may unlock here as themselves", () => {
    const out = renderToString(
      <UnlockPad pin="" error={null} onKey={noop} onBack={noop} onEnter={noop} onCancel={noop} people={[]} />,
    );
    expect(out).not.toContain("Unlock as");
    expect(out).not.toContain("dd-unlock-person");
  });

  it("offers who may, as plain text, each a button, the chosen one marked", () => {
    const out = renderToString(
      <UnlockPad pin="" error={null} onKey={noop} onBack={noop} onEnter={noop} onCancel={noop} people={people} chosen="pip" />,
    );
    expect(out).toContain("Unlock as\u2026");
    expect(out).toContain('aria-pressed="true"');
    expect(out).toContain(">Pip</button>");
    // A name is text, never markup.
    expect(out).not.toContain("<b>Sam</b>");
    expect(out).toContain("&lt;b>Sam&lt;/b>");
    expect(out).toContain("Enter Pip's own PIN.");
    // Still no text field a browser could offer to save.
    expect(out).not.toContain("<input");
    // The digits, Unlock and Cancel, plus one button per person.
    expect((out.match(/<button/g) ?? []).length).toBe(13 + people.length);
  });

  it("sends the person only when one was chosen", () => {
    expect(unlockBody("1234")).toEqual({ pin: "1234" });
    expect(unlockBody("1234", null)).toEqual({ pin: "1234" });
    expect(unlockBody("1234", "pip")).toEqual({ pin: "1234", person: "pip" });
  });

  it("chooses a person, and choosing them again means the display's PIN", () => {
    expect(choosePerson(null, "pip")).toBe("pip");
    expect(choosePerson("pip", "sam")).toBe("sam");
    expect(choosePerson("pip", "pip")).toBe(null);
  });

  it("says in the bar who the screen is unlocked as, and for how long", () => {
    const out = renderToString(
      <Display
        display={{ ...display, locked: false, acts: true, unlocked_as: { id: "pip", name: "Pip", seconds_left: 241 } }}
        scene={scene}
        stale={false}
        onScene={noop}
      />,
    );
    expect(out).toContain("Unlocked as Pip");
    expect(out).toContain("5 min left");
    const plain = renderToString(
      <Display display={{ ...display, locked: false, acts: true }} scene={scene} stale={false} onScene={noop} />,
    );
    expect(plain).not.toContain("Unlocked as");
    const odd = renderToString(
      <Display
        display={{ ...display, locked: false, acts: true, unlocked_as: { id: "x", name: "<i>X</i>" } }}
        scene={scene}
        stale={false}
        onScene={noop}
      />,
    );
    expect(odd).not.toContain("<i>X</i>");
    expect(minutesLeft(undefined)).toBe(null);
    expect(minutesLeft(0)).toBe(null);
    expect(minutesLeft(1)).toBe(1);
    expect(minutesLeft(300)).toBe(5);
  });

  // ADR 0004: a display not in safe mode offers Unlock as… too, with a person's own PIN only.
  it("offers Unlock as… on a display not in safe mode, only when someone may", () => {
    const people = [{ id: "pip", name: "Pip" }];
    const open = renderToString(
      <Display
        display={{ ...display, safe_mode: false, locked: false, acts: true, unlock_as: people }}
        scene={scene}
        stale={false}
        onScene={noop}
      />,
    );
    expect(open).toContain('aria-label="Unlock as… a person, with their own PIN"');
    const nobody = renderToString(
      <Display
        display={{ ...display, safe_mode: false, locked: false, acts: true, unlock_as: [] }}
        scene={scene}
        stale={false}
        onScene={noop}
      />,
    );
    expect(nobody).not.toContain("Unlock as");
    // In safe mode the padlock's pad has the row instead: no second control.
    const safe = renderToString(
      <Display display={{ ...display, unlock_as: people }} scene={scene} stale={false} onScene={noop} />,
    );
    expect(safe).not.toContain("a person, with their own PIN");
    const as = renderToString(
      <Display
        display={{ ...display, safe_mode: false, locked: false, acts: true, unlock_as: people, unlocked_as: { id: "pip", name: "Pip", seconds_left: 60 } }}
        scene={scene}
        stale={false}
        onScene={noop}
      />,
    );
    expect(as).toContain("Unlocked as Pip");
    expect(as).toContain("tap to end it");
  });

  it("needs a person chosen where only a person's own PIN unlocks", () => {
    expect(canSubmit("1234", null, true)).toBe(false);
    expect(canSubmit("1234", "pip", true)).toBe(true);
    expect(canSubmit("123", "pip", true)).toBe(false);
    expect(canSubmit("1234", null, false)).toBe(true);
    const out = renderToString(
      <UnlockPad pin="" error={null} onKey={noop} onBack={noop} onEnter={noop} onCancel={noop} people={[{ id: "pip", name: "Pip" }]} requirePerson />,
    );
    expect(out).toContain("Choose who you are, then enter your own PIN.");
    expect(out).not.toContain("display's PIN");
  });
});

describe("the theme's style sheet", () => {
  it("is named by the theme, so a new theme is loaded again; an odd id gets the plain address", () => {
    expect(themeCssHref("casita")).toBe("/theme.css?theme=casita");
    expect(themeCssHref("sample-theme")).toBe("/theme.css?theme=sample-theme");
    expect(themeCssHref('x" onload="y')).toBe("/theme.css");
    expect(themeCssHref("")).toBe("/theme.css");
  });
});

describe("the rewards card's pad (D50)", () => {
  const people = [
    { id: "pip", name: "Pip" },
    { id: "juniper", name: "Juniper" },
  ];
  const send = async () => null;
  const close = () => {};

  it("asks as the screen's unlocked person, with no one to choose", () => {
    const html = renderToString(
      <RewardsPad tap={{ intent: "rewards.request", params: { reward: "7" } }} people={people} unlocked={people[0]} onSend={send} onClose={close} />,
    );
    expect(html).toContain("Ask as Pip: enter your own PIN.");
    expect(html).not.toContain("Ask as…");
  });

  it("asks who is asking when nobody is unlocked here", () => {
    const html = renderToString(
      <RewardsPad tap={{ intent: "rewards.request", params: { reward: "7" } }} people={people} onSend={send} onClose={close} />,
    );
    expect(html).toContain("Ask as…");
    expect(html).toContain("Juniper");
    expect(html).toContain("Choose who is asking, then enter your own PIN.");
  });

  it("decides with the display's PIN, offering no person", () => {
    const html = renderToString(
      <RewardsPad
        tap={{ intent: "rewards.decide", params: { request: "3", answer: "yes" } }}
        people={people}
        unlocked={people[0]}
        onSend={send}
        onClose={close}
      />,
    );
    expect(html).toMatch(/Yes: enter the display(&#39;|&#x27;|')s PIN./);
    expect(html).not.toContain("Juniper");
  });

  it("draws a person's name as text", () => {
    const html = renderToString(
      <RewardsPad
        tap={{ intent: "rewards.request", params: { reward: "7" } }}
        people={[{ id: "x", name: "<b>Bold</b>" }]}
        onSend={send}
        onClose={close}
      />,
    );
    expect(html).not.toContain("<b>Bold</b>");
    expect(html).toContain("&lt;b>Bold&lt;/b>");
  });
});
