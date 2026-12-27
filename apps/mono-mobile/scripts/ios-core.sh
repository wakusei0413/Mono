#!/usr/bin/env bash
# Compiles the Rust core for iOS and generates its Swift API into modules/mono-native/ios/generated,
# what `buildRust`, `generateBindings` and `packPlugins` do for Android. Needs a Mac.
# Usage: scripts/ios-core.sh [aarch64-apple-ios] [aarch64-apple-ios-sim]
set -euo pipefail
targets=("$@")
[[ ${#targets[@]} -gt 0 ]] || targets=(aarch64-apple-ios aarch64-apple-ios-sim)

repo=$(cd "$(dirname "$0")/../../.." && pwd)
out="$repo/apps/mono-mobile/modules/mono-native/ios/generated"
built="${CARGO_TARGET_DIR:-$repo/target}"
export IPHONEOS_DEPLOYMENT_TARGET=16.4
cd "$repo"

for target in "${targets[@]}"; do
  cargo rustc -p mono-ffi --lib --crate-type staticlib --profile android --target "$target"
done
library="$built/${targets[0]}/android"

rm -rf "$out"
mkdir -p "$out/swift" "$out/headers" "$out/assets"
cargo run -q -p mono-bindgen -- generate --library "$library/libmono_ffi.a" --language swift --no-format --out-dir "$out/bindings"
mv "$out"/bindings/*.swift "$out/swift/"
mv "$out"/bindings/*.h "$out/headers/"
cat "$out"/bindings/*.modulemap > "$out/headers/module.modulemap"
rm -r "$out/bindings"

args=()
for target in "${targets[@]}"; do
  args+=(-library "$built/$target/android/libmono_ffi.a" -headers "$out/headers")
done
xcodebuild -create-xcframework "${args[@]}" -output "$out/MonoFFI.xcframework"
rm -r "$out/headers"

cp "$library"/plugins/* design/tokens.json "$out/assets/"
