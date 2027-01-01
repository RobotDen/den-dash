import { render } from "preact";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { Display, RewardsPad, unlockBody } from "./display";
import { type RewardsCall, isRewardsTap, rewardsAnswer } from "./rewards";
import { showingReporter, showingSend } from "./slides";
import { OnScreenKeyboard } from "./keyboard";
import {
  type VoiceInfo,
  type VoiceTurn,
  VoiceOverlay,
  applyVoiceEvent,
  chatBindings,
  dropPendingVoice,
  keepOpen,
  voiceCue,
} from "./voice";
import {
  afterAnswer,
  afterTouch,
  isControl,
  isPicture,
  swallowNextClick,
  holding,
  stillPicked,
  ruleQuery,
  screenUse,
  type RuleAnswer,
  type Ruled,
} from "./rules";
import { moveBetween, transit } from "./motion";
import type { ActNote, ActRequest, ConfirmOffer, DisplayInfo, Scene, UndoOffer } from "./types";
import {
  actNote,
  chimeKeys,
  chimesToPlay,
  chimedRecently,
  forgetEndedChimes,
  missRefreshDue,
  pictureMisses,
  playThemeSound,
  playTimerChime,
  setTimerSound,
  themeSound,
  undoOffer,
  themeCssHref,
  confirmOffer,
  needsUnlock,
} from "./view";
import { ServerWatch, act, afterRefresh, backoff, probeServer, type WatchEvent } from "./server";
import { type ClipReport, clipReports } from "./clip";
import "./style.css";

// Boots on /d/{display}: reads the display and the scene in the address, draws them, and polls
// for fresh data. Until the first load succeeds (or without this script at all) the server's own
// HTML, already in #app, stays on screen, and the first load is tried again until it works.
//
// The server can restart or be upgraded under a screen nobody is standing at. A watch outside the
// board (so it keeps going whatever the board does) asks the server now and then: while it's away the
// board says "reconnecting"; when it's back, or restarted, everything is read again; when its version
// changed, the page reloads, so the new screen script runs too.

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
  const read = (id: string) => getJson<Scene>(`${base}/scenes/${encodeURIComponent(id)}`);
  // Both at once, so a tapped screen comes sooner. One the display doesn't have is its home scene.
  const asked = sceneId ? read(sceneId).catch((e: unknown) => ({ failed: e })) : null;
  const display = await getJson<DisplayInfo>(base);
  if (!sceneId || !display.scenes.some((s) => s.id === sceneId)) return { display, scene: await read(display.home_scene) };
  const scene = (await asked)!;
  if ("failed" in scene) throw scene.failed;
  return { display, scene };
}

/** The watch's news, for the board: "down", "back" or "restarted" ("upgraded" reloads the page). */
const serverNews = new EventTarget();

