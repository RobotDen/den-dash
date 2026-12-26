import type { ComponentChildren } from "preact";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { SceneIcon } from "./icons";
import { Keys } from "./keyboard";
import { useLeaving, useSwipe } from "./motion";
import { useRoom } from "./room";
import type { ActNote, ActRequest, ConfirmOffer, DisplayInfo, Person, Scene, UndoOffer, View } from "./types";
import { Act, CardChoices, type OpenPhotos, PhotoHost, SheetHost, SheetLayer, ViewNode } from "./view";
import { PreviewNote, ProposalPin } from "./chat";
import { type ShownPhoto, Showing, mediaPhoto } from "./slides";
import { PhotoViewer } from "./viewer";
import { type VoiceInfo, VoiceIndicator } from "./voice";
import { type RewardsCall, rewardsCall, rewardsWords, takesOwnPin } from "./rewards";

// A display: its name and scene switcher on one bar, then the scene's grid filling the rest of
// the screen. Touch-first: the scene buttons are large targets, nothing depends on hover, and
// nothing scrolls.

export interface DisplayProps {
  display: DisplayInfo;
  scene: Scene;
  /** The scene asked for, while it is on its way: its button is marked at once. */
  going?: string;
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
  /** A picture was enlarged, or closed again, and whether a person closed it. */
  onEnlarged?: (open: boolean, byHand: boolean) => void;
  /** A tap asked for the PIN first (D59): the pad opens, and says whether the screen was unlocked. */
  unlockAsk?: boolean;
  onUnlockAsked?: (unlocked: boolean) => void;
  /** A tap's proposal this screen may confirm with the PIN (D59), while it waits. */
  confirm?: ConfirmOffer | null;
  onConfirm?: (c: ConfirmOffer, pin: string) => Promise<string | null>;
  onConfirmClose?: () => void;
}

