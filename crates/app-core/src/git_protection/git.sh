#!/bin/bash
# Bremen's `git` for a role in an app-managed worktree. In the task's
# worktree, new objects go to the task's own object store and the
# repository's shared store is only read. Every other repository, and a
# command outside any repository, runs the system Git unchanged.
# The task's Git folder, resolved and as Git reports it from the worktree.
task=@TASK@
reported=@REPORTED@
store=@STORE@
shared=@SHARED@
real=/usr/bin/git
# The binary /usr/bin/git runs, without its developer-folder lookup.
probe=@PROBE@
args=("$@")
# The leading options choose the repository; the same ones locate it.
options=()
i=0
while [ "$i" -lt "$#" ]; do
    case ${args[$i]} in
        -C | -c | --git-dir | --work-tree | --namespace | --config-env)
            options+=("${args[$i]}" "${args[$((i + 1))]}")
            i=$((i + 2))
            ;;
        --git-dir=* | --work-tree=* | --namespace=* | --config-env=* | --bare)
            options+=("${args[$i]}")
            i=$((i + 1))
            ;;
        -*) i=$((i + 1)) ;;
        *) break ;;
    esac
done
# A new repository is never the task's.
case ${args[$i]-} in
    init | clone | "") ;;
    *)
        directory=$("$probe" "${options[@]}" rev-parse --absolute-git-dir 2>/dev/null)
        if [ "$directory" = "$task" ] || [ "$directory" = "$reported" ]; then
            export GIT_OBJECT_DIRECTORY="$store" GIT_ALTERNATE_OBJECT_DIRECTORIES="$shared"
            exec "$real" "$@"
        fi
        ;;
esac
# A Git command the task's Git started may run Git in another repository.
if [ "${GIT_OBJECT_DIRECTORY-}" = "$store" ]; then
    unset GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
fi
exec "$real" "$@"
