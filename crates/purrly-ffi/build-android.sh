#!/bin/bash
# Builds the core for Android phones (and the emulator of an Apple silicon Mac),
# and the Kotlin code to use it, into `target/android/`:
#   jniLibs/, kotlin/
# Takes the cargo profile, `release` by default. `--fast` is much quicker to
# rebuild, and optimized too.
set -euo pipefail
cd "$(dirname "$0")/../.."
profile="${1:-release}"
profile="${profile#--}"
target=aarch64-linux-android
# The oldest Android the app runs on: see `minSdk` of the app.
api=29

# Homebrew's Rust can only build for the Mac.
if command -v rustup > /dev/null; then
  PATH="$(dirname "$(rustup which rustc)"):$PATH"
  export PATH
fi

ndk="${ANDROID_NDK_HOME:-}"
if [ -z "$ndk" ]; then
  for sdk in "${ANDROID_HOME:-}" "$HOME/Library/Android/sdk" "$HOME/Android/Sdk" \
    /opt/homebrew/share/android-commandlinetools; do
    [ -n "$sdk" ] && [ -d "$sdk/ndk" ] || continue
    ndk="$(ls -d "$sdk"/ndk/* | sort -V | tail -1)"
    break
  done
fi
[ -n "$ndk" ] || { echo "No Android NDK found. Set ANDROID_NDK_HOME." >&2; exit 1; }
bin="$(echo "$ndk"/toolchains/llvm/prebuilt/*/bin)"
export CC_aarch64_linux_android="$bin/$target$api-clang"
export AR_aarch64_linux_android="$bin/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
# The bindings are read from the library's symbols. Gradle strips it.
export CARGO_PROFILE_RELEASE_STRIP=false

folder="$profile"
[ "$profile" = dev ] && folder=debug
cargo rustc -p purrly-ffi --lib --locked --profile "$profile" --target "$target" --crate-type cdylib
library="target/$target/$folder/libpurrly_ffi.so"

out=target/android
rm -rf "$out"
mkdir -p "$out/jniLibs/arm64-v8a"
cp "$library" "$out/jniLibs/arm64-v8a/"
cargo run -p purrly-ffi --example uniffi-bindgen --features bindgen --locked -- \
  generate --language kotlin --no-format --out-dir "$out/kotlin" "$library"
