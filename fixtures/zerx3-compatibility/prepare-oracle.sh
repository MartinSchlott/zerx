#!/usr/bin/env bash
# Prepare the read-only zerx 3 oracle worktree at its exact pinned commit.
# Missing commit objects are a setup error; this script never fetches.
set -eu

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
ORACLE="$ROOT/.worktrees/zerx3-oracle"
HEAD="a8d824ca82f98c65e56db32530ab84bbd90ef3e8"

if [ ! -e "$ORACLE" ]; then
  if ! git -C "$ROOT" cat-file -e "${HEAD}^{commit}" 2>/dev/null; then
    echo "ERROR: pinned oracle commit $HEAD is missing from the local repository; this is a setup error" >&2
    exit 1
  fi
  mkdir -p "$ROOT/.worktrees"
  git -C "$ROOT" worktree add --detach "$ORACLE" "$HEAD"
fi

if [ ! -f "$ORACLE/Cargo.toml" ]; then
  echo "ERROR: oracle path $ORACLE exists but is not a zerx 3 checkout; remove it and rerun" >&2
  exit 1
fi

actual="$(git -C "$ORACLE" rev-parse HEAD)"
if [ "$actual" != "$HEAD" ]; then
  echo "ERROR: oracle HEAD is $actual, expected exact commit $HEAD; refusing to edit the oracle checkout" >&2
  exit 1
fi

status="$(git -C "$ORACLE" status --porcelain --untracked-files=all)"
if [ -n "$status" ]; then
  echo "ERROR: oracle worktree $ORACLE must be clean and read-only" >&2
  printf '%s\n' "$status" >&2
  exit 1
fi
