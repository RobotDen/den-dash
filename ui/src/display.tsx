import { useEffect, useState } from "preact/hooks";
import { Keys } from "./keyboard";
import type { ActNote, ActRequest, DisplayInfo, Person, Scene, UndoOffer, View } from "./types";
import { Act, CardChoices, ViewNode } from "./view";
import { PreviewNote } from "./chat";
import { type ShownPhoto, Showing } from "./slides";
import { type VoiceInfo, VoiceIndicator } from "./voice";

// A display: its name and scene switcher on one bar, then the scene's grid filling the rest of
// the screen. Touch-first: the scene buttons are large targets, nothing depends on hover, and
// nothing scrolls.

export interface DisplayProps {
  display: DisplayInfo;
  scene: Scene;
  /** Set when the last refresh failed: the board keeps showing what it had, marked stale. */
  stale: boolean;
  /** Set while the server is away (restarting, say): the board keeps what it had, calmly. */
  reconnecting?: boolean;
  onScene: (id: string) => void;
  /** Unlock with a PIN (a person's own, with `person`; D49); resolves to an error message, or
   * null when unlocked. */
  onUnlock?: (pin: string, person?: string) => Promise<string | null>;
  onLock?: () => void;
  /** A button's tap: resolves to a message to show, or null when it was done. */
  onAct?: (req: ActRequest) => Promise<ActNote>;
  /** A tick just made here, that may still be undone. */
  undo?: UndoOffer | null;
  onUndo?: (u: UndoOffer) => Promise<ActNote>;
  /** The display's ear (D46), when it has one: the bar says while it listens, thinks or speaks. */
  voice?: VoiceInfo | null;
  /** The photo on screen changed (null: none); a paired screen tells the server. */
  onShowing?: (s: ShownPhoto | null) => void;
}

export function Display({
  display,
  scene,
  stale,
  reconnecting,
  onScene,
  onUnlock,
  onLock,
  onAct,
  undo,
  onUndo,
  voice,
  onShowing,
}: DisplayProps) {
  // A paired screen acts, once unlocked in safe mode (D37); locked, or in the admin's preview, the
  // buttons show but can't be pressed.
  const act = onAct ? { tap: onAct, enabled: display.acts === true && !display.locked } : null;
  // A card with nothing to show (a timers strip with no timers) isn't drawn, and the rows only it
  // used go to the cards around it.
  const shown = scene.cards.filter((c) => c.unbound || !c.view || !emptyView(c.view));
  return (
    <Act.Provider value={act}>
      <Showing.Provider value={display.acts === true ? (onShowing ?? null) : null}>
      <PreviewNote.Provider value={display.preview_note ?? null}>
      <div class={scene.dim ? "dd-display dd-dim" : "dd-display"}>
        <nav class="dd-bar">
          <strong class="dd-name">{display.name}</strong>
          {display.safe_mode && (
            <SafeMode
              locked={display.locked}
              onUnlock={onUnlock}
              onLock={onLock}
              people={display.unlock_as ?? []}
              as={display.unlocked_as ?? null}
            />
          )}
          {reconnecting ? (
            <span class="badge" role="status">
              reconnecting…
            </span>
          ) : (
            stale && <span class="badge v-warning">not updated</span>
          )}
          <VoiceIndicator voice={voice} />
          {/* The admin's browser previews the display: why it can't be one of its screens. In the
              bar's free space, so the board below keeps the size a screen gets. */}
          {display.preview_note && (
            <span class="dd-preview-note" role="status">
              {display.preview_note}
            </span>
          )}
          <span class="dd-scenes">
            {display.scenes.map((s) => (
              <button
                type="button"
                key={s.id}
                class={s.id === scene.scene ? "dd-scene current" : "dd-scene"}
                aria-pressed={s.id === scene.scene}
                onClick={() => onScene(s.id)}
              >
                {s.name}
              </button>
            ))}
          </span>
        </nav>
        <WaitingNotice waiting={display.waiting ?? []} />
        {undo && onUndo && act?.enabled && <UndoBar undo={undo} onUndo={onUndo} />}
        <main
          class="grid"
          style={{
            gridTemplateColumns: `repeat(${positive(scene.grid.columns)}, minmax(0, 1fr))`,
            gridTemplateRows: gridRows(positive(scene.grid.rows), shown),
          }}
        >
          {shown.map((card) => (
            <section
              key={card.id}
              class={`card card-${cssIdent(card.kind)}`}
              style={{
                gridColumn: `${positive(card.x + 1)} / span ${positive(card.w)}`,
                gridRow: `${positive(card.y + 1)} / span ${positive(card.h)}`,
              }}
            >
              {card.unbound && (
                <p class="dd-unbound">
                  Only you see this: nothing is connected to this card. Connect it on Settings.
                </p>
              )}
              {card.view ? (
                <CardFace view={card.view} />
              ) : (
                <p class="v-text v-caption">This card is not available.</p>
              )}
            </section>
          ))}
        </main>
      </div>
      </PreviewNote.Provider>
      </Showing.Provider>
    </Act.Provider>
  );
}

