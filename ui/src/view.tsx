import type { View } from "./types";
import { FitList } from "./fit";

// One widget per view-tree node (D13, D42). Every string is rendered as text, never as markup,
// and class names come from this file only, so a card's data cannot inject anything.

export function ViewNode({ view }: { view: View }) {
  switch (view.type) {
    case "stack":
      return (
        <div class={`v-stack v-${view.direction === "row" ? "row" : "column"}`}>
          {view.children.map((child, i) => (
            <ViewNode key={i} view={child} />
          ))}
        </div>
      );
    case "text":
      return <p class={`v-text v-${textStyle(view.style)}`}>{view.text}</p>;
    case "badge":
      return <span class={`v-badge v-${tone(view.tone)}`}>{view.text}</span>;
    case "image":
      // Only the portal's own media route, whatever the server sent (the page's policy allows
      // nothing else either).
      return mediaPath(view.src) ? (
        <img
          class={`v-image v-${view.fit === "contain" ? "contain" : "cover"}`}
          src={view.src}
          alt={view.alt}
          loading="lazy"
          draggable={false}
        />
      ) : null;
    case "list":
      return <FitList items={view.items.map((item, i) => <ViewNode key={i} view={item} />)} />;
    default:
      // A widget this build doesn't know yet (from a newer server or pack): draw nothing
      // rather than fail the whole card.
      return null;
  }
}

function textStyle(s: string): string {
  return s === "display" || s === "title" || s === "caption" ? s : "body";
}

function tone(t: string): string {
  return t === "accent" || t === "warning" ? t : "neutral";
}

/** A path on the portal's media route: /media/..., nothing that could leave the portal. */
export function mediaPath(src: string): boolean {
  const lower = src.toLowerCase();
  return (
    src.startsWith("/media/") &&
    !/[\s\\:]/.test(src) &&
    !/[\u0000-\u001f\u007f]/.test(src) &&
    !lower.includes("%2f") &&
    !lower.includes("%5c") &&
    !src.includes("/../") &&
    !src.endsWith("/..") &&
    src.length <= 500
  );
}
