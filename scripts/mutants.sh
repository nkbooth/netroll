#!/usr/bin/env bash
# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# Mutation-tests the backend lines a change touched, against the test files that cover them, then
# reruns whatever they missed against the whole workspace.
#
#   scripts/mutants.sh [--since <commit or snapshot>] <test-file>...
#       e.g. scripts/mutants.sh api_avatar pg_accounts
#       The change is the working tree, new files included, against HEAD or --since. Test files
#       are named without path or extension; the unit tests always run.
#   scripts/mutants.sh --snapshot
#       Prints an id for the tree as it stands, for a later --since: take one before a round of
#       fixes and only the fixes are mutated.
#
# Exit status: cargo-mutants' own (0 = all caught, 2 = missed, 3 = timed out, 4 = the tests fail
# unmutated), or 1 when there is nothing to run.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

# Under target/: gitignored, and inside the mount dev-cargo.sh gives the container.
readonly WORK=backend/target/mutants
readonly MISSED="$WORK/mutants.out/missed.txt"
# Two is the fastest measured on a 4-core laptop; four was slower, each job building its own copy.
readonly JOBS=2

refuse() {
    echo "mutants: $1" >&2
    exit 1
}

# The working tree as a git tree, untracked files included. A copy of the index, so the caller's
# staging is untouched.
snapshot_tree() {
    local index
    index="$(mktemp)"
    cp "$(git rev-parse --git-path index)" "$index"
    GIT_INDEX_FILE="$index" git add -A
    GIT_INDEX_FILE="$index" git write-tree
    rm -f "$index"
}

# The crate directory name, which here is also the package name, that owns a test file.
package_of() {
    local matches=(backend/crates/*/tests/"$1".rs)
    [[ -f "${matches[0]}" ]] || return 1
    basename "$(dirname "$(dirname "${matches[0]}")")"
}

run_mutants() {
    # Line tables only: every mutant relinks each test binary, and full debug info doubles that.
    scripts/dev-cargo.sh "export CARGO_PROFILE_DEV_DEBUG=line-tables-only; cargo mutants -j $JOBS --in-diff target/mutants/change.diff --output target/mutants $1 -- --max-fail 1:immediate"
}

since=HEAD
case "${1:-}" in
    --snapshot)
        snapshot_tree
        exit 0
        ;;
    --since)
        since="${2:-}"
        shift 2 || refuse "--since needs a commit or a snapshot id"
        ;;
esac
(($# > 0)) || refuse "name the test files that cover the change, e.g. scripts/mutants.sh api_avatar"
git rev-parse --verify --quiet "$since^{tree}" >/dev/null || refuse "'$since' is not a commit or a snapshot id"

# As arguments to every cargo call, not after `--`: those narrow only the test step, and each
# mutant would still build every test binary in its package. The owning package is named because
# cargo-mutants passes only the mutated one, which may not hold the test.
scope="-C=--lib"
for test in "$@"; do
    package="$(package_of "$test")" || refuse "no test file backend/crates/*/tests/$test.rs"
    scope+=" -C=--package=$package -C=--test=$test"
done

mkdir -p "$WORK"
now="$(snapshot_tree)"
git diff --no-ext-diff --src-prefix=a/ --dst-prefix=b/ --relative=backend "$since" "$now" \
    -- 'backend/crates/*/src/*.rs' >"$WORK/change.diff"
[[ -s "$WORK/change.diff" ]] || refuse "no backend source differs from $since"

status=0
run_mutants "$scope" || status=$?
# Only after 2 or 3: a run that died before testing leaves the previous run's list in place.
if [[ "$status" == [23] && -s "$MISSED" ]]; then
    echo "mutants: rechecking $(wc -l <"$MISSED") missed mutant(s) against the whole workspace" >&2
    status=0
    # Not --test-workspace, which leaves the unmutated run on the mutated crate alone: the timeout
    # comes from that run, and the whole suite outlasts one crate's.
    run_mutants "--iterate -C=--workspace" || status=$?
fi
exit "$status"
