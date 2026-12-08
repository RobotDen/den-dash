import { afterEach, describe, expect, it, vi } from "vitest";
import { renderToString } from "preact-render-to-string";
import { Chat, FORGET_MS, chatSession } from "./chat";
import {
  OVERLAY_MS,
  VoiceIndicator,
  VoiceOverlay,
  applyVoiceEvent,
  chatBindings,
  dropPendingVoice,
  indicatorFor,
  latestVoiceTurn,
  overlayShows,
  resetVoiceTurns,
  sceneShows,
} from "./voice";
import type { Scene } from "./types";

const scene = (chat?: string): Scene =>
  ({
    display: "d",
    scene: "s",
    name: "S",
    grid: { columns: 12, rows: 6 },
    cards: chat === undefined
      ? [{ id: "clock", kind: "clock", x: 0, y: 0, w: 3, h: 2, view: { type: "text", text: "09:30" } }]
      : [
          {
            id: "assistant",
            kind: "chat",
            x: 9,
            y: 2,
            w: 3,
            h: 4,
            view: { type: "stack", children: [{ type: "chat", name: "Helper", binding: chat }] },
          },
        ],
  }) as unknown as Scene;

afterEach(() => {
  resetVoiceTurns();
  vi.useRealTimers();
});

describe("a voice turn on the display (D46)", () => {
  it("files what was heard and the reply in the chat card's conversation, marked as spoken", () => {
    const t0 = 1_000_000;
    const t = applyVoiceEvent("voice_started", { id: "v1", heard: "add milk to the list", binding: "house" }, t0);
    expect(t).toMatchObject({ id: "v1", binding: "house", done: false });
    const s = chatSession("house");
    const [heard, reply] = s.state.turns.slice(-2);
    expect(heard).toMatchObject({ role: "user", text: "add milk to the list", voice: true, vid: "v1" });
    expect(reply).toMatchObject({ role: "assistant", text: "", voice: true, pending: true });
    // The card opens as for a typed turn.
    expect(s.state.used).toBe(t0);

    applyVoiceEvent("voice_delta", { id: "v1", text: "\n\nAdded " }, t0 + 100);
    applyVoiceEvent("voice_delta", { id: "v1", text: "milk." }, t0 + 200);
    expect(s.state.turns[s.state.turns.length - 1]).toMatchObject({ text: "\n\nAdded milk.", pending: true });
    applyVoiceEvent("voice_done", { id: "v1", reply: "\nAdded milk.\n" }, t0 + 300);
    expect(s.state.turns[s.state.turns.length - 1]).toMatchObject({ text: "Added milk.", pending: false });
    expect(latestVoiceTurn()).toMatchObject({ id: "v1", done: true, seenAt: t0 + 300 });

    // Drawn on the card with a mic, named for a screen reader.
    const out = renderToString(<Chat name="Helper" binding="house" />);
    expect(out).toContain("v-chat-voice");
    expect(out).toContain('aria-label="spoken"');
    expect(out).toContain("add milk to the list");
  });

  it("puts a proposal the turn made under its reply, with the chat card's fields", () => {
    applyVoiceEvent("voice_started", { id: "v2", heard: "remove the oats", binding: "props" });
    applyVoiceEvent("proposed", {
      id: "p7",
      turn: "v2",
      intent: "tasks.remove_item",
      words: "Remove item (tasks): oats",
      digest: "x",
      pin: true,
      expires_at: 0,
      message: "waiting",
    });
    const s = chatSession("props");
    const at = s.state.turns.findIndex((t) => t.vid === "v2" && t.role === "assistant");
    expect(s.state.proposed).toEqual([
      expect.objectContaining({ id: "p7", turn: at, pin: true, words: "Remove item (tasks): oats" }),
    ]);
  });

  it("says when a voice turn failed, and ignores what it doesn't know", () => {
    applyVoiceEvent("voice_started", { id: "v3", heard: "hello", binding: "err" });
    applyVoiceEvent("voice_error", { id: "v3", message: "the assistant can't be reached" });
    expect(chatSession("err").state.turns.slice(-1)[0]).toMatchObject({ failed: true, pending: false });
    expect(applyVoiceEvent("voice_delta", { id: "nope", text: "x" })).toBeNull();
    expect(applyVoiceEvent("voice_started", { id: "v3", heard: "again" })).toBeNull();
    expect(applyVoiceEvent("something_else", { id: "v3" })).toBeNull();
  });

  it("uses the scene's chat card when the turn names no conversation", () => {
    const t = applyVoiceEvent("voice_started", { id: "v4", heard: "hi" }, 1, chatBindings(scene("card-b"))[0]);
    expect(t?.binding).toBe("card-b");
    expect(sceneShows(scene("card-b"), "card-b")).toBe(true);
    expect(sceneShows(scene("card-b"), "other")).toBe(false);
    expect(sceneShows(scene(), "")).toBe(false);
  });
});

