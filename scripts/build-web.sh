#!/bin/sh
set -eu

# Usage: scripts/build-web.sh [--debug | --check | --contract]
#
# Installs apps/web's locked npm packages when needed, then bundles the page
# into target/web for scripts/build-macos.sh (--debug keeps it readable and
# validates every host reply). --check type-checks the page and runs its tests;
# --contract bundles the Native contract checker that
# scripts/check-native-core.sh runs. Needs Node.js 20 or later and npm.
cd "$(dirname "$0")/../apps/web"
command -v npm > /dev/null || { printf '%s\n' 'Install Node.js 20 or later to build the page.' >&2; exit 1; }
# Reinstall only when the lock changed since the last install.
if [ ! -f node_modules/.package-lock.json ] || [ package-lock.json -nt node_modules/.package-lock.json ]; then
  npm ci --no-audit --no-fund --loglevel=error
fi
case "${1:-}" in
  '') node build.mjs ;;
  --debug) node build.mjs --debug ;;
  --check)
    npx --no-install tsc --noEmit -p .
    node build.mjs --tests
    node --test ../../target/web-tests/*.mjs
    ;;
  --contract) node build.mjs --contract ;;
  *) printf '%s\n' 'Usage: scripts/build-web.sh [--debug | --check | --contract]' >&2; exit 1 ;;
esac
