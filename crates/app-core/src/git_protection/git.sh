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
# A push in the task's worktree leaves its result in `bremen-push` in the
# task's Git folder: Git's exit status; after a failure, whether HEAD was on no
# branch and whether the repository had no remote, when no refspec or remote
# was named; then bounded tails of stderr and porcelain ref status. Each
# stream is forwarded separately so the role sees Git's own output except the progress meter,
# which Git shows only to a terminal. Git does not translate its ref status
# markers, which Bremen classifies.
push() {
    porcelain=0
    for arg in "${args[@]:$((i + 1))}"; do
        case $arg in
            -n | --dry-run | -h | --help) exec "$real" "$@" ;;
            --porcelain) porcelain=1 ;;
        esac
    done
    record=$task/bremen-push
    partial=$record.$$ detached=0 no_remote=0 named=0
    trap '/bin/rm -f "$partial" "$partial.err" "$partial.fifo" "$partial.out" "$partial.stdout"' EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    # A hook or credential helper may leave a child holding Git's error
    # output, so the shim waits for Git, not for that stream to end. tee reads
    # a FIFO as a background job, whose PID bash 3.2 reports. Without a FIFO,
    # Git's error output would go to a plain file, so Git runs unrecorded.
    /usr/bin/mkfifo -m 600 "$partial.fifo" 2>/dev/null || exec "$real" "$@"
    if [ "$porcelain" = 1 ]; then
        /usr/bin/mkfifo -m 600 "$partial.stdout" 2>/dev/null || exec "$real" "$@"
        /usr/bin/tee "$partial.out" <"$partial.stdout" &
        stdout=$!
    fi
    /usr/bin/tee "$partial.err" <"$partial.fifo" >&2 &
    tee=$!
    if [ "$porcelain" = 1 ]; then
        "$real" "$@" >"$partial.stdout" 2>"$partial.fifo"
    else
        "$real" "$@" 2>"$partial.fifo"
    fi
    status=$?
    # tee writes each read at once and exits within a few checks after Git,
    # so the first checks do not sleep. While such a child keeps the stream
    # open, the shim waits up to about a second more for tee to write Git's
    # last lines, then leaves tee forwarding the child's output to the role.
    waited=0
    while [ "$waited" -lt 250 ] && { kill -0 "$tee" 2>/dev/null || { [ "$porcelain" = 1 ] && kill -0 "$stdout" 2>/dev/null; }; }; do
        [ "$waited" -ge 200 ] && /bin/sleep 0.01
        waited=$((waited + 1))
    done
    if [ "$status" -ne 0 ]; then
        # A word after `push` names the remote, then the refspecs. An option's
        # value counts as one too, which errs toward `other`.
        for arg in "${args[@]:$((i + 1))}"; do
            case $arg in -*) ;; *) named=$((named + 1)) ;; esac
        done
        if [ "$named" -lt 2 ] && ! "$probe" "${options[@]}" symbolic-ref -q HEAD >/dev/null 2>&1; then
            detached=1
        fi
        if [ "$named" -eq 0 ] && [ -z "$("$probe" "${options[@]}" remote 2>/dev/null)" ]; then
            no_remote=1
        fi
    fi
    {
        printf 'bremen-push 1\nexit %s\ndetached %s\nno_remote %s\n\n' "$status" "$detached" "$no_remote"
        if [ "$porcelain" = 1 ]; then
            /usr/bin/tail -c 2047 "$partial.out"
            printf '\n'
            /usr/bin/tail -c 2048 "$partial.err"
        else
            /usr/bin/tail -c 4096 "$partial.err"
        fi
    } >"$partial" 2>/dev/null && /bin/mv -f "$partial" "$record" 2>/dev/null
    exit "$status"
}
# A new repository is never the task's.
case ${args[$i]-} in
    init | clone | "") ;;
    *)
        directory=$("$probe" "${options[@]}" rev-parse --absolute-git-dir 2>/dev/null)
        if [ "$directory" = "$task" ] || [ "$directory" = "$reported" ]; then
            export GIT_OBJECT_DIRECTORY="$store" GIT_ALTERNATE_OBJECT_DIRECTORIES="$shared"
            [ "${args[$i]}" = push ] && push "$@"
            exec "$real" "$@"
        fi
        ;;
esac
# A Git command the task's Git started may run Git in another repository.
if [ "${GIT_OBJECT_DIRECTORY-}" = "$store" ]; then
    unset GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
fi
exec "$real" "$@"
