#!/usr/bin/env bash
# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# Runs the real-stack smoke test locally, as CI's deploy-smoke job does: the release image against a
# throwaway Postgres and Mailpit, driven by frontend/e2e-smoke/ in the pinned Playwright container.
#
# Usage: scripts/smoke.sh [--image <ref>]
#   Builds Containerfile from the working tree as localhost/netroll:smoke, or takes <ref> as it is.
#   Exit status: the spec's own, which is 1 when it is red; 1 also = the stack could not be started
#   (a "smoke:" line says why), podman's own = the build failed or a container could not start,
#   124 = the build or the spec ran out of time, 2 = usage error, 128+n = signal n.
#
# Every container is removed on every exit, with its volume. What stays: the built image, whose
# layers the next build starts from, and after a red spec its trace in
# frontend/test-results/smoke/ (gitignored).
set -euo pipefail

REPO="$(git rev-parse --show-toplevel)"
readonly LABEL="netroll.run=smoke-$$"
readonly APP="netroll-smoke-$$"
readonly BUILD_SECONDS=3600
readonly SPEC_SECONDS=300

usage() {
    echo "usage: scripts/smoke.sh [--image <ref>]" >&2
    exit 2
}

image=""
case $# in
    0) ;;
    2) [[ "$1" == --image && -n "$2" ]] || usage; image="$2" ;;
    *) usage ;;
esac

# Read, not repeated: the convention tests hold these lines equal to the other carriers and to the
# lockfile, and a copy here would drift unseen.
pin() { # file, variable
    local value
    value="$(sed -n "s/^readonly $2=\"\(.*\)\"\$/\1/p" "$REPO/$1")"
    [[ -n "$value" ]] || { echo "smoke: no $2 in $1" >&2; exit 1; }
    echo "$value"
}
POSTGRES_IMAGE="$(pin scripts/dev-cargo.sh TEST_POSTGRES_IMAGE)"
MAILPIT_IMAGE="$(pin scripts/docs-capture/run.sh MAILPIT_IMAGE)"
PLAYWRIGHT_IMAGE="$(pin scripts/docs-capture/run.sh PLAYWRIGHT_IMAGE)"

# Checked first: the readiness probes hide their errors, and without ss every port looks free.
for tool in podman curl jq ss setsid; do
    command -v "$tool" >/dev/null || { echo "smoke: $tool is not installed" >&2; exit 1; }
done
[[ -d "$REPO/frontend/node_modules/@playwright/test" ]] ||
    { echo "smoke: no Playwright in frontend/node_modules; run npm ci in frontend/" >&2; exit 1; }

WORK="$(mktemp -d)"
app_pid=""
step_pid=""

