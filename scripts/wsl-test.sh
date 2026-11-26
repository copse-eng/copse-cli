#!/bin/bash
# Sync this repo (uncommitted changes included) into WSL and run the tests there,
# both on the copy fallback (ext4 /tmp) and on a reflink filesystem.
#
# From Windows:  wsl -d Ubuntu -- bash scripts/wsl-test.sh [cargo test args...]
#
# DEST defaults to /mnt/xfs/copse-cli; REFLINK_DIR to /mnt/xfs/copse-test.
# Set REFLINK_DIR= (empty) to skip the reflink tests.
set -euo pipefail
source "$HOME/.cargo/env" 2>/dev/null || true

SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="${DEST:-/mnt/xfs/copse-cli}"
REFLINK_DIR="${REFLINK_DIR-/mnt/xfs/copse-test}"

mkdir -p "$DEST"
# Windows' target/ is useless here; keep WSL's own build cache in $DEST/target.
rsync -a --delete --exclude /target/ "$SRC/" "$DEST/"
cd "$DEST"

echo "== cargo test (copy fallback, TMPDIR=${TMPDIR:-/tmp})"
cargo test "$@"

if [ -n "$REFLINK_DIR" ]; then
  # Whole suite again, so the workflow tests clone with reflink too.
  echo "== cargo test --include-ignored (reflink, TMPDIR=$REFLINK_DIR)"
  mkdir -p "$REFLINK_DIR"
  COPSE_TEST_REFLINK_DIR="$REFLINK_DIR" TMPDIR="$REFLINK_DIR" cargo test "$@" -- --include-ignored
fi
