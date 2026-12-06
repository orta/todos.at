#!/bin/sh
# Writes the Swift package that apps depend on, github.com/orta/attodo-swift,
# for one release: this directory's Package.swift, with the XCFramework as a
# download from the release, and its sources, tests, README and LICENSE.
# .github/workflows/release.yml runs it; RELEASING.md has it by hand.
#
#   ./release-package.sh <tag> <checksum> <dir>
#
# <checksum> is Attodo.xcframework.zip's, as attached to the GitHub release for
# <tag> (`swift package compute-checksum` or `shasum -a 256`).
set -eu

if [ $# -ne 3 ]; then
  echo "usage: $0 <tag> <checksum> <dir>" >&2
  exit 2
fi
tag=$1 checksum=$2 dir=$3
if ! echo "$checksum" | grep -Eqx '[0-9a-f]{64}'; then
  echo "not a SHA-256 checksum: $checksum" >&2
  exit 2
fi

here=$(cd "$(dirname "$0")" && pwd)
url="https://github.com/orta/todos.at/releases/download/$tag/Attodo.xcframework.zip"
source="https://github.com/orta/todos.at/blob/$tag"

mkdir -p "$dir"
cp -R "$here/Sources" "$here/Tests" "$here/LICENSE" "$dir/"
# The scripts beside the tests need the rest of todos.at.
rm -f "$dir"/Tests/*.mjs
printf '/.build\n/.swiftpm\n' > "$dir/.gitignore"

# Package.swift, with its comment replaced and the XCFramework coming from the
# release rather than from build-xcframework.sh.
awk -v url="$url" -v checksum="$checksum" -v tag="$tag" -v source="$source" '
  NR == 1 {
    print
    print "// The attodo sync engine for Swift. Generated from swift/Package.swift in"
    print "// todos.at at " tag " (" source "/swift): change it there."
    next
  }
  !body && /^\/\// { next }
  { body = 1 }
  /\.binaryTarget\(name: "CAttodo", path: "Attodo\.xcframework"\),/ {
    match($0, /^ */)
    indent = substr($0, 1, RLENGTH)
    print indent ".binaryTarget("
    print indent "    name: \"CAttodo\","
    print indent "    url: \"" url "\","
    print indent "    checksum: \"" checksum "\""
    print indent "),"
    found = 1
    next
  }
  { print }
  END { if (!found) { print "Package.swift has no local CAttodo binary target to replace" > "/dev/stderr"; exit 1 } }
' "$here/Package.swift" > "$dir/Package.swift"

# The README, with links into todos.at at this tag, and this version in the
# line that adds the package.
version=${tag#v}
sed -e "s#](\.\./#]($source/#g" \
    -e "s#\(github.com/orta/attodo-swift\", from: \"\)[^\"]*\"#\1$version\"#" \
    "$here/README.md" > "$dir/README.md"

echo "==> $dir: Attodo $version"
