import { useEffect, useState } from "preact/hooks";

// An on-screen keyboard drawn by the page (D12 input "touch"). A wall panel has no keyboard, and the
// system's on-screen keyboard can't be counted on there: a full-screen kiosk browser covers it, and
// whether it shows at all depends on the browser's and the compositor's flags. So the page draws its
// own, docked at the bottom while a field on the board has focus: digits for a numeric field (a PIN),
// letters for the rest (the assistant's box). Fields say inputMode="none" so no system keyboard
// pops up over it; a real keyboard still types as usual.
//
// Keys act on pointerdown and prevent the default, so the field keeps its focus. Every key is a
// large touch target. Nothing typed leaves the field it was typed into.

export type Layout = "digits" | "text";

/** The letter rows; the last row's extra keys are drawn around them. */
const LETTERS = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
/** What the "123" key shows instead: digits and the punctuation a question needs. */
const SYMBOLS = ["1234567890", "-/:;()&@\"", ".,?!'"];

export interface KeysProps {
  layout: Layout;
  onKey: (ch: string) => void;
  onBack: () => void;
  onEnter: () => void;
  /** What the enter key says ("OK" for digits, "Send" for text, unless given). */
  enterLabel?: string;
  /** For the docked keyboard: a key that hides it. */
  onHide?: () => void;
}

/** One key: acts on pointerdown, keeps the focus where it is. */
function Key({ label, aria, wide, onPress }: { label: string; aria?: string; wide?: boolean; onPress: () => void }) {
  return (
    <button
      type="button"
      class={wide ? "dd-key dd-key-wide" : "dd-key"}
      aria-label={aria ?? label}
      onPointerDown={(e) => {
        e.preventDefault();
        onPress();
      }}
      onClick={(e) => {
        // A keyboard or a screen reader presses with a click (pointerdown never came).
        if (e.detail === 0) onPress();
      }}
    >
      {label}
    </button>
  );
}

/** The keys alone, with no state of their own: a 3x4 digit pad, or letters with shift and 123. */
export function Keys({ layout, onKey, onBack, onEnter, enterLabel, onHide }: KeysProps) {
  const [shift, setShift] = useState(false);
  const [symbols, setSymbols] = useState(false);
  if (layout === "digits") {
    return (
      <div class="dd-keys dd-keys-digits" role="group" aria-label="Number keys">
        {["1", "2", "3", "4", "5", "6", "7", "8", "9"].map((d) => (
          <Key key={d} label={d} onPress={() => onKey(d)} />
        ))}
        <Key label="⌫" aria="Delete" onPress={onBack} />
        <Key label="0" onPress={() => onKey("0")} />
        <Key label={enterLabel ?? "OK"} aria={enterLabel ?? "OK"} onPress={onEnter} />
      </div>
    );
  }
  const rows = symbols ? SYMBOLS : LETTERS;
  const type = (ch: string) => {
    onKey(shift && !symbols ? ch.toUpperCase() : ch);
    if (shift) setShift(false);
  };
  return (
    <div class="dd-keys dd-keys-text" role="group" aria-label="Keyboard">
      {rows.map((row, i) => (
        <div class="dd-keys-row" key={i}>
          {i === rows.length - 1 && !symbols && (
            <Key label="⇧" aria="Shift" wide onPress={() => setShift((s) => !s)} />
          )}
          {[...row].map((ch) => (
            <Key key={ch} label={shift && !symbols ? ch.toUpperCase() : ch} onPress={() => type(ch)} />
          ))}
          {i === rows.length - 1 && <Key label="⌫" aria="Delete" wide onPress={onBack} />}
        </div>
      ))}
      <div class="dd-keys-row">
        <Key label={symbols ? "abc" : "123"} aria={symbols ? "Letters" : "Numbers and symbols"} wide onPress={() => setSymbols((s) => !s)} />
        <Key label="space" aria="Space" wide onPress={() => onKey(" ")} />
        <Key label={enterLabel ?? "Send"} wide onPress={onEnter} />
        {onHide && <Key label="hide" aria="Hide the keyboard" wide onPress={onHide} />}
      </div>
    </div>
  );
}

/** A field's value after one key, with the caret after it; null when the key changes nothing
 * (a delete at the start, or a character past maxLength). Pure, for the tests. */
