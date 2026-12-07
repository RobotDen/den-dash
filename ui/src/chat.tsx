import { useEffect, useState } from "preact/hooks";
import { noteUse } from "./rules";

// The chat card's conversation (D18): a box to type in, the reply as it streams, and any action the
// assistant proposed, waiting for an adult. The screen keeps the conversation (the portal keeps
// none of it) and forgets it after a few quiet minutes, since a shared screen has many people in
// front of it. Every string is rendered as text.
//
// The conversation lives outside the card, one per assistant on this page, so it outlasts the card:
// a scene rule that moves the screen away and back (or a second chat card for the same assistant
// on another scene) finds the typed text, the turns and a reply still arriving as they were.

/** One turn as the screen keeps it and sends it back with the next message. */
export interface Turn {
  role: "user" | "assistant";
  text: string;
}

/** An action the assistant proposed during a turn. */
export interface Proposed {
  id: string;
  intent: string;
  message: string;
}

/** The most earlier turns sent with a message, each cut to the portal's limit. */
export const MAX_HISTORY = 20;
const MAX_TURN = 2000;
/** The longest message the portal takes. */
export const MAX_MESSAGE = 500;
/** A quiet conversation is forgotten after this. */
const FORGET_MS = 5 * 60_000;

/** The display this page shows, from its address (/d/{display}). */
function displayId(): string | null {
  if (typeof location === "undefined") return null;
  const m = location.pathname.match(/^\/d\/([^/]+)/);
  return m ? decodeURIComponent(m[1]) : null;
}

/**
 * Server-sent events, split as chunks arrive (an event may be cut between chunks): feed it text,
 * get back the complete events so far.
 */
export class EventSplitter {
  private buf = "";
  push(chunk: string): { event: string; data: string }[] {
    this.buf += chunk.replace(/\r\n/g, "\n");
    const out: { event: string; data: string }[] = [];
    let end: number;
    while ((end = this.buf.indexOf("\n\n")) >= 0) {
      const block = this.buf.slice(0, end);
      this.buf = this.buf.slice(end + 2);
      let event = "message";
      const data: string[] = [];
      for (const line of block.split("\n")) {
        if (line.startsWith("event:")) event = line.slice(6).trim();
        else if (line.startsWith("data:")) data.push(line.slice(5).replace(/^ /, ""));
      }
      if (data.length > 0) out.push({ event, data: data.join("\n") });
    }
    return out;
  }
}

/** The turns to send with the next message: the latest ones, each within the portal's limit. */
export function historyFor(turns: Turn[]): Turn[] {
  return turns
    .filter((t) => t.text.length > 0)
    .slice(-MAX_HISTORY)
    .map((t) => ({ role: t.role, text: t.text.slice(0, MAX_TURN) }));
}

/** What a chat card shows, kept for the page's life (and forgotten after FORGET_MS quiet). */
export interface ChatState {
  turns: Turn[];
  proposed: Proposed[];
  draft: string;
  busy: boolean;
  error: string | null;
}

/** One assistant's conversation on this page, whichever card shows it. */
export class ChatSession {
  state: ChatState = { turns: [], proposed: [], draft: "", busy: false, error: null };
  private listeners = new Set<() => void>();
  private forget: ReturnType<typeof setTimeout> | null = null;

  /** Change the state and tell the cards showing it. */
  set(change: Partial<ChatState> | ((s: ChatState) => Partial<ChatState>)): void {
    const c = typeof change === "function" ? change(this.state) : change;
    this.state = { ...this.state, ...c };
    for (const l of this.listeners) l();
  }

  subscribe(l: () => void): () => void {
    this.listeners.add(l);
    return () => {
      this.listeners.delete(l);
    };
  }

  /** Forget the conversation (not the typed text) after FORGET_MS without a turn. */
  quiet(): void {
    if (this.forget) clearTimeout(this.forget);
    this.forget = setTimeout(() => this.set({ turns: [], proposed: [], error: null }), FORGET_MS);
  }
}

const sessions = new Map<string, ChatSession>();

/** The conversation with one assistant (by binding; "" is the default one) on this page. */
export function chatSession(binding: string): ChatSession {
  let s = sessions.get(binding);
  if (!s) {
    s = new ChatSession();
    sessions.set(binding, s);
  }
  return s;
}

export function Chat({ name, binding }: { name: string; binding: string }) {
  const session = chatSession(binding);
  const [, redraw] = useState(0);
  useEffect(() => session.subscribe(() => redraw((n) => n + 1)), [session]);
  const { turns, proposed, draft, busy, error } = session.state;

  const send = async (e: Event) => {
    e.preventDefault();
    const message = draft.trim();
    const id = displayId();
    if (!message || busy || id === null) return;
    const history = historyFor(turns);
    session.set({
      draft: "",
      error: null,
      busy: true,
      turns: [...turns, { role: "user", text: message }, { role: "assistant", text: "" }],
    });
    noteUse();
    const add = (text: string) => {
      // A reply still arriving is the screen in use: no scene rule moves it, and it isn't idle.
      noteUse();
      session.set((s) => {
        const last = s.turns[s.turns.length - 1];
        return { turns: [...s.turns.slice(0, -1), { role: "assistant", text: last.text + text }] };
      });
    };
    try {
      const r = await fetch(`/api/v0/displays/${encodeURIComponent(id)}/assistant`, {
        method: "POST",
        headers: { "content-type": "application/json", accept: "text/event-stream" },
        body: JSON.stringify({ message, history, binding }),
      });
      if (!r.ok || !r.body) {
        const j = await r.json().catch(() => null);
        throw new Error((j && typeof j.error === "string" && j.error) || `refused (${r.status})`);
      }
      const reader = r.body.getReader();
      const decoder = new TextDecoder();
      const split = new EventSplitter();
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        for (const ev of split.push(decoder.decode(value, { stream: true }))) {
          const d = JSON.parse(ev.data);
          if (ev.event === "delta" && typeof d.text === "string") add(d.text);
          else if (ev.event === "proposed")
            session.set((s) => ({
              proposed: [
                ...s.proposed,
                { id: String(d.id), intent: String(d.intent), message: String(d.message) },
              ],
            }));
          else if (ev.event === "error") session.set({ error: String(d.message) });
        }
      }
    } catch (err) {
      session.set({ error: err instanceof Error ? err.message : "the assistant can't be reached" });
    } finally {
      session.set({ busy: false });
      noteUse();
      session.quiet();
    }
  };

  return (
    <div class="v-chat">
      <div class="v-chat-turns" aria-live="polite">
        {turns.map((t, i) => (
          <p key={i} class={`v-chat-turn v-chat-${t.role === "user" ? "user" : "assistant"}`}>
            {t.text || (busy && i === turns.length - 1 ? "…" : "")}
          </p>
        ))}
        {proposed.map((p) => (
          <p key={p.id} class="v-chat-proposed">
            <span class="v-badge v-warning">proposed</span> {p.intent}: {p.message}
          </p>
        ))}
        {error && <p class="v-chat-error">{error}</p>}
      </div>
      <form class="v-chat-form" onSubmit={send}>
        <input
          class="v-chat-input"
          type="text"
          maxLength={MAX_MESSAGE}
          placeholder={`Ask ${name}`}
          value={draft}
          disabled={busy}
          onInput={(e) => session.set({ draft: (e.target as HTMLInputElement).value })}
        />
        <button class="v-chat-send" type="submit" disabled={busy || draft.trim() === ""}>
          Send
        </button>
      </form>
    </div>
  );
}
