#!/usr/bin/env bash
# Builds the iOS app. Needs a Mac with Xcode, Rust and XcodeGen.
#
#   scripts/build-ios.sh device      dist/Mergewell-ios-unsigned.ipa
#   scripts/build-ios.sh simulator   ios/build/sim/... for the UI tests
set -euo pipefail
cd "$(dirname "$0")/.."

build="$PWD/ios/build"
generated="$build/generated"
export IPHONEOS_DEPLOYMENT_TARGET=17.0

case "${1:-}" in
device)
    target=aarch64-apple-ios sdk=iphoneos features=()
    ;;
simulator)
    # Lets the tests swap github.com's API for a local one.
    target=aarch64-apple-ios-sim sdk=iphonesimulator features=(--features test-api)
    ;;
*)
    echo "usage: $0 device|simulator" >&2
    exit 2
    ;;
esac

cargo build --locked --profile ios -p mergewell-ffi --lib --target "$target" ${features[@]+"${features[@]}"}
lib="target/$target/ios/libmergewell_ffi.a"
mkdir -p "$build/$sdk"
cp "$lib" "$build/$sdk/"

# The Swift side of the bridge, and the C header it's built on.
rm -rf "$generated"
mkdir -p "$generated"
cargo run --locked -p mergewell-ffi --features bindgen --bin uniffi-bindgen -- \
    generate --library "$lib" --language swift --out-dir "$generated"
mv "$generated/mergewell_ffiFFI.modulemap" "$generated/module.modulemap"

(cd ios && xcodegen generate --quiet)

if [[ $sdk == iphonesimulator ]]; then
    # Signed "to run locally": without that the simulator has no Keychain.
    xcodebuild build-for-testing -project ios/Mergewell.xcodeproj -scheme Mergewell \
        -configuration Debug -sdk "$sdk" -destination "generic/platform=iOS Simulator" \
        -derivedDataPath "$build/sim" CODE_SIGN_IDENTITY=- -quiet
    exit
fi

xcodebuild build -project ios/Mergewell.xcodeproj -scheme Mergewell \
    -configuration Release -sdk "$sdk" -destination "generic/platform=iOS" \
    -derivedDataPath "$build/device" CODE_SIGNING_ALLOWED=NO -quiet

app="$build/device/Build/Products/Release-iphoneos/Mergewell.app"
# The tests' way to redirect the API must never reach a phone.
if grep -q MERGEWELL_TEST_API "$app/Mergewell"; then
    echo "the app was built with test-api" >&2
    exit 1
fi
# An .ipa is a zip with the app in a folder called Payload.
rm -rf "$build/ipa"
mkdir -p "$build/ipa/Payload" dist
cp -R "$app" "$build/ipa/Payload/"
ipa="$PWD/dist/Mergewell-ios-unsigned.ipa"
rm -f "$ipa"
(cd "$build/ipa" && zip -qry "$ipa" Payload)
echo "Made $ipa"
