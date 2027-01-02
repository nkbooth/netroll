#!/usr/bin/env bash
# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# The environment check for the first session after time away: disk, toolchains against CI, the
# dependency audits, an image boot to a healthy /healthz, and signed tree state. One ok/FAIL/note
# line per check; every check runs. scripts/test-resume-check.sh plants a failure in each check
# except the image boot, which needs a build. Usage: scripts/resume-check.sh [--skip-image]
#   exit 0 = no FAIL, 1 = at least one FAIL, 2 = usage error, 130 = interrupted
set -euo pipefail

# Every RESUME_* variable exists so a planted failure can reach a check without editing it; the
# defaults are the real environment.
REPO="${RESUME_REPO:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
MIN_FREE_GB="${RESUME_MIN_FREE_GB:-30}"
CI_YML="${RESUME_CI_YML:-$REPO/.github/workflows/ci.yml}"
TOOLCHAIN_TOML="${RESUME_TOOLCHAIN_TOML:-$REPO/backend/rust-toolchain.toml}"
DEV_CARGO="${RESUME_DEV_CARGO:-$REPO/scripts/dev-cargo.sh}"
NPM="${RESUME_NPM:-npm}"
NODE="${RESUME_NODE:-node}"
CONTAINERFILE="${RESUME_CONTAINERFILE:-$REPO/Containerfile}"
HEALTH_PATH="${RESUME_HEALTH_PATH:-/healthz}"
HEALTH_TRIES="${RESUME_HEALTH_TRIES:-60}"
POSTGRES_IMAGE="${RESUME_POSTGRES_IMAGE:-docker.io/library/postgres:18.7@sha256:6ffe8a1f493d046f17c6ba72238347d9b9c63bf90d1dd385ecee394942eaf8bc}"

skip_image=false
case "${1:-}" in
    "") ;;
    --skip-image) skip_image=true ;;
    *) echo "usage: $0 [--skip-image]" >&2; exit 2 ;;
