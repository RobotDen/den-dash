import type { DisplayInfo, Scene } from "./types";
import { ViewNode } from "./view";

// A display: its name and scene switcher on one bar, then the scene's grid filling the rest of
// the screen. Touch-first: the scene buttons are large targets, nothing depends on hover, and
// nothing scrolls.

export interface DisplayProps {
  display: DisplayInfo;
  scene: Scene;
  /** Set when the last refresh failed: the board keeps showing what it had, marked stale. */
  stale: boolean;
  onScene: (id: string) => void;
}

export function Display({ display, scene, stale, onScene }: DisplayProps) {
  return (
    <div class="dd-display">
      <nav class="dd-bar">
        <strong class="dd-name">{display.name}</strong>
        {display.safe_mode && <span class="badge">safe mode: read-only</span>}
        {stale && <span class="badge v-warning">not updated</span>}
        <span class="dd-scenes">
          {display.scenes.map((s) => (
            <button
              type="button"
              key={s.id}
              class={s.id === scene.scene ? "dd-scene current" : "dd-scene"}
              aria-pressed={s.id === scene.scene}
              onClick={() => onScene(s.id)}
            >
              {s.name}
            </button>
          ))}
        </span>
      </nav>
      <main
        class="grid"
        style={{
          gridTemplateColumns: `repeat(${positive(scene.grid.columns)}, minmax(0, 1fr))`,
          gridTemplateRows: `repeat(${positive(scene.grid.rows)}, minmax(0, 1fr))`,
        }}
      >
        {scene.cards.map((card) => (
          <section
            key={card.id}
            class={`card card-${cssIdent(card.kind)}`}
            style={{
              gridColumn: `${positive(card.x + 1)} / span ${positive(card.w)}`,
              gridRow: `${positive(card.y + 1)} / span ${positive(card.h)}`,
            }}
          >
            {card.view ? (
              <ViewNode view={card.view} />
            ) : (
              <p class="v-text v-caption">This card is not available.</p>
            )}
          </section>
        ))}
      </main>
    </div>
  );
}

/** A whole number of at least 1, whatever the server sent. */
export function positive(n: number): number {
  return Number.isFinite(n) && n >= 1 ? Math.floor(n) : 1;
}

/** A card kind reduced to characters safe in a class name. */
export function cssIdent(kind: string): string {
  return kind.replace(/[^A-Za-z0-9_-]/g, "-");
}
