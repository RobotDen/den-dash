// Voice through a display (D46): the display's voice satellite is its ear. A spoken turn runs
// through the display's assistant as a typed one does; the server tells the screen about it on the
// display's event stream (GET /api/v0/displays/{id}/events), and the screen files it in the chat
// card's conversation for that assistant, marked as spoken. The same stream says what the
// satellite is doing (listening, thinking, speaking), for the board's indicator.

import { useEffect, useState } from "preact/hooks";
import { type ChatSession, type Proposed, Mic, ProposalView, chatSession, confirmProposal, tidy } from "./chat";
import { noteUse } from "./rules";
import type { Scene, View } from "./types";

/** A satellite's state, as the voice capability reads it; "unavailable" when it can't be read. */
export type VoiceStateName = "idle" | "listening" | "processing" | "responding" | "unavailable";

/** The theme cue (format 1) for the ear going from one state to another: a turn starts when it
 * begins listening, and ends when it is idle again after thinking or speaking. */
export function voiceCue(was: string, now: string): "turn-start" | "turn-end" | null {
  if (now === "listening" && was !== "listening") return "turn-start";
  if (now === "idle" && (was === "processing" || was === "responding")) return "turn-end";
  return null;
}

/** The display's ear: which satellite, and what it is doing. */
export interface VoiceInfo {
  satellite: string;
  state: VoiceStateName | string;
}

/** What the board shows for a state: nothing while idle or unavailable. */
export function indicatorFor(v: VoiceInfo | null | undefined): { label: string; state: string } | null {
  if (!v) return null;
  switch (v.state) {
    case "listening":
      return { label: "listening", state: "listening" };
    case "processing":
      return { label: "thinking", state: "processing" };
    case "responding":
      return { label: "speaking", state: "responding" };
    default:
      return null;
  }
}

/** How long a voice exchange stays over a scene with no chat card after its last word. */
export const OVERLAY_MS = 10_000;

/** The least and most wait before a closed event stream is opened again. */
export const REOPEN_MIN_MS = 1_000;
export const REOPEN_MAX_MS = 30_000;

/** What `keepOpen` needs of an EventSource (so a test can give it a fake). */
export interface Source {
  readyState: number;
  addEventListener(type: string, listener: (e: Event) => void): void;
  close(): void;
}

/**
 * Keep a display's event stream open across a server restart. A browser's EventSource retries by
 * itself after a dropped connection, but gives up for good when the retry gets an error answer
 * (a reverse proxy's 502 while Den Dash restarts): then it is opened again here, after a wait that
 * doubles from REOPEN_MIN_MS to REOPEN_MAX_MS and starts over once a stream opens. `setup` adds the
 * listeners to each new stream. Returns the function that closes it for good.
 */
export function keepOpen(
  open: () => Source,
  setup: (s: Source) => void,
  timers: { set: (f: () => void, ms: number) => unknown; clear: (t: unknown) => void } = {
    set: (f, ms) => setTimeout(f, ms),
    clear: (t) => clearTimeout(t as ReturnType<typeof setTimeout>),
  },
): () => void {
  const CLOSED = 2;
  let wait = REOPEN_MIN_MS;
  let stopped = false;
  let timer: unknown = null;
  let current: Source;
  const start = () => {
    timer = null;
    const s = open();
    current = s;
    s.addEventListener("open", () => {
      wait = REOPEN_MIN_MS;
    });
    s.addEventListener("error", () => {
      if (stopped || s.readyState !== CLOSED || timer !== null || current !== s) return;
      timer = timers.set(start, wait);
      wait = Math.min(wait * 2, REOPEN_MAX_MS);
    });
    setup(s);
  };
  start();
  return () => {
    stopped = true;
    if (timer !== null) timers.clear(timer);
    current.close();
  };
}

function views(v: View | null | undefined): View[] {
  if (!v) return [];
  const kids = (v as { children?: View[] }).children ?? [];
  return [v, ...kids.flatMap(views)];
}

/** The assistant bindings of the scene's chat cards, in order ("" for a card on the default). */
export function chatBindings(scene: Scene): string[] {
  return scene.cards
    .flatMap((c) => views(c.view))
    .filter((v): v is Extract<View, { type: "chat" }> => v.type === "chat")
    .map((v) => v.binding);
}

