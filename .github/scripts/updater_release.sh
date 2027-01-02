#!/bin/sh
# A fake "vN+1" release for the updater's CI harness (ADR 0009, "Testing it in CI"): Den Dash built
# from this tree with its version changed to VERSION, packed as the release workflow packs it, with
# release.json (written by the release's own release_json.py) and SHA256SUMS.
#
#   updater_release.sh VERSION OUT [--steps TEXT] [--placeholder]
#
#   TARGET   the target triple built for (default x86_64-unknown-linux-musl). The tarball is named as the
#            updater asks for it: den-dash-<arch>-unknown-linux-musl.tar.gz, <arch> from TARGET
#   BUILD    the build command, without --target (default: cargo build --release --locked)
#   --steps  the release's "Steps for whoever runs Den Dash" (default: none required)
#   --placeholder  no build: a stand-in den-dash that only says its version, for checking the harness
#            itself where no updater can fetch yet
set -eu

[ $# -ge 2 ] || { echo "usage: updater_release.sh VERSION OUT [--steps TEXT] [--placeholder]" >&2; exit 2; }
version=$1
out=$2
shift 2
steps="none required."
placeholder=0
while [ $# -gt 0 ]; do
  case "$1" in
    --steps) steps=$2; shift 2 ;;
    --placeholder) placeholder=1; shift ;;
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
else
  # The dependencies are shared with the main build through CARGO_TARGET_DIR, if it is set.
  (cd "$src" && $BUILD --target "$TARGET")
  bin="${CARGO_TARGET_DIR:-$src/target}/$TARGET/release/den-dash"
  "$bin" --version | grep -qF "$version" || { echo "the build doesn't say $version" >&2; exit 1; }
  cp "$bin" "$src/pkg/den-dash"
fi
cp "$src/LICENSE" "$src/NOTICE" "$src/README.md" "$src/pkg/"
tar -C "$src/pkg" -czf "$out/den-dash-${TARGET%%-*}-unknown-linux-musl.tar.gz" den-dash LICENSE NOTICE README.md
python3 "$src/.github/scripts/release_json.py" "$version" --repo "$src" --out "$out/release.json"
(cd "$out" && rm -f SHA256SUMS && sha256sum -- * > SHA256SUMS.tmp && mv SHA256SUMS.tmp SHA256SUMS)
echo "updater_release: v$version in $out"
cat "$out/SHA256SUMS"
