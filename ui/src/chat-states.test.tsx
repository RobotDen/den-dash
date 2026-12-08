// Pictures of a chat card's proposal states, for CI (SHOT_HTML names a directory): the real card,
// drawn by the real components with the real style sheets, on a day board's chat cell at 1920x860.
// A proposal under the turn that made it, the same after it was confirmed, and one whose
// confirmation didn't work, with the provider's reason. .github/scripts/chat-states.mjs takes the
// pictures and checks them. Without SHOT_HTML this does nothing.
import { describe, it } from "vitest";
import { renderToString } from "preact-render-to-string";
import { Display } from "./display";
import { chatSession, reasonText, type Proposed } from "./chat";
import { VoiceOverlay, applyVoiceEvent, resetVoiceTurns } from "./voice";
import type { DisplayInfo, Scene } from "./types";

// Node's own, at run time under vitest; this browser project has no Node types.
declare const process: { env: Record<string, string | undefined> };
const out = process.env.SHOT_HTML;
const base = process.env.SHOT_BASE ?? "http://127.0.0.1:18931";

const display = {
  id: "kitchen-wall",
  name: "Kitchen wall",
  home_scene: "board",
  safe_mode: true,
  locked: true,
  acts: true,
  rules: [],
  profile: { width: 1920, height: 860, orientation: "landscape", input: "touch" },
  scenes: [{ id: "board", name: "Day board" }],
} as unknown as DisplayInfo;

const scene = {
  scene: "board",
  name: "Day board",
  grid: { columns: 12, rows: 6 },
  cards: [
    {
      id: "assistant",
      kind: "chat",
      x: 9,
      y: 2,
      w: 3,
      h: 4,
      view: {
        type: "stack",
        children: [
          { type: "text", style: "title", text: "House helper" },
          { type: "chat", name: "House helper", binding: "states" },
        ],
      },
    },
  ],
} as unknown as Scene;

const proposal: Proposed = {
  id: "p1",
  intent: "tasks.remove_item",
  message: "waiting: enter this display's PIN to confirm it here, or an adult confirms or declines it in Settings",
  words: "Remove item (tasks): \u201coats\u201d from groceries",
  digest: "d",
  pin: true,
  expiresAt: 0,
  turn: 1,
};

function doc(state: string, body: string): string {
  return `<!doctype html><html lang="en" class="dd-app" data-state="${state}"><head><meta charset="utf-8">
<link rel="stylesheet" href="${base}/theme.css"><link rel="stylesheet" href="${base}/ui/base.css">
<link rel="stylesheet" href="${base}/ui/app.css"></head><body><div id="app">${body}</div></body></html>`;
}

/** A scene with no chat card: the clock alone. */
const noChat = {
  ...scene,
  cards: [
    {
      id: "clock",
      kind: "clock",
      x: 0,
      y: 0,
      w: 6,
      h: 3,
      view: { type: "text", style: "title", text: "09:30 Saturday" },
    },
  ],
} as unknown as Scene;

/** Voice through the display (D46): a spoken turn on the chat card, the overlay on a scene with no
 * chat card, and the ear's indicator in the bar while it listens. */
function voicePages(): Record<string, string> {
  resetVoiceTurns();
  chatSession("voice").set({ turns: [], proposed: [], busy: false });
  applyVoiceEvent("voice_started", { id: "v1", heard: "add milk to the list", binding: "voice" });
  applyVoiceEvent("voice_done", { id: "v1", reply: "Added milk to the groceries." });
  const card = { ...scene, cards: [{ ...scene.cards[0], view: { type: "stack", children: [{ type: "text", style: "title", text: "House helper" }, { type: "chat", name: "House helper", binding: "voice" }] } }] } as unknown as Scene;
  const onCard = renderToString(<Display display={display} scene={card} stale={false} onScene={() => {}} />);
  const t = applyVoiceEvent("voice_started", { id: "v2", heard: "set a timer for ten minutes", binding: "voice" });
  applyVoiceEvent("voice_done", { id: "v2", reply: "Ten minutes, starting now." });
  const overlay =
    renderToString(<Display display={display} scene={noChat} stale={false} onScene={() => {}} />) +
    renderToString(<VoiceOverlay turn={t} scene={noChat} />);
  const listening = renderToString(
    <Display display={display} scene={card} stale={false} onScene={() => {}} voice={{ satellite: "Kitchen", state: "listening" }} />,
  );
  return { "voice-card": doc("voice-card", onCard), "voice-overlay": doc("voice-overlay", overlay), "voice-listening": doc("voice-listening", listening) };
}

function page(state: string, p: Proposed): string {
  chatSession("states").set({
    busy: false,
    turns: [
      { role: "user", text: "Take the oats off the groceries" },
      { role: "assistant", text: "I've asked to remove the oats; confirm it with the PIN." },
      { role: "user", text: "And what's for dinner?" },
      { role: "assistant", text: "Lasagne tonight." },
    ],
    proposed: [p],
  });
  const board = renderToString(<Display display={display} scene={scene} stale={false} onScene={() => {}} />);
  return `<!doctype html><html lang="en" class="dd-app" data-state="${state}"><head><meta charset="utf-8">
<link rel="stylesheet" href="${base}/theme.css"><link rel="stylesheet" href="${base}/ui/base.css">
<link rel="stylesheet" href="${base}/ui/app.css"></head><body><div id="app">${board}</div></body></html>`;
}

describe.skipIf(!out)("chat card proposal pictures", () => {
  it("writes the three states, and the voice pictures", async () => {
    const { writeFileSync } = (await import(/* @vite-ignore */ "node:" + "fs")) as {
      writeFileSync: (path: string, data: string) => void;
    };
    for (const [name, html] of Object.entries(voicePages())) writeFileSync(`${out}/${name}.html`, html);
    writeFileSync(`${out}/chat-proposal.html`, page("proposal", proposal));
    writeFileSync(`${out}/chat-confirmed.html`, page("confirmed", { ...proposal, outcome: "confirmed" }));
    writeFileSync(
      `${out}/chat-failed.html`,
      page("failed", {
        ...proposal,
        outcome: "failed",
        reason: reasonText("the todo list has no item \u201coats\u201d any more"),
      }),
    );
  });
});
