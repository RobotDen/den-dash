import { useEffect, useRef, useState } from "preact/hooks";
import { moves } from "./motion";

// A moving clip in a picture show (D52): a photo's clip, played from the portal
// (`/media/<binding>/<id>/clip`, never from the service), muted and without controls, over its
// still. At most CLIP_MAX_S seconds of it play; the show moves on when it ends (clipEnds). Where the screen
// asks for less motion, or the clip can't be played, the still shows alone. When a clip stops, the
// screen says how many of its frames were dropped (the browser's getVideoPlaybackQuality), so a
// small board's playback can be checked.

/** The longest a clip plays before it stops and the show moves on. */
export const CLIP_MAX_S = 30;

/** A clip's address on the portal: exactly `/media/<binding>/<id>/clip`, the same rule as the server's
 * `is_clip_path_of`. */
const CLIP_PATH = /^\/media\/([a-z0-9][a-z0-9-]{0,63})\/([A-Za-z0-9_-]{1,100})\/clip$/;

/** Whether `video` is the clip of the picture at `src` on the portal (the same binding and id). */
export function clipOf(video: string | undefined, src: string): boolean {
  if (!video) return false;
  const m = CLIP_PATH.exec(video);
  if (!m) return false;
  return src.split("?")[0] === `/media/${m[1]}/${m[2]}`;
}

/** Whether clips move on this screen: not where it asks for less motion. */
export function clipsMove(): boolean {
  return moves();
}

/** What a screen says about a clip once it stops. */
export type ClipReport = { binding: string; photo: string; seconds: number; dropped: number; total: number };

/** Where a stopped clip's report goes (main.tsx passes it on to the server's log). */
export const clipReports = new EventTarget();

/** Told when a clip is done (it ended, or played CLIP_MAX_S), with its address as the detail: a
 * picture show showing it moves on then, rather than hold its last frame until the slide's time is up. */
export const clipEnds = new EventTarget();

/** The report for a clip at `video` that played `seconds`, from the browser's playback quality (or
 * none, where the browser can't say). */
export function clipReport(
  video: string,
  seconds: number,
  quality: { droppedVideoFrames: number; totalVideoFrames: number } | undefined,
): ClipReport | null {
  const m = CLIP_PATH.exec(video);
  if (!m || !quality) return null;
  const whole = (n: number) => (Number.isFinite(n) && n >= 0 ? Math.floor(n) : 0);
  return {
    binding: m[1],
    photo: m[2],
    seconds: Math.min(whole(seconds), CLIP_MAX_S),
    dropped: whole(quality.droppedVideoFrames),
    total: whole(quality.totalVideoFrames),
  };
}

/** What a clip does as it plays: it pauses at CLIP_MAX_S, and once done (paused there, or ended) it
 * reports how it played and tells the show, once. */
export function clipPlayback(video: string, report: () => void) {
  let ended = false;
  const done = () => {
    report();
    if (ended) return;
    ended = true;
    clipEnds.dispatchEvent(new CustomEvent<string>("ended", { detail: video }));
  };
  return {
    time(v: { currentTime: number; paused: boolean; pause(): void }) {
      if (v.currentTime >= CLIP_MAX_S && !v.paused) {
        v.pause();
        done();
      }
    },
    ended: done,
  };
}

/** The clip over its still; the still alone once it can't play. */
export function Clip({ src, video, alt, fit }: { src: string; video: string; alt: string; fit?: string }) {
  const el = useRef<HTMLVideoElement>(null);
  const [failed, setFailed] = useState(false);
  const reported = useRef(false);
  const report = () => {
    const v = el.current;
    if (!v || reported.current || v.currentTime <= 0) return;
    reported.current = true;
    const r = clipReport(video, v.currentTime, v.getVideoPlaybackQuality?.());
    if (!r) return;
    console.info(`den-dash clip ${r.binding}/${r.photo}: ${r.dropped} of ${r.total} frames dropped in ${r.seconds} s`);
    clipReports.dispatchEvent(new CustomEvent<ClipReport>("played", { detail: r }));
  };
  const play = useRef<ReturnType<typeof clipPlayback> | null>(null);
  if (play.current === null) play.current = clipPlayback(video, report);
  // Gone from the screen (the show moved on): it says how it played.
  useEffect(() => () => report(), []);
  const cls = `v-image v-${fit === "contain" ? "contain" : "cover"}`;
  if (failed) return <img class={cls} src={src} alt={alt} draggable={false} />;
  return (
    <video
      ref={el}
      class={`${cls} v-clip`}
      src={video}
      poster={src}
      aria-label={alt}
      muted
      autoPlay
      playsInline
      preload="auto"
      disablePictureInPicture
      onTimeUpdate={() => el.current && play.current?.time(el.current)}
      onEnded={() => play.current?.ended()}
      onError={() => setFailed(true)}
    />
  );
}
