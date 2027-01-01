#!/usr/bin/env bash
# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# Self-test for scripts/dev-cargo.sh's lifecycle: on success, a red command, a
# signal mid-run, a Postgres that dies at start-up, one that never becomes ready
# and one whose id is lost, it must exit with the right status and leave neither
# its Postgres nor its cargo container behind. Runs on the host against local
# images, offline, in about a minute. Not in CI: the runner has no devcontainer
# image.
#
#   scripts/test-dev-cargo.sh    exit 0 = every case behaved, 1 = at least one did not
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SCRIPT="$ROOT/scripts/dev-cargo.sh"
# Resolved before any case puts a stand-in ahead of it on PATH.
REAL_PODMAN="$(command -v podman)"
WORK="$(mktemp -d)"
# Written by the command inside the container, read here: target/ is the
# gitignored part of the mount.
MARKER_DIR="$ROOT/backend/target/test-dev-cargo"
trap 'rm -rf "$WORK" "$MARKER_DIR"' EXIT
# A marker an interrupted earlier run left would let a case pass unstarted.
rm -rf "$MARKER_DIR"
mkdir -p "$MARKER_DIR" "$WORK/bin"
# The planted copies of dev-cargo.sh find the checkout from here.
cd "$ROOT"
failures=0

# The containers a wrapper left. Its labels carry its pid, so with a pid only
# its own are counted; without one, every dev-cargo container on the host is.
# Each label separately: podman ANDs repeated --filter label= flags.
leaked() {
    local own="${1:+=$1}" servers runs
    servers="$(podman ps -a --filter "label=netroll.dev-cargo$own" -q | wc -l)"
    runs="$(podman ps -a --filter "label=netroll.dev-cargo-run$own" -q | wc -l)"
    echo $((servers + runs))
}

fail() {
    echo "FAIL $1" >&2
    sed 's/^/     | /' "$WORK/out" >&2
    failures=$((failures + 1))
}

check() {
    local name="$1" expected="$2" actual="$3" pid="${4:-}"
    local left
    left="$(leaked "$pid")"
    if [[ "$actual" == "$expected" && "$left" == 0 ]]; then
        echo "ok   $name (exit $actual, 0 containers left)"
    else
        fail "$name: exit $actual (want $expected), $left container(s) left"
    fi
}

# Runs a wrapper to its end, leaving its exit status in $status and its pid in
# $wrapper_pid. In the background because that is what makes the pid known.
run_wrapper() {
    "$@" >"$WORK/out" 2>&1 &
    wrapper_pid=$!
    status=0
    wait "$wrapper_pid" || status=$?
}

# Starts dev-cargo on `command`, signals it once the command's marker exists,
# and leaves its exit status in $status and the seconds it took to stop in
# $stopped_after. Fails, and sends nothing, when the command never started: a
# signal before the cargo container exists proves a different path.
signal_mid_run() {
    local signal="$1" marker="$2" command="$3"
    local deadline sent
    # A background job of a non-interactive shell starts with SIGINT ignored,
    # and this script may itself have inherited an ignored SIGHUP; no trap can
    # undo either. A terminal's foreground job has neither.
    env --default-signal "$SCRIPT" "$command" >"$WORK/out" 2>&1 &
    wrapper_pid=$!
    deadline=$((SECONDS + 60))
    until [[ -e "$marker" ]] || ((SECONDS >= deadline)); do sleep 0.2; done
    if [[ ! -e "$marker" ]]; then
        wait "$wrapper_pid" || true
        fail "SIG$signal: the command never started"
        return 1
    fi
    sent=$SECONDS
    # It may have ended on its own; the status check below says so.
    kill -s "$signal" "$wrapper_pid" 2>/dev/null || true
    status=0
    wait "$wrapper_pid" || status=$?
    stopped_after=$((SECONDS - sent))
}

if [[ "$(leaked)" != 0 ]]; then
    echo "test-dev-cargo: containers labelled netroll.dev-cargo already exist; remove them first." >&2
    exit 1
fi

# The server must be reachable from the command, not merely started.
run_wrapper "$SCRIPT" \
    'port=${NETROLL_TEST_DATABASE_URL##*:}; port=${port%%/*}; exec 3<>/dev/tcp/127.0.0.1/$port && test -d "$NETROLL_REPO_ROOT/backend"'
