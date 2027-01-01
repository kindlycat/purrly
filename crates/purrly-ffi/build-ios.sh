#!/bin/bash
# Builds the core for iPhones and the simulator, and the Swift code to use it,
# into `target/ios/`:
#   PurrlyCore.xcframework, PurrlyCore.swift
# Takes the cargo profile, `release` by default. `--fast` is much quicker to
# rebuild, and optimized too.
set -euo pipefail
cd "$(dirname "$0")/../.."
profile="${1:-release}"
profile="${profile#--}"
targets=(aarch64-apple-ios aarch64-apple-ios-sim)

# Homebrew's Rust can only build for the Mac.
if command -v rustup > /dev/null; then
  PATH="$(dirname "$(rustup which rustc)"):$PATH"
  export PATH
fi
# The oldest iOS the app runs on, for the C code among the dependencies too.
export IPHONEOS_DEPLOYMENT_TARGET=17.0

folder="$profile"
[ "$profile" = dev ] && folder=debug
# One by one: cargo takes a crate type for a single target only.
for target in "${targets[@]}"; do
  cargo rustc -p purrly-ffi --lib --locked --profile "$profile" --target "$target" --crate-type staticlib
done

# Put in place only when it is complete. Xcode remembers that the framework was
# missing, and then fails until its build folder is cleaned.
out=target/ios.new
rm -rf "$out"
mkdir -p "$out/headers/purrly_ffiFFI"
cargo run -p purrly-ffi --example uniffi-bindgen --features bindgen --locked -- \
  generate --language swift --no-format --out-dir "$out/generated" \
  "target/${targets[0]}/$folder/libpurrly_ffi.a"
mv "$out/generated/purrly_ffi.swift" "$out/PurrlyCore.swift"
# In a folder of its own: Xcode puts the module maps of all frameworks together.
mv "$out/generated/purrly_ffiFFI.h" "$out/headers/purrly_ffiFFI/"
mv "$out/generated/purrly_ffiFFI.modulemap" "$out/headers/purrly_ffiFFI/module.modulemap"
rmdir "$out/generated"

arguments=()
for target in "${targets[@]}"; do
  arguments+=(-library "target/$target/$folder/libpurrly_ffi.a" -headers "$out/headers")
done
xcodebuild -create-xcframework "${arguments[@]}" -output "$out/PurrlyCore.xcframework"
rm -r "$out/headers"

rm -rf target/ios.old
if [ -e target/ios ]; then mv target/ios target/ios.old; fi
mv "$out" target/ios
rm -rf target/ios.old
