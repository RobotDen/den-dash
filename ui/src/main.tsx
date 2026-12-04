import { render } from "preact";
import { useCallback, useEffect, useState } from "preact/hooks";
import { Display } from "./display";
import type { DisplayInfo, Scene } from "./types";
import "./style.css";

// Boots on /d/{display}: reads the display and the scene in the address, draws them, and polls
// for fresh data. Until the first load succeeds (or without this script at all) the server's own
// HTML, already in #app, stays on screen.

const REFRESH_MS = 30_000;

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

  const onScene = (id: string) => {
    const url = new URL(location.href);
    url.searchParams.set("scene", id);
    history.replaceState(null, "", url);
    setSceneId(id);
  };

  return <Display display={data.display} scene={data.scene} stale={stale} onScene={onScene} />;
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
