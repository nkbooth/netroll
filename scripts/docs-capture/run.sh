#!/usr/bin/env bash
# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# Regenerates docs screenshots: builds frontend/dist, starts a throwaway Postgres, Mailpit and the
# backend serving that build, seeds it through the API, then runs each named capture in the pinned
# Playwright container. Everything it starts is removed on every exit path.
#
# Usage: scripts/docs-capture/run.sh [--out <dir>] <capture>...
#   <capture>  a file under scripts/docs-capture/captures/, without .ts (e.g. configure-delivery)
#   --out      where the PNGs go; default docs/assets/screenshots (review them with git diff)
#   A capture marked `// docs-capture: review-evidence` runs alone, with an --out of its own.
#   exit 0 = every capture ran, 1 = a step failed, 2 = usage error
# Never alongside a backend test run: `cargo run` waits on the same target-directory lock.
set -euo pipefail

REPO="$(git rev-parse --show-toplevel)"
TOOL="$REPO/scripts/docs-capture"
OUT="$REPO/docs/assets/screenshots"
PORT="${CAPTURE_PORT:-3100}"
readonly PLAYWRIGHT_IMAGE="mcr.microsoft.com/playwright:v1.61.1-noble@sha256:5b8f294aff9041b7191c34a4bab3ac270157a28774d4b0660e9743297b697e48"
readonly MAILPIT_IMAGE="docker.io/axllent/mailpit:v1.35.1@sha256:1f1a10999bb1ff72519f4d2693b1e08d878dd90f3beeb6abb5ecf1889f960721"
readonly LABEL="netroll.run=docs-capture-$$"
readonly BACKEND_READY_SECONDS="${CAPTURE_BACKEND_READY_SECONDS:-1800}"
readonly NODE_STEP_SECONDS=900

usage() {
    sed -n '8,13p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2
    exit 2
}

captures=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --out) [[ $# -ge 2 ]] || usage; OUT="$(realpath -m "$2")"; shift 2 ;;
        -h|--help) usage ;;
        -*) usage ;;
        *) captures+=("$1"); shift ;;
    esac
