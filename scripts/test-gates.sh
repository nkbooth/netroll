#!/usr/bin/env bash
# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# Self-test for scripts/gates.sh in a throwaway repository where every tool and script it calls is
# a stub: what it runs, in which order, what it reports for a red, missing or hung gate, and what
# an interrupt leaves. Offline and container-free; it does not prove the real tools accept their
# arguments, a real run does.
#   scripts/test-gates.sh        exit 0 = every case behaved, 1 = at least one did not
set -euo pipefail

# The developer's own git config (commit signing, a global ignore file) must not decide a case.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
REPO="$WORK/repo"
BIN="$WORK/bin"
OUT="$WORK/out"
export STUB_LOG="$WORK/log" STUB_PIDS="$WORK/pids"
export STUB_FAIL='' STUB_HANG='' STUB_DEAF='' STUB_KILLED='' STUB_PAUSE=0
# A limit, an index or a repository the caller exported must not reach the fixture.
unset GATES_TIME_LIMIT GIT_INDEX_FILE GIT_DIR GIT_WORK_TREE
failures=0
status=0

# Written out, not read from the script: a gate dropped from it must fail here.
readonly SELF_TESTS=(test-lint-gates test-gates test-github-settings test-license-notices
    test-mutants test-resume-check)
readonly TREE_CHECKS=(check-structure lint-comments license-notices)
readonly PHASE_ONE=(cargo-fmt cargo-clippy npm-build oxlint check-env-docs mkdocs
    "${TREE_CHECKS[@]}" "${SELF_TESTS[@]}")
readonly GATES=("${PHASE_ONE[@]}" npm-test cargo-test)

# --- The stand-ins ----------------------------------------------------------

# One stub for every tool and script. It works out which gate called it, logs the call, and is
# red, slow or hung as the case asks. A hung one waits on a child, as the real tools do.
write_stub() {
    cat >"$1" <<'STUB'
#!/usr/bin/env bash
name="$(basename "$0" .sh)"
case "$name $*" in
    "dev-cargo cargo fmt"*) gate=cargo-fmt ;;
    "dev-cargo cargo clippy"*) gate=cargo-clippy ;;
    "dev-cargo cargo test"*) gate=cargo-test ;;
    "npm run build"*) gate=npm-build ;;
    "npm test"*) gate=npm-test ;;
    "npx "*) gate=oxlint ;;
    "podman run "*) gate=mkdocs ;;
    "podman "*) echo "cleanup $*" >>"$STUB_LOG"; exit 0 ;;
    *) gate="$name" ;;
esac
echo "start $gate" >>"$STUB_LOG"
echo "call $gate|${PWD##*/}|$name|$*" >>"$STUB_LOG"
echo "index $gate ${GIT_INDEX_FILE:-none}" >>"$STUB_LOG"
echo "repository $gate ${GIT_DIR:-none} ${GIT_WORK_TREE:-none}" >>"$STUB_LOG"
echo "output of $gate"
echo "complaint of $gate" >&2
status=0
case "$gate" in
    check-structure | lint-comments | license-notices)
        # As the real three do: only what git lists is seen.
        [[ -z "$(git ls-files | grep violation)" ]] || status=1 ;;
esac
if [[ " $STUB_HANG " == *" $gate "* ]]; then
    # As dev-cargo.sh does: told to stop, it takes a moment, and only then is it gone.
    trap 'trap "" TERM; sleep 0.5; echo "stopped $gate" >>"$STUB_LOG"; exit 143' TERM
    sleep 60 &
    echo "$$ $!" >>"$STUB_PIDS"
    wait
fi
if [[ "$STUB_DEAF" == "$gate" ]]; then
    trap '' TERM
    sleep 60 &
    echo "$$ $!" >>"$STUB_PIDS"
    wait
fi
[[ "$STUB_KILLED" != "$gate" ]] || kill -s KILL "$$"
sleep "$STUB_PAUSE"
echo "end $gate" >>"$STUB_LOG"
[[ "$STUB_FAIL" != "$gate" ]] || status=3
exit "$status"
STUB
    chmod +x "$1"
}

# The real one, with the minute a gate gets after TERM cut to a second. A script that gives none
# gets none here.
write_timeout() {
    cat >"$1" <<'STUB'
#!/usr/bin/env bash
if [[ "$1" == -k ]]; then set -- -k 1 "${@:3}"; fi
exec /usr/bin/timeout "$@"
STUB
    chmod +x "$1"
}

