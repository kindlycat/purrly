#!/bin/sh
# Usage: run.sh [seconds] [binary]. See SKILL.md.
set -eu
seconds=${1:-20}
binary=${2:-target/fast/purrly}
case $binary in /*) ;; *) binary=$PWD/$binary ;; esac
[ -x "$binary" ] || { echo "no such binary: $binary" >&2; exit 1; }

if [ -n "${KEEP_HOME:-}" ]; then
    mkdir -p "$KEEP_HOME"
    home=$(cd "$KEEP_HOME" && pwd)
    [ "$home" != "$HOME" ] || { echo "KEEP_HOME is the real home" >&2; exit 1; }
else
    home=$(mktemp -d)
    trap 'rm -rf "$home"' EXIT
fi

case $(uname) in
    Darwin) data="$home/Library/Application Support/Purrly" ;;
    *) data="$home/.local/share/Purrly" ;;
esac
mkdir -p "$data"
[ -e "$data/config.json" ] || cat > "$data/config.json" <<'JSON'
{
  "channels": ["test_one", "test_two"],
  "last_channel": "test_one",
  "channel_ids": { "test_one": "1", "test_two": "2" },
  "settings": {}
}
JSON

unset XDG_DATA_HOME XDG_CACHE_HOME
export HOME="$home"
export PURRLY_BACKGROUND="${PURRLY_BACKGROUND:-1}"
case $(uname) in
    Darwin)
        sandbox-exec -p '(version 1)(allow default)(deny network-outbound (remote ip))' "$binary" & ;;
    *)
        unshare --map-root-user --net "$binary" & ;;
esac
pid=$!
trap 'kill $pid 2>/dev/null || true; wait $pid 2>/dev/null || true; [ -n "${KEEP_HOME:-}" ] || rm -rf "$home"' EXIT
sleep "$seconds"
kill -0 $pid 2>/dev/null || { echo "the app ended early" >&2; exit 1; }
echo "CPU time in ${seconds}s: $(ps -o time= -p $pid)"
