import { Fragment, createContext } from "preact";
import { useContext, useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { Keys } from "./keyboard";
import { IN_USE_MS, noteUse } from "./rules";

// The chat card's conversation (D18): a box to type in, the reply as it streams, and any action the
// assistant proposed, waiting for an adult. The screen keeps the conversation (the portal keeps
// none of it) and forgets it after a few quiet minutes, since a shared screen has many people in
// front of it (typed text never sent too). Every string is rendered as text.
//
// The conversation lives outside the card, one per assistant on this page, so it outlasts the card:
// a scene rule that moves the screen away and back (or a second chat card for the same assistant
// on another scene) finds the typed text, the turns and a reply still arriving as they were.

/** On the admin's preview: why this browser can't be one of the display's screens (the server's
 * words). A chat card there says so and sends nothing: only a paired screen may ask. */
export const PreviewNote = createContext<string | null>(null);

/** One turn as the screen keeps it and sends it back with the next message. */
export interface Turn {
  role: "user" | "assistant";
  text: string;
  /** Spoken to the display's voice satellite, not typed: shown with a mic (D46). */
  voice?: boolean;
  /** The voice turn this belongs to (its id on the display's event stream). */
  vid?: string;
  /** A voice turn that failed: its text is the reason, in fixed words. */
  failed?: boolean;
  /** A spoken reply still arriving ("…" until its first words). */
  pending?: boolean;
}

/** An action the assistant proposed during a turn. */
export interface Proposed {
  id: string;
  intent: string;
  message: string;
  /** What it would do, in Den Dash's own words (never the assistant's). */
  words: string;
  /** The proposal as shown: the confirmation is bound to it. */
  digest: string;
  /** This display may confirm it here with its PIN. */
  pin: boolean;
  /** When it stops waiting (Unix seconds). */
  expiresAt: number;
  /** What became of a confirmation on this screen, if one was tried. */
  outcome?: "confirmed" | "failed";
  /** Why it didn't work, in the words the provider gave (a failed confirmation). */
  reason?: string;
  /** The turn it was made in (its index in the conversation): it is shown under that turn. */
  turn?: number;
}

/** The longest PIN the pad takes (the portal's own limit). */
const MAX_PIN = 12;

/** A proposal this display may confirm with its PIN: the words, and a digit pad when opened. */
export function ProposalPin({
  p,
  onConfirm,
}: {
  p: Proposed;
  onConfirm: (pin: string) => Promise<string | null>;
}) {
  const [open, setOpen] = useState(false);
  const [pin, setPin] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // The pad never hides below the card's edge: opened, it scrolls itself into the conversation's view.
  const pad = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (open) pad.current?.scrollIntoView?.({ block: "nearest" });
  }, [open]);
  // Confirmed, or tried and failed: nothing more to confirm here (ProposalView says what came of it).
  if (p.outcome) return null;
  if (!open)
    return (
      <button type="button" class="v-chat-confirm" onClick={() => setOpen(true)}>
        Confirm with the PIN
      </button>
    );
  const submit = async () => {
    if (busy || pin.length < 4) return;
    setBusy(true);
    const err = await onConfirm(pin);
    setBusy(false);
    setPin("");
    setError(err);
    if (!err) setOpen(false);
  };
  return (
    <div class="v-chat-pin" data-dd-keys="off" ref={pad}>
      <p class="v-chat-pin-dots" aria-label="PIN entered">
        {pin.length ? "\u2022".repeat(pin.length) : "PIN"}
      </p>
      <Keys
        layout="digits"
        enterLabel="Confirm"
        onKey={(d) => setPin((v) => (v.length < MAX_PIN ? v + d : v))}
        onBack={() => setPin((v) => v.slice(0, -1))}
        onEnter={submit}
      />
      <button
        type="button"
        class="v-chat-cancel"
        onClick={() => {
          setOpen(false);
          setPin("");
          setError(null);
        }}
      >
        Cancel: leave it waiting in Settings
      </button>
      {error && <p class="v-chat-error">{error}</p>}
    </div>
  );
}

/** The mark of a spoken turn (D46): a small microphone, named for a screen reader. */
export function Mic() {
  return (
    <svg class="v-chat-mic" viewBox="0 0 24 24" width="1em" height="1em" role="img" aria-label="spoken">
      <path
        fill="currentColor"
        d="M12 15a3 3 0 0 0 3-3V6a3 3 0 1 0-6 0v6a3 3 0 0 0 3 3Zm5-3a5 5 0 0 1-10 0H5a7 7 0 0 0 6 6.92V21h2v-2.08A7 7 0 0 0 19 12h-2Z"
      />
    </svg>
  );
}