fresh_repo() {
    rm -rf "$REPO" "$BIN" "$STUB_LOG" "$STUB_PIDS" "$WORK/tmp"
    mkdir -p "$REPO/scripts" "$REPO/frontend" "$REPO/docs" "$REPO/backend" "$BIN" "$WORK/tmp"
    touch "$STUB_LOG" "$STUB_PIDS"
    cp "$ROOT/scripts/gates.sh" "$REPO/scripts/"
    local name
    for name in npm npx podman; do write_stub "$BIN/$name"; done
    write_timeout "$BIN/timeout"
    for name in dev-cargo check-env-docs "${TREE_CHECKS[@]}" "${SELF_TESTS[@]}"; do
        write_stub "$REPO/scripts/$name.sh"
    done
    echo page >"$REPO/docs/index.md"
    echo 'backend/target/' >"$REPO/.gitignore"
    git -C "$REPO" init -q
    git -C "$REPO" add -A
    git -C "$REPO" -c user.name=t -c user.email=t@example.com commit -qm start
}

# gates [dir]: runs the script to its end from a directory of the fixture. /usr/bin and /bin only,
# after the stubs, so that a stub a case removes is missing rather than replaced by a real tool.
gates() {
    status=0
    (cd "$REPO/${1:-.}" && TMPDIR="$WORK/tmp" PATH="$BIN:/usr/bin:/bin" \
        "$REPO/scripts/gates.sh") >"$OUT" 2>&1 || status=$?
}

# --- What a case can ask ----------------------------------------------------

expect() {
    local name="$1"
    shift
    if "$@"; then
        echo "ok   $name"
    else
        echo "FAIL $name (exit $status)" >&2
        sed 's/^/     | /' "$OUT" >&2
        failures=$((failures + 1))
    fi
}

exited() { [[ "$status" == "$1" ]]; }
sorted() { printf '%s\n' "$@" | sort; }
reported() { sed -n 's/^\([a-z-]*\) EXIT=[0-9]*$/\1/p' "$OUT" | sort; }
reds() { sed -n 's/^\([a-z-]*\) EXIT=[1-9][0-9]*$/\1/p' "$OUT" | sort; }
started() { sed -n 's/^start //p' "$STUB_LOG" | sort; }
all_ran() { [[ "$(started)" == "$(sorted "${GATES[@]}")" ]]; }
all_reported() { [[ "$(reported)" == "$(sorted "${GATES[@]}")" ]]; }
all_green() { exited 0 && all_reported && [[ -z "$(reds)" ]]; }
log_of() { echo "$REPO/backend/target/gates/$1.log"; }

# The last lines carry the red gate's name and its log, so the reader need not scroll.
summary_names() {
    local gate
    for gate in "$@"; do
        tail -n "$#" "$OUT" | grep -qF -- "backend/target/gates/$gate.log" || return 1
    done
}
log_ends_with() { [[ "$(tail -n 1 "$(log_of "$1")" 2>/dev/null)" == "$1 EXIT=$2" ]]; }
every_log_is_whole() {
    local gate
    for gate in "${GATES[@]}"; do
        grep -qxF "output of $gate" "$(log_of "$gate")" || return 1
        grep -qxF "complaint of $gate" "$(log_of "$gate")" || return 1
        log_ends_with "$gate" 0 || return 1
    done
}
leaves_no_temporary_file() { [[ -z "$(ls -A "$WORK/tmp")" ]]; }
only_red() {
    ((status != 0)) && all_reported && [[ "$(reds)" == "$1" ]] && summary_names "$1"
}
only_red_others_ran() { only_red "$1" && all_ran; }

line_of() { grep -nxF -- "$1" "$STUB_LOG" | cut -d: -f1; }
before() {
    local first second
    first="$(line_of "$1")" second="$(line_of "$2")"
    [[ -n "$first" && -n "$second" ]] && ((first < second))
}
phase_one_ends_before() {
    local gate
    for gate in "${PHASE_ONE[@]}"; do before "end $gate" "start $1" || return 1; done
}
# In sequence, the first gate would end before a second one started.
phase_one_overlaps() {
    [[ "$(grep -E '^(start|end) ' "$STUB_LOG" | sed -n '2s/ .*//p')" == start ]]
}
called() { grep -qxF -- "call $1" "$STUB_LOG"; }
call_has() { grep "^call $1|" "$STUB_LOG" | grep -qF -- "$2"; }

