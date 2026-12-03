#!/usr/bin/env bash
# Check that a release tag agrees with the crate version, the Helm chart and the changelog:
#   check-release-version.sh v1.2.3
set -euo pipefail
tag=$1
version=${tag#v}
[ "$tag" != "$version" ] || { echo "tag must start with v: $tag" >&2; exit 1; }

crate=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
[ "$crate" = "$version" ] || { echo "Cargo.toml version $crate does not match tag $tag" >&2; exit 1; }

chart=$(sed -n 's/^version: *//p' charts/den-dash/Chart.yaml)
app=$(sed -n 's/^appVersion: *"\{0,1\}\([^"]*\)"\{0,1\}$/\1/p' charts/den-dash/Chart.yaml)
[ "$chart" = "$version" ] || { echo "chart version $chart does not match tag $tag" >&2; exit 1; }
[ "$app" = "$version" ] || { echo "chart appVersion $app does not match tag $tag" >&2; exit 1; }

section=$(sed -n "/^## \[${version}\]/,/^## \[/{ /^## \[/d; p; }" CHANGELOG.md)
[ -n "$(printf '%s' "$section" | tr -d '[:space:]')" ] || { echo "CHANGELOG.md has no entry for $version" >&2; exit 1; }
echo "release $tag: crate, chart and changelog agree"
