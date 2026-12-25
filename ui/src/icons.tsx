// Den Dash's own small drawings: the weather's (an "icon" in a card's view, src/pack/view.rs ICONS) and one
// for each screen of the first-party boards, so a screen is found by its picture as well as its name. All are
// drawn here from plain shapes; nothing comes from a card's data but the name.

import type { ComponentChildren } from "preact";

const CLOUD = "M7 19h10a4 4 0 0 0 .6-7.95A5.5 5.5 0 0 0 7.1 9.6 4.75 4.75 0 0 0 7 19Z";
const HIGH_CLOUD = "M7 15h10a3.6 3.6 0 0 0 .5-7.15A5 5 0 0 0 7.9 6.6 4.25 4.25 0 0 0 7 15Z";

function Sun({ x, y, r }: { x: number; y: number; r: number }) {
  return (
    <g class="i-sun">
      <circle cx={x} cy={y} r={r} />
      {[0, 45, 90, 135, 180, 225, 270, 315].map((a) => (
        <path key={a} d={`M${x} ${y - r - 1.4}v-${r * 0.5}`} transform={`rotate(${a} ${x} ${y})`} />
      ))}
    </g>
  );
}

const drops = (xs: number[]) => xs.map((x) => <path key={x} class="i-rain" d={`M${x} 17.5l-1.2 4`} />);
const flakes = (xs: number[]) => xs.map((x) => <circle key={x} class="i-snow" cx={x} cy={20} r={1.2} />);

const WEATHER = new Map<string, () => ComponentChildren>(Object.entries({
  clear: () => <Sun x={12} y={12} r={5} />,
  partly_cloudy: () => [<Sun key="s" x={9} y={8.5} r={3.6} />, <path key="c" class="i-cloud" d={CLOUD} />],
  cloudy: () => <path class="i-cloud" d={CLOUD} />,
  fog: () => [
    <path key="c" class="i-cloud" d={HIGH_CLOUD} />,
    <path key="f" class="i-line" d="M5 18h14M7 21h10" />,
  ],
  rain: () => [<path key="c" class="i-cloud" d={HIGH_CLOUD} />, drops([8.5, 12.5, 16.5])],
  showers: () => [
    <Sun key="s" x={8} y={7} r={3} />,
    <path key="c" class="i-cloud" d={HIGH_CLOUD} />,
    drops([10, 15]),
  ],
  thunderstorm: () => [
    <path key="c" class="i-cloud" d={HIGH_CLOUD} />,
    <path key="b" class="i-bolt" d="M13 13l-4 5h3l-1 4.5 4.5-6h-3l1.5-3.5Z" />,
  ],
  snow: () => [<path key="c" class="i-cloud" d={HIGH_CLOUD} />, flakes([8, 12, 16])],
  sleet: () => [<path key="c" class="i-cloud" d={HIGH_CLOUD} />, drops([8.5, 16.5]), flakes([12])],
  wind: () => <path class="i-line" d="M3 9h11a2.5 2.5 0 1 0-2.4-3.2M3 13h15a2.5 2.5 0 1 1-2.4 3.2M3 17h8a2 2 0 1 1-1.9 2.6" />,
}));

/** The names an "icon" may have. */
export const ICON_NAMES = [...WEATHER.keys()];

export function Icon({ name }: { name: string }) {
  const draw = WEATHER.get(name);
  if (!draw) return null;
  return (
    <svg class="v-icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
      {draw()}
    </svg>
  );
}

/** Each first-party screen's picture, by the scene's id (its name is the household's to change). */
const SCENES = new Map(Object.entries({
  board: "M4 5h16v15H4ZM4 9.5h16M8 3v4M16 3v4M8 13h3M8 16.5h6",
  music: "M9 18V6l10-2v12M9 18a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0ZM19 16a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0Z",
  home: "M9 18h6M10 21h4M8.5 15a6 6 0 1 1 7 0V18h-7Z",
  week: "M4 5h16v15H4ZM4 10h16M9.3 10v10M14.6 10v10",
  house: "M3.5 11.5 12 4l8.5 7.5M6 9.5V20h12V9.5M10 20v-6h4v6",
  rewards: "M12 3.5l2.6 5.4 5.9.8-4.3 4.1 1 5.9-5.2-2.8-5.2 2.8 1-5.9L3.5 9.7l5.9-.8Z",
  notes: "M5 19l1-4L16.5 4.5l3 3L9 18ZM14.5 6.5l3 3",
  sprint: "M12 21a7.5 7.5 0 1 0 0-15 7.5 7.5 0 0 0 0 15ZM12 13.5V9.5M10 3h4M12 3v3",
  practice: "M12 7c-2-1.7-5-2-8-1.5V18c3-.5 6-.2 8 1.5 2-1.7 5-2 8-1.5V5.5C17 5 14 5.3 12 7ZM12 7v12.5",
  pictures: "M4 5h16v14H4ZM4 16l5-5 4 4 2.5-2.5L20 17M15.5 9h.01",
  night: "M19.5 14.5A8 8 0 0 1 9.5 4.5a8 8 0 1 0 10 10Z",
}));

export function SceneIcon({ id }: { id: string }) {
  const d = SCENES.get(id);
  if (!d) return null;
  return (
    <svg class="dd-scene-icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
      <path d={d} />
    </svg>
  );
}