/** Whether the scene shows a chat card for `binding` (any chat card when `binding` is empty). */
export function sceneShows(scene: Scene, binding: string): boolean {
  const b = chatBindings(scene);
  return binding ? b.includes(binding) : b.length > 0;
}

/** The voice turn a stream event is about, as the screen keeps it. */
export interface VoiceTurn {
  id: string;
  /** The conversation it is filed in (a chatSession key). */
  binding: string;
  /** When its last event came (ms). */
  seenAt: number;
  done: boolean;
}

/** The voice turns this page has seen, by id: which conversation each is in. Kept only as long as
 * the page; the turns themselves live (and are forgotten) in their chat session. */
const turns = new Map<string, VoiceTurn>();

/** The latest voice turn, for the overlay on a scene without its chat card. */
export function latestVoiceTurn(): VoiceTurn | null {
  let last: VoiceTurn | null = null;
  for (const t of turns.values()) if (!last || t.seenAt >= last.seenAt) last = t;
  return last;
}

/** Forget what this page knows of voice turns (for tests). */
export function resetVoiceTurns(): void {
  turns.clear();
}

type Data = Record<string, unknown>;
const str = (v: unknown): string => (typeof v === "string" ? v : "");

function assistantIndex(s: ChatSession, id: string): number {
  return s.state.turns.findIndex((t) => t.vid === id && t.role === "assistant");
}

/**
 * Apply one event from the display's stream to the conversations on this page. Returns the voice
 * turn it was about, or null for an event that isn't a voice turn's (or names an unknown turn).
 * `fallback` is the conversation to use when voice_started names no binding.
 */
export function applyVoiceEvent(event: string, d: Data, now = Date.now(), fallback = ""): VoiceTurn | null {
  const id = str(d.id);
  if (event === "voice_started") {
    if (!id || turns.has(id)) return null;
    const binding = typeof d.binding === "string" ? d.binding : fallback;
    const s = chatSession(binding);
    // Forgotten after FORGET_MS without another word of it, as a backstop: if the stream drops
    // mid-turn, its end never comes, and the shared screen must not keep the conversation.
    // Each piece of the reply pushes it back (below).
    s.quiet();
    // The page's own note of turns is pruned as it goes: the conversations themselves are
    // forgotten by their sessions.
    for (const [k, v] of turns) if (now - v.seenAt > PRUNE_MS) turns.delete(k);
    s.set((st) => ({
      used: now,
      turns: [
        ...st.turns,
        { role: "user", text: str(d.heard), voice: true, vid: id },
        { role: "assistant", text: "", voice: true, vid: id, pending: true },
      ],
    }));
    noteUse();
    const t = { id, binding, seenAt: now, done: false };
    turns.set(id, t);
    return t;
  }
  // A proposal names its turn in "turn"; the others in "id".
  const vid = event === "proposed" ? str(d.turn) : id;
  const t = turns.get(vid);
  if (!t) return null;
  const s = chatSession(t.binding);
  const edit = (change: (text: string) => { text: string; pending?: boolean; failed?: boolean }) =>
    s.set((st) => ({
      used: now,
      turns: st.turns.map((x) => (x.vid === vid && x.role === "assistant" ? { ...x, ...change(x.text) } : x)),
    }));
  if (event === "voice_delta") {
    edit((text) => ({ text: text + str(d.text), pending: true }));
    s.quiet();
  } else if (event === "voice_done") {
    edit(() => ({ text: tidy(str(d.reply)), pending: false }));
    t.done = true;
    s.quiet();
  } else if (event === "voice_error") {
    edit(() => ({ text: str(d.message) || "the assistant can't be reached", pending: false, failed: true }));
    t.done = true;
    s.quiet();
  } else if (event === "proposed") {
    const p: Proposed = {
      id: str(d.id),
      intent: str(d.intent),
      message: str(d.message),
      words: typeof d.words === "string" ? d.words : str(d.intent),
      digest: str(d.digest),
      pin: d.pin === true,
      expiresAt: Number(d.expires_at) || 0,
      turn: assistantIndex(s, vid),
    };
    s.set((st) => ({ used: now, proposed: [...st.proposed.filter((q) => q.id !== p.id), p] }));
    s.quiet();
  } else {
    return null;
  }
  noteUse();
  t.seenAt = now;
  return t;
}