describe("a voice turn whose end never comes", () => {
  it("is forgotten with its conversation after five quiet minutes, and each word pushes that back", () => {
    vi.useFakeTimers();
    applyVoiceEvent("voice_started", { id: "q1", heard: "my bank details are", binding: "quiet" });
    const s = chatSession("quiet");
    vi.advanceTimersByTime(FORGET_MS - 1000);
    applyVoiceEvent("voice_delta", { id: "q1", text: "I can't" });
    vi.advanceTimersByTime(FORGET_MS - 1000);
    expect(s.state.turns.length).toBe(2);
    // Then the stream drops: no done, no error, ever.
    vi.advanceTimersByTime(1000);
    expect(s.state.turns).toEqual([]);
  });

  it("is ended when the stream drops, so it doesn't wait on screen with its '…'", () => {
    applyVoiceEvent("voice_started", { id: "q2", heard: "what's on today", binding: "drop" });
    applyVoiceEvent("voice_started", { id: "q3", heard: "and tomorrow", binding: "drop2" });
    applyVoiceEvent("voice_delta", { id: "q3", text: "Tomorrow you" });
    const ended = dropPendingVoice();
    expect(ended.map((t) => t.id).sort()).toEqual(["q2", "q3"]);
    expect(chatSession("drop").state.turns.slice(-1)[0]).toMatchObject({ text: "the connection dropped", pending: false, failed: true });
    // What had arrived stays, as it was.
    expect(chatSession("drop2").state.turns.slice(-1)[0]).toMatchObject({ text: "Tomorrow you", pending: false });
    // A turn already done is left alone.
    expect(dropPendingVoice()).toEqual([]);
  });
});

describe("the ear's indicator", () => {
  it("shows listening, thinking and speaking, and nothing while idle or unavailable", () => {
    expect(indicatorFor({ satellite: "Kitchen", state: "listening" })?.label).toBe("listening");
    expect(indicatorFor({ satellite: "Kitchen", state: "processing" })?.label).toBe("thinking");
    expect(indicatorFor({ satellite: "Kitchen", state: "responding" })?.label).toBe("speaking");
    expect(indicatorFor({ satellite: "Kitchen", state: "idle" })).toBeNull();
    expect(indicatorFor({ satellite: "Kitchen", state: "unavailable" })).toBeNull();
    expect(indicatorFor(null)).toBeNull();
    const out = renderToString(<VoiceIndicator voice={{ satellite: "Kitchen", state: "listening" }} />);
    expect(out).toContain('class="dd-voice dd-voice-listening"');
    expect(out).toContain("listening");
    expect(renderToString(<VoiceIndicator voice={{ satellite: "Kitchen", state: "idle" }} />)).toBe("");
  });
});

describe("the overlay on a scene with no chat card", () => {
  it("shows the exchange for ten seconds after its last word, then goes", () => {
    const t0 = 5_000_000;
    applyVoiceEvent("voice_started", { id: "v5", heard: "what's for dinner", binding: "ov" }, t0);
    const t = applyVoiceEvent("voice_done", { id: "v5", reply: "Lasagne." }, t0 + 1000);
    expect(overlayShows(t, t0 + 1000 + OVERLAY_MS - 1)).toBe(true);
    expect(overlayShows(t, t0 + 1000 + OVERLAY_MS)).toBe(false);
  });

  it("stays while a proposal it made waits for the PIN", () => {
    const t0 = 6_000_000;
    applyVoiceEvent("voice_started", { id: "v6", heard: "remove milk", binding: "ovp" }, t0);
    applyVoiceEvent("proposed", { id: "p8", turn: "v6", intent: "i", words: "w", digest: "d", pin: true, expires_at: 0 }, t0);
    const t = applyVoiceEvent("voice_done", { id: "v6", reply: "Confirm it on the screen." }, t0);
    expect(overlayShows(t, t0 + OVERLAY_MS * 5)).toBe(true);
  });

  it("draws over a scene without the chat card, and not over one that has it", () => {
    vi.useFakeTimers();
    vi.setSystemTime(7_000_000);
    applyVoiceEvent("voice_started", { id: "v7", heard: "set a timer", binding: "ovd" }, Date.now());
    const t = applyVoiceEvent("voice_done", { id: "v7", reply: "Ten minutes, starting now." }, Date.now());
    const over = renderToString(<VoiceOverlay turn={t} scene={scene()} />);
    expect(over).toContain('class="dd-voice-overlay"');
    expect(over).toContain("set a timer");
    expect(over).toContain("Ten minutes, starting now.");
    expect(over).toContain('aria-label="spoken"');
    expect(renderToString(<VoiceOverlay turn={t} scene={scene("ovd")} />)).toBe("");
  });
});
