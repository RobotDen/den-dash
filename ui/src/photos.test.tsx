import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { renderToString } from "preact-render-to-string";
import type { View } from "./types";
import { arrange, covered, together } from "./arrange";
import { SlideShow, forgetShows, noteShape, slideSrc, withoutButtons } from "./slides";
import { MAX_ZOOM, PhotoViewer, WHOLE, bounded, largeOf, nodes, swipe, wholeSize, zoomAbout } from "./viewer";
import { PhotoHost, ViewNode } from "./view";
import { afterTouch, isPicture } from "./rules";

const wall = { w: 1878, h: 629, gap: 8 };
const LANDSCAPE = 4 / 3;
const PORTRAIT = 3 / 4;

describe("pictures together", () => {
  it("shows as many as fill the room, and one that fills it alone", () => {
    expect(together(wall, [LANDSCAPE, LANDSCAPE, LANDSCAPE])).toBe(2);
    expect(together(wall, [PORTRAIT, PORTRAIT, PORTRAIT, PORTRAIT, PORTRAIT])).toBe(4);
    expect(together(wall, [3, LANDSCAPE])).toBe(1); // a panorama
    expect(together({ w: 640, h: 480, gap: 8 }, [LANDSCAPE, LANDSCAPE])).toBe(1);
    expect(together({ w: 400, h: 900, gap: 8 }, [LANDSCAPE, LANDSCAPE, LANDSCAPE])).toBe(3); // a column
    expect(together({ w: 0, h: 0, gap: 0 }, [1, 1])).toBe(1);
  });

  it("covers much more of a wide panel than one picture does", () => {
    expect(covered(wall, arrange(wall, [LANDSCAPE]))).toBeLessThan(0.46);
    expect(covered(wall, arrange(wall, [LANDSCAPE, LANDSCAPE]))).toBeGreaterThan(0.85);
  });

  it("keeps every picture whole, inside the room, and apart", () => {
    for (const ratios of [[LANDSCAPE], [LANDSCAPE, PORTRAIT], [PORTRAIT, PORTRAIT, LANDSCAPE], [3, 0.4]]) {
      for (const room of [wall, { w: 444, h: 497, gap: 8 }, { w: 500, h: 1200, gap: 8 }]) {
        const places = arrange(room, ratios);
        places.forEach((p, i) => {
          expect(p.w / p.h).toBeCloseTo(ratios[i]);
          expect(p.x).toBeGreaterThanOrEqual(-0.01);
          expect(p.y).toBeGreaterThanOrEqual(-0.01);
          expect(p.x + p.w).toBeLessThanOrEqual(room.w + 0.01);
          expect(p.y + p.h).toBeLessThanOrEqual(room.h + 0.01);
          const before = places[i - 1];
          if (before) expect(p.x >= before.x + before.w || p.y >= before.y + before.h).toBe(true);
        });
      }
    }
  });
});

const photo = (id: string): View => ({
  type: "stack",
  direction: "column",
  children: [
    { type: "image", src: `/media/photos/${id}`, alt: id, fit: "contain" },
    { type: "text", text: `Caption ${id}`, style: "caption" },
    { type: "button", text: "Hide photo", intent: "photos.hide", params: { photo: id } },
  ],
});

describe("a show with room for several", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    forgetShows();
  });
  afterEach(() => vi.useRealTimers());

  const start = async (ids: string[], shape: (id: string) => number, bad: string[] = []) => {
    const preload = async (src: string) => {
      const id = src.split("/").pop()!;
      if (bad.includes(id)) return "missed" as const;
      noteShape(src, shape(id) * 100, 100);
      return "loaded" as const;
    };
    const s = new SlideShow(30, ids.map(photo), () => {}, preload);
    s.setRoom(wall);
    s.start();
    await vi.advanceTimersByTimeAsync(0);
    return { s, ids: () => s.together().map((t) => slideSrc(t.view)!.split("/").pop()) };
  };

  it("puts the next pictures beside the first, and moves on past all of them", async () => {
    const { s, ids } = await start(["a", "b", "c", "d", "e"], () => LANDSCAPE);
    expect(ids()).toEqual(["a", "b"]);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(ids()).toEqual(["c", "d"]);
    expect(s.togetherWas().map((t) => t.key)).toEqual(["/media/photos/a", "/media/photos/b"]);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(ids()).toEqual(["e", "a"]);
    s.stop();
  });

  it("stays still when everything is already showing", async () => {
    const { s, ids } = await start(["a", "b"], () => LANDSCAPE);
    await vi.advanceTimersByTimeAsync(90_000);
    expect(ids()).toEqual(["a", "b"]);
    expect(s.fading()).toBeUndefined();
    s.stop();
  });

  it("leaves out one that can't be loaded, and replaces one that is hidden", async () => {
    const { s, ids } = await start(["a", "b", "c", "d"], () => LANDSCAPE, ["b"]);
    expect(ids()).toEqual(["a", "c"]);
    s.update(["a", "b", "d"].map(photo), 30); // c was hidden
    expect(ids()).toEqual(["a"]);
    await vi.advanceTimersByTimeAsync(0);
    expect(ids()).toEqual(["a", "d"]);
    s.update(["b", "d"].map(photo), 30); // then the first of them
    await vi.advanceTimersByTimeAsync(0);
    expect(ids()[0]).not.toBe("a");
    expect(new Set(ids()).size).toBe(ids().length);
    s.stop();
  });
});