/** The longest reason shown for a confirmation that didn't work. */
const MAX_REASON = 300;

/** A provider's error as shown: one line, trimmed, at most MAX_REASON characters. */
export function reasonText(error: unknown): string {
  const s = typeof error === "string" ? error.replace(/\s+/g, " ").trim() : "";
  if (!s) return "the provider gave no reason";
  return s.length > MAX_REASON ? s.slice(0, MAX_REASON - 1) + "…" : s;
}

/** A proposal's badge: waiting, done, or didn't work. */
export function proposalBadge(p: Pick<Proposed, "outcome">): { text: string; tone: "warning" | "accent" } {
  if (p.outcome === "confirmed") return { text: "done", tone: "accent" };
  if (p.outcome === "failed") return { text: "didn't work", tone: "warning" };
  return { text: "proposed", tone: "warning" };
}

/** One proposal under the turn that made it: Den Dash's words, what came of it, and, while it
 * waits, the PIN pad (on the display that asked) or where it waits. */
export function ProposalView({
  p,
  onConfirm,
}: {
  p: Proposed;
  onConfirm: (pin: string) => Promise<string | null>;
}) {
  const badge = proposalBadge(p);
  return (
    <div class={`v-chat-proposed${p.outcome ? " v-chat-proposed-" + p.outcome : ""}`}>
      <p>
        <span class={`v-badge v-${badge.tone}`}>{badge.text}</span> {p.words}
      </p>
      {p.outcome === "failed" ? (
        <p class="v-chat-reason">{p.reason ?? "the provider gave no reason"}</p>
      ) : p.outcome ? null : p.pin ? (
        <ProposalPin p={p} onConfirm={onConfirm} />
      ) : (
        <p class="v-caption">{p.message}</p>
      )}
    </div>
  );
}

/** The most earlier turns sent with a message, each cut to the portal's limit. */
export const MAX_HISTORY = 20;
const MAX_TURN = 2000;
/** The longest message the portal takes. */
export const MAX_MESSAGE = 500;
/** A quiet conversation, and text typed but never sent, are forgotten after this: no turn and no
 * typing for five minutes. A shared screen shows the next person nothing of the last one's. */
export const FORGET_MS = 5 * 60_000;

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
  /** When the card was last used (a tap on it, typing, a reply arriving): it stays open until
   * IN_USE_MS after. 0 when it was closed. */
  used: number;
}

/** One assistant's conversation on this page, whichever card shows it. */
export class ChatSession {
  state: ChatState = { turns: [], proposed: [], draft: "", busy: false, error: null, used: 0 };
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

  /** Forget the conversation and the typed text after FORGET_MS without a turn or typing. */
  quiet(): void {
    this.awake();
    this.forget = setTimeout(
      () => this.set({ turns: [], proposed: [], error: null, draft: "" }),
      FORGET_MS,
    );
  }

  /** No forgetting while a turn is under way (a reply still arriving). */
  awake(): void {
    if (this.forget) clearTimeout(this.forget);
    this.forget = null;
  }

  /** The text typed so far; typing counts as a quiet conversation's activity. */
  type(draft: string): void {
    this.set({ draft, used: Date.now() });
    if (!this.state.busy) this.quiet();
  }
}

const sessions = new Map<string, ChatSession>();

/** A reply as shown and kept: without the blank lines and spaces some assistants start or end with. */
export function tidy(text: string): string {
  return text.trim();
}

/** Whether the card is open (drawn larger, over the board): while a reply arrives, and until
 * IN_USE_MS after it was last used. */
export function chatOpen(used: number, now: number, busy: boolean): boolean {
  return busy || (used > 0 && now - used < IN_USE_MS);
}

/** Whether a card this size needs the room an open card takes: less than half the screen's height
 * or 40% of its width (a day board's cell, not the workshop's whole board). */
export function wantsRoom(
  card: { width: number; height: number },
  view: { width: number; height: number },
): boolean {
  return card.height < view.height * 0.5 || card.width < view.width * 0.4;
}

/** The conversation with one assistant (by binding; "" is the default one) on this page. */
export function chatSession(binding: string): ChatSession {
  let s = sessions.get(binding);
  if (!s) {
    s = new ChatSession();
    sessions.set(binding, s);
  }
  return s;
}

