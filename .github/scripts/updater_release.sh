#!/bin/sh
# A fake "vN+1" release for the updater's CI harness (ADR 0009, "Testing it in CI"): Den Dash built
# from this tree with its version changed to VERSION, packed as the release workflow packs it, with
# release.json (written by the release's own release_json.py) and SHA256SUMS.
#
#   updater_release.sh VERSION OUT [--steps TEXT] [--placeholder] [--binary FILE] [--features F]
#                      [--env NAME=VALUE]... [--schema N] [--min-updater V]
#
#   TARGET   the target triple built for (default x86_64-unknown-linux-musl). The tarball is named as the
#            updater asks for it: den-dash-<arch>-unknown-linux-musl.tar.gz, <arch> from TARGET
#   BUILD    the build command, without --target (default: cargo build --release --locked)
#   --steps  the release's "Steps for whoever runs Den Dash" (default: none required)
#   --placeholder  no build: a stand-in den-dash that only says its version, for checking the harness
#            itself where no updater can fetch yet
#   --binary FILE  no build: FILE is the release's den-dash (a build made before, or a stand-in script
#            for a release that misbehaves: the `update run` cases)
#   --features F   the build's cargo features (updater-test-hooks, for a release that updates again)
#   --env NAME=VALUE  set for the build only (DEN_DASH_UPDATE_TEST_BROKEN_SELF_TEST=1, read by
#            option_env! at compile time)
#   --schema N     release.json's schema (the database version the release leaves), instead of this
#            tree's
#   --min-updater V  release.json's min_updater: the oldest updater that may install it
set -eu

[ $# -ge 2 ] || { echo "usage: updater_release.sh VERSION OUT [--steps TEXT] [--placeholder] [--binary FILE] [--features F] [--env NAME=VALUE]... [--schema N] [--min-updater V]" >&2; exit 2; }
version=$1
out=$2
shift 2
steps="none required."
placeholder=0
binary=
features=
buildenv=
schema=
min_updater=
while [ $# -gt 0 ]; do
  case "$1" in
    --steps) steps=$2; shift 2 ;;
    --placeholder) placeholder=1; shift ;;
    --binary) binary=$2; shift 2 ;;
    --features) features=$2; shift 2 ;;
    --env) buildenv="$buildenv $2"; shift 2 ;;
    --schema) schema=$2; shift 2 ;;
    --min-updater) min_updater=$2; shift 2 ;;
    *) echo "updater_release.sh: unknown option $1" >&2; exit 2 ;;
  esac
done
TARGET=${TARGET:-x86_64-unknown-linux-musl}
BUILD=${BUILD:-cargo build --release --locked}
here=$(cd "$(dirname "$0")/../.." && pwd)

src=$(mktemp -d)
trap 'rm -rf "$src"' EXIT
# This tree as committed, with the version changed where a build reads it.
git -C "$here" archive HEAD | tar -x -C "$src"
old=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$src/Cargo.toml" | head -n 1)
sed -i "0,/^version = \"$old\"\$/s//version = \"$version\"/" "$src/Cargo.toml"
# Cargo.lock names the package's own version too (the line after name = "den-dash").
sed -i "/^name = \"den-dash\"\$/{n;s/^version = \"$old\"\$/version = \"$version\"/}" "$src/Cargo.lock"
grep -q "^version = \"$version\"\$" "$src/Cargo.toml"
# A CHANGELOG section for the release, above the newest one, as a release has.
python3 - "$src/CHANGELOG.md" "$version" "$steps" <<'EOF'
import re, sys, time
path, version, steps = sys.argv[1:]
text = open(path).read()
m = re.search(r"^## \[(?!Unreleased\])", text, re.M)
section = (f"## [{version}] - {time.strftime('%Y-%m-%d', time.gmtime())}\n\n"
           f"A fake release for the updater's CI harness.\n\n**Steps for whoever runs Den Dash:** {steps}\n\n")
open(path, "w").write(text[: m.start()] + section + text[m.start():])
EOF

mkdir -p "$out" "$src/pkg"
if [ "$placeholder" = 1 ]; then
  printf '#!/bin/sh\necho "den-dash %s"\n' "$version" > "$src/pkg/den-dash"
  chmod 0755 "$src/pkg/den-dash"
elif [ -n "$binary" ]; then
  cp "$binary" "$src/pkg/den-dash"
  chmod 0755 "$src/pkg/den-dash"
else
  # The dependencies are shared with the main build through CARGO_TARGET_DIR, if it is set.
  # shellcheck disable=SC2086 # $buildenv is NAME=VALUE words, split on purpose
  (cd "$src" && env $buildenv $BUILD --target "$TARGET" ${features:+--features "$features"})
  bin="${CARGO_TARGET_DIR:-$src/target}/$TARGET/release/den-dash"
  "$bin" --version | grep -qF "$version" || { echo "the build doesn't say $version" >&2; exit 1; }
  cp "$bin" "$src/pkg/den-dash"
fi
cp "$src/LICENSE" "$src/NOTICE" "$src/README.md" "$src/pkg/"
tar -C "$src/pkg" -czf "$out/den-dash-${TARGET%%-*}-unknown-linux-musl.tar.gz" den-dash LICENSE NOTICE README.md
python3 "$src/.github/scripts/release_json.py" "$version" --repo "$src" --out "$out/release.json"
# What release_json.py doesn't write for a test release: another schema, a min_updater.
if [ -n "$schema$min_updater" ]; then
  python3 - "$out/release.json" "$schema" "$min_updater" <<'EOF2'
import json, sys
path, schema, min_updater = sys.argv[1:]
r = json.load(open(path))
if schema:
    r["schema"] = int(schema)
if min_updater:
    r["min_updater"] = min_updater
open(path, "w").write(json.dumps(r) + "\n")
EOF2
fi
(cd "$out" && rm -f SHA256SUMS && sha256sum -- * > SHA256SUMS.tmp && mv SHA256SUMS.tmp SHA256SUMS)
echo "updater_release: v$version in $out"
cat "$out/SHA256SUMS"
