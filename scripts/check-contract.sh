#!/bin/sh
set -eu
# Usage: scripts/check-contract.sh [--with-contract [test specs...]]
# With no arguments run just the contract. --with-contract shares one Cargo
# build and one process pool with the ordinary tests selected by run-tests.py.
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
case "${1-}" in
  '') set -- --contract-only ;;
  --with-contract) ;;
  *) echo 'Expected --with-contract followed by test specs' >&2; exit 1 ;;
esac
APP_NATIVE_CONTRACT_CHECK="$scratch/check" ./scripts/run-tests.py "$@"
