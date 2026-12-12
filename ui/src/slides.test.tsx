import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { renderToString } from "preact-render-to-string";
import type { View } from "./types";
import {
  type Preload,
  SlideShow,
  Slides,
  forgetShows,
  SHOWING_RETRY_MS,
  mediaPhoto,
  showingReporter,
  showingSend,
  slideKey,
  slideSrc,
} from "./slides";
import { ViewNode, pictureMisses } from "./view";

const photo = (id: string, caption?: string): View => ({
  type: "stack",
  direction: "column",
  children: [
    { type: "image", src: `/media/photos/${id}`, alt: caption ?? "A photo", fit: "contain" },
    ...(caption ? [{ type: "text", text: caption, style: "caption" } as View] : []),
  ],
});

/** A picture show whose pictures all load at once, and what it shows. */
function show(every: number, items: View[], preload: Preload = vi.fn(async () => "loaded" as const)) {
  const s = new SlideShow(every, items, () => {}, preload);
  const at = () => slideSrc(s.shown()!.view);
  return { s, at, preload };
}

describe("a picture show", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    forgetShows();
  });
  afterEach(() => vi.useRealTimers());

  it("moves on to the next picture every every_secs seconds, in order, and wraps", async () => {
    const { s, at } = show(30, [photo("a"), photo("b"), photo("c")]);
    s.start();
    expect(at()).toBe("/media/photos/a");
    await vi.advanceTimersByTimeAsync(29_000);
    expect(at()).toBe("/media/photos/a");
    await vi.advanceTimersByTimeAsync(1_000);
    expect(at()).toBe("/media/photos/b");
    await vi.advanceTimersByTimeAsync(30_000);
    expect(at()).toBe("/media/photos/c");
    await vi.advanceTimersByTimeAsync(30_000);
    expect(at()).toBe("/media/photos/a");
    s.stop();
  });

  it("loads the next picture before it shows it", async () => {
    let done: (r: "loaded") => void = () => {};
    const preload = vi.fn(() => new Promise<"loaded">((r) => (done = r)));
    const { s, at } = show(30, [photo("a"), photo("b")], preload);
    s.start();
    await vi.advanceTimersByTimeAsync(30_000);
    expect(preload).toHaveBeenCalledWith("/media/photos/b");
    expect(at()).toBe("/media/photos/a"); // still loading: the last picture stays
    done("loaded");
    await vi.advanceTimersByTimeAsync(0);
    expect(at()).toBe("/media/photos/b");
    expect(s.fading()?.key).toBe("/media/photos/a"); // and fades out under it
    s.settle();
    expect(s.fading()).toBeUndefined();
    s.stop();
  });

  it("skips a picture that can't be loaded, and waits for a slow one", async () => {
    const missed = vi.fn();
    pictureMisses.addEventListener("missed", missed);
    const preload: Preload = vi.fn(async (src: string) => (src.endsWith("/b") ? "missed" : "loaded"));
    const { s, at } = show(30, [photo("a"), photo("b"), photo("c")], preload);
    s.start();
    await vi.advanceTimersByTimeAsync(30_000);
    expect(at()).toBe("/media/photos/c");
    expect(missed).toHaveBeenCalledTimes(1);
    pictureMisses.removeEventListener("missed", missed);
    s.stop();

    const slow = show(30, [photo("a"), photo("b")], vi.fn<Preload>(async () => "slow"));
    slow.s.start();
    await vi.advanceTimersByTimeAsync(30_000);
    expect(slow.at()).toBe("/media/photos/a");
    slow.s.stop();
  });

  it("carries on from the picture showing when the list comes again", async () => {
    const { s, at } = show(30, [photo("today"), photo("b"), photo("c"), photo("d")]);
    s.start();
    await vi.advanceTimersByTimeAsync(30_000);
    expect(at()).toBe("/media/photos/b");
    // The next poll: the same memories first, the album photos shuffled. Not back to the first,
    // and the clock isn't reset either.
    await vi.advanceTimersByTimeAsync(20_000);
    s.update([photo("today"), photo("d"), photo("b"), photo("c")], 30);
    expect(at()).toBe("/media/photos/b");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(at()).toBe("/media/photos/c");
    // The picture showing is gone from the new list: the one now in its place.
    s.update([photo("x"), photo("y"), photo("z"), photo("w")], 30);
    expect(at()).toBe("/media/photos/w");
    s.stop();
  });

  it("comes back where it was, after the screen showed something else", async () => {
    const first = show(30, [photo("a"), photo("b"), photo("c")]);
    first.s.start();
    await vi.advanceTimersByTimeAsync(30_000);
    first.s.stop();
    expect(show(30, [photo("a"), photo("b"), photo("c")]).at()).toBe("/media/photos/b");
    expect(show(120, [photo("a"), photo("b"), photo("c")]).at()).toBe("/media/photos/a");
  });

  it("stays on the first with every_secs 0, or one picture", async () => {
    const off = show(0, [photo("a"), photo("b")]);
    off.s.start();
    await vi.advanceTimersByTimeAsync(600_000);
    expect(off.at()).toBe("/media/photos/a");
    expect(off.preload).not.toHaveBeenCalled();
    off.s.stop();
    const one = show(5, [photo("a")]);
    one.s.start();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(one.at()).toBe("/media/photos/a");
    expect(one.preload).not.toHaveBeenCalled();
    one.s.stop();
  });

  it("draws the picture showing, with its caption", () => {
    const out = renderToString(
      <ViewNode view={{ type: "slides", every_secs: 30, items: [photo("p1", "Lanterns"), photo("p2", "Snow")] }} />,
    );
    expect(out).toContain('class="v-slides"');
    expect(out).toContain('src="/media/photos/p1"');
    expect(out).toContain("Lanterns");
    expect(out).not.toContain("/media/photos/p2");
    expect(out).not.toContain("v-slide-in"); // nothing to fade in over yet
    expect(renderToString(<Slides every={30} items={[]} />)).toBe("");
  });

  it("knows a slide by its picture", () => {
    expect(slideKey(photo("p1", "x"))).toBe("/media/photos/p1");
    const text: View = { type: "text", text: "hi", style: "body" };
    expect(slideKey(text)).toBe(JSON.stringify(text));
    expect(slideSrc({ type: "image", src: "https://example.com/x.png", alt: "", fit: "cover" })).toBeUndefined();
  });
});

