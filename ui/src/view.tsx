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
