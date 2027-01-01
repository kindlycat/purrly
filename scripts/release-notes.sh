#!/bin/bash
# Prints what a changelog says about a version, for the notes of its release:
#   scripts/release-notes.sh <changelog> <version>
set -euo pipefail
changelog="$1"
export VERSION="$2"
notes="$(awk '/^## / { found = ($0 == "## " ENVIRON["VERSION"]); next } found && (started || NF) { started = 1; print }' "$changelog")"
if [ -z "$notes" ]; then
  echo "::error::$changelog says nothing under \"## $VERSION\"" >&2
  exit 1
fi
printf '%s\n' "$notes"