describe("what a screen shows", () => {
  it("reads the binding and the photo from a /media path, and nothing else", () => {
    expect(mediaPhoto("/media/immich-photos/abc-123")).toEqual({ binding: "immich-photos", photo: "abc-123" });
    expect(mediaPhoto("/media/photos/p2?size=preview")).toEqual({ binding: "photos", photo: "p2" });
    expect(mediaPhoto(undefined)).toBeNull();
    expect(mediaPhoto("/media/photos")).toBeNull();
    expect(mediaPhoto("/media/a/b/c")).toBeNull();
    expect(mediaPhoto("https://example.com/media/a/b")).toBeNull();
  });

  it("tells the server each change once, in order, and none when the show goes", async () => {
    const sent: unknown[] = [];
    const report = showingReporter(async (body) => {
      sent.push(body);
    });
    report(null); // nothing on screen to start with: the server knows that already
    report({ binding: "photos", photo: "a" });
    report({ binding: "photos", photo: "a" });
    report({ binding: "photos", photo: "b" });
    report(null);
    await new Promise((r) => setTimeout(r, 0));
    expect(sent).toEqual([{ binding: "photos", photo: "a" }, { binding: "photos", photo: "b" }, {}]);
  });

  it("sends a report again after a 5xx, 408 or 429, or no answer, but not after another 4xx", async () => {
    const send = (status: number) => showingSend(async () => ({ ok: status < 300, status }));
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await expect(send(204)({})).resolves.toBeUndefined();
      for (const s of [500, 503, 408, 429]) await expect(send(s)({})).rejects.toThrow(String(s));
      for (const s of [400, 403, 404, 422]) await expect(send(s)({})).resolves.toBeUndefined();
      await expect(showingSend(async () => Promise.reject(new TypeError("offline")))({})).rejects.toThrow("offline");
    } finally {
      warn.mockRestore();
    }
    // Through the reporter: a refused report is sent once and not again.
    vi.useFakeTimers();
    try {
      let n = 0;
      const report = showingReporter(
        showingSend(async () => {
          n++;
          return { ok: false, status: 404 };
        }),
      );
      vi.spyOn(console, "warn").mockImplementation(() => {});
      report({ binding: "photos", photo: "x" });
      await vi.advanceTimersByTimeAsync(300_000);
      expect(n).toBe(1);
    } finally {
      vi.restoreAllMocks();
      vi.useRealTimers();
    }
  });

  it("sends a report that didn't arrive again until it does, unless a newer one replaces it", async () => {
    vi.useFakeTimers();
    try {
      const sent: unknown[] = [];
      let down = true;
      const report = showingReporter(async (body) => {
        sent.push(body);
        if (down) throw new Error("503");
      });
      report({ binding: "photos", photo: "c" });
      await vi.advanceTimersByTimeAsync(0);
      expect(sent).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(SHOWING_RETRY_MS);
      expect(sent).toHaveLength(2); // again after 5 s
      await vi.advanceTimersByTimeAsync(SHOWING_RETRY_MS);
      expect(sent).toHaveLength(2); // then waits 10 s
      down = false;
      await vi.advanceTimersByTimeAsync(SHOWING_RETRY_MS);
      expect(sent).toHaveLength(3);
      await vi.advanceTimersByTimeAsync(120_000);
      expect(sent).toHaveLength(3); // arrived: no more
      expect(sent[2]).toEqual({ binding: "photos", photo: "c" });

      // A newer report replaces one still failing: only the newer is sent from then on.
      down = true;
      report({ binding: "photos", photo: "d" });
      await vi.advanceTimersByTimeAsync(0);
      down = false;
      report({ binding: "photos", photo: "e" });
      await vi.advanceTimersByTimeAsync(120_000);
      expect(sent.slice(3)).toEqual([
        { binding: "photos", photo: "d" },
        { binding: "photos", photo: "e" },
      ]);
    } finally {
      vi.useRealTimers();
    }
  });
});
