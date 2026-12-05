import { render } from "preact";
import { useCallback, useEffect, useRef, useState } from "preact/hooks";
import { Display } from "./display";
import { afterAnswer, afterTouch, ruleQuery, type RuleAnswer, type Ruled } from "./rules";
import type { ActNote, ActRequest, DisplayInfo, Scene, UndoOffer } from "./types";
import { actNote, chimeKeys, chimesToPlay, playChime, undoOffer } from "./view";
import "./style.css";

// Boots on /d/{display}: reads the display and the scene in the address, draws them, and polls
// for fresh data. Until the first load succeeds (or without this script at all) the server's own
// HTML, already in #app, stays on screen.

const REFRESH_MS = 30_000;
/** How often the screen asks which scene rules hold (D34). */
const RULES_MS = 10_000;

async function getJson<T>(path: string): Promise<T> {
  const r = await fetch(path, { headers: { accept: "application/json" }, cache: "no-store" });
  if (!r.ok) throw new Error(`${path}: ${r.status}`);
  return (await r.json()) as T;
}

interface Loaded {
  display: DisplayInfo;
  scene: Scene;
}

/** The display, and the wanted scene if it has one, else its home scene. */
async function load(displayId: string, sceneId: string | null): Promise<Loaded> {
  const base = `/api/v0/displays/${encodeURIComponent(displayId)}`;
  const display = await getJson<DisplayInfo>(base);
  const wanted =
    sceneId && display.scenes.some((s) => s.id === sceneId) ? sceneId : display.home_scene;
  const scene = await getJson<Scene>(`${base}/scenes/${encodeURIComponent(wanted)}`);
  return { display, scene };
}

