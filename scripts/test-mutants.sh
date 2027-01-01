#!/usr/bin/env bash
# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# Self-test for scripts/mutants.sh in a throwaway repository with a stub dev-cargo: what it puts in
# the diff, what it builds, when it rechecks, and the exit status it reports. Offline and
# container-free; it does not prove cargo-mutants accepts the arguments, a real run does.
#   scripts/test-mutants.sh        exit 0 = every case behaved, 1 = at least one did not
set -euo pipefail

# The developer's own git config (commit signing, a diff prefix) must not decide a case.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
REPO="$WORK/repo"
LOG="$WORK/log"
OUT="$WORK/out"
APP=backend/crates/netroll-app
ADAPTERS=backend/crates/netroll-adapters
failures=0
status=0

# The stub stands in for a cargo-mutants run: it logs its command and the diff it was given, and
# answers run N with the Nth word of STUB_EXITS and, as the missed list, of STUB_MISSED.
write_stub() {
    cat >"$REPO/scripts/dev-cargo.sh" <<'STUB'
#!/usr/bin/env bash
echo "$1" >>"$STUB_LOG"
cp backend/target/mutants/change.diff "$STUB_LOG.diff"
run="$(wc -l <"$STUB_LOG")"
read -ra exits <<<"$STUB_EXITS"
read -ra missed <<<"$STUB_MISSED"
mkdir -p backend/target/mutants/mutants.out
: >backend/target/mutants/mutants.out/missed.txt
if [[ "${missed[run - 1]}" == yes ]]; then
    echo "src/lib.rs:1:1: replace f with ()" >backend/target/mutants/mutants.out/missed.txt
fi
exit "${exits[run - 1]}"
STUB
    chmod +x "$REPO/scripts/dev-cargo.sh"
}

fresh_repo() {
    rm -rf "$REPO" "$LOG" "$LOG.diff"
    mkdir -p "$REPO/scripts" "$REPO/$APP/src" "$REPO/$APP/tests" "$REPO/$ADAPTERS/src" \
        "$REPO/$ADAPTERS/tests" "$REPO/docs"
    cp "$ROOT/scripts/mutants.sh" "$REPO/scripts/"
    write_stub
    echo 'pub fn old() {}' >"$REPO/$APP/src/lib.rs"
    echo 'pub fn old() {}' >"$REPO/$ADAPTERS/src/lib.rs"
    touch "$REPO/$APP/tests/api_one.rs" "$REPO/$ADAPTERS/tests/pg_two.rs"
    echo 'backend/target/' >"$REPO/.gitignore"
    git -C "$REPO" init -q
    git -C "$REPO" add -A
    git -C "$REPO" -c user.name=t -c user.email=t@example.com commit -qm start
}

# mutants <exits> <missed> <args...>: runs the script from inside the fixture.
mutants() {
    local exits="$1" missed="$2"
    shift 2
    status=0
    (cd "$REPO" && STUB_LOG="$LOG" STUB_EXITS="$exits" STUB_MISSED="$missed" \
        scripts/mutants.sh "$@") >"$OUT" 2>&1 || status=$?
}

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
runs() { [[ "$(cat "$LOG" 2>/dev/null | wc -l)" == "$1" ]]; }
exited_after() { exited "$1" && runs "$2"; }
command_has() { sed -n "$1p" "$LOG" 2>/dev/null | grep -qF -- "$2"; }
command_lacks() { runs_at_least "$1" && ! command_has "$1" "$2"; }
runs_at_least() { (($(cat "$LOG" 2>/dev/null | wc -l) >= $1)); }
diff_has() { grep -qF -- "$1" "$LOG.diff" 2>/dev/null; }
diff_lacks() { [[ -s "$LOG.diff" ]] && ! diff_has "$1"; }

# --- The diff -------------------------------------------------------------

fresh_repo
echo 'pub fn edited() {}' >"$REPO/$APP/src/lib.rs"
echo 'pub fn untracked() {}' >"$REPO/$APP/src/new.rs"
echo 'staged' >"$REPO/docs/page.md"
git -C "$REPO" add docs/page.md
before="$(git -C "$REPO" status --porcelain)"
mutants 0 no api_one
expect "a clean run exits 0 after one run" exited_after 0 1
expect "an edited file is in the diff" diff_has '+pub fn edited'
expect "an untracked file is in the diff" diff_has '+pub fn untracked'
expect "paths are relative to backend/" diff_has '+++ b/crates/netroll-app/src/new.rs'
expect "files outside backend/ are not in the diff" diff_lacks 'page.md'
expect "the index and the tree are left alone" \
    test "$before" == "$(git -C "$REPO" status --porcelain)"

