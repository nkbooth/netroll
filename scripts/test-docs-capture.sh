#!/usr/bin/env bash
# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# Self-test for the argument handling of scripts/docs-capture/run.sh: which capture lists it
# refuses before it starts anything. Runs in a throwaway repository with stub npm, podman and ss;
# a run that gets past its arguments reaches the stub npm, which records the call and fails, so
# nothing is ever built or started. Offline and container-free.
#   scripts/test-docs-capture.sh        exit 0 = every case behaved, 1 = at least one did not
set -euo pipefail

# The developer's own git config must not decide a case.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
# Nor may an override left in the caller's environment reach the script under test.
unset "${!CAPTURE_@}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
REPO="$WORK/repo"
STUBS="$WORK/stubs"
STARTED="$WORK/started"
# The line a capture file carries to say its shots are review evidence, not a docs page.
readonly EVIDENCE_MARKER='// docs-capture: review-evidence'
readonly DEFAULT_OUT="docs/assets/screenshots"
failures=0

check() {
    if [[ "$2" == ok ]]; then
        echo "ok   $1"
    else
        echo "FAIL $1: $2"
        sed 's/^/     | /' "$WORK/out" 2>/dev/null || true
        failures=$((failures + 1))
    fi
}

write_stubs() {
    mkdir -p "$STUBS"
    # Anything run.sh would build or start is recorded and then fails, so a case that should have
    # been refused is seen, fast, and no real container or build can follow it.
    for tool in npm podman; do
        cat >"$STUBS/$tool" <<'EOF'
#!/usr/bin/env bash
echo "$(basename "$0") $*" >>"$STUB_STARTED"
exit 97
EOF
    done
    # The port is always free here; the host's real listeners must not decide a case.
    printf '#!/usr/bin/env bash\nexit 0\n' >"$STUBS/ss"
    chmod +x "$STUBS"/*
}

capture_file() { # name [marker]
    {
        echo "// SPDX-License-Identifier: RPL-1.5"
        echo "// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE."
        [[ $# -lt 2 ]] || echo "$2"
        echo "// A stand-in capture; run.sh never gets as far as running it here."
    } >"$REPO/scripts/docs-capture/captures/$1.ts"
}

# The least of a checkout that run.sh reads before it builds: its own directory, the Postgres pin
# and the installed playwright version its image pin is compared with.
fresh_repo() {
    rm -rf "$REPO" "$STARTED" "$WORK/elsewhere"
    mkdir -p "$REPO/scripts/docs-capture/captures" "$REPO/frontend/node_modules/playwright"
    cp "$ROOT/scripts/docs-capture/run.sh" "$REPO/scripts/docs-capture/"
    printf '#!/usr/bin/env bash\nreadonly TEST_POSTGRES_IMAGE="stub"\nexit 96\n' >"$REPO/scripts/dev-cargo.sh"
    chmod +x "$REPO/scripts/dev-cargo.sh"
    local pinned
    pinned="$(sed -n 's/^readonly PLAYWRIGHT_IMAGE=".*:v\(.*\)-[a-z]*@sha256:[0-9a-f]*"$/\1/p' "$ROOT/scripts/docs-capture/run.sh")"
    printf '{\n  "name": "playwright",\n  "version": "%s",\n  "license": "stub"\n}\n' "$pinned" \
        >"$REPO/frontend/node_modules/playwright/package.json"
    capture_file howto
    capture_file other-howto
    capture_file evidence "$EVIDENCE_MARKER"
    capture_file more-evidence "$EVIDENCE_MARKER"
    capture_file mentions-marker "// Not evidence: only a line that is exactly '$EVIDENCE_MARKER' marks it."
    git -C "$REPO" init -q -b main
}

run_capture() { # run.sh arguments -> exit status
    local status=0
    (cd "$REPO" && PATH="$STUBS:$PATH" STUB_STARTED="$STARTED" \
        timeout 60 bash scripts/docs-capture/run.sh "$@") >"$WORK/out" 2>&1 || status=$?
    echo "$status"
}

# A usage refusal: exit 2, nothing built or started (not even the exit trap's container sweep),
# and no output directory made.
expect_refused() { # name, run.sh arguments
    local name="$1" status
    shift
    fresh_repo
    status="$(run_capture "$@")"
    if [[ "$status" != 2 ]]; then
        check "$name" "expected exit 2, got $status"
    elif [[ -e "$STARTED" ]]; then
        check "$name" "refused, but only after starting: $(tr '\n' ';' <"$STARTED")"
    elif [[ -e "$REPO/$DEFAULT_OUT" || -e "$WORK/elsewhere" ]]; then
        check "$name" "refused, but an output directory was made"
    else
        check "$name" ok
    fi
}

# Past the arguments: the first thing started is the frontend build, which the stub fails.
expect_reaches_build() { # name, run.sh arguments
    local name="$1" status
    shift
    fresh_repo
    status="$(run_capture "$@")"
    if [[ "$status" != 1 ]]; then
        check "$name" "expected the stub build's exit 1, got $status"
    elif [[ "$(head -n 1 "$STARTED" 2>/dev/null)" != "npm run build" ]]; then
        check "$name" "the build was not the first thing started"
    else
        check "$name" ok
    fi
}

has_marker() { grep -qxF -- "$EVIDENCE_MARKER" "$1"; }

write_stubs

# Controls: what run.sh already refuses, and what it must go on accepting.
expect_refused "no capture named is a usage error"
expect_refused "an unknown capture is a usage error" no-such-capture
expect_reaches_build "a docs capture runs with the default output directory" howto
expect_reaches_build "two docs captures run together" howto other-howto
expect_reaches_build "a docs capture runs with its own output directory" --out "$WORK/elsewhere" howto
expect_reaches_build "a docs capture that only mentions the marker runs with the default directory" \
    mentions-marker

# Review evidence must never land in the docs' screenshot directory.
expect_refused "review evidence is refused without --out" evidence
expect_refused "review evidence is refused when --out names the default directory" \
    --out "$DEFAULT_OUT" evidence
expect_refused "review evidence is refused when --out spells the default directory another way" \
    --out "./$DEFAULT_OUT/" evidence
expect_reaches_build "review evidence runs alone with its own output directory" \
    --out "$WORK/elsewhere" evidence

# One seed serves a whole run, so evidence that writes to it must not share a run.
expect_refused "review evidence is refused before a docs capture" --out "$WORK/elsewhere" evidence howto
expect_refused "review evidence is refused after a docs capture" --out "$WORK/elsewhere" howto evidence
expect_refused "review evidence is refused beside more review evidence" \
    --out "$WORK/elsewhere" evidence more-evidence

# The real captures: the load-guard shots are evidence, the how-to's are not.
rm -f "$WORK/out"
if has_marker "$ROOT/scripts/docs-capture/captures/delivery-load-guard.ts"; then
    check "the load-guard capture is marked as review evidence" ok
else
    check "the load-guard capture is marked as review evidence" "no '$EVIDENCE_MARKER' line"
fi
if has_marker "$ROOT/scripts/docs-capture/captures/configure-delivery.ts"; then
    check "the delivery how-to capture is not marked as review evidence" "it carries the marker"
else
    check "the delivery how-to capture is not marked as review evidence" ok
fi

if ((failures > 0)); then
    echo "test-docs-capture: $failures case(s) misbehaved"
    exit 1
fi
echo "test-docs-capture: every case behaved"