/** Confirm proposal p on this display with its PIN, recording what became of it in `session`:
 * null when it was confirmed (it ran, or ran and the provider refused: its reason is kept), else
 * what to say (a wrong PIN, say). Used by the chat card and by the voice overlay. */
export async function confirmProposal(
  session: ChatSession,
  p: Proposed,
  pin: string,
): Promise<string | null> {
  const id = displayId();
  if (id === null) return "not on a display";
  noteUse();
  if (!session.state.busy) session.quiet();
  const r = await fetch(
    `/api/v0/displays/${encodeURIComponent(id)}/proposals/${encodeURIComponent(p.id)}/confirm`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ pin, digest: p.digest }),
    },
  ).catch(() => null);
  if (!r) return "Den Dash can't be reached";
  const j = await r.json().catch(() => null);
  if (r.ok || r.status === 502) {
    // Confirmed: it ran, or it ran and the provider refused (its reason is shown with it).
    session.set((s) => ({
      proposed: s.proposed.map((q) =>
        q.id === p.id
          ? r.ok
            ? { ...q, outcome: "confirmed" }
            : { ...q, outcome: "failed", reason: reasonText(j && j.error) }
          : q,
      ),
    }));
    return null;
  }
  return (j && typeof j.error === "string" && j.error) || `refused (${r.status})`;
}

