#!/bin/sh
# Build a first-party component the same way every time, so CI can check that the prebuilt .wasm
# committed in its pack is exactly what its source builds to (D5: a component ships prebuilt, with
# its hash in the manifest).
#
#   components/build.sh ical             # build, copy into packs/ical/, print the SHA-256
#   components/build.sh ical --check     # build and fail unless it matches what is committed
#
# The compiler is pinned (components/TOOLCHAIN) and paths are remapped, so the bytes don't depend
# on where the checkout or the cargo registry lives.
set -eu
name="$1"
mode="${2:-}"
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
want=$(cat "$here/TOOLCHAIN")
have=$(rustc --version | cut -d' ' -f2)
if [ "$have" != "$want" ]; then
  echo "components/build.sh: needs rustc $want (components/TOOLCHAIN), found $have" >&2
  exit 1
fi
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
export RUSTFLAGS="--remap-path-prefix=$cargo_home=/cargo --remap-path-prefix=$here=/components"
export CARGO_TARGET_DIR="$here/$name/target"
cargo build --quiet --locked --release --target wasm32-wasip2 --manifest-path "$here/$name/Cargo.toml"
built="$CARGO_TARGET_DIR/wasm32-wasip2/release/den_$(echo "$name" | tr - _).wasm"
sum=$(sha256sum "$built" | cut -d' ' -f1)
dest="$root/packs/$name/$name.wasm"
if [ "$mode" = "--check" ]; then
  committed=$(sha256sum "$dest" | cut -d' ' -f1)
  if [ "$sum" != "$committed" ]; then
    echo "packs/$name/$name.wasm is not what components/$name builds to ($committed, built $sum)" >&2
    exit 1
  fi
  if ! grep -q "component_sha256 = \"$sum\"" "$root/packs/$name/den-pack.toml"; then
    echo "packs/$name/den-pack.toml does not pin component_sha256 = \"$sum\"" >&2
    exit 1
  fi
  echo "packs/$name/$name.wasm matches its source ($sum)"
else
  mkdir -p "$(dirname "$dest")"
  cp "$built" "$dest"
  echo "$sum"
fi
