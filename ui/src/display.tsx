import { useState } from "preact/hooks";
import type { ActNote, ActRequest, DisplayInfo, Scene, UndoOffer } from "./types";
import { Act, ViewNode } from "./view";
import { PreviewNote } from "./chat";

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
  /** Unlock with a PIN; resolves to an error message, or null when unlocked. */
  onUnlock?: (pin: string) => Promise<string | null>;
  onLock?: () => void;
  /** A button's tap: resolves to a message to show, or null when it was done. */
  onAct?: (req: ActRequest) => Promise<ActNote>;
  /** A tick just made here, that may still be undone. */
  undo?: UndoOffer | null;
  onUndo?: (u: UndoOffer) => Promise<ActNote>;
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
}: DisplayProps) {
  // A paired screen acts, once unlocked in safe mode (D37); locked, or in the admin's preview, the
  // buttons show but can't be pressed.
  const act = onAct ? { tap: onAct, enabled: display.acts === true && !display.locked } : null;
  return (
    <Act.Provider value={act}>
      <PreviewNote.Provider value={display.preview_note ?? null}>
      <div class={scene.dim ? "dd-display dd-dim" : "dd-display"}>
        <nav class="dd-bar">
          <strong class="dd-name">{display.name}</strong>
          {display.safe_mode && (
            <SafeMode locked={display.locked} onUnlock={onUnlock} onLock={onLock} />
          )}
          {reconnecting ? (
            <span class="badge" role="status">
              reconnecting…
            </span>
          ) : (
            stale && <span class="badge v-warning">not updated</span>
          )}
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
            gridTemplateRows: `repeat(${positive(scene.grid.rows)}, minmax(0, 1fr))`,
          }}
        >
          {scene.cards.map((card) => (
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
                <ViewNode view={card.view} />
              ) : (
                <p class="v-text v-caption">This card is not available.</p>
              )}
            </section>
          ))}
        </main>
      </div>
      </PreviewNote.Provider>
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

/** A whole number of at least 1, whatever the server sent. */
export function positive(n: number): number {
  return Number.isFinite(n) && n >= 1 ? Math.floor(n) : 1;
}

/** A card kind reduced to characters safe in a class name. */
export function cssIdent(kind: string): string {
  return kind.replace(/[^A-Za-z0-9_-]/g, "-");
}

/** Safe mode (D37): read-only until a person unlocks the screen with the display's PIN. */
function SafeMode({
  locked,
  onUnlock,
  onLock,
}: {
  locked: boolean;
  onUnlock?: (pin: string) => Promise<string | null>;
  onLock?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [pin, setPin] = useState("");
  const [error, setError] = useState<string | null>(null);
  if (!locked) {
    return (
      <button type="button" class="dd-lock" onClick={() => onLock?.()}>
        unlocked: lock
      </button>
    );
  }
  if (!open || !onUnlock) {
    return (
      <button type="button" class="dd-lock badge" onClick={() => setOpen(true)}>
        safe mode: read-only
      </button>
    );
  }
  return (
    <form
      class="dd-unlock"
      onSubmit={async (e) => {
        e.preventDefault();
        const err = await onUnlock(pin);
        setPin("");
        setError(err);
        if (!err) setOpen(false);
      }}
    >
      <input
        type="password"
        inputMode="numeric"
        autoComplete="off"
        aria-label="PIN"
        placeholder="PIN"
        value={pin}
        onInput={(e) => setPin((e.target as HTMLInputElement).value)}
      />
      <button type="submit">Unlock</button>
      <button
        type="button"
        onClick={() => {
          setOpen(false);
          setPin("");
          setError(null);
        }}
      >
        Cancel
      </button>
      {error && <span class="badge v-warning">{error}</span>}
    </form>
  );
}