function App({ displayId, initial }: { displayId: string; initial: Loaded }) {
  const [board, setBoard] = useState({ data: initial, stale: false });
  const { data, stale } = board;
  const [sceneId, setSceneId] = useState(initial.scene.scene);
  const [reconnecting, setReconnecting] = useState(false);
  // The chime keys at the last refresh, whichever scene showed them: a chime plays when its key
  // appears (a timer just finished). Moving to a scene that shows the same done timer is quiet. A
  // scene without the timers card can't hear timers: templates carry it on every scene.
  const chimes = useRef<Set<string> | null>(null);
  useEffect(() => {
    const keys = chimeKeys(data.scene.cards.map((c) => c.view));
    // A chime a countdown already played on time isn't played again when "done" arrives.
    const now = Date.now();
    forgetEndedChimes(new Set(keys), now);
    setTimerSound(themeSound(data.scene.theme?.sounds, "timer-done"));
    if (chimesToPlay(chimes.current, keys).some((k) => !chimedRecently(k, now))) playTimerChime();
    chimes.current = new Set(keys);
  }, [data]);
  // The theme changed while the page was open (a seasonal theme rule, or den-dash theme use): load
  // its style sheet again, so the tokens, fonts and art follow without a reload.
  const shownTheme = useRef(data.scene.theme?.id);
  useEffect(() => {
    const id = data.scene.theme?.id;
    if (!id || id === shownTheme.current) return;
    shownTheme.current = id;
    const link = document.querySelector<HTMLLinkElement>('link[rel="stylesheet"][href^="/theme.css"]');
    if (link) link.href = themeCssHref(id);
  }, [data.scene.theme?.id]);
  // A night scene darkens the whole page, the margins around the board too.
  useLayoutEffect(() => {
    document.documentElement.classList.toggle("dd-dim", data.scene.dim === true);
  }, [data.scene.dim]);

  /** The scene on the screen, or on its way in. */
  const drawn = useRef({ id: initial.scene.scene, dim: initial.scene.dim === true });
  const current = useRef(sceneId);
  current.current = sceneId;
  const refresh = useCallback(async () => {
    try {
      const fresh = await load(displayId, sceneId);
      // Another screen was asked for meanwhile: this answer is too late.
      if (current.current !== sceneId) return;
      const was = drawn.current;
      drawn.current = { id: fresh.scene.scene, dim: fresh.scene.dim === true };
      const draw = () => setBoard((b) => afterRefresh(b, { ok: true, data: fresh }));
      if (was.id === drawn.current.id) draw();
      else transit(moveBetween(fresh.display.scenes, was.id, drawn.current.id, was.dim || drawn.current.dim), draw);
    } catch (e) {
      // Keep what is on screen, marked, so nobody trusts an old board.
      console.warn("den-dash: refresh failed", e);
      setBoard((b) => afterRefresh(b, { ok: false }));
    }
  }, [displayId, sceneId]);

  // The server went away: say so calmly. Back, or restarted: read everything again now, rather
  // than at the next refresh, so no card keeps an error from before.
  useEffect(() => {
    const onNews = (e: Event) => {
      const news = (e as CustomEvent<WatchEvent>).detail;
      if (news === "down") {
        setReconnecting(true);
      } else {
        setReconnecting(false);
        refresh();
      }
    };
    serverNews.addEventListener("server", onNews);
    return () => serverNews.removeEventListener("server", onNews);
  }, [refresh]);

  // A picture couldn't be loaded: read the scene again now (the server leaves that picture out for
  // a while), so the next one shows rather than a gap until the next refresh.
  const lastMissRefresh = useRef<number | undefined>(undefined);
  useEffect(() => {
    const onMiss = () => {
      const now = Date.now();
      if (!missRefreshDue(lastMissRefresh.current, now)) return;
      lastMissRefresh.current = now;
      refresh();
    };
    pictureMisses.addEventListener("missed", onMiss);
    return () => pictureMisses.removeEventListener("missed", onMiss);
  }, [refresh]);

  // A clip stopped (D52): how many of its frames were dropped goes to the server's log, so a small
  // board's playback can be checked there. Best effort: a report that doesn't arrive changes nothing.
  useEffect(() => {
    const onPlayed = (e: Event) => {
      const r = (e as CustomEvent<ClipReport>).detail;
      void fetch(`/api/v0/displays/${encodeURIComponent(displayId)}/clip-played`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(r),
      }).catch(() => {});
    };
    clipReports.addEventListener("played", onPlayed);
    return () => clipReports.removeEventListener("played", onPlayed);
  }, [displayId]);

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
  // No rule moves a screen in use (IN_USE_MS after its last use); a scene chosen by hand holds for
  // HOLD_MS after.
  const pickedByHand = useRef(false);
  // A picture is enlarged: touches are for it. Closing it by hand, where the idle picture show had
  // brought the screen, comes back to the board, as a touch there does.
  const enlarged = useRef(false);
  const onEnlarged = (open: boolean, byHand: boolean) => {
    enlarged.current = open;
    if (open || !byHand || ruled.current?.back !== "touch") return;
    const back = afterTouch(ruled.current);
    if (!back) return;
    ruled.current = back.ruled;
    go(back.scene);
  };
  const hasRules = data.display.rules.length > 0;
  // Read when the rules are asked, so a zone changed in Settings applies at the next refresh
  // without restarting the timer.
  const timeZone = useRef(data.display.time_zone);
  timeZone.current = data.display.time_zone;

  useEffect(() => {
    const onTouch = (e: Event) => {
      lastTouch.current = Date.now();
      const back = afterTouch(ruled.current, isControl(e.target), isPicture(e.target, enlarged.current));
      if (back) {
        // The touch that brings the board back does nothing else: not this event, nor the click the
        // same touch sends next, which would land on the board's control under the finger.
        e.preventDefault();
        e.stopPropagation();
        if (e.type === "pointerdown") swallowNextClick(document);
        ruled.current = back.ruled;
        go(back.scene);
      }
    };
    const onUse = () => {
      lastTouch.current = Date.now();
    };
    const stop = () => {
      document.removeEventListener("pointerdown", onTouch, true);
      document.removeEventListener("keydown", onTouch, true);
      screenUse.removeEventListener("use", onUse);
    };
    document.addEventListener("pointerdown", onTouch, true);
    document.addEventListener("keydown", onTouch, true);
    screenUse.addEventListener("use", onUse);
    if (!hasRules) return stop;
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
        const now = Date.now();
        // A scene chosen by hand is like any other once its hold has ended.
        pickedByHand.current = stillPicked(pickedByHand.current, lastTouch.current, now);
        const held = holding(pickedByHand.current, lastTouch.current, now);
        const move = afterAnswer(current.current, ruled.current, a, held);
        if (move) {
          ruled.current = move.ruled;
          pickedByHand.current = false;
          go(move.scene);
        }
      } catch (e) {
        console.warn("den-dash: scene rules", e);
      }
    };
    const timer = setInterval(ask, RULES_MS);
    return () => {
      clearInterval(timer);
      stop();
    };
  }, [displayId, hasRules]);

  const onScene = (id: string) => {
    // Chosen by hand: no rule put it there, and none takes it back while the screen is in use.
    ruled.current = null;
    pickedByHand.current = true;
    lastTouch.current = Date.now();
    go(id);
  };

  const post = async (path: string, body: unknown) =>
    fetch(`/api/v0/displays/${encodeURIComponent(displayId)}/${path}`, {
      method: "POST",
      headers: { "content-type": "application/json", accept: "application/json" },
      body: JSON.stringify(body),
    });

  const onUnlock = async (pin: string, person?: string): Promise<string | null> => {
    const r = await post("unlock", unlockBody(pin, person));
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
  // Voice through this display (D46): the display's event stream says what its ear hears and
  // answers, and what it is doing. The scene gives the ear's state for the first drawing.
  const [voice, setVoice] = useState<VoiceInfo | null>(data.scene.voice ?? null);
  useEffect(() => {
    if (data.scene.voice) setVoice(data.scene.voice);
  }, [data.scene.voice?.state, data.scene.voice?.satellite]);
  const [voiceTurn, setVoiceTurn] = useState<VoiceTurn | null>(null);
  // The theme's cues for a voice turn (format 1): when the ear starts listening, and when its
  // answer is done (back to idle after thinking or speaking). No theme sound, no cue.
  const lastVoice = useRef(voice?.state ?? "idle");
  useEffect(() => {
    const was = lastVoice.current;
    const now = voice?.state ?? "idle";
    lastVoice.current = now;
    const event = voiceCue(was, now);
    if (event) playThemeSound(themeSound(data.scene.theme?.sounds, event));
  }, [voice?.state, data.scene.theme?.sounds]);
  const sceneRef = useRef(data.scene);
  sceneRef.current = data.scene;
  useEffect(() => {
    if (typeof EventSource === "undefined") return;
    const url = `/api/v0/displays/${encodeURIComponent(displayId)}/events`;
    const parse = (e: Event): Record<string, unknown> | null => {
      try {
        const v: unknown = JSON.parse((e as MessageEvent).data);
        return v && typeof v === "object" ? (v as Record<string, unknown>) : null;
      } catch {
        return null;
      }
    };
    const onTurn = (name: string) => (e: Event) => {
      const d = parse(e);
      if (!d) return;
      // A turn with no binding named goes to the scene's chat card, if it has one.
      const t = applyVoiceEvent(name, d, Date.now(), chatBindings(sceneRef.current)[0] ?? "");
      if (t) setVoiceTurn({ ...t });
    };
    const names = ["voice_started", "voice_delta", "voice_done", "voice_error", "proposed"];
    const handlers = names.map((n) => [n, onTurn(n)] as const);
    const onState = (e: Event) => {
      const d = parse(e);
      if (d && typeof d.state === "string") {
        setVoice({ satellite: typeof d.satellite === "string" ? d.satellite : "", state: d.state });
      }
    };
    // A drop: a voice turn still arriving will never end (nothing is replayed), so it is ended here.
    const onDrop = () => {
      const ended = dropPendingVoice();
      if (ended.length) setVoiceTurn({ ...ended[ended.length - 1] });
    };
    // EventSource reconnects by itself after a drop (a second later: the server says so), and
    // keepOpen opens it again when a restart's error answer made it give up. The server replays
    // nothing, so a turn spoken meanwhile is simply not shown.
    return keepOpen(
      () => new EventSource(url),
      (es) => {
        for (const [n, h] of handlers) es.addEventListener(n, h);
        es.addEventListener("voice_state", onState);
        es.addEventListener("error", onDrop);
      },
    );
  }, [displayId]);

  const [undo, setUndo] = useState<UndoOffer | null>(null);
  useEffect(() => {
    if (!undo) return;
    const t = setTimeout(() => setUndo(null), Math.max(0, undo.seconds) * 1000);
    return () => clearTimeout(t);
  }, [undo]);

  // Safe mode with nothing until the PIN (D59): a tap opens the PIN pad, and runs once the screen
  // is unlocked; Cancel leaves it undone. One ask at a time.
  const [unlockAsk, setUnlockAsk] = useState(false);
  const askResolve = useRef<((unlocked: boolean) => void) | null>(null);
  const askUnlock = () =>
    new Promise<boolean>((resolve) => {
      askResolve.current?.(false);
      askResolve.current = resolve;
      setUnlockAsk(true);
    });
  const onUnlockAsked = (unlocked: boolean) => {
    setUnlockAsk(false);
    const r = askResolve.current;
    askResolve.current = null;
    r?.(unlocked);
  };

  // A tap's proposal this screen may confirm with the PIN (D59), until it stops waiting.
  const [confirm, setConfirm] = useState<ConfirmOffer | null>(null);
  useEffect(() => {
    if (!confirm) return;
    const left = confirm.expires_at * 1000 - Date.now();
    const t = setTimeout(() => setConfirm(null), Math.max(0, left));
    return () => clearTimeout(t);
  }, [confirm]);

  // A rewards card's tap (D50): its own pad and route, never the intents route. One at a time.
  const [rewardsTap, setRewardsTap] = useState<ActRequest | null>(null);
  const [rewardsSaid, setRewardsSaid] = useState<string | null>(null);
  useEffect(() => {
    if (!rewardsSaid) return;
    const t = setTimeout(() => setRewardsSaid(null), 6000);
    return () => clearTimeout(t);
  }, [rewardsSaid]);
  const onRewardsSend = async (call: RewardsCall, pin: string): Promise<string | null> => {
    const tap = rewardsTap;
    const r = await post(call.path, { ...call.body, pin });
    const out: unknown = await r.json().catch(() => ({}));
    await refresh();
    const a = rewardsAnswer(tap ?? { intent: "", params: {} }, r.status, out);
    if (a.ok) setRewardsSaid(a.text);
    return a.ok ? null : a.text;
  };

  const onAct = async (req: ActRequest): Promise<ActNote> => {
    if (isRewardsTap(req)) {
      setRewardsTap(req);
      return null;
    }
    const d = data.display;
    if (d.safe_mode && d.locked && d.while_locked !== "everyday" && !(await askUnlock())) {
      return { text: "locked: nothing was done", tone: "warning" };
    }
    let r = await post("intents", req);
    let out: unknown = await r.json().catch(() => ({}));
    // Locked after all (its unlock ended meanwhile): through the pad once more, then the tap.
    if (needsUnlock(r.status, out) && (await askUnlock())) {
      r = await post("intents", req);
      out = await r.json().catch(() => ({}));
    }
    await refresh();
    const offer = undoOffer(out);
    if (r.status === 200 && offer) setUndo(offer);
    const c = confirmOffer(out);
    if (r.status === 202 && c) setConfirm(c);
    return actNote(r.status, out);
  };

  // Confirm that proposal with the display's PIN: null when it went through, else what to say.
  const onConfirm = async (c: ConfirmOffer, pin: string): Promise<string | null> => {
    const r = await post(`proposals/${encodeURIComponent(c.id)}/confirm`, { pin, digest: c.digest });
    const out = (await r.json().catch(() => ({}))) as { error?: unknown; reason?: unknown };
    if (r.ok) {
      setConfirm(null);
      await refresh();
      return null;
    }
    if (r.status === 429) return "too many wrong PINs: try again later";
    if (r.status === 403) return "wrong PIN";
    const why = typeof out.error === "string" ? out.error : typeof out.reason === "string" ? out.reason : "";
    return why || "that didn't work";
  };

  // The photo this screen shows (photos.hide's "this picture"): told to the server as it changes.
  const onShowing = useMemo(
    () =>
      showingReporter(showingSend((body) => post("showing", body))),
    [displayId],
  );

  const onUndo = async (u: UndoOffer): Promise<ActNote> => {
    const r = await post("intents", { intent: u.intent, binding: u.binding ?? undefined, params: u.params });
    const out: unknown = await r.json().catch(() => ({}));
    await refresh();
    if (r.status === 200) setUndo(null);
    return actNote(r.status, out);
  };

  return (
    <>
    <Display
      display={data.display}
      scene={data.scene}
      going={sceneId}
      stale={stale}
      reconnecting={reconnecting}
      onScene={onScene}
      onUnlock={onUnlock}
      onLock={onLock}
      onAct={onAct}
      undo={undo}
      onUndo={onUndo}
      voice={voice}
      onShowing={onShowing}
      onEnlarged={onEnlarged}
      unlockAsk={unlockAsk}
      onUnlockAsked={onUnlockAsked}
      confirm={confirm}
      onConfirm={onConfirm}
      onConfirmClose={() => setConfirm(null)}
    />
    {rewardsTap && (
      <RewardsPad
        tap={rewardsTap}
        people={data.display.unlock_as ?? []}
        unlocked={data.display.unlocked_as ?? null}
        onSend={onRewardsSend}
        onClose={() => setRewardsTap(null)}
      />
    )}
    {rewardsSaid && (
      <p class="dd-undo" role="status">
        <span>{rewardsSaid}</span>
      </p>
    )}
    {/* A touch screen has no keyboard: the page draws its own while a field has focus. */}
    {/* A spoken exchange over a scene with no chat card for it (D46). */}
    <VoiceOverlay turn={voiceTurn} scene={data.scene} />
    {data.display.profile.input === "touch" && <OnScreenKeyboard />}
    </>
  );
}

