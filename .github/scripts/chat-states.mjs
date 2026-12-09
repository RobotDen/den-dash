// Pictures of a chat card's proposal states (ui/src/chat-states.test.tsx writes the pages), through
// Chrome's DevTools protocol at 1920x860, with checks: the proposal under the turn that made it and
// above the next, in view and on top; its badge says what became of it; after a confirmation there
// is no PIN button; a failure shows its reason; and nothing in the card is cut off.
// usage: node chat-states.mjs <pages-dir> <outdir>   (Chrome listening on CDP_PORT, 9333 if unset)
// Node 22 or newer (its built-in WebSocket); no packages.
import { writeFileSync } from "node:fs";
const [pages, outdir] = process.argv.slice(2);
const ver = await (await fetch("http://127.0.0.1:" + (process.env.CDP_PORT || "9333") + "/json/version")).json();
const ws = new WebSocket(ver.webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener("open", r, { once: true }));
let n = 0; const waiting = new Map();
ws.addEventListener("message", (e) => { const m = JSON.parse(e.data); if (m.id && waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); } });
const send = (method, params = {}, sessionId) => new Promise((r) => { const id = ++n; waiting.set(id, r); ws.send(JSON.stringify({ id, method, params, sessionId })); });
const { result: { targetId } } = await send("Target.createTarget", { url: "about:blank" });
const { result: { sessionId } } = await send("Target.attachToTarget", { targetId, flatten: true });
const s = (m, p) => send(m, p, sessionId);
await s("Emulation.setDeviceMetricsOverride", { width: 1920, height: 860, deviceScaleFactor: 1, mobile: false });

const MEASURE = `JSON.stringify((() => {
  const card = document.querySelector('.v-chat').closest('.card');
  const c = card.getBoundingClientRect();
  const box = (e) => { if (!e) return null; const r = e.getBoundingClientRect(); const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2); return { top: Math.round(r.top), bottom: Math.round(r.bottom), inCard: r.top >= c.top - 1 && r.bottom <= c.bottom + 1, onTop: top === e || e.contains(top) }; };
  const turns = [...document.querySelectorAll('.v-chat-turn')];
  const made = turns.find((t) => t.textContent.includes("asked to remove"));
  const next = turns.find((t) => t.textContent.includes("for dinner"));
  const p = document.querySelector('.v-chat-proposed');
  return {
    proposal: box(p), made: box(made), next: box(next),
    badge: p ? p.querySelector('.v-badge').textContent : null,
    pinButton: !!document.querySelector('.v-chat-confirm'),
    reason: box(document.querySelector('.v-chat-reason')),
    reasonText: (document.querySelector('.v-chat-reason') || {}).textContent || null,
    over: card.scrollHeight > card.clientHeight + 1,
  };
})())`;
const want = {
  proposal: { badge: "proposed", pinButton: true, reason: false },
  confirmed: { badge: "done", pinButton: false, reason: false },
  failed: { badge: "didn't work", pinButton: false, reason: true },
};
const report = {}; const fails = [];
for (const [state, w] of Object.entries(want)) {
  await s("Page.navigate", { url: "file://" + pages + "/chat-" + state + ".html" });
  await new Promise((r) => setTimeout(r, 1500));
  const r = JSON.parse((await s("Runtime.evaluate", { returnByValue: true, expression: MEASURE })).result.result.value);
  report[state] = r;
  writeFileSync(outdir + "/chat-" + state + ".png", Buffer.from((await s("Page.captureScreenshot", { format: "png" })).result.data, "base64"));
  const bad = (why) => fails.push(state + ": " + why);
  if (!r.proposal || !r.proposal.inCard || !r.proposal.onTop) bad("the proposal isn't in view " + JSON.stringify(r.proposal));
  if (!r.made || !r.next || !(r.made.bottom <= r.proposal.top + 1 && r.proposal.bottom <= r.next.top + 1)) bad("the proposal isn't under its turn and above the next " + JSON.stringify({ made: r.made, proposal: r.proposal, next: r.next }));
  if (r.badge !== w.badge) bad("its badge says " + JSON.stringify(r.badge) + ", not " + JSON.stringify(w.badge));
  if (r.pinButton !== w.pinButton) bad(w.pinButton ? "no PIN button while it waits" : "a PIN button after it was confirmed");
  if (w.reason && !(r.reason && r.reason.inCard && r.reason.onTop && /oats/.test(r.reasonText || ""))) bad("the reason isn't shown " + JSON.stringify(r.reason));
  if (r.over) bad("the card's content is cut off");
}
// Voice through the display (D46): a spoken turn on the card (marked with a mic), the overlay on a
// scene with no chat card (in view, on top, clear of the bar), and the ear's indicator in the bar.
const VOICE = `JSON.stringify((() => {
  const bar = document.querySelector('.dd-bar').getBoundingClientRect();
  const on = (e) => { if (!e) return null; const r = e.getBoundingClientRect(); const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2); return { box: Math.round(r.width) + 'x' + Math.round(r.height) + '@' + Math.round(r.left) + ',' + Math.round(r.top), inView: r.top >= 0 && r.bottom <= innerHeight && r.left >= 0 && r.right <= innerWidth, onTop: top === e || e.contains(top), belowBar: r.top >= bar.bottom - 1, text: e.textContent.trim().slice(0, 60) }; };
  const voiced = [...document.querySelectorAll('.v-chat-voice')];
  return {
    spoken: voiced.map(on),
    mics: document.querySelectorAll('.v-chat-voice .v-chat-mic').length,
    overlay: on(document.querySelector('.dd-voice-overlay')),
    indicator: on(document.querySelector('.dd-voice')),
  };
})())`;
for (const state of ["voice-card", "voice-overlay", "voice-listening"]) {
  await s("Page.navigate", { url: "file://" + pages + "/" + state + ".html" });
  await new Promise((r) => setTimeout(r, 1500));
  const r = JSON.parse((await s("Runtime.evaluate", { returnByValue: true, expression: VOICE })).result.result.value);
  report[state] = r;
  writeFileSync(outdir + "/" + state + ".png", Buffer.from((await s("Page.captureScreenshot", { format: "png" })).result.data, "base64"));
  const bad = (why) => fails.push(state + ": " + why);
  if (state === "voice-card") {
    if (r.spoken.length < 2 || r.spoken.some((x) => !x.inView || !x.onTop)) bad("the spoken turns aren't in view on the card " + JSON.stringify(r.spoken));
    if (r.mics !== r.spoken.length) bad("a spoken turn has no mic");
  }
  if (state === "voice-overlay") {
    if (!r.overlay || !r.overlay.inView || !r.overlay.onTop || !r.overlay.belowBar) bad("the overlay isn't in view, on top and clear of the bar " + JSON.stringify(r.overlay));
    if (!r.overlay || !/set a timer/.test(r.overlay.text)) bad("the overlay doesn't show what was heard");
  }
  if (state === "voice-listening") {
    if (!r.indicator || !r.indicator.inView || !r.indicator.onTop || !/listening/.test(r.indicator.text)) bad("the indicator isn't shown " + JSON.stringify(r.indicator));
  }
}
console.log("chat states " + JSON.stringify(report));
ws.close();
if (fails.length) {
  console.error("a chat card's proposal isn't shown right: " + fails.join("; "));
  process.exitCode = 1;
}