function App({ displayId, initial }: { displayId: string; initial: Loaded }) {
  const [data, setData] = useState(initial);
  const [sceneId, setSceneId] = useState(initial.scene.scene);
  const [stale, setStale] = useState(false);
  // The chime keys at the last refresh, whichever scene showed them: a chime plays when its key
  // appears (a timer just finished). Moving to a scene that shows the same done timer is quiet. A
  // scene without the timers card can't hear timers: templates carry it on every scene.
  const chimes = useRef<Set<string> | null>(null);
  useEffect(() => {
    const keys = chimeKeys(data.scene.cards.map((c) => c.view));
    if (chimesToPlay(chimes.current, keys).length > 0) playChime();
    chimes.current = new Set(keys);
  }, [data]);
  // A night scene darkens the whole page, the margins around the board too.
  useEffect(() => {
    document.documentElement.classList.toggle("dd-dim", data.scene.dim === true);
  }, [data.scene.dim]);

  const refresh = useCallback(async () => {
    try {
      setData(await load(displayId, sceneId));
      setStale(false);
    } catch (e) {
      // Keep what is on screen, marked, so nobody trusts an old board.
      console.warn("den-dash: refresh failed", e);
      setStale(true);
    }
  }, [displayId, sceneId]);

  useEffect(() => {
    if (sceneId !== data.scene.scene) refresh();
    const timer = setInterval(refresh, REFRESH_MS);
    const onVisible = () => {
      if (document.visibilityState === "visible") refresh();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [refresh]);

  const go = (id: string) => {
    const url = new URL(location.href);
    url.searchParams.set("scene", id);
    history.replaceState(null, "", url);
    setSceneId(id);
  };

  // Scene rules: idle time is the screen's own; the server says which rules hold.
  const lastTouch = useRef(Date.now());
  const ruled = useRef<Ruled | null>(null);
  const current = useRef(sceneId);
  current.current = sceneId;
  const hasRules = data.display.rules.length > 0;
  // Read when the rules are asked, so a zone changed in Settings applies at the next refresh
  // without restarting the timer.
  const timeZone = useRef(data.display.time_zone);
  timeZone.current = data.display.time_zone;

  useEffect(() => {
    const onTouch = (e: Event) => {
      lastTouch.current = Date.now();
      const back = afterTouch(ruled.current);
      if (back) {
        // The touch that brings the board back does nothing else.
        e.preventDefault();
        e.stopPropagation();
        ruled.current = back.ruled;
        go(back.scene);
      }
    };
    document.addEventListener("pointerdown", onTouch, true);
    document.addEventListener("keydown", onTouch, true);
    if (!hasRules) {
      return () => {
        document.removeEventListener("pointerdown", onTouch, true);
        document.removeEventListener("keydown", onTouch, true);
      };
    }
    const ask = async () => {
      try {
        const q = ruleQuery(
          current.current,
          Date.now() - lastTouch.current,
          new Date(),
          timeZone.current,
        );
        const a = await getJson<RuleAnswer>(
          `/api/v0/displays/${encodeURIComponent(displayId)}/rules?${q}`,
        );
        const move = afterAnswer(current.current, ruled.current, a);
        if (move) {
          ruled.current = move.ruled;
          go(move.scene);
        }
      } catch (e) {
        console.warn("den-dash: scene rules", e);
      }
    };
    const timer = setInterval(ask, RULES_MS);
    return () => {
      clearInterval(timer);
      document.removeEventListener("pointerdown", onTouch, true);
      document.removeEventListener("keydown", onTouch, true);
    };
  }, [displayId, hasRules]);

  const onScene = (id: string) => {
    // Chosen by hand: no rule put it there.
    ruled.current = null;
    go(id);
  };

  const post = async (path: string, body: unknown) =>
    fetch(`/api/v0/displays/${encodeURIComponent(displayId)}/${path}`, {
      method: "POST",
      headers: { "content-type": "application/json", accept: "application/json" },
      body: JSON.stringify(body),
    });

  const onUnlock = async (pin: string): Promise<string | null> => {
    const r = await post("unlock", { pin });
    if (r.ok) {
      await refresh();
      return null;
    }
    if (r.status === 429) return "too many wrong PINs: try again later";
    if (r.status === 409) return "no PIN is set for this display";
    return "wrong PIN";
  };

  const onLock = async () => {
    await post("lock", {});
    await refresh();
  };

  // A button's tap (D13): the server checks it as it checks any request from this screen.
  // A tick's undo, while it lasts (UNDO_SECS on the server): one at a time, the latest.
  const [undo, setUndo] = useState<UndoOffer | null>(null);
  useEffect(() => {
    if (!undo) return;
    const t = setTimeout(() => setUndo(null), Math.max(0, undo.seconds) * 1000);
    return () => clearTimeout(t);
  }, [undo]);

  const onAct = async (req: ActRequest): Promise<ActNote> => {
    const r = await post("intents", req);
    const out: unknown = await r.json().catch(() => ({}));
    await refresh();
    const offer = undoOffer(out);
    if (r.status === 200 && offer) setUndo(offer);
    return actNote(r.status, out);
  };

  const onUndo = async (u: UndoOffer): Promise<ActNote> => {
    const r = await post("intents", { intent: u.intent, binding: u.binding ?? undefined, params: u.params });
    const out: unknown = await r.json().catch(() => ({}));
    await refresh();
    if (r.status === 200) setUndo(null);
    return actNote(r.status, out);
  };

  return (
    <Display
      display={data.display}
      scene={data.scene}
      stale={stale}
      onScene={onScene}
      onUnlock={onUnlock}
      onLock={onLock}
      onAct={onAct}
      undo={undo}
      onUndo={onUndo}
    />
  );
}

const root = document.getElementById("app");
const match = /^\/d\/([^/]+)\/?$/.exec(location.pathname);
if (root && match) {
  const displayId = decodeURIComponent(match[1]);
  load(displayId, new URLSearchParams(location.search).get("scene"))
    .then((initial) => {
      root.textContent = "";
      document.documentElement.classList.add("dd-app");
      render(<App displayId={displayId} initial={initial} />, root);
    })
    .catch((e) => console.warn("den-dash: staying on the server page", e));
}
