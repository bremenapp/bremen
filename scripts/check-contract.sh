#!/bin/sh
set -eu
# Usage: scripts/check-contract.sh
# Round-trips real offline host replies through the web page's Native schemas
# and decodes the requests the page builds back in Rust. Uses the Rust test
# host::tests::bremen01::native_contract_matches_the_page, run through
# scripts/run-tests.py so full checks reuse the workspace build, and the checker
# that scripts/build-web.sh --contract bundles. No subscription calls. Needs
# Node.js and npm.
cd "$(dirname "$0")/.."
scratch=$(mktemp -d "${TMPDIR:-/tmp}/bremen-contract.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
./scripts/build-web.sh --contract
printf '#!/bin/sh\nexec node "%s" "$@"\n' "$PWD/target/web-contract/check.mjs" > "$scratch/check"
chmod +x "$scratch/check"
APP_NATIVE_CONTRACT_CHECK="$scratch/check" ./scripts/run-tests.py --ignored --exact \
  app-desktop/app_desktop=host::tests::bremen01::native_contract_matches_the_page
