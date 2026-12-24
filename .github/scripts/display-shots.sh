#!/usr/bin/env bash
# Screenshots of a display template's scenes from a sample: a display made from the template through
# the settings page, then each scene, with an overflow report. By default the day board at 1920x860
# from the sample household; the SHOT_* variables name another (as CI does for the lab's command
# center). SHOT_UNBOUND=1 removes every binding once the display is made, for the board of an install
# with nothing connected yet; SHOT_SCREEN=1 pairs a screen and draws as it, not as the admin's
# preview (which shows the cards a screen leaves out). The cards are drawn at a fixed moment (DEN_DASH_NOW, a Saturday morning of the sample
# household's week unless set), so the pictures show the same day whenever they are taken.
# SHOT_THEME names the theme pack every display uses (den-dash theme use), the sample theme if unset.
# SHOT_CHORES adds daily chores on Settings → Chores before the pictures: "person:Chore,Chore;person:Chore"
# SHOT_REWARDS adds rewards in coins on Settings → Rewards ("Name:price,Name:price"), gives each person
# in SHOT_COINS ("person:amount,person:amount") coins on the ledger page, and turns Show rewards here on for
# the display, so its Rewards scene shows them though guests see it.
# (person ids of the household's people), as CI does for the chores card's row per person.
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
SCENES=${SHOT_SCENES:-board music home week house notes sprint practice night pictures}
# The new display form's choices for a dinner, a groceries and a countdown card (ignored by a template
# without them).
EXTRA=${SHOT_EXTRA-dinner_calendar=dinners groceries_list=groceries countdown_calendar=countdowns}
FORM=()
for f in $EXTRA; do FORM+=(--data-urlencode "$f"); done
if [ -n "${SHOT_THEME:-}" ]; then DEN_DASH_LOG=warn $B --data-dir "$D" theme use "$SHOT_THEME"; fi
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
if [ -n "$SHOT_UNBOUND" ]; then
  for id in $(curl -fsS -H "Cookie: dd_admin=$COOKIE" http://127.0.0.1:$PORT/settings | grep -o 'action="/settings/bindings/[^/"]*/delete"' | sed 's|.*/bindings/||;s|/delete"$||'); do
    curl -fsS -o /dev/null -H "Cookie: dd_admin=$COOKIE" -X POST "http://127.0.0.1:$PORT/settings/bindings/$id/delete"
  done
  ! curl -fsS -H "Cookie: dd_admin=$COOKIE" http://127.0.0.1:$PORT/settings | grep -q '/settings/bindings/[^/"]*/delete' || { echo "bindings left after SHOT_UNBOUND" >&2; exit 1; }
fi
if [ -n "${SHOT_REWARDS:-}" ]; then
  IFS=',' read -ra REWARDS <<< "$SHOT_REWARDS"
  for r in "${REWARDS[@]}"; do
    curl -fsS -o /dev/null -H "Cookie: dd_admin=$COOKIE" --data-urlencode "name=${r%:*}" --data "price=${r##*:}" \
      --data "unit=ledger/coins" http://127.0.0.1:$PORT/settings/rewards
  done
  IFS=',' read -ra COINS <<< "${SHOT_COINS:-}"
  for c in "${COINS[@]}"; do
    curl -fsS -o /dev/null -H "Cookie: dd_admin=$COOKIE" --data "person=${c%%:*}" --data "unit=ledger/coins" \
      --data "way=give" --data "amount=${c##*:}" --data-urlencode "memo=Pocket money" http://127.0.0.1:$PORT/ledger/give-or-take
  done
  curl -fsS -o /dev/null -H "Cookie: dd_admin=$COOKIE" --data "show_rewards=on" \
    "http://127.0.0.1:$PORT/settings/displays/$DISPLAY_ID/rewards"
fi
if [ -n "${SHOT_CHORES:-}" ]; then
  IFS=';' read -ra WHO <<< "$SHOT_CHORES"
  for w in "${WHO[@]}"; do
    IFS=',' read -ra NAMES <<< "${w#*:}"
    for n in "${NAMES[@]}"; do
      curl -fsS -o /dev/null -H "Cookie: dd_admin=$COOKIE" --data-urlencode "name=$n" --data "repeats=daily" \
        --data-urlencode "who=person:${w%%:*}" http://127.0.0.1:$PORT/settings/chores
    done
  done
fi
# SHOT_DIM: scenes to draw dark and dim first (Settings → Displays), to see a scene in the dark palette.
for sc in ${SHOT_DIM:-}; do
  curl -fsS -o /dev/null -H "Cookie: dd_admin=$COOKIE" --data "dim=on" "http://127.0.0.1:$PORT/settings/displays/$DISPLAY_ID/scenes/$sc/dim"
done
# The cookie the pictures are drawn with: the admin's, or a paired screen's (SHOT_SCREEN).
AS=dd_admin
AS_VALUE=$COOKIE
if [ -n "$SHOT_SCREEN" ]; then
  PAIRING=$(curl -s -D - -o /dev/null "http://127.0.0.1:$PORT/d/$DISPLAY_ID" | sed -n 's/^[Ss]et-[Cc]ookie: dd_pairing=\([^;]*\).*/\1/p' | tr -d '\r')
  curl -fsS -o /dev/null -H "Cookie: dd_admin=$COOKIE" --data-urlencode "code=${PAIRING#*.}" "http://127.0.0.1:$PORT/settings/displays/$DISPLAY_ID/pair"
  AS=dd_display
  AS_VALUE=$(curl -s -D - -o /dev/null -H "Cookie: dd_pairing=$PAIRING" "http://127.0.0.1:$PORT/d/$DISPLAY_ID" | sed -n 's/^[Ss]et-[Cc]ookie: dd_display=\([^;]*\).*/\1/p' | tr -d '\r')
  [ -n "$AS_VALUE" ] || { echo "the screen didn't pair" >&2; exit 1; }
fi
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
SHOT_COOKIE=$AS node .github/scripts/display-shots.mjs http://127.0.0.1:$PORT "$AS_VALUE" "$DISPLAY_ID" "$OUT" $SCENES
# SHOT_CHAT_STATES=1: a chat card's proposal states (under its turn, confirmed, failed with its reason),
# drawn by the real components with this server's style sheets (ui/ needs its packages: npm ci).
if [ -n "$SHOT_CHAT_STATES" ]; then
  mkdir -p "$D/states"
  (cd ui && SHOT_HTML="$D/states" SHOT_BASE="http://127.0.0.1:$PORT" npx vitest run src/chat-states.test.tsx)
  node .github/scripts/chat-states.mjs "$D/states" "$OUT"
fi
