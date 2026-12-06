#!/bin/sh
# Builds Attodo.xcframework from rust/attodo-ffi: the attodo sync engine as a
# static library, with its C header and a module map (module `CAttodo`), for
# the Swift package next to this script.
#
#   ./build-xcframework.sh             to work on the package: quick, with a
#                                      slice for each platform whose Rust
#                                      targets are installed
#   ./build-xcframework.sh --release   what a release ships, and what CI
#                                      tests: every slice, optimised at link
#                                      time, exporting only the C API
#
# Needs Rust (the toolchain rust/rust-toolchain.toml pins) and Xcode. Slices:
#
#   macOS               aarch64-apple-darwin + x86_64-apple-darwin, one universal library
#   iOS                 aarch64-apple-ios
#   iOS Simulator       aarch64-apple-ios-sim + x86_64-apple-ios
#
# Add targets with `rustup target add <triple>`, run from rust/ so the pinned
# toolchain gets them. Without --release a slice whose targets aren't
# installed is skipped; with it, the build stops.
#
# --release builds with the `ffi` profile in rust/Cargo.toml, then links each
# target's library into one object that exports only the C API (attodo_*),
# without debug info. The library holds its own copy of Rust's std, and an
# app that links another Rust library has a second: were their symbols (such
# as rust_eh_personality) exported, they'd clash and the app wouldn't link.
# check-xcframework.sh checks a --release build for that, and more.
#
# arm64 macOS is then 1.7 MB rather than 19 MB. An app that links either build
# grows by about the same 1.1-1.4 MB, since the linker drops what the app
# doesn't call, so the saving is mostly download. Symbol names are kept, so
# crash reports still name the engine's functions.
set -eu

release=false
case "${1:-}" in
  "") ;;
  --release) release=true ;;
  *) echo "usage: $0 [--release]" >&2; exit 2 ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
rust="$here/../rust"
work="$rust/target/xcframework"
out="$here/Attodo.xcframework"
if $release; then profile=ffi; else profile=release; fi

# Matching Package.swift's platforms, so the library's objects (blake3's C and
# assembly included) aren't marked for newer systems than the app.
export MACOSX_DEPLOYMENT_TARGET=13.0
export IPHONEOS_DEPLOYMENT_TARGET=16.0

installed=$(cd "$rust" && rustup target list --installed)

has() {
  for t in "$@"; do
    echo "$installed" | grep -qx "$t" || return 1
  done
}

all="aarch64-apple-darwin x86_64-apple-darwin aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios"
# shellcheck disable=SC2086
if $release && ! has $all; then
  echo "--release builds every slice. Add the targets first:" >&2
  echo "  (cd rust && rustup target add $all)" >&2
  exit 1
fi

# Only the static library, so that the ffi profile's link-time optimisation
# runs: rustc skips it when it builds the crate's rlib too.
build() {
  for t in "$@"; do
    echo "==> cargo rustc -p attodo-ffi --lib --profile $profile --target $t --crate-type staticlib"
    (cd "$rust" && cargo rustc -p attodo-ffi --lib --profile "$profile" --target "$t" --crate-type staticlib)
  done
}

# For --release: target $1's library as one object that exports only the C
# API, in $work/prelink/$1/libattodo.a.
#
# ld starts from the functions attodo.h declares (-u) and takes only the
# archive members they need, which leaves out the bitcode and the assembly
# helpers in Rust's prebuilt std. The helpers matter because they lack
# MH_SUBSECTIONS_VIA_SYMBOLS: one of them would cost the object its flag, and
# an app's linker could then no longer drop what the app doesn't call. -S
# leaves out debug info; running strip on the object afterwards instead
# would turn its reference to rust_eh_personality into one the app must
# supply.
prelink() {
  t=$1
  case $t in
    aarch64-*) arch=arm64 ;;
    x86_64-*) arch=x86_64 ;;
  esac
  # Stated, as ld can't tell from an archive.
  case $t in
    *-apple-darwin) platform="macos $MACOSX_DEPLOYMENT_TARGET $(xcrun --sdk macosx --show-sdk-version)" ;;
    *-apple-ios-sim | x86_64-apple-ios) platform="ios-simulator $IPHONEOS_DEPLOYMENT_TARGET $(xcrun --sdk iphonesimulator --show-sdk-version)" ;;
    *-apple-ios) platform="ios $IPHONEOS_DEPLOYMENT_TARGET $(xcrun --sdk iphoneos --show-sdk-version)" ;;
  esac
  dir="$work/prelink/$t"
  mkdir -p "$dir"
  # shellcheck disable=SC2086
  xcrun ld -r -S -arch "$arch" -platform_version $platform $api \
    -exported_symbols_list "$work/exports" "$rust/target/$t/$profile/libattodo.a" -o "$dir/attodo.o"
  xcrun libtool -static -o "$dir/libattodo.a" "$dir/attodo.o"
}

# One library for several architectures of one platform, in $made.
universal() {
  name=$1
  shift
  mkdir -p "$work/$name"
  libs=""
  for t in "$@"; do
    if $release; then
      prelink "$t"
      libs="$libs $work/prelink/$t/libattodo.a"
    else
      libs="$libs $rust/target/$t/$profile/libattodo.a"
    fi
  done
  # shellcheck disable=SC2086
  lipo -create $libs -output "$work/$name/libattodo.a"
  made="$work/$name/libattodo.a"
}

rm -rf "$work"
mkdir -p "$work/include"
cp "$rust/attodo-ffi/include/attodo.h" "$work/include/"
cat > "$work/include/module.modulemap" <<'MAP'
module CAttodo {
    header "attodo.h"
    export *
}
MAP
echo '_attodo_*' > "$work/exports"
api=""
for f in $(grep -oE '\battodo_[a-z_]+\(' "$rust/attodo-ffi/include/attodo.h" | tr -d '(' | sort -u); do
  api="$api -u _$f"
done

set --
if has aarch64-apple-darwin x86_64-apple-darwin; then
  build aarch64-apple-darwin x86_64-apple-darwin
  universal macos aarch64-apple-darwin x86_64-apple-darwin
  set -- "$@" -library "$made" -headers "$work/include"
else
  echo "skipping macOS: needs the aarch64-apple-darwin and x86_64-apple-darwin targets" >&2
fi
if has aarch64-apple-ios; then
  build aarch64-apple-ios
  universal ios aarch64-apple-ios
  set -- "$@" -library "$made" -headers "$work/include"
else
  echo "skipping iOS: needs the aarch64-apple-ios target" >&2
fi
if has aarch64-apple-ios-sim x86_64-apple-ios; then
  build aarch64-apple-ios-sim x86_64-apple-ios
  universal ios-simulator aarch64-apple-ios-sim x86_64-apple-ios
  set -- "$@" -library "$made" -headers "$work/include"
else
  echo "skipping the iOS Simulator: needs the aarch64-apple-ios-sim and x86_64-apple-ios targets" >&2
fi

if [ $# -eq 0 ]; then
  echo "no slices to build" >&2
  exit 1
fi

rm -rf "$out"
xcodebuild -create-xcframework "$@" -output "$out"
echo "==> $out"