export function Display({
  display,
  scene,
  going,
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
  onEnlarged,
  unlockAsk,
  onUnlockAsked,
  confirm,
  onConfirm,
  onConfirmClose,
}: DisplayProps) {
  // A paired screen acts (D32); in the admin's preview the buttons show but can't be pressed. In
  // safe mode a locked screen's buttons are never greyed (D59): everyday taps work where the display
  // lets them, and a tap that needs the PIN opens the pad and runs once it is unlocked.
  const act = onAct ? { tap: onAct, enabled: display.acts === true } : null;
  const everyday = display.while_locked === "everyday";
  // A card with nothing to show (a timers strip with no timers) isn't drawn, and the rows only it
  // used go to the cards around it.
  const shown = scene.cards.filter((c) => c.unbound || !c.view || !emptyView(c.view));
  // A sheet a card opened (a person's chores, D64): one at a time, gone with the scene.
  const [sheet, setSheet] = useState<View[] | null>(null);
  const closeSheet = useCallback(() => setSheet(null), []);
  useEffect(() => setSheet(null), [scene.scene]);
  // An enlarged picture, over the screen; gone with the scene. While it is up it is the picture the
  // screen shows ("this picture"), whatever the show behind it moves on to.
  const [photos, setPhotos] = useState<OpenPhotos | null>(null);
  const behind = useRef<ShownPhoto | null>(null);
  const front = useRef<ShownPhoto | null>(null);
  const reports = display.acts === true ? onShowing : undefined;
  const showing = useMemo(
    () =>
      reports
        ? (s: ShownPhoto | null) => {
            behind.current = s;
            if (!front.current) reports(s);
          }
        : null,
    [reports],
  );
  const enlarge = useCallback(
    (p: OpenPhotos) => {
      setPhotos(p);
      onEnlarged?.(true, true);
    },
    [onEnlarged],
  );
  const closePhotos = useCallback(
    (byHand: boolean) => {
      setPhotos(null);
      front.current = null;
      reports?.(behind.current);
      onEnlarged?.(false, byHand);
    },
    [onEnlarged, reports],
  );
  useEffect(
    () => () => {
      if (front.current) closePhotos(false);
      else setPhotos(null);
    },
    [scene.scene],
  );
  const board = useRef<HTMLElement>(null);
  useSwipe(board, display.scenes, scene.scene, onScene);
  // Undo is a tap too: shown where a tap would work now (unlocked, or everyday taps while locked).
  const undoing = useLeaving(undo && onUndo && act?.enabled && (!display.locked || everyday) ? undo : null);
  return (
    <Act.Provider value={act}>
      <SheetHost.Provider value={setSheet}>
      <PhotoHost.Provider value={enlarge}>
      <Showing.Provider value={showing}>
      <PreviewNote.Provider value={display.preview_note ?? null}>
      <div class={scene.dim ? "dd-display dd-dim" : "dd-display"}>
        <nav class="dd-bar">
          <strong class="dd-name">{display.name}</strong>
          {display.safe_mode && (
            <SafeMode
              locked={display.locked}
              everyday={everyday}
              onUnlock={onUnlock}
              onLock={onLock}
              ask={unlockAsk}
              onAsked={onUnlockAsked}
              people={display.unlock_as ?? []}
              as={display.unlocked_as ?? null}
            />
          )}
          {!display.safe_mode && (display.unlock_as?.length || display.unlocked_as) ? (
            <UnlockAs
              onUnlock={onUnlock}
              onLock={onLock}
              people={display.unlock_as ?? []}
              as={display.unlocked_as ?? null}
            />
          ) : null}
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
          <SceneTabs scenes={display.scenes} at={going ?? scene.scene} onScene={onScene} />
        </nav>
        <WaitingNotice waiting={display.waiting ?? []} />
        {undoing.shown && onUndo && <UndoBar undo={undoing.shown} onUndo={onUndo} leaving={undoing.leaving} />}
        {confirm && onConfirm && act?.enabled && (
          <ConfirmBar offer={confirm} onConfirm={(pin) => onConfirm(confirm, pin)} onClose={onConfirmClose} />
        )}
        <main
          ref={board}
          class="grid"
          style={{
            gridTemplateColumns: `repeat(${positive(scene.grid.columns)}, minmax(0, 1fr))`,
            gridTemplateRows: gridRows(positive(scene.grid.rows), shown),
          }}
        >
          {shown.map((card) => (
            <Card
              key={card.id}
              kind={cssIdent(card.kind)}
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
            </Card>
          ))}
        </main>
        <SheetLayer views={sheet} onClose={closeSheet} />
        {photos && (
          <PhotoViewer
            photos={photos}
            onClose={closePhotos}
            onShow={(src) => {
              front.current = mediaPhoto(src);
              reports?.(front.current);
            }}
          />
        )}
      </div>
      </PreviewNote.Provider>
      </Showing.Provider>
      </PhotoHost.Provider>
      </SheetHost.Provider>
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

/** A tap that needs an adult, waiting (D59): what it would do, in Den Dash's words, and the PIN pad to
 * confirm it here (when the display has a PIN); otherwise an adult confirms it in Settings. */
export function ConfirmBar({
  offer,
  onConfirm,
  onClose,
}: {
  offer: ConfirmOffer;
  onConfirm: (pin: string) => Promise<string | null>;
  onClose?: () => void;
}) {
  const p = {
    id: offer.id,
    intent: "",
    message: "",
    words: offer.words,
    digest: offer.digest,
    pin: offer.pin,
    expiresAt: offer.expires_at,
  };
  return (
    <div class="dd-confirm" role="status">
      <p>
        <span class="badge v-accent">needs an adult</span> {offer.words}
        {!offer.pin && <span class="muted"> An adult confirms it in Settings.</span>}
      </p>
      {offer.pin && <ProposalPin p={p} onConfirm={onConfirm} />}
      <button type="button" class="dd-confirm-close" onClick={() => onClose?.()}>
        Leave it for Settings
      </button>
    </div>
  );
}

/** The screens, side by side, and a marker that slides to the one showing. */
function SceneTabs({ scenes, at, onScene }: { scenes: DisplayInfo["scenes"]; at: string; onScene: (id: string) => void }) {
  const row = useRef<HTMLSpanElement>(null);
  const marker = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const place = () => {
      const m = marker.current;
      const on = row.current?.querySelector<HTMLElement>(".dd-scene.current");
      if (!m) return;
      m.hidden = !on;
      if (!on) return;
      m.style.width = `${on.offsetWidth}px`;
      m.style.transform = `translateX(${on.offsetLeft}px)`;
    };
    place();
    if (!row.current || typeof ResizeObserver === "undefined") return;
    // The bar's words change size when the theme's fonts load, or the screen turns.
    const size = new ResizeObserver(place);
    size.observe(row.current);
    return () => size.disconnect();
  }, [at, scenes]);
  return (
    <span class="dd-scenes" ref={row}>
      <span class="dd-scene-marker" ref={marker} aria-hidden="true" hidden />
      {scenes.map((s) => (
        <button
          type="button"
          key={s.id}
          class={s.id === at ? "dd-scene current" : "dd-scene"}
          aria-pressed={s.id === at}
          onClick={() => onScene(s.id)}
        >
          <SceneIcon id={s.id} />
          {s.name}
        </button>
      ))}
    </span>
  );
}

