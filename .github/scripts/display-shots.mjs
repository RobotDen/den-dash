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
const report = {};
for (const scene of scenes) {
  await s("Page.navigate", { url: base + "/d/" + display + "?scene=" + scene });
  await new Promise((r) => setTimeout(r, 5000));
  const m = await s("Runtime.evaluate", { returnByValue: true, expression: "JSON.stringify({scrollWidth: document.documentElement.scrollWidth, scrollHeight: document.documentElement.scrollHeight, viewWidth: innerWidth, viewHeight: innerHeight, over: [...document.querySelectorAll('.card, [class*=card]')].filter(e => e.scrollHeight > e.clientHeight + 1 || e.scrollWidth > e.clientWidth + 1).length, small: [...document.querySelectorAll('button, a, [role=button], input, select, textarea')].filter(e => { const r = e.getBoundingClientRect(); return r.width > 0 && (r.width < 48 || r.height < 48); }).map(e => { const r = e.getBoundingClientRect(); return e.tagName.toLowerCase() + ' \"' + (e.textContent || e.getAttribute('aria-label') || '').trim().slice(0, 30) + '\" ' + Math.round(r.width) + 'x' + Math.round(r.height); })})" });
  report[scene] = JSON.parse(m.result.result.value);
  const shot = await s("Page.captureScreenshot", { format: "png" });
  writeFileSync(outdir + "/" + display + "-" + scene + ".png", Buffer.from(shot.result.data, "base64"));
}
console.log(JSON.stringify(report));
ws.close();
// The board must fit its screen: nothing to scroll, no card whose content is cut off, and every
// touch target (a button, link or form field) at least 48 px each way, the size a finger needs
// on a wall panel. `small` names each one that isn't.
const bad = Object.entries(report).filter(([, r]) => r.scrollWidth > r.viewWidth || r.scrollHeight > r.viewHeight || r.over > 0 || r.small.length > 0);
if (bad.length) {
  console.error("does not fit: " + JSON.stringify(Object.fromEntries(bad)));
  process.exitCode = 1;
}
