// Screenshots of a display through Chrome's DevTools protocol, with a report of what overflows:
// the page's scroll size, cards whose content doesn't fit, and touch targets under 48 px. Any of
// them fails the run.
// usage: node display-shots.mjs <base-url> <cookie> <display> <outdir> <scene>...
// (the cookie is the admin's, or SHOT_COOKIE names another, such as dd_display for a paired screen)
// (SHOT_WIDTH and SHOT_HEIGHT give the screen size; 1920x860 if unset)
// Node 22 or newer (its built-in WebSocket); no packages.
const [base, cookie, display, outdir, ...scenes] = process.argv.slice(2);
import { writeFileSync } from "node:fs";
const ver = await (await fetch("http://127.0.0.1:" + (process.env.CDP_PORT || "9333") + "/json/version")).json();
const ws = new WebSocket(ver.webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener("open", r, { once: true }));
let n = 0; const waiting = new Map();
ws.addEventListener("message", (e) => { const m = JSON.parse(e.data); if (m.id && waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); } });
const send = (method, params = {}, sessionId) => new Promise((r) => { const id = ++n; waiting.set(id, r); ws.send(JSON.stringify({ id, method, params, sessionId })); });
const { result: { targetId } } = await send("Target.createTarget", { url: "about:blank" });
const { result: { sessionId } } = await send("Target.attachToTarget", { targetId, flatten: true });
const s = (m, p) => send(m, p, sessionId);
await s("Network.enable");
const u = new URL(base);
await s("Network.setCookie", { name: process.env.SHOT_COOKIE || "dd_admin", value: cookie, domain: u.hostname, path: "/" });
// The screen's size: SHOT_WIDTH x SHOT_HEIGHT, 1920x860 (the day board's panel) if unset.
const width = Number(process.env.SHOT_WIDTH || 1920), height = Number(process.env.SHOT_HEIGHT || 860);
await s("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
// SHOT_REDUCED_MOTION: a screen that asks for less motion (a clip then shows its still, D52).
if (process.env.SHOT_REDUCED_MOTION) {
  await s("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
}

// What a person 3 m away needs: the time and the next event large, and every text clear of its
// background. Each scene reports the time's and the next event's font size (px), the smallest text,
// and the lowest contrast ratio of any text (WCAG), with the time's and next event's own.
const MEASURE = `(() => {
  // rgb()/rgba(), or color(srgb ...) (what color-mix() gives), as [r, g, b, a]; anything else (oklch()) as null,
  // which counts as a failure.
  const rgba = (c) => { if (/^color\\(srgb /.test(c)) { const m = c.slice(11).match(/[\\d.]+(e-?\\d+)?/g).map(Number); return [m[0] * 255, m[1] * 255, m[2] * 255, m.length > 3 ? m[3] : 1]; } if (!/^rgba?\\(/.test(c)) return null; const m = c.match(/[\\d.]+/g); return m && m.length >= 3 ? [+m[0], +m[1], +m[2], m.length > 3 ? +m[3] : 1] : null; };
  const lum = ([r, g, b]) => { const [R, G, B] = [r, g, b].map((v) => { v = v / 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); }); return 0.2126 * R + 0.7152 * G + 0.0722 * B; };
  // The element's own opacity and every ancestor's, which fade its text into what is behind it.
  const opacity = (e) => { let o = 1; for (let n = e; n; n = n.parentElement) o *= parseFloat(getComputedStyle(n).opacity); return o; };
  const bgOf = (e) => { for (let n = e; n; n = n.parentElement) { const c = getComputedStyle(n).backgroundColor; const a = c.match(/[\\d.]+/g); if (a && (a.length < 4 || +a[3] > 0.5)) return c; } return 'rgb(255,255,255)'; };
  const ratio = (e) => { const fg = rgba(getComputedStyle(e).color), bg = rgba(bgOf(e)); if (!fg || !bg) return 0; const a = fg[3] * opacity(e); const mixed = [0, 1, 2].map((i) => a * fg[i] + (1 - a) * bg[i]); const f = lum(mixed), b = lum(bg); const [hi, lo] = f > b ? [f, b] : [b, f]; return Math.round(((hi + 0.05) / (lo + 0.05)) * 10) / 10; };
  // Text cut off inside its own box (an ellipsis), which no card overflow shows.
  const clipped = (e) => e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).overflow !== 'visible';
  const shown = (e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0 && getComputedStyle(e).visibility !== 'hidden'; };
  const texts = [...document.querySelectorAll('.card *')].filter((e) => shown(e) && [...e.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim()));
  const px = (e) => e ? parseFloat(getComputedStyle(e).fontSize) : null;
  const time = document.querySelector('.card-clock .v-display');
  const cut = texts.filter((e) => e.classList.contains('v-text') && clipped(e)).map((e) => (e.textContent || '').trim().slice(0, 30));
  const firstItem = document.querySelector('.card-agenda li');
  const next = firstItem ? [...firstItem.querySelectorAll('.v-text')].filter((e) => !e.classList.contains('v-caption')).pop() : null;
  // A control that can't be pressed (a locked screen's Done) is faded on purpose; like WCAG 1.4.3, the floor is for
  // what can be read and used, so it is reported apart.
  const inactive = (e) => !!e.closest('[disabled], [aria-disabled="true"]');
  const rated = texts.map((e) => [ratio(e), (e.textContent || '').trim().slice(0, 24), inactive(e)]).sort((a, b) => a[0] - b[0]);
  const low = rated.find((r) => !r[2]) || [21, ''];
  const lowInactive = rated.find((r) => r[2]);
  return { timeText: time ? time.textContent.trim() : null, timeClipped: time ? clipped(time) : null, nextClipped: next ? clipped(next) : null, clipped: cut, timePx: px(time), timeContrast: time ? ratio(time) : null, nextPx: px(next), nextContrast: next ? ratio(next) : null, nextText: next ? next.textContent.trim().slice(0, 30) : null, smallestPx: Math.min(...texts.map(px)), lowestContrast: low[0], lowestContrastText: low[1], inactiveContrast: lowInactive ? lowInactive[0] : null };
})()`;
const report = {};
// Each photo card's picture: loaded, how it's fitted, its own size, the box it's drawn in and whether
// that box is inside its card. With SHOT_WHOLE_PHOTO, every one must be loaded, fitted whole
// (object-fit: contain), inside its card (a box larger than the card is cut by it) and not empty,
// and its caption, if it has one, not hidden behind it; nor what the card says over it (a this-day
// show's "3 years ago" and the day's first event, a problem), each on top where it is drawn.
const photos = {};
const PHOTOS = "JSON.stringify([...document.querySelectorAll('.card-photo img.v-image')].map((i) => ({ src: i.getAttribute('src'), loaded: i.complete && i.naturalWidth > 0, fit: getComputedStyle(i).objectFit, natural: i.naturalWidth + 'x' + i.naturalHeight, box: Math.round(i.getBoundingClientRect().width) + 'x' + Math.round(i.getBoundingClientRect().height), caption: (() => { const c = i.parentElement && i.parentElement.querySelector('.v-image ~ .v-caption'); if (!c) return null; const r = c.getBoundingClientRect(); const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2); return { text: c.textContent.trim().slice(0, 30), box: Math.round(r.width) + 'x' + Math.round(r.height), onTop: top === c || c.contains(top), display: getComputedStyle(c).display }; })(), notes: [...i.closest('.card').querySelectorAll(':scope > .v-stack > .v-badge, :scope > .v-stack > .v-text, :scope > .v-stack > .v-stack > .v-text'), ...[...(i.parentElement ? i.parentElement.querySelectorAll('.v-image ~ .v-title') : [])]].map((n) => { const r = n.getBoundingClientRect(); const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2); return { text: n.textContent.trim().slice(0, 30), onTop: top === n || n.contains(top) }; }), inCard: (() => { const r = i.getBoundingClientRect(), c = i.closest('.card').getBoundingClientRect(); return r.top >= c.top - 1 && r.bottom <= c.bottom + 1 && r.left >= c.left - 1 && r.right <= c.right + 1; })() })))";
const glance = {};
for (const scene of scenes) {
  await s("Page.navigate", { url: base + "/d/" + display + "?scene=" + scene });
  await new Promise((r) => setTimeout(r, 5000));
  const m = await s("Runtime.evaluate", { returnByValue: true, expression: "JSON.stringify({scrollWidth: document.documentElement.scrollWidth, scrollHeight: document.documentElement.scrollHeight, viewWidth: innerWidth, viewHeight: innerHeight, over: [...document.querySelectorAll('.card, [class*=card]')].filter(e => e.scrollHeight > e.clientHeight + 1 || e.scrollWidth > e.clientWidth + 1).length, overIn: [...document.querySelectorAll('.card, [class*=card]')].filter(e => e.scrollHeight > e.clientHeight + 1 || e.scrollWidth > e.clientWidth + 1).map(e => e.className + ' ' + e.scrollWidth + 'x' + e.scrollHeight + ' in ' + e.clientWidth + 'x' + e.clientHeight + ', type x' + (e.style.getPropertyValue('--dd-grow') || 1)), small: [...document.querySelectorAll('button, a, [role=button], input, select, textarea')].filter(e => { const r = e.getBoundingClientRect(); return r.width > 0 && (r.width < 48 || r.height < 48); }).map(e => { const r = e.getBoundingClientRect(); return e.tagName.toLowerCase() + ' \"' + (e.textContent || e.getAttribute('aria-label') || '').trim().slice(0, 30) + '\" ' + Math.round(r.width) + 'x' + Math.round(r.height); })})" });
  report[scene] = JSON.parse(m.result.result.value);
  const ph = await s("Runtime.evaluate", { returnByValue: true, expression: PHOTOS });
  photos[scene] = JSON.parse(ph.result.result.value);
  // SHOT_CLIP_STILL=<id>: the show's picture is that clip's still, and no clip plays (D52: a screen
  // that asks for less motion).
  if (process.env.SHOT_CLIP_STILL) {
    const v = await s("Runtime.evaluate", { returnByValue: true, expression: "document.querySelectorAll('.card-photo video').length" });
    const still = photos[scene].some((p) => (p.src || "").split("?")[0].endsWith("/" + process.env.SHOT_CLIP_STILL));
    if (!still || v.result.result.value !== 0) {
      console.error(scene + ": the clip's still isn't shown alone: " + JSON.stringify({ photos: photos[scene], videos: v.result.result.value }));
      process.exitCode = 1;
    }
  }
  // SHOT_CLIP_PLAYS=<id>: that clip plays in the show (D52): one video, its own clip on the portal,
  // muted, with frames decoded and time passing, and no error. Its playback numbers are logged.
  if (process.env.SHOT_CLIP_PLAYS) {
    const v = await s("Runtime.evaluate", { returnByValue: true, expression: "JSON.stringify([...document.querySelectorAll('.card-photo video')].map((v) => ({ src: v.getAttribute('src'), time: v.currentTime, paused: v.paused, ready: v.readyState, error: v.error ? v.error.code : null, muted: v.muted, quality: v.getVideoPlaybackQuality ? (({ droppedVideoFrames, totalVideoFrames }) => ({ droppedVideoFrames, totalVideoFrames }))(v.getVideoPlaybackQuality()) : null, box: Math.round(v.getBoundingClientRect().width) + 'x' + Math.round(v.getBoundingClientRect().height) })))" });
    const vids = JSON.parse(v.result.result.value);
    const [{ src, time, ready, error, muted, quality } = {}] = vids;
    const plays = vids.length === 1 && (src || "").endsWith("/" + process.env.SHOT_CLIP_PLAYS + "/clip") && time > 0 && ready >= 2 && error === null && muted && quality && quality.totalVideoFrames > 0;
    console.log(scene + ": clip " + JSON.stringify(vids));
    if (!plays) {
      console.error(scene + ": the clip doesn't play: " + JSON.stringify(vids));
      process.exitCode = 1;
    }
  }
  const g = await s("Runtime.evaluate", { returnByValue: true, expression: MEASURE });
  glance[scene] = g.result.result.value;
  const shot = await s("Page.captureScreenshot", { format: "png" });
  writeFileSync(outdir + "/" + display + "-" + scene + ".png", Buffer.from(shot.result.data, "base64"));
  // SHOT_SHEET: also the sheet the scene's first sheet line opens (a person's chores, D64), and fail
  // when there is no such line or the sheet doesn't open.
  if (process.env.SHOT_SHEET) {
    const opened = await s("Runtime.evaluate", { returnByValue: true, awaitPromise: true, expression: "(async () => { const o = document.querySelector('.v-sheet-opener'); if (!o) return 'no sheet line'; o.click(); for (let t = 0; t < 30; t++) { await new Promise((r) => setTimeout(r, 100)); if (document.querySelector('.dd-sheet')) return 'ok'; } return 'the sheet did not open'; })()" });
    if (opened.result.result.value !== "ok") { console.error(scene + ": " + opened.result.result.value); process.exit(1); }
    await new Promise((r) => setTimeout(r, 500));
    const sheet = await s("Page.captureScreenshot", { format: "png" });
    writeFileSync(outdir + "/" + display + "-" + scene + "-sheet.png", Buffer.from(sheet.result.data, "base64"));
  }
}
console.log(JSON.stringify(report));
console.log("photos " + JSON.stringify(photos));
console.log("glance " + JSON.stringify(glance));
// SHOT_GLANCE: a board read from about 3 m (docs/displays.md, "Read from across the room"): the time at
// least 100 px and the next event at least 36 px, both at least 7:1 against their card, and every
// text at least 4.5:1, by day and at night.
if (process.env.SHOT_GLANCE) {
  const short = Object.entries(glance).flatMap(([scene, g]) => [
    g.timeClipped && `${scene}: the time "${g.timeText}" is cut off`,
    g.nextClipped && `${scene}: the next event "${g.nextText}" is cut off`,
    g.timePx != null && g.timePx < 100 && `${scene}: the time is ${g.timePx}px, under 100`,
    g.timeContrast != null && g.timeContrast < 7 && `${scene}: the time's contrast is ${g.timeContrast}:1, under 7:1`,
    g.nextPx != null && g.nextPx < 36 && `${scene}: the next event is ${g.nextPx}px, under 36`,
    g.nextContrast != null && g.nextContrast < 7 && `${scene}: the next event's contrast is ${g.nextContrast}:1, under 7:1`,
    g.lowestContrast < 4.5 && `${scene}: "${g.lowestContrastText}" has contrast ${g.lowestContrast}:1, under 4.5:1`,
  ]).filter(Boolean);
  if (short.length) {
    console.error("not readable from across the room: " + short.join("; "));
    process.exitCode = 1;
  }
}
// SHOT_CHAT=N: on the last scene drawn (a paired screen's board with a chat card), ask N questions,
// then check the card both open (in use) and back in its cell: the box, Send and the newest turn all
// on screen and on top, nothing cut off, and the card back in its cell once closed. Pictures of both.
const chat = {};
if (process.env.SHOT_CHAT) {
  const ev = async (expression) => (await s("Runtime.evaluate", { returnByValue: true, awaitPromise: true, expression })).result.result.value;
  const ASK = (q) => `(async () => {
    const i = document.querySelector('.v-chat-input');
    if (!i) return 'no chat card';
    i.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
    i.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(i, ${JSON.stringify(q)});
    i.dispatchEvent(new Event('input', { bubbles: true }));
    i.form.requestSubmit();
    for (let t = 0; t < 100; t++) { await new Promise((r) => setTimeout(r, 100)); if (!document.querySelector('.v-chat-input').disabled) return 'ok'; }
    return 'no reply in 10 s';
  })()`;
  // Each of the box, Send and the newest turn: inside the screen and the card, and the topmost thing
  // at its middle (not under another card, the keys, or cut off by the card's edge).
  const SEEN = `JSON.stringify((() => {
    const card = document.querySelector('.v-chat').closest('.card');
    const c = card.getBoundingClientRect();
    const keys = document.querySelector('.dd-osk');
    const k = keys ? keys.getBoundingClientRect() : null;
    const one = (e) => { if (!e) return { found: false }; const r = e.getBoundingClientRect(); const x = r.left + r.width / 2, y = r.top + r.height / 2; const top = document.elementFromPoint(x, y); const underKeys = !!k && y >= k.top && y <= k.bottom; return { found: true, box: Math.round(r.width) + 'x' + Math.round(r.height) + '@' + Math.round(r.left) + ',' + Math.round(r.top), inCard: r.top >= c.top - 1 && r.bottom <= c.bottom + 1, onTop: !underKeys && (top === e || e.contains(top)) }; };
    const turns = [...document.querySelectorAll('.v-chat-turn')];
    const list = document.querySelector('.v-chat-turns');
    return { open: card.classList.contains('card-open'), card: Math.round(c.width) + 'x' + Math.round(c.height), turns: turns.length, scrolls: list.scrollHeight > list.clientHeight, input: one(document.querySelector('.v-chat-input')), send: one(document.querySelector('.v-chat-send')), done: card.classList.contains('card-open') ? one(document.querySelector('.v-chat-close')) : null, newest: one(turns[turns.length - 1]), keys: k ? Math.round(k.top) + '-' + Math.round(k.bottom) : null, barBottom: Math.round(document.querySelector('.dd-bar').getBoundingClientRect().bottom), cardTop: Math.round(c.top), over: card.scrollHeight > card.clientHeight + 1 };
  })())`;
  const asked = [];
  for (let q = 1; q <= Number(process.env.SHOT_CHAT); q++) asked.push(await ev(ASK("Question " + q + ": what is on the board today?")));
  chat.asked = asked;
  // The box tapped again, as someone would to type the next question: on a touch display the keys
  // dock over the open card, and the box, Send and the newest turn must stay clear of them.
  await ev("(() => { const i = document.querySelector('.v-chat-input'); i.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true })); i.focus(); })()");
  await new Promise((r) => setTimeout(r, 500));
  chat.open = JSON.parse(await ev(SEEN));
  writeFileSync(outdir + "/" + display + "-chat-open.png", Buffer.from((await s("Page.captureScreenshot", { format: "png" })).result.data, "base64"));
  await ev("(() => { const b = document.querySelector('.v-chat-close'); if (b) b.click(); })()");
  await new Promise((r) => setTimeout(r, 500));
  chat.cell = JSON.parse(await ev(SEEN));
  writeFileSync(outdir + "/" + display + "-chat-cell.png", Buffer.from((await s("Page.captureScreenshot", { format: "png" })).result.data, "base64"));
  console.log("chat " + JSON.stringify(chat));
  const fails = [];
  if (asked.some((a) => a !== "ok")) fails.push("asking: " + asked.join(", "));
  if (!chat.open.open) fails.push("the card didn't open while in use");
  if (chat.open.turns !== 2 * asked.length) fails.push("not every question and reply is shown: " + chat.open.turns + " turns for " + asked.length + " questions");
  if (process.env.SHOT_CHAT_KEYS && !chat.open.keys) fails.push("the on-screen keys didn't show for the box");
  if (chat.cell.open) fails.push("the card didn't go back to its cell on Done");
  if (!chat.cell.scrolls) fails.push("the conversation doesn't overflow its cell, so this checks nothing: ask more");
  // Open, the keys dock over the card while the box has focus: the box and Send must stay clear of them.
  for (const [state, r] of [["open", chat.open], ["cell", chat.cell]]) {
    for (const part of ["input", "send", "newest"]) {
      const p = r[part];
      if (!p.found || !p.inCard || !p.onTop) fails.push(state + ": " + part + " isn't in view " + JSON.stringify(p));
    }
    if (r.over) fails.push(state + ": the card's content is cut off");
    // Open or not, the card never covers the bar (its scenes, safe mode).
    if (r.cardTop < r.barBottom) fails.push(state + ": the card covers the bar (" + r.cardTop + " < " + r.barBottom + ")");
    // Open, Done must be reachable whatever the keys do.
    if (r.open && !(r.done && r.done.found && r.done.inCard && r.done.onTop)) fails.push(state + ": Done isn't in view " + JSON.stringify(r.done));
  }
  if (fails.length) {
    console.error("the chat card hides what it needs: " + fails.join("; "));
    process.exitCode = 1;
  }
}
ws.close();
// The board must fit its screen: nothing to scroll, no card whose content is cut off, and every
// touch target (a button, link or form field) at least 48 px each way, the size a finger needs
// on a wall panel. `overIn` names each card that is cut off, and `small` each target that is too small.
const bad = Object.entries(report).filter(([, r]) => r.scrollWidth > r.viewWidth || r.scrollHeight > r.viewHeight || r.over > 0 || r.small.length > 0);
if (bad.length) {
  console.error("does not fit: " + JSON.stringify(Object.fromEntries(bad)));
  process.exitCode = 1;
}

if (process.env.SHOT_WHOLE_PHOTO) {
  const cut = Object.entries(photos).flatMap(([scene, list]) =>
    list.filter((p) => !p.loaded || p.fit !== "contain" || !p.inCard || p.box.split("x").some((n) => Number(n) < 10) || (p.caption && !p.caption.onTop) || p.notes.some((n) => !n.onTop)).map((p) => scene + ": " + JSON.stringify(p)),
  );
  const none = Object.entries(photos).filter(([, list]) => list.length === 0).map(([scene]) => scene);
  if (cut.length || none.length) {
    console.error("a photo isn't shown whole: " + JSON.stringify({ cut, none }));
    process.exitCode = 1;
  }
}