/** A tick's undo, for a few seconds after it: what was done, and a large Undo button. */
export function UndoBar({
  undo,
  onUndo,
  leaving = false,
}: {
  undo: UndoOffer;
  onUndo: (u: UndoOffer) => Promise<ActNote>;
  leaving?: boolean;
}) {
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
    <p class={leaving ? "dd-undo dd-leaving" : "dd-undo"} role="status">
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
/** A card's box: once drawn, its type grows into the space the card has to spare, and what is left over
 * is where a theme may put an ornament (room.ts). */
function Card({ kind, style, children }: { kind: string; style: Record<string, string>; children: ComponentChildren }) {
  const ref = useRef<HTMLElement>(null);
  useRoom(ref, kind);
  return (
    <section ref={ref} class={`card card-${kind}`} style={style}>
      {children}
    </section>
  );
}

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

/** What the bar says the PIN is for (D59): changes that need an adult, where everyday taps work while
 * locked; everything, where nothing does. */
export function safeModeLabel(everyday: boolean): string {
  return everyday ? "Safe mode: the PIN is for changes that need an adult" : "Safe mode: read-only";
}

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

/** Safe mode (D37): a person unlocks the screen with the display's PIN, or (D49) with their own,
 * chosen first on the pad. While locked, everyday taps still work where the display lets them (D59);
 * otherwise nothing does until the PIN, and a tap opens this pad itself (`ask`) and is told whether
 * it was unlocked; the tap then runs as whoever unlocked it. The PIN is entered on the page's own
 * digit pad, with no text field: a wall panel has no keyboard, and with no password field, no browser
 * offers to save the PIN. A real keyboard's digits work too. */
export function SafeMode({
  locked,
  everyday = false,
  onUnlock,
  onLock,
  ask,
  onAsked,
  people = [],
  as = null,
}: {
  locked: boolean;
  everyday?: boolean;
  onUnlock?: (pin: string, person?: string) => Promise<string | null>;
  onLock?: () => void;
  /** A tap asked for the PIN: open the pad. */
  ask?: boolean;
  /** Whether that ask ended unlocked. */
  onAsked?: (unlocked: boolean) => void;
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
  useEffect(() => {
    if (ask && locked) setOpen(true);
    // Asked while already unlocked (another screen's lock ended meanwhile): nothing to enter.
    else if (ask && !locked) onAsked?.(true);
  }, [ask]);
  const cancel = () => {
    setOpen(false);
    setPerson(null);
    setPin("");
    setError(null);
    setBusy(false);
    if (ask) onAsked?.(false);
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
      if (ask) onAsked?.(true);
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
        aria-label={`${safeModeLabel(everyday)}. Tap to unlock it with the PIN.`}
        title={safeModeLabel(everyday)}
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
      everyday={everyday}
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

/** Whether an unlock pad may be sent: enough digits, and a person chosen where one must be (a
 * display not in safe mode, where only a person's own PIN unlocks: ADR 0004). */
export function canSubmit(pin: string, person: string | null, requirePerson: boolean): boolean {
  return pin.length >= 4 && (!requirePerson || person !== null);
}

/** Unlock as a person on a display not in safe mode (ADR 0004): nothing is locked there, but a
 * person may say it's them, with their own PIN, so what they tap is theirs (for credit) and held to
 * their grants as well, for the same few minutes. Only a person's PIN: the display's isn't asked
 * for. */
export function UnlockAs({
  onUnlock,
  onLock,
  people = [],
  as = null,
}: {
  onUnlock?: (pin: string, person?: string) => Promise<string | null>;
  onLock?: () => void;
  people?: Person[];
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
    if (busy || !onUnlock || !canSubmit(pin, person, true) || !person) return;
    setBusy(true);
    let err: string | null;
    try {
      err = await onUnlock(pin, person);
    } catch {
      err = "couldn't reach Den Dash: try again";
    } finally {
      setBusy(false);
    }
    setPin("");
    setError(err);
    if (!err) cancel();
  };
  const type = (d: string) => setPin((v) => (v.length < MAX_PIN ? v + d : v));
  const back = () => setPin((v) => v.slice(0, -1));
  useEffect(() => {
    if (!open) return;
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
  if (as) {
    const mins = minutesLeft(as.seconds_left);
    return (
      <button
        type="button"
        class="dd-lock dd-lock-as"
        aria-label={`Unlocked as ${as.name}${mins ? `, ${mins} min left` : ""}: tap to end it`}
        title={`Unlocked as ${as.name}: tap to end it`}
        onClick={() => onLock?.()}
      >
        <PersonIcon />
        <span class="dd-unlocked-as">
          Unlocked as {as.name}
          {mins ? ` · ${mins} min left` : ""}
        </span>
      </button>
    );
  }
  if (people.length === 0) return null;
  if (!open || !onUnlock) {
    return (
      <button
        type="button"
        class="dd-lock dd-unlock-as-open"
        aria-label="Unlock as… a person, with their own PIN"
        title="Unlock as…"
        onClick={() => setOpen(true)}
      >
        <PersonIcon />
      </button>
    );
  }
  return (
    <UnlockPad
      pin={pin}
      error={error}
      requirePerson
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

/** A small person, for Unlock as… on a display not in safe mode. */
function PersonIcon() {
  return (
    <svg class="dd-lock-icon" width="20" height="20" viewBox="0 0 20 20" aria-hidden="true">
      <circle cx="10" cy="6.5" r="3.5" fill="none" stroke="currentColor" stroke-width="2" />
      <path d="M3.5 18c0-3.6 2.9-6 6.5-6s6.5 2.4 6.5 6" fill="none" stroke="currentColor" stroke-width="2" />
    </svg>
  );
}

/** The unlock pad itself: who it unlocks as (D49, when anyone may here), dots for the digits
 * entered, the digit keys, Cancel. No text field. */
export function UnlockPad({
  pin,
  error,
  everyday = false,
  onKey,
  onBack,
  onEnter,
  onCancel,
  people = [],
  chosen = null,
  onChoose,
  requirePerson = false,
  label = "Unlock as…",
  why,
  enterLabel = "Unlock",
}: {
  pin: string;
  error: string | null;
  everyday?: boolean;
  /** Only a person's own PIN unlocks here (a display not in safe mode): one must be chosen. */
  requirePerson?: boolean;
  onKey: (d: string) => void;
  onBack: () => void;
  onEnter: () => void;
  onCancel: () => void;
  /** Who may unlock here as themselves (D49). */
  people?: Person[];
  /** The person chosen, whose own PIN the digits are; null for the display's PIN. */
  chosen?: string | null;
  onChoose?: (id: string) => void;
  /** The people row's label ("Ask as…" on the rewards card). */
  label?: string;
  /** What the pad says, in place of the unlock's own words. */
  why?: string;
  /** The Enter key's label. */
  enterLabel?: string;
}) {
  const who = people.find((p) => p.id === chosen);
  return (
    <div class="dd-unlock" role="dialog" aria-label="Enter a PIN" data-dd-keys="off">
      {people.length > 0 && (
        <div class="dd-unlock-as" role="group" aria-label={label}>
          <p class="dd-unlock-as-label">{label}</p>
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
        {why
          ? why
          : who
          ? `Enter ${who.name}'s own PIN.`
          : requirePerson
            ? "Choose who you are, then enter your own PIN."
          : everyday
            ? "Safe mode: everyday buttons work as they are. Enter the display's PIN for changes that need an adult."
          : "Safe mode: this screen is read-only. Enter the display's PIN to use its buttons."}
      </p>
      <p class="dd-unlock-dots" aria-label="PIN entered">
        {pin.length ? "\u2022".repeat(pin.length) : "PIN"}
      </p>
      <Keys layout="digits" enterLabel={enterLabel} onKey={onKey} onBack={onBack} onEnter={onEnter} />
      <button type="button" class="dd-unlock-cancel" onClick={onCancel}>
        Cancel
      </button>
      {error && <span class="badge v-warning">{error}</span>}
    </div>
  );
}

/** A rewards card's tap (D50): the pad for the PIN it takes. Ask and Withdraw take the person's own
 * PIN: the screen's unlocked person's, else one chosen here; Yes and No take the display's. It closes
 * when the call went through (`onSend` gives null), and otherwise says why and stays for another PIN. */
export function RewardsPad({
  tap,
  people = [],
  unlocked = null,
  onSend,
  onClose,
}: {
  tap: ActRequest;
  people?: Person[];
  unlocked?: Person | null;
  onSend: (call: RewardsCall, pin: string) => Promise<string | null>;
  onClose: () => void;
}) {
  const own = takesOwnPin(tap);
  const [person, setPerson] = useState<string | null>(own ? (unlocked?.id ?? null) : null);
  const [pin, setPin] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const chooser = own && !unlocked ? people : [];
  const name = people.find((p) => p.id === person)?.name ?? unlocked?.name ?? null;
  const submit = async () => {
    if (busy || pin.length < 4) return;
    const call = rewardsCall(tap, person);
    if (!call) {
      setError(own ? "choose who you are first" : "that can't be done here");
      return;
    }
    setBusy(true);
    const err = await onSend(call, pin);
    setBusy(false);
    setPin("");
    if (err) setError(err);
    else onClose();
  };
  return (
    <UnlockPad
      pin={pin}
      error={error}
      people={chooser}
      chosen={person}
      onChoose={(id) => setPerson((c) => choosePerson(c, id))}
      requirePerson={own}
      label="Ask as…"
      why={rewardsWords(tap, name)}
      enterLabel="OK"
      onKey={(d) => setPin((v) => (v.length < MAX_PIN ? v + d : v))}
      onBack={() => setPin((v) => v.slice(0, -1))}
      onEnter={submit}
      onCancel={onClose}
    />
  );
}
