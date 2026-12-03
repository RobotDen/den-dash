#!/usr/bin/env bash
# Lay out the container build context from the release tarballs:
#   image-context.sh <dir with den-dash-<target>.tar.gz> <context dir>
# gives <context>/dist/linux/{amd64,arm64}/den-dash and <context>/packaging/.
set -euo pipefail
src=$1 ctx=$2
mkdir -p "$ctx"
for pair in amd64:x86_64-unknown-linux-musl arm64:aarch64-unknown-linux-musl; do
  arch=${pair%%:*} target=${pair#*:}
  tarball="$src/den-dash-$target.tar.gz"
  [ -f "$tarball" ] || { echo "missing $tarball" >&2; exit 1; }
  mkdir -p "$ctx/dist/linux/$arch"
  tar -xzf "$tarball" -C "$ctx/dist/linux/$arch" den-dash
done
cp -R "$(dirname "$0")/../../packaging" "$ctx/packaging"