done
[[ ${#captures[@]} -gt 0 ]] || usage
for capture in "${captures[@]}"; do
    [[ -f "$TOOL/captures/$capture.ts" ]] || { echo "docs-capture: no capture '$capture'" >&2; exit 2; }
done

# Review evidence would land among the docs' screenshots, and it writes to the one seed a run
# shares, so it runs alone and never into the default directory.
for capture in "${captures[@]}"; do
    if grep -qxF -- '// docs-capture: review-evidence' "$TOOL/captures/$capture.ts"; then
        [[ ${#captures[@]} -eq 1 && "$OUT" != "$REPO/docs/assets/screenshots" ]] || usage
    fi
done

# One Postgres pin for every throwaway server: dev-cargo.sh's line is the one the convention test
# holds equal to production, so reading it here adds no second carrier to keep in step.
POSTGRES_IMAGE="$(sed -n 's/^readonly TEST_POSTGRES_IMAGE="\(.*\)"$/\1/p' "$REPO/scripts/dev-cargo.sh")"
[[ -n "$POSTGRES_IMAGE" ]] || { echo "docs-capture: no TEST_POSTGRES_IMAGE in dev-cargo.sh" >&2; exit 1; }

# The container's browser build must be the one the pinned package expects, or launch fails.
installed="$(sed -n 's/^  "version": "\(.*\)",$/\1/p' "$REPO/frontend/node_modules/playwright/package.json" 2>/dev/null || true)"
if [[ "$PLAYWRIGHT_IMAGE" != *":v$installed-"* ]]; then
    echo "docs-capture: frontend has playwright '${installed:-none}', image is $PLAYWRIGHT_IMAGE; run npm ci in frontend/ or move the pin" >&2
    exit 1
fi
if ss -ltnH "sport = :$PORT" | grep -q .; then
    echo "docs-capture: port $PORT is taken; set CAPTURE_PORT" >&2
    exit 1
fi

WORK="$(mktemp -d)"
mkdir -p "$OUT"
backend_pid=""

cleanup() {
    local status=$?
    # -v: the Postgres image declares a volume, which would otherwise outlive its container.
    podman rm -f -v -t 0 --filter "label=$LABEL" >/dev/null 2>&1 || echo "docs-capture: could not remove containers labelled $LABEL" >&2
    if [[ -n "$backend_pid" ]]; then
        # dev-cargo.sh's own trap stops the cargo container and its test server on TERM.
        kill -TERM "$backend_pid" 2>/dev/null || true
        wait "$backend_pid" 2>/dev/null || true
    fi
    if [[ $status -ne 0 && -f "$WORK/backend.log" ]]; then
        echo "docs-capture: failed (exit $status); backend log tail:" >&2
        tail -n 40 "$WORK/backend.log" >&2
    fi
    # The work directory holds live session cookies for the throwaway accounts.
    rm -rf "$WORK"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

wait_until() {
    local what="$1" seconds="$2"
    shift 2
    local deadline=$((SECONDS + seconds))
    until "$@" >/dev/null 2>&1; do
        if ((SECONDS >= deadline)); then
            echo "docs-capture: $what not ready after ${seconds}s" >&2
            exit 1
        fi
        sleep 1
    done
}

host_port() {
    local port
    port="$(podman port "$1" "$2/tcp")"
    echo "${port##*:}"
}

wait_for_backend() {
    local deadline=$((SECONDS + BACKEND_READY_SECONDS))
    until curl -fsS "http://localhost:$PORT/healthz" >/dev/null 2>&1; do
        if ! kill -0 "$backend_pid" 2>/dev/null; then
            echo "docs-capture: the backend exited before it was healthy" >&2
            exit 1
        fi
        if ((SECONDS >= deadline)); then
            echo "docs-capture: the backend not healthy after ${BACKEND_READY_SECONDS}s" >&2
            exit 1
        fi
        sleep 2
    done
}

run_node() {
    timeout "$NODE_STEP_SECONDS" podman run --rm --label "$LABEL" \
        --network host --userns keep-id --security-opt label=disable \
        -v "$TOOL":/w/tool:ro \
        -v "$REPO/frontend/node_modules":/w/node_modules:ro \
        -v "$WORK":/w/work -v "$OUT":/w/out \
        -e CAPTURE_BASE_URL="http://localhost:$PORT" \
        -e CAPTURE_MAILPIT_URL="http://localhost:$mail_web" \
        -w /w/tool "$PLAYWRIGHT_IMAGE" node "$1"
}

echo "docs-capture: building frontend/dist"
(cd "$REPO/frontend" && npm run build >"$WORK/frontend-build.log" 2>&1) || {
    cat "$WORK/frontend-build.log" >&2
    exit 1
}

echo "docs-capture: starting Postgres and Mailpit"
pg="$(podman run -d --rm --label "$LABEL" -p 127.0.0.1::5432 \
    -e POSTGRES_PASSWORD=postgres -e POSTGRES_HOST_AUTH_METHOD=trust "$POSTGRES_IMAGE")"
mail="$(podman run -d --rm --label "$LABEL" -p 127.0.0.1::1025 -p 127.0.0.1::8025 "$MAILPIT_IMAGE")"
# Over TCP: the image's init phase answers on its unix socket before the real server is up.
wait_until "Postgres" 60 podman exec "$pg" pg_isready -q -h 127.0.0.1 -U postgres
pg_port="$(host_port "$pg" 5432)"
mail_smtp="$(host_port "$mail" 1025)"
mail_web="$(host_port "$mail" 8025)"

echo "docs-capture: starting the backend on :$PORT (the first build takes minutes)"
"$REPO/scripts/dev-cargo.sh" "set -a; . ../.env.template; set +a
export DATABASE_URL=postgres://postgres@127.0.0.1:$pg_port/postgres
export SMTP_HOST=localhost SMTP_PORT=$mail_smtp
export PORT=$PORT PUBLIC_BASE_URL=http://localhost:$PORT STATIC_DIR=../frontend/dist
export AVATAR_DIR=/tmp/docs-capture-avatars
# Made in the container for this one run: without a key the app refuses to store QRZ credentials.
KEK=\$(openssl rand -base64 32)
export KEK
cargo run --locked" >"$WORK/backend.log" 2>&1 &
backend_pid=$!
wait_for_backend

echo "docs-capture: seeding"
run_node seed.ts
for capture in "${captures[@]}"; do
    echo "docs-capture: capturing $capture"
    run_node "captures/$capture.ts"
done
echo "docs-capture: done; PNGs in $OUT"
