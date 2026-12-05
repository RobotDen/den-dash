#!/usr/bin/env bash
# Screenshots of a display template's scenes from a sample: a display made from the template through
# the settings page, then each scene, with an overflow report. By default the day board at 1920x860
# from the sample household; the SHOT_* variables name another (as CI does for the lab's command
# center). The cards are drawn at a fixed moment (DEN_DASH_NOW, a Saturday morning of the sample
# household's week unless set), so the pictures show the same day whenever they are taken.
# usage: display-shots.sh BINARY OUTDIR   (CHROME names a Chrome or Chromium binary)
set -e
B=$1
OUT=$2
CHROME=${CHROME:-google-chrome}
D=$(mktemp -d)
mkdir -p "$OUT"
PORT=18931
FIXTURE=${SHOT_FIXTURE:-sample-household}
TEMPLATE=${SHOT_TEMPLATE:-day-board}
NAME=${SHOT_NAME:-Kitchen wall}
PLACE=${SHOT_PLACE:-kitchen}
DISPLAY_ID=${SHOT_DISPLAY:-kitchen-wall}
SCENES=${SHOT_SCENES:-board night pictures}
# The new display form's choices for a dinner, a groceries and a countdown card (ignored by a template
# without them).
EXTRA=${SHOT_EXTRA-dinner_calendar=dinners groceries_list=groceries countdown_calendar=countdowns}
FORM=()
for f in $EXTRA; do FORM+=(--data-urlencode "$f"); done
DEN_DASH_NOW=${DEN_DASH_NOW:-2026-12-05T09:30:00Z} DEN_DASH_LOG=warn $B --data-dir "$D" --listen 127.0.0.1:$PORT --fixture "$FIXTURE" > "$D.log" 2>&1 &
SRV=$!
trap 'kill $SRV $CHR 2>/dev/null || true' EXIT
for _ in $(seq 1 50); do curl -fsS http://127.0.0.1:$PORT/readyz >/dev/null 2>&1 && break; sleep 0.2; done
CODE=$($B --data-dir "$D" admin code | sed -n 's/^Admin code[^:]*: //p')
COOKIE=$(curl -s -D - -o /dev/null -d "code=$CODE" http://127.0.0.1:$PORT/admin | sed -n 's/^[Ss]et-[Cc]ookie: dd_admin=\([^;]*\).*/\1/p' | tr -d '\r')
TPL=$(curl -s -H "Cookie: dd_admin=$COOKIE" http://127.0.0.1:$PORT/settings/displays | grep -o "name=\"template\" value=\"[^\"]*${TEMPLATE}[^\"]*\"" | head -1 | sed 's/.*value="//;s/"$//')
echo "template=$TPL"
[ -n "$TPL" ] || { echo "no $TEMPLATE template on the settings page" >&2; exit 1; }
curl -fsS -o /dev/null -H "Cookie: dd_admin=$COOKIE" --data-urlencode "name=$NAME" --data-urlencode "place=$PLACE" --data-urlencode "template=$TPL" "${FORM[@]}" http://127.0.0.1:$PORT/settings/displays/new
curl -fsS -H "Cookie: dd_admin=$COOKIE" "http://127.0.0.1:$PORT/api/v0/displays/$DISPLAY_ID" > /dev/null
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
# shellcheck disable=SC2086 # the scenes are words
node .github/scripts/display-shots.mjs http://127.0.0.1:$PORT "$COOKIE" "$DISPLAY_ID" "$OUT" $SCENES
