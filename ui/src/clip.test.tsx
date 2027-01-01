import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { renderToString } from "preact-render-to-string";
import type { View } from "./types";
import { CLIP_MAX_S, clipEnds, clipOf, clipPlayback, clipReport } from "./clip";
import { SlideShow, forgetShows, slideKey, slideSrc, slideStay } from "./slides";
import { ViewNode } from "./view";

/** The screen asks for less motion (`reduce`), or doesn't. */
function motion(reduce: boolean) {
  vi.stubGlobal(
    "matchMedia",
    (q: string) => ({ matches: reduce && q.includes("reduce"), media: q, addEventListener() {}, removeEventListener() {} }),
  );
}

const still = (id: string, video?: string): View => ({
  type: "image",
  src: `/media/photos/${id}`,
  alt: "A clip",
  fit: "contain",
  ...(video ? { video } : {}),
});

afterEach(() => vi.unstubAllGlobals());

describe("a clip (D52)", () => {
  it("is only its own picture's clip on the portal", () => {
    expect(clipOf("/media/photos/c1/clip", "/media/photos/c1")).toBe(true);
    expect(clipOf("/media/photos/c1/clip", "/media/photos/c1?size=preview")).toBe(true);
    for (const bad of [
      "/media/photos/c2/clip",
      "/media/other/c1/clip",
      "/media/photos/c1/clip?x=1",
      "/media/photos/c1",
      "https://elsewhere.example/c1/clip",
      "/media/photos/../c1/clip",
      "",
      undefined,
    ]) {
      expect(clipOf(bad, "/media/photos/c1"), String(bad)).toBe(false);
    }
  });

  it("plays muted, by itself and inline, over its still, with no controls", () => {
    motion(false);
    const html = renderToString(<ViewNode view={still("c1", "/media/photos/c1/clip")} />);
    expect(html).toContain("<video");
    expect(html).toContain('src="/media/photos/c1/clip"');
    expect(html).toContain('poster="/media/photos/c1"');
    expect(html).toMatch(/muted/);
    expect(html).toMatch(/autoplay/i);
    expect(html).toMatch(/playsinline/i);
    expect(html).not.toMatch(/controls/);
  });

  it("is its still alone where the screen asks for less motion, or the clip isn't its own", () => {
    motion(true);
    let html = renderToString(<ViewNode view={still("c1", "/media/photos/c1/clip")} />);
    expect(html).not.toContain("<video");
    expect(html).toContain('src="/media/photos/c1"');
    motion(false);
    html = renderToString(<ViewNode view={still("c1", "/media/photos/c2/clip")} />);
    expect(html).not.toContain("<video");
  });

  it("says how many frames were dropped, in whole numbers, for at most the time it may play", () => {
    expect(clipReport("/media/photos/c1/clip", 12.7, { droppedVideoFrames: 3, totalVideoFrames: 380 })).toEqual({
      binding: "photos",
      photo: "c1",
      seconds: 12,
      dropped: 3,
      total: 380,
    });
    expect(clipReport("/media/photos/c1/clip", 95, { droppedVideoFrames: 0, totalVideoFrames: 900 })?.seconds).toBe(
      CLIP_MAX_S,
    );
    expect(clipReport("/media/photos/c1/clip", 5, { droppedVideoFrames: NaN, totalVideoFrames: -1 })).toMatchObject({
      dropped: 0,
      total: 0,
    });
    // Not a clip's address, or a browser that can't say: nothing to report.
    expect(clipReport("/media/photos/c1", 5, { droppedVideoFrames: 0, totalVideoFrames: 1 })).toBeNull();
    expect(clipReport("/media/photos/c1/clip", 5, undefined)).toBeNull();
  });
});

