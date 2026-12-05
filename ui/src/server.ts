// The server behind a screen can go away (a restart, an upgrade) and come back. A screen notices on
// its own, with no one at the browser: it asks /readyz now and then, reads which version answered and
// since when that process runs (the x-den-dash-version and x-den-dash-start headers), and says what
// changed. While the server is away it asks again sooner, backing off to a calm pace.

/** What one answer said. */
export interface Seen {
  version: string | null;
  start: string | null;
}

/** What a screen does about it: show "reconnecting", refresh everything, or reload the page. */
export type WatchEvent = "down" | "back" | "restarted" | "upgraded";

/** How often to ask while the server answers. */
export const UP_MS = 15_000;

/** How long to wait after `failures` failed asks in a row: 2 s, 4 s, 8 s, 16 s, then 30 s. */
export function backoff(failures: number): number {
  return Math.min(30_000, 1000 * 2 ** Math.max(1, Math.min(failures, 5)));
}

/** A new version (a new screen script ships with it), a restart of the same one, or neither. */
export function compare(first: Seen, now: Seen): "same" | "restarted" | "upgraded" {
  if (first.version && now.version && first.version !== now.version) return "upgraded";
  if (first.start && now.start && first.start !== now.start) return "restarted";
  return "same";
}

/**
 * One screen's view of its server. `tick` asks once, reports what changed, and returns how long to
 * wait before the next ask.
 */
export class ServerWatch {
  private first: Seen | null = null;
  private failures = 0;

  constructor(
    private readonly probe: () => Promise<Seen>,
    private readonly emit: (e: WatchEvent, seen?: Seen) => void,
  ) {}

  async tick(): Promise<number> {
    let seen: Seen;
    try {
      seen = await this.probe();
    } catch {
      this.failures += 1;
      if (this.failures === 1) this.emit("down");
      return backoff(this.failures);
    }
    const wasDown = this.failures > 0;
    this.failures = 0;
    if (!this.first) {
      this.first = seen;
      if (wasDown) this.emit("back");
      return UP_MS;
    }
    const change = compare(this.first, seen);
    if (change === "upgraded") {
      // From here on this is the version to compare with: if the page doesn't reload (it already did
      // for this version), the next ask is "same", not "upgraded" again every 15 s.
      this.first = seen;
      this.emit("upgraded", seen);
    } else if (change === "restarted") {
      this.first = { ...this.first, start: seen.start };
      this.emit("restarted");
    } else if (wasDown) {
      this.emit("back");
    }
    return UP_MS;
  }
}

/** The versions a page has reloaded for, in this tab (sessionStorage, in a browser). */
export interface Memo {
  has(version: string): boolean;
  add(version: string): void;
}

/**
 * What a screen does with the watch's news: a new version reloads the page, so the new screen script
 * runs, but at most once per version. Two versions answering at one address (Den Dash runs one, but a
 * rolling upgrade could) then can't reload it over and over: the second time, the board just reads
 * everything again. Anything else goes to the board.
 */
export function act(
  news: WatchEvent,
  version: string | null | undefined,
  to: { reload: () => void; tell: (news: WatchEvent) => void; memo: Memo },
): void {
  if (news !== "upgraded") return to.tell(news);
  if (version && !to.memo.has(version)) {
    to.memo.add(version);
    to.reload();
  } else {
    to.tell("restarted");
  }
}

/** Ask the server: its readiness, and the two headers. A non-2xx answer counts as away. */
export async function probeServer(): Promise<Seen> {
  const r = await fetch("/readyz", { cache: "no-store" });
  if (!r.ok) throw new Error(`readyz: ${r.status}`);
  return {
    version: r.headers.get("x-den-dash-version"),
    start: r.headers.get("x-den-dash-start"),
  };
}

/** What a refresh leaves on screen: new data replaces the old (a card's error clears with it); a
 * failed one keeps the old, marked stale. */
export function afterRefresh<T>(
  prev: { data: T; stale: boolean },
  outcome: { ok: true; data: T } | { ok: false },
): { data: T; stale: boolean } {
  return outcome.ok ? { data: outcome.data, stale: false } : { data: prev.data, stale: true };
}