cleanup() {
    local status=$?
    # A second Ctrl-C must not cut this short.
    trap '' INT TERM HUP
    # It may have ended already; that is the outcome wanted.
    [[ -z "$step_pid" ]] || kill -TERM "$step_pid" 2>/dev/null || true
    # -v: the Postgres image declares a volume, which would otherwise outlive its container.
    # In a session of its own: podman sets its own signal handlers, and a terminal signals the group.
    if setsid -w podman rm -f -v -t 0 --filter "label=$LABEL" >/dev/null; then
        [[ -z "$app_pid" ]] || wait "$app_pid" 2>/dev/null || true
    else
        # No wait: the app may still be running, and signals are ignored by now.
        echo "smoke: could not remove containers labelled $LABEL" >&2
    fi
    if [[ $status -ne 0 && -s "$WORK/app.log" ]]; then
        echo "smoke: failed (exit $status); the app's log:" >&2
        tail -n 100 "$WORK/app.log" >&2
    fi
    rm -rf "$WORK"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

# In the background and waited for: bash holds a trap back until a foreground command ends, so a
# signal to this script alone would otherwise wait out a whole build.
run_step() { # seconds, command...
    local status=0
    timeout "$@" &
    step_pid=$!
    wait "$step_pid" || status=$?
    step_pid=""
    return "$status"
}

wait_until() { # what, seconds, command...
    local what="$1" deadline=$((SECONDS + $2))
    shift 2
    until "$@" >/dev/null 2>&1; do
        if ((SECONDS >= deadline)) || { [[ -n "$app_pid" ]] && ! kill -0 "$app_pid" 2>/dev/null; }; then
            echo "smoke: $what never became ready" >&2
            exit 1
        fi
        sleep 0.5
    done
}

host_port() { # container, port
    local port
    port="$(podman port "$1" "$2/tcp")"
    echo "${port##*:}"
}

# From a start of its own, below the range the kernel hands out: podman holds no port for a container
# on the host's network, so two runs that both began at one number could both take it.
free_port() {
    local first=$((20000 + $$ % 10000)) port
    for ((port = first; port < first + 100; port++)); do
        if ! ss -ltnH "sport = :$port" | grep -q .; then
            echo "$port"
            return
        fi
    done
    echo "smoke: no free port from $first" >&2
    exit 1
}

# The body, not the status: the page shell answers an unmatched path with 200.
app_healthy() { curl -fsS "http://localhost:$port/healthz" | jq -e '.status == "ok"'; }

if [[ -z "$image" ]]; then
    image="localhost/netroll:smoke"
    echo "smoke: building $image (minutes when the layers are cold)"
    run_step "$BUILD_SECONDS" podman build -q --pull=newer -f "$REPO/Containerfile" -t "$image" "$REPO" >/dev/null
fi

echo "smoke: starting Postgres, Mailpit and $image"
pg="$(podman run -d --rm --label "$LABEL" -p 127.0.0.1::5432 -e POSTGRES_PASSWORD=postgres "$POSTGRES_IMAGE")"
mail="$(podman run -d --rm --label "$LABEL" -p 127.0.0.1::1025 -p 127.0.0.1::8025 "$MAILPIT_IMAGE")"
# Over TCP: the image's init phase answers on its unix socket before the real server is up.
wait_until "Postgres" 60 podman exec "$pg" pg_isready -q -h 127.0.0.1 -U postgres
pg_port="$(host_port "$pg" 5432)"
smtp_port="$(host_port "$mail" 1025)"
mail_url="http://localhost:$(host_port "$mail" 8025)"
wait_until "Mailpit" 30 curl -fsS "$mail_url/readyz"

# localhost, never 127.0.0.1: the mailed link and the socket's origin check use PUBLIC_BASE_URL, so
# the browser's origin must be that exact string.
port="$(free_port)"
# Attached, so the log outlives a container that dies at boot.
podman run --rm --label "$LABEL" --name "$APP" --network host \
    -e PORT="$port" -e PUBLIC_BASE_URL="http://localhost:$port" \
    -e DATABASE_URL="postgres://postgres:postgres@localhost:$pg_port/postgres" \
    -e SMTP_HOST=localhost -e SMTP_PORT="$smtp_port" -e MAIL_FROM=no-reply@netroll.invalid \
    "$image" >"$WORK/app.log" 2>&1 &
app_pid=$!
wait_until "$image" 120 app_healthy

echo "smoke: running the spec against http://localhost:$port"
mkdir -p "$REPO/frontend/test-results"
status=0
run_step "$SPEC_SECONDS" podman run --rm --init --label "$LABEL" \
    --network host --userns keep-id --security-opt label=disable \
    -v "$REPO/frontend":/w:ro -v "$REPO/frontend/test-results":/w/test-results -w /w \
    -e HOME=/tmp -e npm_config_update_notifier=false \
    -e SMOKE_BASE_URL="http://localhost:$port" -e SMOKE_MAILPIT_URL="$mail_url" \
    "$PLAYWRIGHT_IMAGE" npm run test:smoke || status=$?

podman stop -t 10 "$APP" >/dev/null || echo "smoke: the app was already gone" >&2
exit "$status"
