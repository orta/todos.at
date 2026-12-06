#!/bin/sh
# Checks the Attodo.xcframework that `build-xcframework.sh --release` made, as
# an app will meet it:
#
#   - each slice exports the C API (attodo_*) and nothing else, so the copy of
#     Rust's std inside it can't clash with another library's;
#   - the C smoke test (rust/attodo-ffi/tests/smoke.c) links it alone, and
#     syncs a to-do through it: so the library needs nothing from an app
#     but the system's own libraries;
#   - a program links it next to another Rust static library, built with the
#     same toolchain, and runs. Were std's symbols exported, that link would
#     fail with duplicates such as rust_eh_personality.
#
#   ./check-xcframework.sh
#
# Needs what build-xcframework.sh does. The programs are for this Mac's own
# architecture, from the macOS slice.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
rust="$here/../rust"
xcf="$here/Attodo.xcframework"
work="$rust/target/xcframework-check"

if [ ! -d "$xcf" ]; then
  echo "no $xcf: run ./build-xcframework.sh first" >&2
  exit 1
fi

failed=false
for lib in "$xcf"/*/libattodo.a; do
  slice=$(basename "$(dirname "$lib")")
  for arch in $(lipo -archs "$lib"); do
    # Apart, so that nm failing isn't read as no symbols.
    if ! listing=$(nm -gU -arch "$arch" "$lib" 2> /dev/null); then
      echo "$slice ($arch): nm can't read it, as when it carries bitcode. (Was it built with --release?)" >&2
      failed=true
      continue
    fi
    symbols=$(echo "$listing" | awk 'NF == 3 { print $3 }')
    api=$(echo "$symbols" | grep -c '^_attodo_' || true)
    others=$(echo "$symbols" | grep -v '^_attodo_' || true)
    if [ -n "$others" ]; then
      echo "$slice ($arch) exports more than the C API, such as:" >&2
      echo "$others" | head -5 >&2
      echo "(Was it built with --release?)" >&2
      failed=true
    elif [ "$api" -eq 0 ]; then
      echo "$slice ($arch) exports nothing" >&2
      failed=true
    else
      echo "$slice ($arch): exports the C API, $api functions, and nothing else"
    fi
  done
done
if $failed; then exit 1; fi

export MACOSX_DEPLOYMENT_TARGET=13.0
macos=$(ls -d "$xcf"/macos-*)
rm -rf "$work"
mkdir -p "$work"

# Alone: an undefined symbol here is one the app would have to supply.
cc -mmacosx-version-min="$MACOSX_DEPLOYMENT_TARGET" "$rust/attodo-ffi/tests/smoke.c" -I"$macos/Headers" \
  "$macos/libattodo.a" -o "$work/smoke"
"$work/smoke" > /dev/null
echo "the C smoke test links the library alone, and syncs a to-do through it"

# Another Rust library, as an app might link. It catches a panic, so it needs
# its own std's unwinding, as attodo needs its.
mkdir -p "$work/other/src"
cat > "$work/other/Cargo.toml" <<'TOML'
[package]
name = "other"
version = "0.0.0"
edition = "2021"
publish = false

[lib]
crate-type = ["staticlib"]

[profile.release]
lto = true

# Its own workspace, not rust/'s.
[workspace]
TOML
cat > "$work/other/src/lib.rs" <<'RUST'
#[no_mangle]
pub extern "C" fn other_answer() -> i32 {
    std::panic::set_hook(Box::new(|_| {}));
    std::panic::catch_unwind(|| -> i32 { panic!("caught") }).unwrap_or(42)
}
RUST
cat > "$work/main.c" <<'C'
#include <stdio.h>
#include <string.h>
#include "attodo.h"

int other_answer(void);

int main(void) {
    const char *version = attodo_version();
    int answer = other_answer();
    printf("attodo %s, next to another Rust library whose answer is %d\n", version, answer);
    return version != NULL && strlen(version) > 0 && answer == 42 ? 0 : 1;
}
C

# From rust/, so that it's built with the pinned toolchain: the same std as
# attodo's, which is when the two would clash most.
(cd "$rust" && cargo build -q --release --manifest-path "$work/other/Cargo.toml" --target-dir "$work/target")

cc -mmacosx-version-min="$MACOSX_DEPLOYMENT_TARGET" "$work/main.c" -I"$macos/Headers" \
  "$macos/libattodo.a" "$work/target/release/libother.a" -o "$work/both"
"$work/both"
