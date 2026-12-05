#!/usr/bin/env bash
# Screenshots of the day board at 1920x860 from the sample household: a display made from the
# day-board template through the settings page, then each scene, with an overflow report.
# usage: display-shots.sh BINARY OUTDIR   (CHROME names a Chrome or Chromium binary)
set -e
B=$1
OUT=$2
CHROME=${CHROME:-google-chrome}
D=$(mktemp -d)
mkdir -p "$OUT"
PORT=18931
DEN_DASH_LOG=warn $B --data-dir "$D" --listen 127.0.0.1:$PORT --fixture sample-household > "$D.log" 2>&1 &
SRV=$!
trap 'kill $SRV $CHR 2>/dev/null || true' EXIT
for i in $(seq 1 50); do curl -fsS http://127.0.0.1:$PORT/readyz >/dev/null 2>&1 && break; sleep 0.2; done
CODE=$($B --data-dir "$D" admin code | sed -n 's/^Admin code[^:]*: //p')
COOKIE=$(curl -s -D - -o /dev/null -d "code=$CODE" http://127.0.0.1:$PORT/admin | sed -n 's/^[Ss]et-[Cc]ookie: dd_admin=\([^;]*\).*/\1/p' | tr -d '\r')
TPL=$(curl -s -H "Cookie: dd_admin=$COOKIE" http://127.0.0.1:$PORT/settings/displays | grep -o 'name="template" value="[^"]*day-board[^"]*"' | head -1 | sed 's/.*value="//;s/"$//')
echo "template=$TPL"
[ -n "$TPL" ] || { echo "no day-board template on the settings page" >&2; exit 1; }
curl -fsS -o /dev/null -H "Cookie: dd_admin=$COOKIE" -d "name=Kitchen wall&place=kitchen&template=$TPL" http://127.0.0.1:$PORT/settings/displays/new
curl -fsS -H "Cookie: dd_admin=$COOKIE" http://127.0.0.1:$PORT/api/v0/displays/kitchen-wall > /dev/null
TZ="${SHOT_TZ:-Asia/Tokyo}" "$CHROME" --headless=new --no-sandbox --remote-debugging-port=9333 --hide-scrollbars about:blank >"$D.chrome.log" 2>&1 &
CHR=$!
# A cold runner can take well over ten seconds to start Chrome: wait up to a minute, and say why if it never listens.
up=
for _ in $(seq 1 120); do
  if curl -fsS http://127.0.0.1:9333/json/version >/dev/null 2>&1; then up=1; break; fi
  kill -0 $CHR 2>/dev/null || break
  sleep 0.5
done
if [ -z "$up" ]; then
  echo "Chrome never listened on its debugging port; its log:" >&2
  cat "$D.chrome.log" >&2
  exit 1
fi
node .github/scripts/display-shots.mjs http://127.0.0.1:$PORT "$COOKIE" kitchen-wall "$OUT" board night pictures
