#!/bin/sh
# The provenance check's differential test (ADR 0009): `gh attestation verify` and Den Dash's own
# verifier (`den-dash update verify-bundle`) must agree on real den-dash release bundles: both accept
# each as it is, and both reject each copy with one thing changed, and another version's tag. A bundle
# format den-dash doesn't read is "can't check" for it (exit 2), and a rejection for gh.
#
#   verify-differential.sh <den-dash binary> [releases]      (default: the last 3)
set -eu
bin=$1
count=${2:-3}
repo=${GITHUB_REPOSITORY:-RobotDen/den-dash}
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
asset=den-dash-x86_64-unknown-linux-musl.tar.gz
kinds="set proof checkpoint dsse_sig payload cert body integrated_time log_index"
disagree=0
checked=0

gh_says() { # bundle file version -> accept|reject
  if gh attestation verify "$2" --bundle "$1" --repo "$repo" \
    --signer-workflow "$repo/.github/workflows/release.yml" --source-ref "refs/tags/v$3" >/dev/null 2>&1; then
    echo accept
  else
    echo reject
  fi
}
ours_say() { # bundle file version -> accept|reject|cant
  set +e
  "$bin" update verify-bundle --bundle "$1" --file "$2" --version "$3" >/dev/null 2>&1
  code=$?
  set -e
  case $code in 0) echo accept ;; 2) echo cant ;; *) echo reject ;; esac
}
check() { # what bundle file version expected [den-dash's expected, when it differs]
  g=$(gh_says "$2" "$3" "$4")
  o=$(ours_say "$2" "$3" "$4")
  want_ours=${6:-$5}
  checked=$((checked + 1))
  if [ "$g" = "$5" ] && [ "$o" = "$want_ours" ]; then
    echo "ok       $1: gh $g, den-dash $o"
  else
    echo "DISAGREE $1: gh $g, den-dash $o, expected gh $5 and den-dash $want_ours"
    disagree=$((disagree + 1))
  fi
}

tags=$(gh release list --repo "$repo" --limit "$count" --json tagName --jq '.[].tagName')
prev=""
for tag in $tags; do
  v=${tag#v}
  dir="$work/$v"
  mkdir -p "$dir"
  gh release download "$tag" --repo "$repo" --pattern "$asset" --dir "$dir"
  (cd "$dir" && gh attestation download "$asset" --repo "$repo" >/dev/null)
  bundle=$(ls "$dir"/sha256:*.jsonl)
  check "$tag as published" "$bundle" "$dir/$asset" "$v" accept
  for k in $kinds; do
    python3 "$here/tamper_bundle.py" "$bundle" "$k" "$dir/$k.json"
    check "$tag, $k changed" "$dir/$k.json" "$dir/$asset" "$v" reject
  done
  # A format it doesn't read: gh refuses it, and den-dash can't check it, which never unlocks an
  # install (ADR 0009, "The policy").
  python3 "$here/tamper_bundle.py" "$bundle" media_type "$dir/media_type.json"
  check "$tag, media type bumped" "$dir/media_type.json" "$dir/$asset" "$v" reject cant
  if [ -n "$prev" ]; then
    check "$tag's bundle for $prev" "$bundle" "$dir/$asset" "$prev" reject
  fi
  prev=$v
done
echo "$checked cases, $disagree disagreeing"
[ "$disagree" -eq 0 ]