describe("an enlarged picture", () => {
  it("zooms about the finger, within bounds", () => {
    const z = zoomAbout(WHOLE, 2, 100, 50);
    expect(z).toEqual({ scale: 2, x: -100, y: -50 }); // the point under the finger stays there
    expect(zoomAbout(z, 100, 0, 0).scale).toBe(MAX_ZOOM);
    expect(zoomAbout(z, 0.01, 0, 0).scale).toBe(1);
    // A 4:3 picture on the wide wall: at 2x it is 2293 wide, so it moves (2293 - 1920) / 2 at most.
    const far = bounded({ scale: 2, x: 9999, y: -9999 }, 1920, 860, LANDSCAPE);
    expect(far.x).toBeCloseTo((860 * LANDSCAPE * 2 - 1920) / 2);
    expect(far.y).toBeCloseTo(-430);
    expect(bounded({ scale: 0.5, x: 40, y: 40 }, 1920, 860, LANDSCAPE)).toEqual(WHOLE);
    expect(wholeSize(1920, 860, 3)).toEqual({ w: 1920, h: 640 });
  });

  it("reads a swipe", () => {
    expect(swipe(-200, 10)).toBe("next");
    expect(swipe(200, 10)).toBe("previous");
    expect(swipe(10, 200)).toBe("close");
    expect(swipe(10, -200)).toBeNull();
    expect(swipe(20, 20)).toBeNull();
  });

  it("shows the picture, its words, its button, and the way to the others", () => {
    const out = renderToString(<PhotoViewer photos={{ items: [photo("a"), photo("b")], first: 1 }} onClose={() => {}} />);
    expect(out).toContain('src="/media/photos/b"');
    expect(out).toContain("Caption b");
    expect(out).toContain("Next picture");
    expect(out).toContain("Close");
    expect(nodes(photo("a"), "button")).toHaveLength(1);
    const alone = renderToString(<PhotoViewer photos={{ items: [photo("a")], first: 0 }} onClose={() => {}} />);
    expect(alone).not.toContain("Next picture");
    const outside: View = { type: "image", src: "https://example.com/x.png", alt: "", fit: "cover" };
    expect(renderToString(<PhotoViewer photos={{ items: [outside], first: 0 }} onClose={() => {}} />)).toBe("");
  });

  it("opens from any picture where something can enlarge it, and only there", () => {
    const image: View = { type: "image", src: "/media/art/1", alt: "Album art", fit: "contain" };
    expect(renderToString(<ViewNode view={image} />)).not.toContain('role="button"');
    const out = renderToString(
      <PhotoHost.Provider value={() => {}}>
        <ViewNode view={image} />
      </PhotoHost.Provider>,
    );
    expect(out).toContain('role="button"');
    expect(out).toContain("Enlarge: Album art");
    expect(nodes(withoutButtons(photo("a")), "button")).toHaveLength(0);
  });

  it("keeps the idle picture show up for a touch on a picture; any other touch comes back", () => {
    const ruled = { rule: 1, from: "board", back: "touch" as const };
    expect(afterTouch(ruled, true, true)).toBeNull();
    expect(afterTouch(ruled, true, false)).toEqual({ scene: "board", ruled: null });
    const on = { closest: (s: string) => (s === "[data-dd-photo]" ? {} : null) } as unknown as EventTarget;
    const off = { closest: () => null } as unknown as EventTarget;
    expect(isPicture(on, false)).toBe(true);
    expect(isPicture(off, false)).toBe(false);
    expect(isPicture(off, true)).toBe(true); // one is enlarged: every touch is for it
    expect(isPicture(null, false)).toBe(false);
  });
});

describe("a zoomed picture's larger size", () => {
  it("is asked for by the same picture's address", () => {
    expect(largeOf("/media/photos/p1")).toBe("/media/photos/p1?size=large");
    expect(largeOf("/media/photos/p1?size=thumbnail")).toBe("/media/photos/p1?size=large");
  });
});