/**
 * Agents' proposals waiting for an adult (D44), on a display that shows to adults alone: one line,
 * the first of them and how many more, and where to answer. No buttons: a display never confirms.
 */
export function WaitingNotice({ waiting }: { waiting: NonNullable<DisplayInfo["waiting"]> }) {
  if (waiting.length === 0) return null;
  const [first] = waiting;
  const more = waiting.length - 1;
  return (
    <p class="dd-waiting" role="status">
      <span class="badge v-warning">waiting for an adult</span> <strong>{first.intent}</strong> from {first.from}
      {first.for ? ` for ${first.for}` : ""}
      {more > 0 ? ` and ${more} more` : ""}. Confirm or decline in Settings.
    </p>
  );
}

/** A tick's undo, for a few seconds after it: what was done, and a large Undo button. */
export function UndoBar({ undo, onUndo }: { undo: UndoOffer; onUndo: (u: UndoOffer) => Promise<ActNote> }) {
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<ActNote>(null);
  const tap = async () => {
    if (busy) return;
    setBusy(true);
    try {
      setNote(await onUndo(undo));
    } catch {
      setNote({ text: "that didn't work", tone: "warning" });
    } finally {
      setBusy(false);
    }
  };
  return (
    <p class="dd-undo" role="status">
      <span>Done{undo.label ? `: ${undo.label}` : ""}</span>
      <button type="button" class="dd-undo-button" disabled={busy} onClick={tap}>
        Undo
      </button>
      {note && <span class={`badge v-${note.tone}`}>{note.text}</span>}
    </p>
  );
}

/** A view that shows nothing at all: a stack with no children (a card's template left it all out). */
export function emptyView(v: View): boolean {
  return v.type === "stack" && v.children.length === 0;
}

/** The grid's rows: an equal share each, except a row no drawn card uses, which takes none (its card
 * had nothing to show), so the cards around it fill the screen. All rows when no card is drawn. */
export function gridRows(rows: number, cards: { y: number; h: number }[]): string {
  const used = (r: number) => cards.some((c) => r >= positive(c.y + 1) - 1 && r < positive(c.y + 1) - 1 + positive(c.h));
  const any = Array.from({ length: rows }, (_, r) => used(r));
  if (!any.some(Boolean)) return `repeat(${rows}, minmax(0, 1fr))`;
  return any.map((u) => (u ? "minmax(0, 1fr)" : "0px")).join(" ");
}