const root = document.getElementById("app");
const match = /^\/d\/([^/]+)\/?$/.exec(location.pathname);
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** Ask the server for as long as the page is open, and pass on what changed. */
async function watch(): Promise<void> {
  const key = "den-dash-reloaded-for";
  const seen = (): string[] => {
    try {
      const v: unknown = JSON.parse(sessionStorage.getItem(key) ?? "[]");
      return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
    } catch {
      return [];
    }
  };
  const memo = {
    has: (v: string) => seen().includes(v),
    add: (v: string) => {
      try {
        sessionStorage.setItem(key, JSON.stringify([...seen(), v].slice(-8)));
      } catch {
        // No storage: the page may reload for this version again, no worse than before.
      }
    },
  };
  const w = new ServerWatch(probeServer, (news, seen) =>
    act(news, seen?.version, {
      reload: () => location.reload(),
      tell: (n) => serverNews.dispatchEvent(new CustomEvent("server", { detail: n })),
      memo,
    }),
  );
  for (;;) await sleep(await w.tick());
}

if (root && match) {
  const displayId = decodeURIComponent(match[1]);
  const sceneId = new URLSearchParams(location.search).get("scene");
  watch();
  (async () => {
    // Until the first load works, the server's page stays; then the board takes over.
    for (let failures = 1; ; failures++) {
      try {
        const initial = await load(displayId, sceneId);
        root.textContent = "";
        document.documentElement.classList.add("dd-app");
        render(<App displayId={displayId} initial={initial} />, root);
        return;
      } catch (e) {
        console.warn("den-dash: staying on the server page for now", e);
        await sleep(backoff(failures));
      }
    }
  })();
}
