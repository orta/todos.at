#!/bin/sh
# Runs the Swift tests with the interop suite, whose tests sync over the
# transport against @atproto/space's host code: starts the JS tests' fake
# atproto network (Tests/fake-host.mjs) on 127.0.0.1, and points
# ATTODO_FAKE_HOST at it. Needs Node 22 or later and `yarn install` at the
# root of the repository. Arguments go to `swift test`.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
out=$(mktemp)
node "$here/Tests/fake-host.mjs" > "$out" &
pid=$!
trap 'kill $pid 2>/dev/null; rm -f "$out"' EXIT INT TERM

port=
for _ in $(seq 100); do
  port=$(head -n 1 "$out")
  [ -n "$port" ] && break
  kill -0 $pid 2>/dev/null || break
  sleep 0.1
done
if [ -z "$port" ]; then
  echo "the fake host didn't start: has yarn install run?" >&2
  exit 1
fi

cd "$here"
ATTODO_FAKE_HOST="http://127.0.0.1:$port" swift test "$@"
