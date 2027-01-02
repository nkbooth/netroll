#!/usr/bin/env bash
# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# One-shot podman runner for backend cargo commands.
#
# Why a one-shot container and not `devpod ssh`: the integration tests need a
# Postgres, and this script owns one per invocation. It starts a throwaway
# server on a free loopback port, waits until it accepts connections, then runs
# the argument as a shell command in the devcontainer image, with the working
# directory at backend/, sqlx offline, NETROLL_TEST_DATABASE_URL naming the
# server and NETROLL_REPO_ROOT naming the checkout. The server is removed on
# every exit, a red command and an interrupt included; both containers carry a
# netroll.dev-cargo label so a leak is findable. scripts/test-dev-cargo.sh
# proves each exit path.
#
# Usage: scripts/dev-cargo.sh "<command>"
#   e.g. scripts/dev-cargo.sh "cargo test -p netroll-app --test api_discovery --locked"
#
# Image: DEV_CARGO_IMAGE if set, otherwise the newest devpod image built for
# this checkout. Devpod names images `localhost/vsc-<folder>-<hash>`, so a
# clone called `netroll` produces `vsc-netroll-…`; the prefix is derived from
# the checkout's directory name so the script works under any clone name.
set -euo pipefail

# `bash -lc ""` exits 0, so a lost argument would report a passing test run that
# executed nothing. Refuse instead — a green that proves nothing is worse here
# than a hard failure.
if [[ $# -lt 1 || -z "${1// /}" ]]; then
    echo "usage: $0 \"<command>\"" >&2
    echo "  e.g. $0 \"cargo test -p netroll-app --test api_discovery --locked\"" >&2
    exit 2
fi

REPO="$(git rev-parse --show-toplevel)"
NAME="$(basename "$REPO")"
WORKSPACE="/workspaces/$NAME"

IMAGE="${DEV_CARGO_IMAGE:-$(podman images --format '{{.Repository}}:{{.Tag}}' | grep "^localhost/vsc-$NAME-" | head -1 || true)}"
if [[ -z "$IMAGE" ]]; then
    echo "dev-cargo: no devcontainer image found for '$NAME'." >&2
    echo "Run 'devpod up .' once to build it, or set DEV_CARGO_IMAGE to an image name." >&2
    exit 1
fi
if [[ -n "${DEV_CARGO_IMAGE:-}" ]] && ! podman image exists "$IMAGE"; then
    echo "dev-cargo: DEV_CARGO_IMAGE='$IMAGE' is not a local image." >&2
    exit 1
fi

# The Debian image production runs, not alpine: collation is part of what the
# tests exercise. conventions_test_postgres_image.rs holds it equal to the
# deploy and CI carriers, and parses this one line.
readonly TEST_POSTGRES_IMAGE="docker.io/library/postgres:18.7@sha256:6ffe8a1f493d046f17c6ba72238347d9b9c63bf90d1dd385ecee394942eaf8bc"
readonly SERVER_LABEL="netroll.dev-cargo=$$"
readonly RUN_LABEL="netroll.dev-cargo-run=$$"
readonly READY_TIMEOUT_SECONDS=60

server_id=""
cargo_pid=""

# By label, not by the id `podman run -d` prints: a client interrupted after it
# created the container but before it printed leaves a server and no id.
# -v because the image declares a volume: without it each run leaves one behind,
# and every volume holds one of podman's 2048 locks until no container can start.
remove_server() {
    if ! podman rm -f -v -t 0 --filter "label=$SERVER_LABEL" >/dev/null; then
        echo "dev-cargo: could not remove test Postgres (label $SERVER_LABEL)." >&2
    fi
}

# Forwarded rather than left to the terminal: a `kill` aimed at this script
# alone would otherwise leave the cargo container running after the trap.
stop_cargo() {
    if [[ -n "$cargo_pid" ]]; then
        # Any of these may find cargo already gone; that is the outcome wanted.
        kill -s "$1" "$cargo_pid" 2>/dev/null || true
        # The signal alone does not end every command: a shell waiting on a
        # child defers SIGINT until the child exits, then carries on.
        podman stop -t 10 --filter "label=$RUN_LABEL" >/dev/null 2>&1 || true
        wait "$cargo_pid" 2>/dev/null || true
    fi
}

trap remove_server EXIT
trap 'stop_cargo INT; exit 130' INT
trap 'stop_cargo TERM; exit 143' TERM
trap 'stop_cargo HUP; exit 129' HUP

# Durability off: the server dies with the run, so a crash-safe write buys
# nothing. Trust auth because a test's handle drops its database on the test's
# own runtime: a pool connection caught mid-way through a password exchange
# cannot answer DROP DATABASE's barrier, which then waits out the server's 60 s
# authentication_timeout. The default max_connections, 100, covers one parallel
# `cargo test` run, as CI relies on; it is short only for `cargo mutants -j`,
# which multiplies that run by its job count.
server_id="$(podman run -d --rm --label "$SERVER_LABEL" \
    -p 127.0.0.1::5432 \
    -e POSTGRES_PASSWORD=postgres -e POSTGRES_HOST_AUTH_METHOD=trust \
    "$TEST_POSTGRES_IMAGE" \
    -c fsync=off -c synchronous_commit=off -c full_page_writes=off \
    -c max_connections=500)"

# Over TCP on purpose: the image's init phase answers on its unix socket
# before the real server is up.
deadline=$((SECONDS + READY_TIMEOUT_SECONDS))
until podman exec "$server_id" pg_isready -q -h 127.0.0.1 -U postgres 2>/dev/null; do
    if [[ "$(podman inspect -f '{{.State.Running}}' "$server_id" 2>/dev/null)" != "true" ]]; then
        echo "dev-cargo: test Postgres exited before it was ready." >&2
        exit 1
    fi
    if ((SECONDS >= deadline)); then
        echo "dev-cargo: test Postgres not ready after ${READY_TIMEOUT_SECONDS}s." >&2
        exit 1
    fi
    sleep 0.5
done
port="$(podman port "$server_id" 5432/tcp)"
port="${port##*:}"

# :Z (a private SELinux relabel) rather than label=disable: the container
# WRITES target/ and .cargo-cache/ into this mount, and on an SELinux-
# enforcing host a private relabel is what permits that. The git hooks mount
# the repo read-only and use label=disable instead, for the reason their own
# comments give. --init so a forwarded signal reaches cargo, which as PID 1
# would ignore it.
podman run --rm --init --label "$RUN_LABEL" \
    --userns=keep-id --network host \
    -v "$REPO":"$WORKSPACE":Z \
    -e CARGO_HOME="$WORKSPACE/.cargo-cache" \
    -e SQLX_OFFLINE=true \
    -e NETROLL_TEST_DATABASE_URL="postgres://postgres:postgres@127.0.0.1:$port/postgres" \
    -e NETROLL_REPO_ROOT="$WORKSPACE" \
    -w "$WORKSPACE/backend" \
    --user dev \
    "$IMAGE" \
    bash -lc "$*" &
cargo_pid=$!
status=0
wait "$cargo_pid" || status=$?
cargo_pid=""
exit "$status"