describe("a clip playing", () => {
  it("pauses at 30 seconds, and once done reports and tells the show, once", () => {
    const report = vi.fn();
    const heard: string[] = [];
    const hear = (e: Event) => heard.push((e as CustomEvent<string>).detail);
    clipEnds.addEventListener("ended", hear);
    const play = clipPlayback("/media/photos/c1/clip", report);
    const v = { currentTime: 12, paused: false, pause: vi.fn(() => (v.paused = true)) };
    play.time(v);
    expect(v.pause).not.toHaveBeenCalled();
    expect(heard).toEqual([]);
    v.currentTime = CLIP_MAX_S;
    play.time(v);
    expect(v.pause).toHaveBeenCalledOnce();
    expect(heard).toEqual(["/media/photos/c1/clip"]);
    play.ended(); // a late `ended` after the pause
    play.time(v);
    expect(heard).toEqual(["/media/photos/c1/clip"]);
    expect(report).toHaveBeenCalled();
    clipEnds.removeEventListener("ended", hear);
  });

  it("tells the show when it ends before 30 seconds", () => {
    const heard: string[] = [];
    const hear = (e: Event) => heard.push((e as CustomEvent<string>).detail);
    clipEnds.addEventListener("ended", hear);
    clipPlayback("/media/photos/c2/clip", () => {}).ended();
    expect(heard).toEqual(["/media/photos/c2/clip"]);
    clipEnds.removeEventListener("ended", hear);
  });
});

