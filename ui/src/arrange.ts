// How many pictures a photo card shows at once, and where each goes. A single 4:3 photo covers less
// than half of a wide wall panel; two side by side cover most of it. Every picture still shows whole:
// nothing is cropped, the pictures are only sized and placed.

/** The space there is, in px, and the gap between two pictures. */
export interface Room {
  w: number;
  h: number;
  gap: number;
}

/** Where a picture goes in its room, in px. */
export interface Place {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** The most pictures shown together. */
export const MAX_TOGETHER = 4;

/** How much more of the room another picture has to cover to be worth making the others smaller. */
export const WORTH = 0.08;

/** `ratios` (each a width / height) in one row or one column, as large as the room allows, centred. */
function line(room: Room, ratios: number[], row: boolean): Place[] {
  const gaps = room.gap * (ratios.length - 1);
  if (row) {
    const sum = ratios.reduce((a, r) => a + r, 0);
    const h = Math.min(room.h, (room.w - gaps) / sum);
    let x = (room.w - (h * sum + gaps)) / 2;
    return ratios.map((r) => {
      const p = { x, y: (room.h - h) / 2, w: r * h, h };
      x += p.w + room.gap;
      return p;
    });
  }
  const sum = ratios.reduce((a, r) => a + 1 / r, 0);
  const w = Math.min(room.w, (room.h - gaps) / sum);
  let y = (room.h - (w * sum + gaps)) / 2;
  return ratios.map((r) => {
    const p = { x: (room.w - w) / 2, y, w, h: w / r };
    y += p.h + room.gap;
    return p;
  });
}

/** The share of the room the places cover, 0 to 1. */
export function covered(room: Room, places: Place[]): number {
  return places.reduce((a, p) => a + p.w * p.h, 0) / (room.w * room.h);
}

/** These pictures together, in a row or a column, whichever covers more of the room. */
export function arrange(room: Room, ratios: number[]): Place[] {
  const row = line(room, ratios, true);
  if (ratios.length < 2) return row;
  const column = line(room, ratios, false);
  return covered(room, column) > covered(room, row) ? column : row;
}

/** How many of these pictures, from the first on, to show together: one more only while it covers
 * clearly more of the room. */
export function together(room: Room, ratios: number[]): number {
  if (room.w <= 0 || room.h <= 0) return 1;
  let best = 1;
  let most = covered(room, arrange(room, ratios.slice(0, 1)));
  for (let n = 2; n <= Math.min(ratios.length, MAX_TOGETHER); n++) {
    const c = covered(room, arrange(room, ratios.slice(0, n)));
    if (c >= most + WORTH * (n - best)) {
      best = n;
      most = c;
    }
  }
  return best;
}
