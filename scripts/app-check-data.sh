#!/bin/sh
set -eu

# Usage: scripts/app-check-data.sh [--data-only]
#
# Builds a data folder for looking at the task screens in the real app without
# a subscription, then opens a copy of the debug app on it. The offline fixture
# CLI stands in for Codex (the ignored test host::tests::app_check_fixture):
# one team task finished after Coding and Review calls, with its result card
# (a passing test run, changed files, its branch and an open PR);
# one waiting on the user's answer; and one ready to Run, whose Coding and
# Review then work for ten minutes. The fixture CLI takes its scripted turns
# once, so build a new folder to Run again. Nothing here calls a subscription.
#
# The copy gets its own bundle ID and an ad hoc signature, so screen tools and
# macOS permissions never mix it up with the Bremen you use. It runs with
# DESKTOP_CLI_DOWNLOADS=off: otherwise the app installs its own copy of the
# real CLIs, points the accounts at them, and they read your own sign-in.
# It is also signed out of GitHub (an empty GH_CONFIG_DIR, no GH_TOKEN), so
# the finished task's PR, at an example address, never reaches your account:
# Merge stops where gh is signed out.
# Each copy's bundle ID ends with its data folder's name, so a copy you left
# open does not keep the next one from showing a window.
# Build the app first with scripts/build-macos.sh --debug. --data-only prints
# the folder and opens nothing; open it yourself the same way.

cd "$(dirname "$0")/.."
data=$(cargo test -q -p app-desktop --lib host::tests::app_check_fixture -- --ignored --exact --nocapture |
  sed -n 's/^DESKTOP_APP_DATA=//p')
[ -n "$data" ] || { echo "The fixture did not build a data folder." >&2; exit 1; }
echo "DESKTOP_APP_DATA=$data"
[ "${1-}" = --data-only ] && exit 0

app=target/macos/debug/Bremen.app
[ -d "$app" ] || { echo "Build the app first: scripts/build-macos.sh --debug" >&2; exit 1; }
copy="$data/Bremen Check.app"
cp -R "$app" "$copy"
id=io.github.bremenapp.desktop.check.$(basename "$data" | tr -cd 'A-Za-z0-9')
/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $id" "$copy/Contents/Info.plist"
codesign --force --deep -s - "$copy" 2>/dev/null
mkdir -p "$data/gh"
DESKTOP_APP_DATA="$data" DESKTOP_CLI_DOWNLOADS=off GH_CONFIG_DIR="$data/gh" \
  nohup env -u GH_TOKEN -u GITHUB_TOKEN -u GH_ENTERPRISE_TOKEN "$copy/Contents/MacOS/DesktopApp" >/dev/null 2>&1 &
echo "Bundle ID $id"
echo "Opened $copy"