own_index_only_for_tree_checks() {
    local gate index
    for gate in "${GATES[@]}"; do
        index="$(sed -n "s/^index $gate //p" "$STUB_LOG")"
        if [[ " ${TREE_CHECKS[*]} " == *" $gate "* ]]; then
            [[ "$index" == /* ]] || return 1
        else
            [[ "$index" == none ]] || return 1
        fi
    done
}

# A self-test's throwaway repository would otherwise be the caller's own.
no_gate_got_the_callers_repository() {
    [[ "$(grep -c '^repository ' "$STUB_LOG")" == "${#GATES[@]}" ]] &&
        ! grep '^repository ' "$STUB_LOG" | grep -qv ' none none$'
}

index_state() {
    git -C "$REPO" status --porcelain
    sha256sum <"$REPO/.git/index"
}

# Retried: an orphan already killed still answers until something reaps it.
hung_processes_are_gone() {
    local pid deadline=$((SECONDS + 3))
    [[ -s "$STUB_PIDS" ]] || return 1
    for pid in $(cat "$STUB_PIDS"); do
        while kill -0 "$pid" 2>/dev/null; do
            ((SECONDS < deadline)) || return 1
            sleep 0.1
        done
    done
}
run_label() { sed -n 's/.*--label[ =]\(netroll\.run=[^ ]*\).*/\1/p' "$STUB_LOG" | head -1; }
# By force, for this run's label, and only once the last gate has started, ended or stopped.
removed_its_containers() {
    local label removed last_gate
    label="$(run_label)"
    [[ -n "$label" ]] || return 1
    removed="$(grep -nE '^cleanup rm .*(-f|--force)( |$)' "$STUB_LOG" | grep -F -- "label=$label" |
        tail -n 1 | cut -d: -f1)"
    last_gate="$(grep -nE '^(start|end|stopped) ' "$STUB_LOG" | tail -n 1 | cut -d: -f1)"
    [[ -n "$removed" ]] && ((removed > last_gate))
}

# --- A green run --------------------------------------------------------------

fresh_repo
mkdir -p "$REPO/backend/target/gates"
echo stale >"$(log_of retired)"
STUB_PAUSE=0.3 gates
expect "every gate green exits 0, one line per gate" all_green
expect "every gate ran once" all_ran
expect "an earlier run's logs are cleared" test ! -e "$(log_of retired)" -a -s "$(log_of oxlint)"
expect "each gate's output and errors are in its own log, which ends with its status" every_log_is_whole
expect "a green run leaves no temporary file" leaves_no_temporary_file
first_label="$(run_label)"
expect "the static gates run together" phase_one_overlaps
expect "npm test starts after every static gate" phase_one_ends_before npm-test
expect "the build ends before cargo test starts" before 'end npm-build' 'start cargo-test'
expect "npm test ends before cargo test starts" before 'end npm-test' 'start cargo-test'
# Each dev-cargo container relabels the checkout for itself, so on a host that enforces SELinux a
# second one started beside it takes the files away from the first.
expect "fmt ends before clippy starts" before 'end cargo-fmt' 'start cargo-clippy'
expect "only the checks that list files get a private index" own_index_only_for_tree_checks
expect "its containers are removed after a green run" removed_its_containers

expect "fmt checks the whole workspace" \
    called 'cargo-fmt|repo|dev-cargo|cargo fmt --all -- --check'
expect "clippy covers every target and refuses warnings" \
    called 'cargo-clippy|repo|dev-cargo|cargo clippy --workspace --all-targets --locked -- -D warnings'
expect "cargo test covers the workspace and does not stop at a red" \
    called 'cargo-test|repo|dev-cargo|cargo test --workspace --locked --no-fail-fast'
expect "the build runs in frontend/" called 'npm-build|frontend|npm|run build'
expect "npm test runs in frontend/" called 'npm-test|frontend|npm|test'
expect "oxlint is the pinned local one" called 'oxlint|frontend|npx|--no-install oxlint'
expect "the notices are checked, not written" called 'license-notices|repo|license-notices|check'
expect "the docs are built" call_has mkdocs ' build '
expect "the docs build is strict" grep -qE '^call mkdocs\|.* --strict( |$)' "$STUB_LOG"
expect "the docs container removes itself" call_has mkdocs ' --rm '

ci_self_tests() {
    sed -n '/- name: gate self-test$/,/^$/s|^ *scripts/\(test-[a-z-]*\)\.sh$|\1|p' \
        "$ROOT/.github/workflows/ci.yml"
}
expect "the self-tests are the ones ci.yml runs" \
    test "$(ci_self_tests | sort)" = "$(started | grep '^test-')"

fresh_repo
gates docs
expect "it runs from any directory of the checkout" all_green
expect "each run labels its containers for itself" \
    test -n "$first_label" -a "$first_label" != "$(run_label)"

# --- A red one ----------------------------------------------------------------

for gate in "${GATES[@]}"; do
    fresh_repo
    STUB_FAIL="$gate" gates
    expect "$gate red fails the run by name, and the others still run" only_red_others_ran "$gate"
    expect "$gate red is the last line of its log" log_ends_with "$gate" 3
done
expect "its containers are removed after a red run" removed_its_containers

fresh_repo
rm "$BIN/npx"
gates
expect "a missing tool is red" only_red oxlint

fresh_repo
rm "$REPO/scripts/check-env-docs.sh"
gates
expect "a missing script is red" only_red check-env-docs

fresh_repo
STUB_KILLED=cargo-test gates
expect "a gate that a signal killed is red" only_red cargo-test

# One gate of each phase, and the one that starts late in its phase.
for gate in mkdocs cargo-clippy npm-test cargo-test; do
    fresh_repo
    STUB_HANG="$gate" GATES_TIME_LIMIT=1 gates
    expect "$gate hung past the time limit is red, and the others still run" only_red_others_ran "$gate"
    expect "$gate hung is stopped" hung_processes_are_gone
done

# Its status alone does not show it was stopped: `timeout` answers 124 too when a gate past its
# limit ends by itself.
fresh_repo
began=$SECONDS
STUB_DEAF=npm-test GATES_TIME_LIMIT=1 gates
expect "a hung gate that ignores TERM is red, and the others still run" only_red_others_ran npm-test
expect "a hung gate that ignores TERM is killed" test "$((SECONDS - began))" -lt 30
expect "a hung gate that ignores TERM leaves no process" hung_processes_are_gone

# --- A run that must not start ----------------------------------------------------

refused() { exited 2 && [[ -z "$(started)" ]]; }

# `timeout` reads 0 and 00 as no limit, and a suffix as minutes or hours.
for limit in 0 00 -1 1.5 5m 0x10 ten; do
    fresh_repo
    GATES_TIME_LIMIT="$limit" gates
    expect "a time limit of '$limit' is refused before any gate starts" refused
done

# Leaves a run going, into `first`, with npm test hung.
start_first_run() {
    local deadline=$((SECONDS + 20))
    fresh_repo
    (cd "$REPO" && TMPDIR="$WORK/tmp" PATH="$BIN:/usr/bin:/bin" STUB_HANG=npm-test \
        exec scripts/gates.sh) >"$WORK/first" 2>&1 &
    first=$!
    until [[ -s "$STUB_PIDS" ]] || ((SECONDS >= deadline)); do sleep 0.1; done
}

start_first_run
calls="$(started)"
gates
expect "a second run beside the first is refused" exited 2
expect "a second run beside the first starts no gate" \
    test -n "$calls" -a "$calls" = "$(started)"
expect "a second run beside the first leaves its logs" log_ends_with oxlint 0
# The refused run must not have released what the first one holds.
gates
expect "a third run beside the first is refused too" exited 2
expect "a third run beside the first starts no gate" test "$calls" = "$(started)"
# This script is itself a gate: a lock shared by every checkout would refuse the runs it makes. A
# clone, because a copy would carry the first run's lock along.
git clone -q "$REPO" "$WORK/other"
mkdir "$WORK/other/frontend"
status=0
(cd "$WORK/other" && TMPDIR="$WORK/tmp" PATH="$BIN:/usr/bin:/bin" scripts/gates.sh) >"$OUT" 2>&1 ||
    status=$?
expect "a run in another checkout beside the first is not refused" all_green
kill -s TERM "$first"
wait "$first" || true
gates
expect "a run after one that was stopped is not refused" all_green

# Killed, a run cannot tidy up, and the gate it left may rightly hold the next one off until it ends.
start_first_run
read -r gate_pid _ <"$STUB_PIDS"
watchdog="$(ps -o ppid= -p "$gate_pid" | tr -d ' ')"
kill -s KILL "$first"
wait "$first" 2>/dev/null || true
kill -s TERM "$watchdog"
deadline=$((SECONDS + 20))
while kill -0 "$watchdog" 2>/dev/null && ((SECONDS < deadline)); do sleep 0.1; done
gates
expect "a run after one that was killed is not refused" all_green

# --- Files git does not know yet ------------------------------------------------

fresh_repo
echo new >"$REPO/docs/violation.md"
before_run="$(index_state)"
gates
tree_checks_red() {
    ((status != 0)) && [[ "$(reds)" == "$(sorted "${TREE_CHECKS[@]}")" ]]
}
expect "an untracked violation turns the tree checks red" tree_checks_red
expect "every red gate and its log are named at the end" summary_names "${TREE_CHECKS[@]}"
expect "the caller's index is unchanged" \
    test "$(reported | wc -l)" -gt 0 -a "$before_run" = "$(index_state)"

# As a git hook would export them.
fresh_repo
cp "$REPO/.git/index" "$WORK/caller-index"
before_run="$(sha256sum <"$WORK/caller-index")"
GIT_INDEX_FILE="$WORK/caller-index" GIT_DIR="$REPO/.git" GIT_WORK_TREE="$REPO" gates
expect "an index the caller exported reaches no gate" own_index_only_for_tree_checks
expect "an index the caller exported is unchanged" \
    test "$before_run" = "$(sha256sum <"$WORK/caller-index")"
expect "a repository the caller exported reaches no gate" no_gate_got_the_callers_repository

# --- An interrupt ---------------------------------------------------------------

# interrupt <signal> <gates> [STUB_DEAF]: signals the script while every one of <gates> hangs, or
# one hangs and ignores TERM.
interrupt() {
    local signal="$1" gate="$2" how="${3:-STUB_HANG}" pid deadline hanging signalled
    hanging="$(wc -w <<<"$gate")"
    fresh_repo
    # A background job of a non-interactive shell starts with SIGINT ignored, which no trap can
    # undo; a terminal's foreground job does not.
    (cd "$REPO" && TMPDIR="$WORK/tmp" PATH="$BIN:/usr/bin:/bin" \
        exec env --default-signal "$how=$gate" scripts/gates.sh) >"$OUT" 2>&1 &
    pid=$!
    deadline=$((SECONDS + 20))
    # The docs container's label is read from its call, so that must be logged before the signal.
    until { (($(wc -l <"$STUB_PIDS") >= hanging)) && grep -q '^call mkdocs|' "$STUB_LOG"; } ||
        ((SECONDS >= deadline)) || ! kill -0 "$pid" 2>/dev/null; do
        sleep 0.1
    done
    kill -s "$signal" "$pid" 2>/dev/null || true
    status=0
    signalled=$SECONDS
    wait "$pid" || status=$?
    stopped_in=$((SECONDS - signalled))
    # Read at once: a gate that stops after the script has gone is a gate it left behind.
    stopped="$(sed -n 's/^stopped //p' "$STUB_LOG" | sort | paste -sd' ')"
}

for case in 'INT cargo-clippy' 'TERM npm-test' 'HUP cargo-test' 'INT cargo-test' 'TERM cargo-fmt mkdocs'; do
    read -r signal gate <<<"$case"
    interrupt "$signal" "$gate"
    expect "SIG$signal during $gate exits with the signal's status" \
        exited "$((128 + $(kill -l "$signal")))"
    expect "SIG$signal during $gate stops within seconds" test "$stopped_in" -lt 10
    expect "SIG$signal during $gate waits until its gates have stopped" test "$stopped" = "$gate"
    expect "SIG$signal during $gate leaves no child" hung_processes_are_gone
    expect "SIG$signal during $gate leaves no temporary file" leaves_no_temporary_file
    expect "SIG$signal during $gate removes its containers" removed_its_containers
done

interrupt INT cargo-test STUB_DEAF
expect "SIGINT during a gate that ignores TERM exits with the signal's status" exited 130
expect "SIGINT during a gate that ignores TERM stops within seconds" test "$stopped_in" -lt 10
expect "SIGINT during a gate that ignores TERM leaves no child" hung_processes_are_gone

if ((failures > 0)); then
    echo "test-gates: $failures case(s) misbehaved" >&2
    exit 1
fi
echo "test-gates: every case behaved"
