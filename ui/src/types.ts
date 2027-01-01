// The shapes the server's read-only API returns (src/web.rs, src/store.rs, src/pack/view.rs).

/** A rendered card face: the portal's widgets with every binding already resolved. */
export type View =
  | { type: "stack"; direction: "column" | "row"; sheet?: boolean; children: View[] }
  | { type: "text"; text: string; style: "display" | "title" | "body" | "caption" | "empty" }
  | { type: "badge"; text: string; tone: "neutral" | "accent" | "warning" }
  | { type: "image"; src: string; alt: string; fit: "cover" | "contain"; video?: string }
  | { type: "icon"; name: string }
  | { type: "chime"; key: string }
  | { type: "chat"; name: string; binding: string }
  | {
      type: "button";
      text: string;
      intent: string;
      binding?: string;
      params: Record<string, string | number>;
      /** A parameter taken from the card's on-screen choice of that name, once made. */
      choose?: Record<string, string>;
    }
  | {
      type: "entry";
      label: string;
      placeholder?: string;
      button: string;
      intent: string;
      param: string;
      binding?: string;
      params: Record<string, string | number>;
      /** A parameter taken from the card's on-screen choice of that name, once made. */
      choose?: Record<string, string>;
    }
  | { type: "choose"; name: string; value: string; text: string; initial: string }
  | { type: "list"; items: View[] }
  | {
      type: "slider";
      label: string;
      value: number;
      step: number;
      intent: string;
      param: string;
      binding?: string;
      params: Record<string, string | number>;
    }
  /** Counts down to `until` (RFC 3339) on the screen; at zero "done", and the chime `chime`. */
  | { type: "countdown"; until: string; left_ms?: number; chime?: string }
  /** One item at a time, the next every `every_secs` seconds (0: stays on the first). */
  | { type: "slides"; every_secs: number; items: View[] }
  /** A pad to draw on (D53): the strokes on it, and whether this display may add one. */
  | { type: "sketch"; id: string; draw: boolean; strokes: Stroke[] }
  /** A floor plan (D58): rooms drawn to scale in a `width` x `height` plan. */
  | { type: "plan"; width: number; height: number; binding?: string; rooms: PlanRoom[] };

/** One room of a floor plan: a rectangle [x, y, w, h] or a polygon, lit or not, with motion or
 * not (never who), `here` the display's own room. A tap asks for `intent` once per light. */
export interface PlanRoom {
  name: string;
  rect?: [number, number, number, number];
  points?: [number, number][];
  lit: boolean;
  motion: boolean;
  here: boolean;
  intent?: string;
  lights?: string[];
}

/** One line drawn with a finger: its colour and width by index, and x0, y0, x1, y1, ... from 0 to 1000 on
 * the pad's box. */
export interface Stroke {
  c: number;
  w: number;
  p: number[];
}

/** What a button asks for: POST /api/v0/displays/{display}/intents. */
export interface ActRequest {
  intent: string;
  binding?: string;
  /** A parameter the intent takes as a number (a brightness, a volume) goes as one. */
  params: Record<string, string | number | Stroke>;
}

/** A tick's undo, offered for `seconds` after it (POST .../intents again, as the display). */
export interface UndoOffer {
  intent: string;
  binding?: string | null;
  params: Record<string, string>;
  /** What was ticked off, to name it. */
  label?: string | null;
  seconds: number;
}

/** A sensitive tap's proposal, waiting for an adult, that this screen may confirm with the PIN
 * (D59): in Den Dash's own words, bound to exactly this proposal by its digest. */
export interface ConfirmOffer {
  id: string;
  words: string;
  digest: string;
  /** When it stops waiting (Unix seconds). */
  expires_at: number;
  /** The display has a PIN, so it can be confirmed here. */
  pin: boolean;
}

/** What a tap came to, to show beside the button: null when it was done. A sensitive intent
 * waiting for an adult is news (accent); a refusal or failure is a warning. */
export type ActNote = { text: string; tone: "accent" | "warning" } | null;

/** A person of the household, as a display names them: by id and name only. */
export interface Person {
  id: string;
  name: string;
}

/** GET /api/v0/displays/{display} */
export interface DisplayInfo {
  id: string;
  name: string;
  home_scene: string;
  safe_mode: boolean;
  /** Safe mode, and this screen is not unlocked (D37). What still works then is `while_locked`. */
  locked: boolean;
  /** What a locked screen may do (D59): everyday taps (a sensitive one asks for the PIN), or
   * nothing until the PIN (a tap opens the pad, and runs once unlocked). */
  while_locked?: "everyday" | "pin";
  /** A paired screen, which acts as the display; false for the admin's preview. */
  acts?: boolean;
  /** Who may unlock this display as themselves, with their own PIN (D49): by id and name. */
  unlock_as?: Person[];
  /** Who this screen is unlocked as right now, when a person's own PIN unlocked it (D49), with the
   * seconds its unlock has left on the server's clock. */
  unlocked_as?: (Person & { seconds_left?: number }) | null;
  /** On the admin's preview only: why this browser can't be one of the display's screens. */
  preview_note?: string;
  /** Scene rules (D34): the server evaluates them; the screen moves itself. */
  rules: { when: string; show: string; back: "touch" | "clear" }[];
  /** The household's time zone (an IANA name): scene time rules use its local time. */
  time_zone?: string;
  /** Agents' proposals waiting for an adult; only on displays that show to adults alone. A notice:
   * they are confirmed or declined on the settings pages, never here. */
  waiting?: { intent: string; from: string; for?: string | null; expires_at: number }[];
  profile: { width: number; height: number; orientation: "landscape" | "portrait"; input: string };
  scenes: { id: string; name: string }[];
}

/** One card placed on the grid. `view` is null when no pack provides the card's kind. */
export interface SceneCard {
  id: string;
  kind: string;
  x: number;
  y: number;
  w: number;
  h: number;
  view: View | null;
  /** Nothing is bound to the card's capability. Only the admin's preview gets such a card, with a
   * hint; a paired screen leaves it out. */
  unbound?: boolean;
}

/** GET /api/v0/displays/{display}/scenes/{scene} */
export interface Scene {
  display: string;
  scene: string;
  name: string;
  grid: { columns: number; rows: number };
  /** Drawn dark and dim (a night scene), whatever the theme. */
  dim?: boolean;
  cards: SceneCard[];
  /** The display's ear (D46), when it has one: which satellite, and what it is doing now. */
  voice?: { satellite: string; state: string };
  /** The theme in use: its semantic tokens, and where its art and sounds are (format 1). */
  theme?: {
    id: string;
    tokens: Record<string, string>;
    art?: Record<string, string>;
    sounds?: Record<string, string>;
  };
}