/** A small padlock, closed or open, in the text's colour. */
function LockIcon({ open = false }: { open?: boolean }) {
  return (
    <svg class="dd-lock-icon" viewBox="0 0 24 24" width="22" height="22" aria-hidden="true" focusable="false">
      <path
        d={open ? "M8 11V7a4 4 0 0 1 7.8-1.2" : "M8 11V7a4 4 0 0 1 8 0v4"}
        fill="none"
        stroke="currentColor"
        stroke-width="2"
        stroke-linecap="round"
      />
      <rect x="5" y="11" width="14" height="10" rx="2" fill="currentColor" />
    </svg>
  );
}

/** A card's face, with its own on-screen choices (which speaker to play on), kept while the card is. */
function CardFace({ view }: { view: View }) {
  const [chosen, setChosen] = useState<Record<string, string>>({});
  const choices = {
    get: (name: string) => chosen[name],
    set: (name: string, value: string) => setChosen((c) => ({ ...c, [name]: value })),
  };
  return (
    <CardChoices.Provider value={choices}>
      <ViewNode view={view} />
    </CardChoices.Provider>
  );
}

/** A whole number of at least 1, whatever the server sent. */
export function positive(n: number): number {
  return Number.isFinite(n) && n >= 1 ? Math.floor(n) : 1;
}

/** A card kind reduced to characters safe in a class name. */
export function cssIdent(kind: string): string {
  return kind.replace(/[^A-Za-z0-9_-]/g, "-");
}

/** The longest display PIN (4 to 12 digits). */
const MAX_PIN = 12;

/** What an unlock sends: the PIN, and the person whose own PIN it is when one was chosen (D49). */
export function unlockBody(pin: string, person?: string | null): { pin: string; person?: string } {
  return person ? { pin, person } : { pin };
}

/** Choosing a person on the pad: that person, or (choosing the one already chosen) nobody, which
 * means the display's own PIN. */
export function choosePerson(current: string | null, id: string): string | null {
  return current === id ? null : id;
}

/** Minutes an unlock has left, rounded up, from its seconds: what the bar says. */
export function minutesLeft(seconds: number | undefined): number | null {
  if (seconds === undefined || seconds <= 0) return null;
  return Math.ceil(seconds / 60);
}

/** Safe mode (D37): read-only until a person unlocks the screen with the display's PIN, or (D49)
 * with their own, chosen first on the pad. The PIN is entered on the page's own digit pad, with no
 * text field: a wall panel has no keyboard, and with no password field, no browser offers to save
 * the PIN. A real keyboard's digits work too. */