esac
[[ $# -le 1 ]] || { echo "usage: $0 [--skip-image]" >&2; exit 2; }
[[ "$MIN_FREE_GB" =~ ^[0-9]+$ ]] || { echo "RESUME_MIN_FREE_GB must be a whole number" >&2; exit 2; }
# Base ten said aloud: arithmetic reads a leading zero as octal.
MIN_FREE_GB=$((10#$MIN_FREE_GB))
[[ "$HEALTH_TRIES" =~ ^[1-9][0-9]*$ ]] || { echo "RESUME_HEALTH_TRIES must be a whole number above zero" >&2; exit 2; }
# dev-cargo.sh works on the repository of the directory it is called from.
cd "$REPO" || { echo "cannot enter $REPO" >&2; exit 2; }

failures=0
POD="resume-check-$$"
DB_CONTAINER="resume-check-pg-$$"
APP_CONTAINER="resume-check-app-$$"
APP_PORT_IN_POD=3200
containers_started=false
cleanup() {
    [[ "$containers_started" == true ]] || return 0
    podman pod rm -f "$POD" >/dev/null 2>&1 || true
}
# The throwaway containers go on every way out, an interrupt mid-boot included.
trap cleanup EXIT
trap 'exit 130' INT TERM

ok() { printf 'ok    %s\n' "$*"; }
note() { printf 'note  %s\n' "$*"; }
fail() { printf 'FAIL  %s\n' "$*"; failures=$((failures + 1)); }

# Every distinct value ci.yml gives a key, one per line: two different pins are drift inside CI
# itself. A value in any other spelling than a bare or double-quoted version is kept as written,
# so a pin this cannot read fails the caller's version test instead of going unseen.
ci_value() {
    local key="$1"
    sed -nE "s/^[[:space:]-]*${key}:[[:space:]]*(.*)$/\1/p" "$CI_YML" \
        | sed -E "s/[[:space:]]+#.*$//; s/[[:space:]]+$//; s/^\"([0-9][0-9.]*)\"$/\1/" | sort -u || true
}

# True for exactly one bare version: empty, several lines or an unread spelling are all false.
one_version() { [[ "$1" =~ ^[0-9][0-9.]*$ ]]; }

# The first lines of a listing, joined, without a `head` whose early exit pipefail would abort on.
first_lines() {
    local lines
    mapfile -t lines <<<"$1"
    local IFS=';'
    echo "${lines[*]:0:5}"
}

check_disk() {
    local avail target_size
    # The checkout's own filesystem: on this atomic host / is a read-only composefs, always full.
    if ! avail="$(df --output=avail -B1 "$REPO" | tail -1 | tr -d ' ')" || [[ ! "$avail" =~ ^[0-9]+$ ]]; then
        fail "disk: could not read free space for $REPO"
        return
    fi
    # Whole gigabytes, counted down from bytes: df -B1G rounds a part of one up to the floor.
    avail=$((avail / 1073741824))
    target_size="$(du -sh "$REPO/backend/target" 2>/dev/null | cut -f1 || true)"
    target_size="${target_size:-absent}"
    if (( avail >= MIN_FREE_GB )); then
        ok "disk: ${avail} GB free (floor ${MIN_FREE_GB} GB), backend/target ${target_size}"
    else
        fail "disk: ${avail} GB free, under the ${MIN_FREE_GB} GB floor; backend/target is ${target_size} (cargo clean via scripts/dev-cargo.sh)"
    fi
}

check_rust() {
    local ci channel rustc
    ci="$(ci_value toolchain)"
    channel="$(sed -nE 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p' "$TOOLCHAIN_TOML" || true)"
    # From /, not backend/: there rust-toolchain.toml makes rustup pick (or fetch) its channel,
    # which would hide an image whose own toolchain has drifted.
    if ! rustc="$("$DEV_CARGO" "cd / && rustc --version" 2>&1 | sed -nE 's/^rustc ([0-9]+\.[0-9]+\.[0-9]+).*/\1/p')" \
        || [[ -z "$rustc" ]]; then
        fail "rust/rustc: could not read rustc from the devcontainer through $(basename "$DEV_CARGO")"
        return
    fi
    if ! one_version "$ci"; then
        fail "rust/ci: ci.yml must pin exactly one toolchain, found '${ci//$'\n'/, }'"
    elif [[ "$rustc" != "$ci" && "$rustc" != "$ci".* ]]; then
        fail "rust/ci: devcontainer rustc $rustc, ci.yml toolchain $ci (rebuild with devpod up . --recreate)"
    else
        ok "rust/ci: devcontainer rustc $rustc matches ci.yml toolchain $ci"
    fi
    if [[ -z "$channel" ]]; then
        fail "rust/toolchain-file: no channel in $(basename "$TOOLCHAIN_TOML")"
    elif [[ "$rustc" != "$channel" && "$rustc" != "$channel".* ]]; then
        fail "rust/toolchain-file: devcontainer rustc $rustc, rust-toolchain.toml channel $channel"
    else
        ok "rust/toolchain-file: devcontainer rustc $rustc matches rust-toolchain.toml channel $channel"
    fi
}

check_node() {
    local ci host
    ci="$(ci_value node-version)"
    if ! host="$("$NODE" --version 2>/dev/null)"; then
        fail "node: no node on the host"
        return
    fi
    host="${host#v}"
    host="${host%%.*}"
    if ! one_version "$ci"; then
        fail "node: ci.yml must pin exactly one node-version, found '${ci//$'\n'/, }'"
    elif [[ "$host" == "${ci%%.*}" ]]; then
        ok "node: host Node $host matches ci.yml node-version $ci"
    else
        # A different host major is the house setup, not drift: the frontend gates run on it.
        note "node: host Node $host, ci.yml node-version $ci; for parity run the frontend gates in a node:$ci container"
    fi
}

check_cargo_tool() {
    local name="$1" command="$2" version
    version="$("$DEV_CARGO" "cargo $name --version" 2>/dev/null | head -1 || true)"
    # A tool that cannot say its version cannot audit either, and has found no advisory.
    if [[ -z "$version" ]]; then
        fail "audit/cargo-$name: cargo $name did not run through $(basename "$DEV_CARGO"); no devcontainer image, or the tool is not installed"
        return
    fi
    if "$DEV_CARGO" "$command" >/dev/null 2>&1; then
        ok "audit/cargo-$name: $command clean ($version)"
    else
        fail "audit/cargo-$name: $command found advisories or an error; run scripts/dev-cargo.sh \"$command\" ($version)"
    fi
}

check_npm_audit() {
    local id="$1" dir="$2"
    if (cd "$REPO/$dir" && "$NPM" audit >/dev/null 2>&1); then
        ok "audit/npm-$id: npm audit in $dir clean"
    else
        fail "audit/npm-$id: npm audit in $dir found advisories or an error; run it there to read them"
    fi
}

check_image() {
    if [[ "$skip_image" == true ]]; then
        note "image: skipped (--skip-image)"
        return
    fi
    local tag="localhost/netroll:resume-check" app_port status=fail pg_ready=false tool _
    for tool in podman curl jq; do
        if ! command -v "$tool" >/dev/null 2>&1; then
            fail "image/tools: no $tool on the host; the build and the health probe need it"
            return
        fi
    done
    echo "      image: building $(basename "$CONTAINERFILE") (minutes)..." >&2
    # The base images are pinned by digest, so a local copy is never stale: this pulls only one that
    # is not here yet, after a pin moved for instance.
    # The tag is reused and left behind, so the next run starts from its layers.
    if ! podman build -q --pull=newer -f "$CONTAINERFILE" -t "$tag" "$REPO" >/dev/null 2>&1; then
        fail "image/build: podman build -f $(basename "$CONTAINERFILE") failed; re-run it to read the error"
        return
    fi
    # A pod, not --network host: podman holds the published host port for the pod's life, so
    # nothing else can bind it and answer /healthz in the app's place. The host port is podman's pick.
    containers_started=true
    if ! podman pod create --name "$POD" -p "127.0.0.1::$APP_PORT_IN_POD" >/dev/null 2>&1; then
        fail "image/start: could not create the pod $POD"
        return
    fi
    if ! podman run -d --pod "$POD" --name "$DB_CONTAINER" \
        -e POSTGRES_PASSWORD=postgres "$POSTGRES_IMAGE" >/dev/null 2>&1; then
        fail "image/postgres: could not start $POSTGRES_IMAGE"
        return
    fi
    for _ in $(seq 30); do
        # Over TCP, as the app connects: the socket also answers while the image's init server runs.
        if podman exec "$DB_CONTAINER" pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1; then
            pg_ready=true
            break
        fi
        sleep 1
    done
    if [[ "$pg_ready" != true ]]; then
        fail "image/postgres: $POSTGRES_IMAGE accepted no connection on 127.0.0.1:5432 in 30 tries"
        return
    fi
    if ! app_port="$(podman port "$DB_CONTAINER" "$APP_PORT_IN_POD/tcp" 2>/dev/null)" \
        || ! app_port="$(sed -n 's/^127\.0\.0\.1:\([0-9][0-9]*\)$/\1/p' <<<"$app_port")" \
        || [[ -z "$app_port" ]]; then
        fail "image/start: could not read the pod's published port"
        return
    fi
    if ! podman run -d --pod "$POD" --name "$APP_CONTAINER" \
        -e DATABASE_URL="postgres://postgres:postgres@127.0.0.1:5432/postgres" \
        -e PORT="$APP_PORT_IN_POD" -e SMTP_HOST=localhost -e SMTP_PORT=1025 \
        -e MAIL_FROM=no-reply@netroll.invalid -e PUBLIC_BASE_URL="http://localhost:$app_port" \
        "$tag" >/dev/null 2>&1; then
        fail "image/start: the built image would not start"
        return
    fi
    for _ in $(seq "$HEALTH_TRIES"); do
        # The body is the check: an unmatched path is answered 200 by the SPA shell.
        # Stop once the app has exited: nothing else in the pod can answer.
        local running
        running="$(podman inspect -f '{{.State.Running}}' "$APP_CONTAINER" 2>/dev/null || true)"
        [[ "$running" == true ]] || break
        if curl -fs --max-time 5 "http://127.0.0.1:$app_port$HEALTH_PATH" | jq -e '.status == "ok"' >/dev/null 2>&1; then
            status=ok
            break
        fi
        sleep 2
    done
    if [[ "$status" == ok ]]; then
        ok "image: built and answered $HEALTH_PATH with status ok against $POSTGRES_IMAGE"
    else
        fail "image/health: no status ok from $HEALTH_PATH; the app's last log lines follow"
        podman logs --tail 20 "$APP_CONTAINER" 2>&1 | sed 's/^/      /' || true
    fi
    cleanup
    containers_started=false
}

check_tree() {
    local dirty unsigned signatures count
    if ! dirty="$(git -C "$REPO" status --porcelain)"; then
        fail "tree/checkout: git status failed in $REPO"
    elif [[ -n "$dirty" ]]; then
        fail "tree/checkout: uncommitted changes in the checkout: $(first_lines "$dirty")"
    else
        ok "tree/checkout: clean"
    fi
    if [[ -e "$REPO/_bmad-output/.git" ]]; then
        if ! dirty="$(git -C "$REPO/_bmad-output" status --porcelain)"; then
            fail "tree/planning: git status failed in the _bmad-output clone"
        elif [[ -n "$dirty" ]]; then
            fail "tree/planning: uncommitted changes in the _bmad-output clone: $(first_lines "$dirty")"
        else
            ok "tree/planning: _bmad-output clone clean"
        fi
    else
        note "tree/planning: no _bmad-output clone (it is private; nothing to check)"
    fi
    if ! git -C "$REPO" rev-parse --verify -q origin/main >/dev/null; then
        fail "tree/signatures: no origin/main to compare against; git fetch origin"
        return
    fi
    if ! signatures="$(git -C "$REPO" log --format='%h %G?' origin/main..HEAD)"; then
        fail "tree/signatures: git log failed in $REPO"
        return
    fi
    unsigned="$(awk '$2 != "G"' <<<"$signatures")"
    count="$(grep -c . <<<"$signatures" || true)"
    if [[ -n "$unsigned" ]]; then
        fail "tree/signatures: commits in origin/main..HEAD without a good signature: $(first_lines "$unsigned")"
    else
        ok "tree/signatures: $count commit(s) in origin/main..HEAD, none without a good signature"
    fi
}

check_disk
check_rust
check_node
check_cargo_tool audit "cargo audit"
check_cargo_tool deny "cargo deny --locked check"
check_npm_audit frontend frontend
check_npm_audit email tools/email
check_image
check_tree

(( failures == 0 )) || exit 1