check "success reaches the server" 0 "$status" "$wrapper_pid"

run_wrapper "$SCRIPT" 'exit 3'
check "a red command keeps its status" 3 "$status" "$wrapper_pid"

for signal in INT TERM; do
    signal_mid_run "$signal" "$MARKER_DIR/$signal" \
        "touch target/test-dev-cargo/$signal; sleep 120" || continue
    check "SIG$signal mid-run" "$((128 + $(kill -l "$signal")))" "$status" "$wrapper_pid"
done

# A command the shell cannot exec in its own place: the signal reaches a shell
# that is waiting on a child, and the run must stop all the same, not wait the
# command out.
for signal in INT TERM HUP; do
    signal_mid_run "$signal" "$MARKER_DIR/compound-$signal" \
        "touch target/test-dev-cargo/compound-$signal; sleep 20; touch target/test-dev-cargo/outlived-$signal" ||
        continue
    if [[ -e "$MARKER_DIR/outlived-$signal" ]] || ((stopped_after > 10)); then
        fail "SIG$signal did not stop a compound command (${stopped_after}s to exit)"
    fi
    check "SIG$signal mid-run, compound command" "$((128 + $(kill -l "$signal")))" "$status" \
        "$wrapper_pid"
done

# A server that dies at start-up must stop the run before the command does.
# The two planted copies run under `timeout`, whose pid is not the wrapper's,
# so their leak count is the host's.
sed 's/-c max_connections=\([0-9]*\))"/-c max_connections=\1 -c no_such_setting=1)"/' \
    "$SCRIPT" >"$WORK/dev-cargo-unready.sh"
if ! grep -q no_such_setting "$WORK/dev-cargo-unready.sh"; then
    fail "the unready plant did not apply; dev-cargo.sh's server line moved"
else
    run_wrapper timeout 60 bash "$WORK/dev-cargo-unready.sh" 'touch target/test-dev-cargo/ran'
    if [[ -e "$MARKER_DIR/ran" ]]; then
        fail "an unready server still ran the command"
    fi
    check "an unready server stops the run" 1 "$status"
fi

# A server that stays up but never accepts a connection must stop it too.
sed -e 's/^readonly READY_TIMEOUT_SECONDS=60$/readonly READY_TIMEOUT_SECONDS=2/' \
    -e 's/pg_isready -q -h 127.0.0.1 /pg_isready -q -h 127.0.0.1 -p 1 /' \
    "$SCRIPT" >"$WORK/dev-cargo-deaf.sh"
if ! grep -q 'READY_TIMEOUT_SECONDS=2$' "$WORK/dev-cargo-deaf.sh" ||
    ! grep -q 'pg_isready -q -h 127.0.0.1 -p 1 ' "$WORK/dev-cargo-deaf.sh"; then
    fail "the never-ready plant did not apply; dev-cargo.sh's readiness wait moved"
else
    run_wrapper timeout 60 bash "$WORK/dev-cargo-deaf.sh" 'touch target/test-dev-cargo/ran-deaf'
    if [[ -e "$MARKER_DIR/ran-deaf" ]]; then
        fail "a server that never became ready still ran the command"
    fi
    check "a server that never becomes ready stops the run" 1 "$status"
fi

# A podman client killed after it created the server but before it printed the
# id: the container exists and the wrapper never learns its id.
cat >"$WORK/bin/podman" <<SHIM
#!/usr/bin/env bash
if [[ "\${1:-}" == run && " \$* " == *" -d "* ]]; then
    "$REAL_PODMAN" "\$@" >/dev/null
    exit 1
fi
exec "$REAL_PODMAN" "\$@"
SHIM
chmod +x "$WORK/bin/podman"
PATH="$WORK/bin:$PATH" run_wrapper "$SCRIPT" 'touch target/test-dev-cargo/ran-idless'
if [[ -e "$MARKER_DIR/ran-idless" ]]; then
    fail "a server whose start failed still ran the command"
fi
check "a server whose id was lost is still removed" 1 "$status" "$wrapper_pid"

if ((failures > 0)); then
    echo "test-dev-cargo: $failures case(s) misbehaved" >&2
    exit 1
fi
echo "test-dev-cargo: every case behaved"
