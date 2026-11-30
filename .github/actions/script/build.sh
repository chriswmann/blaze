#!/usr/bin/env bash
# `build.sh DIR KEY JOB`: builds the job-scoped Rust scripts (`bins.sh JOB`) with cargo and the
# nightly in pins/toolchain (the interim exception on x86_64, CLAUDE.md) and places them at
# DIR/<name> with DIR/KEY holding KEY.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)
die() { echo "::error::$*" >&2; echo "build.sh: $*" >&2; exit 1; }
[ $# = 3 ] || die "takes DIR, KEY, and JOB, not: $*"
dir=$1 key=$2 job=$3

command -v cargo >/dev/null 2>&1 || die "no cargo on PATH (.github/actions/toolchain installs the nightly pins/toolchain names)"
tc=$(cat pins/toolchain)

# Scrub caller environment variables so the cache key covers the build.
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS RUSTDOCFLAGS RUSTC RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER \
  CARGO_BUILD_TARGET CARGO_BUILD_JOBS CARGO_INCREMENTAL BLAZE_BACKEND BLAZE_OPT BLAZE_EMIT
for name in $(env | sed -nE 's/^(CARGO_PROFILE_[A-Z0-9_]*|CARGO_TARGET_[A-Z0-9_]*)=.*/\1/p'); do unset "$name"; done

run_bounded() {
  local secs=$1; shift
  if command -v timeout >/dev/null 2>&1; then
    timeout -k 30 "$secs" "$@"
  elif command -v gtimeout >/dev/null 2>&1; then
    gtimeout -k 30 "$secs" "$@"
  else
    "$@"
  fi
}

bins=$("$here/bins.sh" "$job")
fresh="$dir.new"
rm -rf "$fresh"
mkdir -p "$fresh"
while IFS= read -r name; do
  [ -n "$name" ] || continue
  if ! run_bounded 1800 cargo "+$tc" build --locked --release -p scripts --bin "$name"; then
    die "cargo build --release -p scripts --bin $name failed"
  fi
  cp "target/release/$name" "$fresh/$name"
  [ -x "$fresh/$name" ] || die "cargo produced no executable at target/release/$name"
done <<< "$bins"
echo "$key" > "$fresh/KEY"
rm -rf "$dir"
mv "$fresh" "$dir"
echo "build.sh: $(ls "$dir" | grep -vx KEY | wc -l | tr -d ' ') scripts for job '$job' in $dir under $key"