/** How long the page keeps its note of a voice turn: well past its conversation's forgetting. */
const PRUNE_MS = 30 * 60_000;

/** The stream dropped (a server restart, Wi-Fi): it reconnects by itself, but replays nothing, so
 * a voice turn still arriving will never end. Mark each such turn failed, with `message`, and let
 * its conversation be forgotten as any other. Returns the turns it ended. */
export function dropPendingVoice(message = "the connection dropped", now = Date.now()): VoiceTurn[] {
  const ended: VoiceTurn[] = [];
  for (const t of turns.values()) {
    if (t.done) continue;
    const s = chatSession(t.binding);
    s.set((st) => ({
      turns: st.turns.map((x) =>
        x.vid === t.id && x.role === "assistant" && x.pending
          ? { ...x, text: x.text ? tidy(x.text) : message, pending: false, failed: !x.text }
          : x,
      ),
    }));
    s.quiet();
    t.done = true;
    t.seenAt = now;
    ended.push(t);
  }
  return ended;
}

/** Whether a voice turn's overlay still shows at `now`: for OVERLAY_MS after its last event, and
 * for as long as a proposal it made waits on this screen for its PIN. */
export function overlayShows(t: VoiceTurn | null, now: number): boolean {
  if (!t) return false;
  if (!t.done || now - t.seenAt < OVERLAY_MS) return true;
  const s = chatSession(t.binding);
  const at = s.state.turns.findIndex((x) => x.vid === t.id && x.role === "assistant");
  return s.state.proposed.some(
    (p) => p.turn === at && p.pin && !p.outcome && (!p.expiresAt || p.expiresAt > now / 1000),
  );
}

/** The board's indicator: what the display's ear is doing, while it does something. */
export function VoiceIndicator({ voice }: { voice: VoiceInfo | null | undefined }) {
  const i = indicatorFor(voice);
  if (!i || !voice) return null;
  return (
    <span class={`dd-voice dd-voice-${i.state}`} role="status">
      <Mic /> {i.label}
    </span>
  );
}

/** A voice exchange over a scene that has no chat card for it: what was heard, the reply, and any
 * proposal it made (with its PIN pad on this display), for OVERLAY_MS after its last word, or while
 * that proposal waits. It goes with a tap on it, too. */
export function VoiceOverlay({ turn, scene }: { turn: VoiceTurn | null; scene: Scene }) {
  const [, redraw] = useState(0);
  const [closed, setClosed] = useState<string | null>(null);
  const session = turn ? chatSession(turn.binding) : null;
  useEffect(() => (session ? session.subscribe(() => redraw((n) => n + 1)) : undefined), [session]);
  const now = Date.now();
  const shows = !!turn && closed !== turn.id && !sceneShows(scene, turn.binding) && overlayShows(turn, now);
  useEffect(() => {
    if (!shows || !turn) return;
    const t = setTimeout(() => redraw((n) => n + 1), Math.max(250, turn.seenAt + OVERLAY_MS - now + 50));
    return () => clearTimeout(t);
  });
  if (!shows || !turn || !session) return null;
  const at = session.state.turns.findIndex((x) => x.vid === turn.id && x.role === "assistant");
  const heard = session.state.turns.find((x) => x.vid === turn.id && x.role === "user");
  const reply = at >= 0 ? session.state.turns[at] : undefined;
  const proposals = session.state.proposed.filter((p) => p.turn === at);
  const text = reply ? tidy(reply.text) : "";
  return (
    <aside class="dd-voice-overlay" aria-live="polite" aria-label="spoken to this display">
      {heard && (
        <p class="v-chat-turn v-chat-user v-chat-voice">
          <Mic />
          {heard.text}
        </p>
      )}
      {reply && (text || reply.pending) && (
        <p class={`v-chat-turn v-chat-assistant v-chat-voice${reply.failed ? " v-chat-error" : ""}`}>
          <Mic />
          {text || "…"}
        </p>
      )}
      {proposals.map((p) => (
        <ProposalView key={p.id} p={p} onConfirm={(pin) => confirmProposal(session, p, pin)} />
      ))}
      <button type="button" class="dd-voice-close" onClick={() => setClosed(turn.id)}>
        Close
      </button>
    </aside>
  );
}
