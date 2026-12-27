#!/bin/sh
# Usage: run-macos.sh <executable> [arguments]. `cargo devapp` calls it, see
# .cargo/config.toml.
#
# Puts Purrly in an app bundle beside the executable, opens that and waits until
# the app quits. Ctrl+C quits it.
set -eu
exe=$1
shift

dir=$(cd "$(dirname "$exe")" && pwd)
root=$(cd "$(dirname "$0")/.." && pwd)
app="$dir/Purrly Dev.app"
bin="$app/Contents/MacOS/purrly"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# A new file each time: the old one may still be running.
rm -f "$bin"
cp -c "$exe" "$bin" 2>/dev/null || cp "$exe" "$bin"
cp "$root/assets/AppIcon.icns" "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>purrly</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>CFBundleIdentifier</key><string>purrly.dev.local</string>
    <key>CFBundleName</key><string>Purrly Dev</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# The app does not inherit the environment: pass on what Purrly reads.
set -- --args "$@"
for name in HOME XDG_DATA_HOME RUST_BACKTRACE PURRLY_BACKGROUND \
    http_proxy https_proxy all_proxy no_proxy \
    HTTP_PROXY HTTPS_PROXY ALL_PROXY NO_PROXY; do
    if value=$(printenv "$name"); then
        set -- --env "$name=$value" "$@"
    fi
done
if terminal=$(tty); then
    set -- --stdout "$terminal" --stderr "$terminal" "$@"
fi
# Without taking the focus.
[ "${PURRLY_BACKGROUND:-}" != 1 ] || set -- -g "$@"

# The process ids of this bundle's app.
running() {
    ps -axo pid=,command= | while read -r pid command; do
        case $command in "$bin"*) echo "$pid" ;; esac
    done
}
before=$(running)
quit() {
    for pid in $(running); do
        case " $(echo $before) " in
            *" $pid "*) ;;
            *) kill "$pid" 2>/dev/null || true ;;
        esac
    done
    exit 130
}
trap quit INT TERM HUP
open -n -W -a "$app" "$@" &
wait $!