describe("a picture show with a clip", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    forgetShows();
  });
  afterEach(() => vi.useRealTimers());

  it("moves on from a clip after at most 30 seconds, and from a photo after every_secs", async () => {
    motion(false);
    const items = [still("c1", "/media/photos/c1/clip"), still("p1"), still("p2")];
    expect(slideStay(items[0], 60)).toBe(CLIP_MAX_S);
    expect(slideStay(items[0], 10)).toBe(10);
    expect(slideStay(items[1], 60)).toBe(60);
    const s = new SlideShow(60, items, () => {}, vi.fn(async () => "loaded" as const));
    const at = () => slideSrc(s.shown()!.view);
    s.start();
    expect(at()).toBe("/media/photos/c1");
    await vi.advanceTimersByTimeAsync(CLIP_MAX_S * 1000);
    expect(at()).toBe("/media/photos/p1");
    await vi.advanceTimersByTimeAsync(CLIP_MAX_S * 1000);
    expect(at()).toBe("/media/photos/p1"); // a photo stays its 60 seconds
    await vi.advanceTimersByTimeAsync(CLIP_MAX_S * 1000);
    expect(at()).toBe("/media/photos/p2");
    s.stop();
  });

  const ends = (video: string) => clipEnds.dispatchEvent(new CustomEvent<string>("ended", { detail: video }));

  it("moves on when a short clip ends, not 30 seconds after it started", async () => {
    motion(false);
    const items = [still("c1", "/media/photos/c1/clip"), still("p1"), still("p2")];
    const s = new SlideShow(60, items, () => {}, vi.fn(async () => "loaded" as const));
    const at = () => slideSrc(s.shown()!.view);
    s.start();
    await vi.advanceTimersByTimeAsync(9_000);
    expect(at()).toBe("/media/photos/c1");
    ends("/media/photos/c1/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(at()).toBe("/media/photos/p1");
    // The photo after it keeps its own 60 seconds, from when it showed.
    await vi.advanceTimersByTimeAsync(59_000);
    expect(at()).toBe("/media/photos/p1");
    await vi.advanceTimersByTimeAsync(1_000);
    expect(at()).toBe("/media/photos/p2");
    s.stop();
  });

  it("doesn't move on for another clip's end, a stopped show, or a show that stays put", async () => {
    motion(false);
    const items = [still("c1", "/media/photos/c1/clip"), still("p1")];
    const s = new SlideShow(60, items, () => {}, vi.fn(async () => "loaded" as const));
    const at = () => slideSrc(s.shown()!.view);
    s.start();
    ends("/media/photos/c9/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(at()).toBe("/media/photos/c1");
    s.stop();
    ends("/media/photos/c1/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(at()).toBe("/media/photos/c1");
    forgetShows();
    const still0 = new SlideShow(0, items, () => {}, vi.fn(async () => "loaded" as const));
    still0.start();
    ends("/media/photos/c1/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(slideSrc(still0.shown()!.view)).toBe("/media/photos/c1");
    still0.stop();
  });

  it("plays a clip again when it is the show's only slide, or the show stays put, not frozen on its end", async () => {
    motion(false);
    const one = [still("c1", "/media/photos/c1/clip")];
    const s = new SlideShow(60, one, () => {}, vi.fn(async () => "loaded" as const));
    s.start();
    await vi.advanceTimersByTimeAsync(9_000);
    ends("/media/photos/c1/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(slideSrc(s.shown()!.view)).toBe("/media/photos/c1");
    expect(s.plays).toBe(1);
    // A long one: the slide's 30 seconds are up, and it plays again from the start.
    await vi.advanceTimersByTimeAsync(CLIP_MAX_S * 1000);
    expect(s.plays).toBe(2);
    // Another clip's end, or a stopped show: no.
    ends("/media/photos/c9/clip");
    s.stop();
    ends("/media/photos/c1/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(s.plays).toBe(2);
    // A show that stays put (every 0) plays its clip again, and stays on it.
    forgetShows();
    const put = new SlideShow(0, [still("c1", "/media/photos/c1/clip"), still("p1")], () => {}, vi.fn(async () => "loaded" as const));
    put.start();
    ends("/media/photos/c1/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(slideSrc(put.shown()!.view)).toBe("/media/photos/c1");
    expect(put.plays).toBe(1);
    put.stop();
  });

  it("draws a clip played again afresh, and never plays a photo or a still again", async () => {
    motion(false);
    const s = new SlideShow(60, [still("c1", "/media/photos/c1/clip")], () => {}, vi.fn(async () => "loaded" as const));
    s.start();
    ends("/media/photos/c1/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(s.plays).toBe(1);
    s.stop();
    // A lone photo just stays.
    forgetShows();
    const p = new SlideShow(10, [still("p1")], () => {}, vi.fn(async () => "loaded" as const));
    p.start();
    await vi.advanceTimersByTimeAsync(30_000);
    expect(p.plays).toBe(0);
    p.stop();
    // Less motion: the clip is a still, nothing plays again.
    motion(true);
    forgetShows();
    const q = new SlideShow(10, [still("c1", "/media/photos/c1/clip")], () => {}, vi.fn(async () => "loaded" as const));
    q.start();
    await vi.advanceTimersByTimeAsync(30_000);
    expect(q.plays).toBe(0);
    q.stop();
    // Moving on to another slide starts its count again.
    motion(false);
    forgetShows();
    const m = new SlideShow(60, [still("c1", "/media/photos/c1/clip"), still("p1")], () => {}, vi.fn(async () => "loaded" as const));
    m.start();
    ends("/media/photos/c1/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(slideSrc(m.shown()!.view)).toBe("/media/photos/p1");
    expect(m.plays).toBe(0);
    m.stop();
  });

  it("fades a clip played again out under the key it was drawn with, so it isn't mounted afresh", async () => {
    motion(false);
    const items = [still("c1", "/media/photos/c1/clip"), still("p1")];
    // p1 can't be loaded at first: the show has nowhere to go, and plays its clip again.
    let p1 = "missed" as "missed" | "loaded";
    const preload = vi.fn(async (src: string) => (src === "/media/photos/p1" ? p1 : ("loaded" as const)));
    const s = new SlideShow(60, items, () => {}, preload);
    s.start();
    const first = s.nowKey();
    ends("/media/photos/c1/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(s.plays).toBe(1);
    const drawn = s.nowKey();
    expect(drawn).not.toBe(first);
    // Then p1 loads, and the show really moves: the clip fades out under its drawn key.
    p1 = "loaded";
    ends("/media/photos/c1/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(slideSrc(s.shown()!.view)).toBe("/media/photos/p1");
    expect(s.wasKey()).toBe(drawn);
    expect(s.nowKey()).toBe(slideKey(items[1]));
    // Once the fade is over, nothing is fading.
    s.settle();
    expect(s.wasKey()).toBeUndefined();
    s.stop();
  });

  it("doesn't move on early where the screen asks for less motion: the still keeps its time", async () => {
    motion(true);
    const items = [still("c1", "/media/photos/c1/clip"), still("p1")];
    const s = new SlideShow(60, items, () => {}, vi.fn(async () => "loaded" as const));
    s.start();
    ends("/media/photos/c1/clip");
    await vi.advanceTimersByTimeAsync(0);
    expect(slideSrc(s.shown()!.view)).toBe("/media/photos/c1");
    s.stop();
  });

  it("stays every_secs on a clip where the screen asks for less motion: it is a still there", () => {
    motion(true);
    expect(slideStay(still("c1", "/media/photos/c1/clip"), 60)).toBe(60);
  });
});
