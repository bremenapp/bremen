#!/bin/sh
set -eu

# Usage: scripts/next-version.sh [version]
#
# Prints the version of the next release of HEAD. The latest v* tag is the
# current release; the Conventional Commit titles since it decide the step: a
# breaking change (`type!:` or a BREAKING CHANGE footer) raises the major
# number, `feat` the minor number, anything else the patch number. Before 1.0
# a breaking change raises the minor number. The same history always gives
# the same version. A given version replaces the computed one if it is newer
# than the current release. Fails when nothing changed since the last release.
cd "$(dirname "$0")/.."
last=$(git describe --tags --abbrev=0 --match 'v[0-9]*' 2>/dev/null) ||
  { printf '%s\n' 'No v* release tag to count from.' >&2; exit 1; }
current=${last#v}
[ -n "$(git rev-list "$last..HEAD")" ] ||
  { printf '%s\n' "Nothing changed since $last." >&2; exit 1; }

if [ $# -gt 0 ] && [ -n "$1" ]; then
  next=$1
  printf '%s\n' "$next" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' ||
    { printf '%s\n' "The version $next is not MAJOR.MINOR.PATCH." >&2; exit 1; }
  newest=$(printf '%s\n%s\n' "$current" "$next" | sort -t. -k1,1n -k2,2n -k3,3n | tail -n 1)
  [ "$next" != "$current" ] && [ "$newest" = "$next" ] ||
    { printf '%s\n' "The version $next is not newer than $current." >&2; exit 1; }
  printf '%s\n' "$next"
  exit 0
fi

log=$(git log --format='%s%n%b' "$last..HEAD")
if printf '%s\n' "$log" | grep -Eq '^[a-z]+(\([^)]*\))?!:|^BREAKING[ -]CHANGE:'; then
  step=major
elif printf '%s\n' "$log" | grep -Eq '^feat(\([^)]*\))?:'; then
  step=minor
else
  step=patch
fi
IFS=. read -r major minor patch <<EOF
$current
EOF
case "$step" in
  major) if [ "$major" -eq 0 ]; then minor=$((minor + 1)) patch=0; else major=$((major + 1)) minor=0 patch=0; fi ;;
  minor) minor=$((minor + 1)) patch=0 ;;
  patch) patch=$((patch + 1)) ;;
esac
printf '%s\n' "$major.$minor.$patch"
