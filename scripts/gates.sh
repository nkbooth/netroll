#!/usr/bin/env bash
# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# Runs the gates a change must pass before CI: the static ones together, then npm test alone, then
# cargo test alone. Every gate runs even when an earlier one is red.
#
#   scripts/gates.sh
#       Prints one `<gate> EXIT=<status>` line per gate, in a fixed order, so a gate that ended
#       early waits for those before it. Then names the red ones with their logs.
#       GATES_TIME_LIMIT is the seconds one gate may take before it counts as red (default 1800).
#
# Exit status: 0 = every gate green, 1 = at least one red or the run could not be set up,
# 2 = refused to start (a bad time limit, or another run in this checkout), 128+n = stopped by
# signal n.
#
# CI also runs what this leaves out: gitleaks, commitlint on the commits and the pull request
# title, check-structure.sh over each pushed commit, the dependency audits,
# `cargo sqlx prepare --check`, the mail regeneration, the link check on the built docs, the
# end-to-end tests with a mocked server, the compose files, the smoke test of the release image
# (scripts/smoke.sh runs its browser test), the coverage report and the SBOM freshness checks.
#
# No `set -e`: a red gate must not stop the ones after it.
set -uo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.." || exit 1

# Under target/: gitignored.
readonly LOGS=backend/target/gates
readonly TIME_LIMIT="${GATES_TIME_LIMIT:-1800}"
readonly CONTAINER_LABEL="netroll.run=gates-$$"
readonly DOCS_IMAGE="docker.io/squidfunk/mkdocs-material@sha256:51b87149d227691486b5f08993d28c65ca7e4990010664b697265b8e6fcd5287"
# Those ci.yml runs; test-dev-cargo.sh is not among them, because it needs the devcontainer image.
readonly SELF_TESTS=(test-lint-gates test-gates test-github-settings test-license-notices
    test-mutants test-resume-check)

index=""
declare -A pids=()
red=()

# By label: a client killed at its time limit leaves its container running.
clean_up() {
    podman rm -f -t 0 --filter "label=$CONTAINER_LABEL" >/dev/null
    rm -rf "$index"
}

# What a killed gate started. `timeout` leads a process group of its own, and GNU's KILL reaches all
# of it, but the one Ubuntu ships since 26.04 kills only the gate and leaves its children running.
kill_leftovers() {
    local pid
    for pid in "$@"; do kill -s KILL -- "-$pid" 2>/dev/null; done
}

# TERM whatever the signal was: a job a script starts in the background ignores SIGINT.
stop_gates() {
    local running
    running="$(jobs -p)"
    # Unquoted: one argument per pid. One may have ended since it was listed.
    [[ -z "$running" ]] || kill -s TERM $running 2>/dev/null
    wait
    # shellcheck disable=SC2086 # as above
    kill_leftovers $running
    exit "$1"
}

trap clean_up EXIT
trap 'stop_gates 130' INT
trap 'stop_gates 143' TERM
trap 'stop_gates 129' HUP

# start <gate> <directory> [VAR=value] <command...>
start() {
    local gate="$1" directory="$2"
    shift 2
    timeout -k 60 "$TIME_LIMIT" env -C "$directory" "$@" >"$LOGS/$gate.log" 2>&1 &
    pids[$gate]=$!
}

finish() {
    local gate status
    for gate in "$@"; do
        status=0
        wait "${pids[$gate]}" || status=$?
        ((status != 137)) || kill_leftovers "${pids[$gate]}"
        echo "$gate EXIT=$status" | tee -a "$LOGS/$gate.log"
        ((status == 0)) || red+=("$gate")
    done
}

# `timeout` reads 0 as no limit at all.
if [[ ! "$TIME_LIMIT" =~ ^[1-9][0-9]*$ ]]; then
    echo "gates: GATES_TIME_LIMIT must be a positive whole number of seconds" >&2
    exit 2
fi

# Beside the logs, not among them: they are cleared below. The gates inherit the lock, so a suite
# that outlives a killed run still holds the next one off.
mkdir -p backend/target || exit 1
exec 9>backend/target/gates.lock || exit 1
if ! flock -n 9; then
    echo "gates: another run in this checkout has not ended" >&2
    exit 2
fi

# An earlier run's log must not be read as this one's.
rm -rf "$LOGS"
mkdir -p "$LOGS" || exit 1

# Three checks see only the files git tracks. They get a copy of the index with every new file
# added, so the caller's staging is untouched; the self-tests must not inherit it, or their
# throwaway repositories would use it, nor one the caller exported, as a git hook does.
index="$(mktemp)" &&
    cp "$(git rev-parse --git-path index)" "$index" &&
    GIT_INDEX_FILE="$index" git add -A || {
    echo "gates: could not list the working tree" >&2
    exit 1
}
unset GIT_INDEX_FILE GIT_DIR GIT_WORK_TREE

start cargo-fmt . scripts/dev-cargo.sh "cargo fmt --all -- --check"
start npm-build frontend npm run build
start oxlint frontend npx --no-install oxlint
start check-structure . GIT_INDEX_FILE="$index" scripts/check-structure.sh
start lint-comments . GIT_INDEX_FILE="$index" scripts/lint-comments.sh
start license-notices . GIT_INDEX_FILE="$index" scripts/license-notices.sh check
start check-env-docs . scripts/check-env-docs.sh
start mkdocs . podman run --rm --label "$CONTAINER_LABEL" --security-opt label=disable \
    -v "$PWD":/docs:ro "$DOCS_IMAGE" build --strict --site-dir /tmp/site
for self_test in "${SELF_TESTS[@]}"; do
    start "$self_test" . "scripts/$self_test.sh"
done
# After fmt, not beside it: each dev-cargo container relabels the checkout for itself, so where
# SELinux is enforced a second one takes the files away from the first.
finish cargo-fmt
start cargo-clippy . scripts/dev-cargo.sh \
    "cargo clippy --workspace --all-targets --locked -- -D warnings"
finish cargo-clippy npm-build oxlint check-structure lint-comments license-notices check-env-docs \
    mkdocs "${SELF_TESTS[@]}"

# Each test suite alone: two at once starve each other into false reds.
start npm-test frontend npm test
finish npm-test
start cargo-test . scripts/dev-cargo.sh "cargo test --workspace --locked --no-fail-fast"
finish cargo-test

if ((${#red[@]} > 0)); then
    echo "gates: ${#red[@]} red"
    for gate in "${red[@]}"; do echo "  $gate: $LOGS/$gate.log"; done
    exit 1
fi
echo "gates: every gate green"