export function Chat({ name, binding }: { name: string; binding: string }) {
  const session = chatSession(binding);
  const [, redraw] = useState(0);
  useEffect(() => session.subscribe(() => redraw((n) => n + 1)), [session]);
  const { turns, proposed, draft, busy, error, used } = session.state;
  const preview = useContext(PreviewNote);

  // Open while in use: on a small card (a day board's cell) the card is drawn larger, over the
  // board, and goes back to its cell a minute after its last use (IN_USE_MS, as the scene rules).
  const root = useRef<HTMLDivElement>(null);
  const small = useRef<boolean | null>(null);
  const open = chatOpen(used, Date.now(), busy);
  useEffect(() => {
    if (!open || busy) return;
    const t = setTimeout(() => redraw((n) => n + 1), Math.max(0, used + IN_USE_MS - Date.now()) + 50);
    return () => clearTimeout(t);
  }, [open, busy, used]);
  useLayoutEffect(() => {
    const card = root.current?.closest(".card");
    if (!card) return;
    if (!card.classList.contains("card-open")) {
      // Measured in its cell: an open card's box is the open size.
      const r = card.getBoundingClientRect();
      small.current = wantsRoom(r, { width: innerWidth, height: innerHeight });
    }
    const opened = open && small.current === true;
    // Going back to its cell eases in there rather than jumping (card-back, a short fade and slide).
    const was = card.classList.contains("card-open");
    if (was && !opened) {
      card.classList.add("card-back");
      setTimeout(() => card.classList.remove("card-back"), 300);
    }
    card.classList.toggle("card-open", opened);
    // Open, it starts where the board does, so the bar above it (its scenes, safe mode) stays in view.
    const grid = card.closest(".grid");
    (card as HTMLElement).style.top = opened && grid ? `${Math.round(grid.getBoundingClientRect().top)}px` : "";
  });
  useEffect(
    () => () => {
      const card = root.current?.closest(".card") as HTMLElement | null | undefined;
      card?.classList.remove("card-open");
      if (card) card.style.top = "";
    },
    [],
  );
  const use = () => session.set({ used: Date.now() });
  const close = () => {
    session.set({ used: 0 });
    const f = document.activeElement;
    if (f instanceof HTMLElement && root.current?.contains(f)) f.blur();
  };

  // The newest turn at the bottom, followed as it arrives, unless someone scrolled up to read.
  const list = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  useLayoutEffect(() => {
    const l = list.current;
    if (l && follow.current) l.scrollTop = l.scrollHeight;
  });
  const onScroll = () => {
    const l = list.current;
    if (l) follow.current = l.scrollTop + l.clientHeight >= l.scrollHeight - 24;
  };

  const send = async (e: Event) => {
    e.preventDefault();
    // Read now, not from the last drawing: a key and Enter can come before the card is drawn again.
    const message = session.state.draft.trim();
    const id = displayId();
    // The admin's preview can't ask: only a paired screen may. The card says why (below).
    if (preview || !message || session.state.busy || id === null) return;
    const history = historyFor(session.state.turns);
    // An earlier turn's quiet timer must not forget this one while its reply arrives.
    session.awake();
    follow.current = true;
    session.set({
      draft: "",
      error: null,
      used: Date.now(),
      busy: true,
      turns: [...session.state.turns, { role: "user", text: message }, { role: "assistant", text: "" }],
    });
    noteUse();
    const add = (text: string) => {
      // A reply still arriving is the screen in use: no scene rule moves it, and it isn't idle.
      noteUse();
      session.set((s) => {
        const last = s.turns[s.turns.length - 1];
        return {
          used: Date.now(),
          turns: [...s.turns.slice(0, -1), { role: "assistant", text: last.text + text }],
        };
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
              // A proposal asked for again (the same one, still waiting) replaces the one shown.
              proposed: [
                ...s.proposed.filter((q) => q.id !== String(d.id)),
                {
                  id: String(d.id),
                  intent: String(d.intent),
                  message: String(d.message),
                  words: typeof d.words === "string" ? d.words : String(d.intent),
                  digest: typeof d.digest === "string" ? d.digest : "",
                  pin: d.pin === true,
                  expiresAt: Number(d.expires_at) || 0,
                  // Shown under this turn's reply, however many turns come after.
                  turn: s.turns.length - 1,
                },
              ],
            }));
          else if (ev.event === "error") session.set({ error: String(d.message) });
        }
      }
    } catch (err) {
      session.set({ error: err instanceof Error ? err.message : "the assistant can't be reached" });
    } finally {
      // Kept tidy, as shown: the next turn sends it back without the blank lines.
      session.set((s) => ({
        busy: false,
        used: Date.now(),
        turns: s.turns.map((t) => (t.role === "assistant" ? { ...t, text: tidy(t.text) } : t)),
      }));
      noteUse();
      session.quiet();
    }
  };

  /** Confirm proposal p here with the PIN: null when done, else what to say. */
  const confirmHere = (p: Proposed, pin: string) => confirmProposal(session, p, pin);

  // A proposal that has stopped waiting goes from the screen (it may still be in Settings' log).
  const now = Date.now() / 1000;
  const shown = proposed.filter((p) => p.outcome || !p.expiresAt || p.expiresAt > now);

  return (
    <div class={open ? "v-chat v-chat-open" : "v-chat"} ref={root} onPointerDownCapture={use}>
      <div class="v-chat-turns" aria-live="polite" ref={list} onScroll={onScroll}>
        {turns.map((t, i) => {
          // A reply is shown without its leading and trailing blank lines; one with nothing to show
          // yet is "…" while it arrives, and no bubble at all after.
          const text = t.role === "assistant" ? tidy(t.text) : t.text;
          const waiting = (busy && i === turns.length - 1) || t.pending === true;
          const under = shown.filter((p) => p.turn === i);
          if (!text && !waiting && under.length === 0) return null;
          return (
            <Fragment key={i}>
              {(text || waiting) && (
                <p
                  class={`v-chat-turn v-chat-${t.role === "user" ? "user" : "assistant"}${t.voice ? " v-chat-voice" : ""}${t.failed ? " v-chat-error" : ""}`}
                >
                  {t.voice && <Mic />}
                  {text || "…"}
                </p>
              )}
              {under.map((p) => (
                <ProposalView key={p.id} p={p} onConfirm={(pin) => confirmHere(p, pin)} />
              ))}
            </Fragment>
          );
        })}
        {/* One with no turn of its own (from before turns were noted): after the conversation. */}
        {shown
          .filter((p) => p.turn === undefined || p.turn < 0 || p.turn >= turns.length)
          .map((p) => (
            <ProposalView key={p.id} p={p} onConfirm={(pin) => confirmHere(p, pin)} />
          ))}
        {error && <p class="v-chat-error">{error}</p>}
        {preview && <p class="v-chat-error v-chat-preview">{preview}</p>}
      </div>
      <form class="v-chat-form" onSubmit={send}>
        <input
          class="v-chat-input"
          type="text"
          maxLength={MAX_MESSAGE}
          placeholder={`Ask ${name}`}
          value={draft}
          disabled={busy || preview !== null}
          onInput={(e) => session.type((e.target as HTMLInputElement).value)}
        />
        <button class="v-chat-send" type="submit" disabled={busy || preview !== null || draft.trim() === ""}>
          Send
        </button>
        {/* Beside Send, in the row the docked keys never cover (they dock away from the box); shown
            only on a card drawn open over the board (style.css), which is what Done closes. */}
        {open && (
          <button type="button" class="v-chat-close" onClick={close}>
            Done
          </button>
        )}
      </form>
    </div>
  );
}
