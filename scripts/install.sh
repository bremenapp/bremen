#!/bin/sh
set -eu

# Usage: curl -fsSL https://github.com/bremenapp/bremen/releases/latest/download/install.sh | sh
#
# Installs the latest Bremen release into /Applications, or ~/Applications when
# /Applications is not writable, and opens it. A file curl downloads carries no
# quarantine mark, so macOS opens Bremen without the unidentified-developer
# prompt that a browser download gets. Bremen then updates itself.
# BREMEN_DOWNLOAD and BREMEN_APPLICATIONS override where it downloads from and
# installs to.

download="${BREMEN_DOWNLOAD:-https://github.com/bremenapp/bremen/releases/latest/download}"
[ "$(uname -s)" = Darwin ] || { printf '%s\n' 'Bremen runs on macOS.' >&2; exit 1; }
[ "$(uname -m)" = arm64 ] || { printf '%s\n' 'Bremen needs a Mac with Apple silicon.' >&2; exit 1; }
version=$(sw_vers -productVersion)
[ "${version%%.*}" -ge 26 ] || { printf '%s\n' 'Bremen needs macOS 26 or later.' >&2; exit 1; }
if [ -n "${BREMEN_APPLICATIONS-}" ]; then
  applications=$BREMEN_APPLICATIONS
elif [ -w /Applications ]; then
  applications=/Applications
else
  applications="$HOME/Applications"
fi
app="$applications/Bremen.app"
if pgrep -f "^$app/Contents/MacOS/" >/dev/null 2>&1; then
  printf '%s\n' 'Quit Bremen, then run this again.' >&2
  exit 1
fi

mkdir -p "$applications"
# Stage beside the destination so replacing the app only needs a rename.
work=$(mktemp -d "$applications/.bremen.XXXXXXXX")
cleanup() {
  if [ -d "$work/previous.app" ] && [ ! -e "$app" ]; then
    mv "$work/previous.app" "$app" || { echo "Your previous app is in $work/previous.app" >&2; return; }
  fi
  rm -rf "$work"
}
trap cleanup EXIT
printf '%s\n' 'Downloading Bremen…'
curl -fsSL "$download/Bremen.app.tar.gz" -o "$work/Bremen.app.tar.gz"
curl -fsSL "$download/SHA256SUMS" -o "$work/SHA256SUMS"
(cd "$work" && grep ' Bremen.app.tar.gz$' SHA256SUMS | shasum -a 256 -c - >/dev/null) ||
  { printf '%s\n' 'The download is damaged. Run this again.' >&2; exit 1; }
tar -xzf "$work/Bremen.app.tar.gz" -C "$work"
binary="$work/Bremen.app/Contents/MacOS/DesktopApp"
[ -f "$binary" ] && [ -x "$binary" ] || {
  echo 'The download is missing the Bremen executable. Run this again.' >&2
  exit 1
}
if [ -e "$app" ]; then
  [ -f "$app/Contents/MacOS/DesktopApp" ] || {
    echo "Another item already exists at $app. Move it before installing Bremen." >&2
    exit 1
  }
  mv "$app" "$work/previous.app"
fi
mv "$work/Bremen.app" "$app"
printf '%s\n' "Installed Bremen in $applications."
[ -n "${BREMEN_NO_OPEN-}" ] || open "$app"