export function SafeMode({
  locked,
  onUnlock,
  onLock,
  people = [],
  as = null,
}: {
  locked: boolean;
  onUnlock?: (pin: string, person?: string) => Promise<string | null>;
  onLock?: () => void;
  /** Who may unlock here as themselves (D49). */
  people?: Person[];
  /** Who this screen is unlocked as (D49). */
  as?: (Person & { seconds_left?: number }) | null;
}) {
  const [open, setOpen] = useState(false);
  const [person, setPerson] = useState<string | null>(null);
  const [pin, setPin] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const cancel = () => {
    setOpen(false);
    setPerson(null);
    setPin("");
    setError(null);
    setBusy(false);
  };
  const submit = async () => {
    if (busy || !onUnlock || pin.length < 4) return;
    setBusy(true);
    let err: string | null;
    try {
      err = await onUnlock(pin, person ?? undefined);
    } catch {
      // The request never got an answer (the network dropped): say so, and keep the pad usable.
      err = "couldn't reach Den Dash: try again";
    } finally {
      setBusy(false);
    }
    setPin("");
    setError(err);
    if (!err) {
      setOpen(false);
      setPerson(null);
    }
  };
  const type = (d: string) => setPin((v) => (v.length < MAX_PIN ? v + d : v));
  const back = () => setPin((v) => v.slice(0, -1));
  // A real keyboard, when there is one: digits, Backspace, Enter, Escape.
  useEffect(() => {
    if (!open || !locked) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      if (/^[0-9]$/.test(e.key)) type(e.key);
      else if (e.key === "Backspace") back();
      else if (e.key === "Enter") submit();
      else if (e.key === "Escape") cancel();
      else return;
      e.preventDefault();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  });
  // Quiet in the bar: a small padlock. What it means is said when it's tapped, and to a screen
  // reader always.
  if (!locked) {
    // Unlocked as a person (D49): their name, and how long it lasts, beside the open padlock.
    const mins = as ? minutesLeft(as.seconds_left) : null;
    const said = as
      ? `Unlocked as ${as.name}${mins ? `, ${mins} min left` : ""}: tap to lock this screen again`
      : "Unlocked: tap to lock this screen again";
    return (
      <button
        type="button"
        class={as ? "dd-lock dd-lock-as" : "dd-lock"}
        aria-label={said}
        title={as ? `Unlocked as ${as.name}: tap to lock` : "Unlocked: tap to lock"}
        onClick={() => onLock?.()}
      >
        <LockIcon open />
        {as && (
          <span class="dd-unlocked-as">
            Unlocked as {as.name}
            {mins ? ` · ${mins} min left` : ""}
          </span>
        )}
      </button>
    );
  }
  if (!open || !onUnlock) {
    return (
      <button
        type="button"
        class="dd-lock"
        aria-label="Safe mode: this screen is read-only. Tap to unlock it with the PIN."
        title="Safe mode: read-only"
        onClick={() => setOpen(true)}
      >
        <LockIcon />
      </button>
    );
  }
  return (
    <UnlockPad
      pin={pin}
      error={error}
      onKey={type}
      onBack={back}
      onEnter={submit}
      onCancel={cancel}
      people={people}
      chosen={person}
      onChoose={(id) => {
        setPerson((p) => choosePerson(p, id));
        setPin("");
        setError(null);
      }}
    />
  );
}

/** The unlock pad itself: who it unlocks as (D49, when anyone may here), dots for the digits
 * entered, the digit keys, Cancel. No text field. */
export function UnlockPad({
  pin,
  error,
  onKey,
  onBack,
  onEnter,
  onCancel,
  people = [],
  chosen = null,
  onChoose,
}: {
  pin: string;
  error: string | null;
  onKey: (d: string) => void;
  onBack: () => void;
  onEnter: () => void;
  onCancel: () => void;
  /** Who may unlock here as themselves (D49). */
  people?: Person[];
  /** The person chosen, whose own PIN the digits are; null for the display's PIN. */
  chosen?: string | null;
  onChoose?: (id: string) => void;
}) {
  const who = people.find((p) => p.id === chosen);
  return (
    <div class="dd-unlock" role="dialog" aria-label="Unlock with the PIN" data-dd-keys="off">
      {people.length > 0 && (
        <div class="dd-unlock-as" role="group" aria-label="Unlock as a person">
          <p class="dd-unlock-as-label">Unlock as…</p>
          {people.map((p) => (
            <button
              type="button"
              key={p.id}
              class={p.id === chosen ? "dd-unlock-person dd-unlock-person-on" : "dd-unlock-person"}
              aria-pressed={p.id === chosen}
              onClick={() => onChoose?.(p.id)}
            >
              {p.name}
            </button>
          ))}
        </div>
      )}
      <p class="dd-unlock-why">
        {who
          ? `Enter ${who.name}'s own PIN.`
          : "Safe mode: this screen is read-only. Enter the display's PIN to use its buttons."}
      </p>
      <p class="dd-unlock-dots" aria-label="PIN entered">
        {pin.length ? "\u2022".repeat(pin.length) : "PIN"}
      </p>
      <Keys layout="digits" enterLabel="Unlock" onKey={onKey} onBack={onBack} onEnter={onEnter} />
      <button type="button" class="dd-unlock-cancel" onClick={onCancel}>
        Cancel
      </button>
      {error && <span class="badge v-warning">{error}</span>}
    </div>
  );
}
