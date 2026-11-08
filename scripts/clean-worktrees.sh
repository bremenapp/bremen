#!/bin/sh
set -eu

# Removes the Cargo build output (target/) and any old SwiftPM output (.build/)
# from linked worktrees whose work reached main: HEAD is in origin/main, or the branch's
# PR merged (squash merges leave HEAD outside main). Source files, uncommitted
# changes and the worktrees themselves stay. Pass --dry-run to only list them.

cd "$(dirname "$0")/.."
dry=
[ "${1-}" = --dry-run ] && dry=1

git fetch -q origin main
merged=$(gh pr list --state merged --limit 500 --json headRefName --jq '.[].headRefName' 2>/dev/null || :)
current=$(git rev-parse --show-toplevel)
main=$(git worktree list --porcelain | sed -n '1s/^worktree //p')

git worktree list --porcelain | sed -n 's/^worktree //p' | while IFS= read -r tree; do
  [ "$tree" = "$main" ] || [ "$tree" = "$current" ] && continue
  branch=$(git -C "$tree" branch --show-current)
  if ! git merge-base --is-ancestor "$(git -C "$tree" rev-parse HEAD)" origin/main &&
    ! { [ -n "$branch" ] && printf '%s\n' "$merged" | grep -qxF "$branch"; }; then
    continue
  fi
  for output in target .build; do
    [ -d "$tree/$output" ] && [ ! -L "$tree/$output" ] && git -C "$tree" check-ignore -q "$output" || continue
    printf '%s\t%s\n' "$(du -sh "$tree/$output" | cut -f1)" "$tree/$output"
    [ -n "$dry" ] || rm -rf "${tree:?}/${output:?}"
  done
done