export function edited(
  value: string,
  start: number,
  end: number,
  key: string,
  maxLength = -1,
): { value: string; caret: number } | null {
  if (key === "Backspace") {
    if (start === end && start === 0) return null;
    const from = start === end ? start - 1 : start;
    return { value: value.slice(0, from) + value.slice(end), caret: from };
  }
  const next = value.slice(0, start) + key + value.slice(end);
  if (maxLength > 0 && next.length > maxLength) return null;
  return { value: next, caret: start + key.length };
}

/** Type into a field as a key would: through the field's own value setter, then an "input" event,
 * so the page's onInput handlers (the chat's draft, a PIN) see it. Enter submits its form. */
export function typeInto(input: HTMLInputElement, key: string): void {
  if (key === "Enter") {
    input.form?.requestSubmit();
    return;
  }
  const v = input.value;
  const e = edited(v, input.selectionStart ?? v.length, input.selectionEnd ?? v.length, key, input.maxLength);
  if (!e) return;
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  if (setter) setter.call(input, e.value);
  else input.value = e.value;
  try {
    input.setSelectionRange(e.caret, e.caret);
  } catch {
    // A field type without a selection keeps its own caret.
  }
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

/** What decides a field's keyboard, read from the field. */
export interface FieldInfo {
  type: string;
  inputMode: string;
  keys?: string;
  layout?: string;
  disabled: boolean;
  readOnly: boolean;
}

/** The layout a field gets, or null for none: not a text field, disabled, or data-dd-keys="off".
 * Digits for a numeric field (inputMode="numeric", or data-dd-layout="digits"), else letters. */
export function layoutOf(f: FieldInfo): Layout | null {
  if (f.keys === "off" || f.disabled || f.readOnly) return null;
  if (!["text", "password", "search", "tel", "number"].includes(f.type)) return null;
  const mode = f.layout ?? f.inputMode;
  return mode === "numeric" || mode === "digits" ? "digits" : "text";
}

function layoutFor(el: Element | null): Layout | null {
  if (!(el instanceof HTMLInputElement)) return null;
  return layoutOf({
    type: el.type,
    inputMode: el.inputMode,
    keys: el.dataset.ddKeys,
    layout: el.dataset.ddLayout,
    disabled: el.disabled,
    readOnly: el.readOnly,
  });
}

/** The page's keyboard: docked at the bottom while a field on the board has focus. Mounted once,
 * on a display whose screen takes touch. */
export function OnScreenKeyboard() {
  const [field, setField] = useState<HTMLInputElement | null>(null);
  useEffect(() => {
    // Before a field takes focus (pointerdown comes first), say which keys it wants and that it
    // wants no system keyboard, so none pops up over this one.
    const onDown = (e: PointerEvent) => {
      const t = e.target;
      if (!(t instanceof HTMLInputElement) || !layoutFor(t) || t.dataset.ddLayout) return;
      t.dataset.ddLayout = layoutFor(t) ?? "text";
      t.inputMode = "none";
    };
    const onIn = (e: FocusEvent) => {
      const t = e.target as Element | null;
      setField(layoutFor(t) ? (t as HTMLInputElement) : null);
    };
    const onOut = () => {
      // Focus moving to another field arrives as its own focusin; nothing focused hides it.
      setTimeout(() => {
        if (!layoutFor(document.activeElement)) setField(null);
      }, 0);
    };
    document.addEventListener("pointerdown", onDown, true);
    document.addEventListener("focusin", onIn);
    document.addEventListener("focusout", onOut);
    return () => {
      document.removeEventListener("pointerdown", onDown, true);
      document.removeEventListener("focusin", onIn);
      document.removeEventListener("focusout", onOut);
    };
  }, []);
  // A field that left the page (its card went with a scene change) takes the keyboard with it.
  if (!field || !field.isConnected) return null;
  const layout = layoutFor(field);
  if (!layout) return null;
  // Away from the field: docked at the top when the field is in the screen's lower half.
  const r = field.getBoundingClientRect();
  const dock = r.top + r.height / 2 > window.innerHeight / 2 ? "top" : "bottom";
  return (
    <div class={"dd-osk dd-osk-" + dock} data-layout={layout}>
      <Keys
        layout={layout}
        onKey={(ch) => typeInto(field, ch)}
        onBack={() => typeInto(field, "Backspace")}
        onEnter={() => typeInto(field, "Enter")}
        enterLabel={layout === "digits" ? "OK" : "Send"}
        onHide={() => {
          field.blur();
          setField(null);
        }}
      />
    </div>
  );
}
