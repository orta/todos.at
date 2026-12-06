#!/usr/bin/env bash
# Prints a short-lived npm token for publishing one package, in exchange for
# this GitHub Actions run's OIDC token (npm trusted publishing). If npm won't
# trust the run, fails with npm's reason, which Yarn's own exchange hides.
#
#   scripts/npm-token.sh @orta/attodo
set -euo pipefail
pkg="$1"

id_token=$(curl -fsS -H "Authorization: Bearer $ACTIONS_ID_TOKEN_REQUEST_TOKEN" \
  "$ACTIONS_ID_TOKEN_REQUEST_URL&audience=npm:registry.npmjs.org" | jq -er .value)
res=$(curl -sS -X POST -H "Authorization: Bearer $id_token" \
  "https://registry.npmjs.org/-/npm/v1/oidc/token/exchange/package/${pkg/\//%2f}")
if ! jq -er .token <<<"$res" 2>/dev/null; then
  echo "::error::npm won't trust this run to publish $pkg: $res" >&2
  exit 1
fi
