#!/bin/sh
set -eu

# Usage: curl -fsSL https://github.com/bremenapp/bremen/releases/latest/download/install.sh | sh
#
# Installs the latest Bremen release in /Applications, or in ~/Applications
# when /Applications is not writable, replacing an earlier copy, and opens it.
# Bremen is signed with its own certificate rather than an Apple Developer ID.
# A browser download would be quarantined and stopped by Gatekeeper; curl adds
# no quarantine attribute, so the app opens. The release workflow attaches this
# file to each release.

repository=bremenapp/bremen
name=Bremen
[ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] ||
  { printf '%s\n' "$name needs a Mac with Apple silicon." >&2; exit 1; }
[ "$(sw_vers -productVersion | cut -d. -f1)" -ge 26 ] ||
  { printf '%s\n' "$name needs macOS 26 or later." >&2; exit 1; }
if pgrep -qf "/$name.app/Contents/MacOS/DesktopApp"; then
  printf '%s\n' "Quit $name, then run the installer again." >&2
  exit 1
fi

target=/Applications
[ -w "$target" ] || { target="$HOME/Applications"; mkdir -p "$target"; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
printf '%s\n' "Downloading $name..."
curl -fL --progress-bar -o "$work/$name.app.tar.gz" \
  "https://github.com/$repository/releases/latest/download/$name.app.tar.gz"
tar -xzf "$work/$name.app.tar.gz" -C "$work"
codesign --verify --deep --strict "$work/$name.app"
rm -rf "${target:?}/$name.app"
mv "$work/$name.app" "$target/$name.app"
printf '%s\n' "Installed $target/$name.app"
open "$target/$name.app"