git -C "$REPO" config diff.noprefix true
rm -f "$LOG"
mutants 0 no api_one
expect "a noprefix setting does not change the paths" \
    diff_has '+++ b/crates/netroll-app/src/new.rs'

# --- What is built ----------------------------------------------------------

fresh_repo
echo 'pub fn edited() {}' >"$REPO/$ADAPTERS/src/lib.rs"
mutants 0 no api_one pg_two
expect "each named test file is a build argument" command_has 1 '-C=--test=api_one'
expect "every named test file is" command_has 1 '-C=--test=pg_two'
expect "the unit tests are too" command_has 1 '-C=--lib'
expect "a test's own crate is built, not only the mutated one" \
    command_has 1 '-C=--package=netroll-app'
expect "so is a second test's crate" command_has 1 '-C=--package=netroll-adapters'

# --- The recheck --------------------------------------------------------------

mutants_case() {
    fresh_repo
    echo 'pub fn edited() {}' >"$REPO/$APP/src/lib.rs"
    mutants "$1" "$2" api_one
}

mutants_case '2 0' 'yes no'
expect "a missed mutant the full suite catches exits 0" exited_after 0 2
expect "the recheck reruns only what was not caught" command_has 2 '--iterate'
# As a build argument, so the unmutated run covers the workspace too: cargo-mutants sets its
# timeout from that run, and one crate's tests give a limit the whole suite outlasts.
expect "the recheck and its baseline cover the workspace" command_has 2 '-C=--workspace'
expect "the recheck is not narrowed to a test file" command_lacks 2 '--test='
expect "the recheck is not narrowed to unit tests" command_lacks 2 '--lib'
expect "the first run does not skip mutants" command_lacks 1 '--iterate'

mutants_case '2 2' 'yes yes'
expect "a mutant the full suite misses too exits 2" exited_after 2 2

mutants_case '3 0' 'yes no'
expect "a miss beside a timeout is rechecked" exited_after 0 2

mutants_case '3 0' 'no no'
expect "a timeout alone keeps its status" exited_after 3 1

mutants_case '4 0' 'no no'
expect "a red baseline keeps its status" exited_after 4 1

# A run that dies early must not be judged by the missed list an older run left.
fresh_repo
echo 'pub fn edited() {}' >"$REPO/$APP/src/lib.rs"
mkdir -p "$REPO/backend/target/mutants/mutants.out"
echo stale >"$REPO/backend/target/mutants/mutants.out/missed.txt"
sed -i 's/^mkdir -p backend.*/exit 1/' "$REPO/scripts/dev-cargo.sh"
mutants '1 0' 'no no' api_one
expect "a run that never started is not rechecked" exited_after 1 1

# --- Refusals: a run that would prove nothing ---------------------------------

fresh_repo
mutants 0 no api_one
expect "no backend change is refused" exited_after 1 0

fresh_repo
echo 'pub fn edited() {}' >"$REPO/$APP/src/lib.rs"
mutants 0 no
expect "no test file is refused" exited_after 1 0
mutants 0 no api_on
expect "an unknown test file is refused" exited_after 1 0
mutants 0 no --since no-such-ref api_one
expect "an unknown starting point is refused" exited_after 1 0

# --- Starting points --------------------------------------------------------

fresh_repo
echo 'pub fn first() {}' >"$REPO/$APP/src/first.rs"
mutants 0 no --snapshot
snapshot="$(cat "$OUT")"
expect "a snapshot runs nothing" exited_after 0 0
echo 'pub fn second() {}' >"$REPO/$APP/src/second.rs"
mutants 0 no --since "$snapshot" api_one
expect "work after the snapshot is in the diff" diff_has '+pub fn second'
expect "work before the snapshot is not" diff_lacks 'pub fn first'

git -C "$REPO" add -A
git -C "$REPO" -c user.name=t -c user.email=t@example.com commit -qm work
rm -f "$LOG"
mutants 0 no --since HEAD~1 api_one
expect "committed work is in the diff from an older commit" diff_has '+pub fn first'

if ((failures > 0)); then
    echo "test-mutants: $failures case(s) misbehaved" >&2
    exit 1
fi
echo "test-mutants: every case behaved"
