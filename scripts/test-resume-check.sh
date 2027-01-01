#!/usr/bin/env bash
# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# Self-test for scripts/resume-check.sh: every check but the image boot is planted red once in a
# throwaway repository, with stub dev-cargo, npm and node, and must FAIL by its id and no other.
# Offline and container-free; the image boot's plants need a build, so they are run by hand.
#   scripts/test-resume-check.sh        exit 0 = every case behaved, 1 = at least one did not
set -euo pipefail

# The developer's own git config (commit signing above all) must not decide a case.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
# Nor may an override left in the caller's environment reach the script under test.
unset "${!RESUME_@}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
REPO="$WORK/repo"
STUBS="$WORK/stubs"
STUB_DF="$WORK/stub-df"
STUB_GIT="$WORK/stub-git"
failures=0

write_stubs() {
    mkdir -p "$STUBS"
    # dev-cargo answers only the exact commands CI runs, so a check that drifts from them fails;
    # any command naming STUB_FAIL exits non-zero. Like the real one it takes its repository from
    # the working directory, and a tool named by STUB_MISSING is not installed at all.
    cat >"$STUBS/dev-cargo" <<'EOF'
#!/usr/bin/env bash
[[ "$(git rev-parse --show-toplevel 2>/dev/null)" == "$(cd "$RESUME_REPO" && pwd -P)" ]] || exit 97
[[ -z "${STUB_LOG:-}" ]] || echo "$1" >>"$STUB_LOG"
if [[ -n "${STUB_MISSING:-}" && "$1" == "cargo $STUB_MISSING"* ]]; then exit 127; fi
if [[ -n "${STUB_FAIL:-}" && "$1" == *"$STUB_FAIL"* ]]; then exit 1; fi
if [[ -n "${STUB_RED:-}" && "$1" == "$STUB_RED" ]]; then exit 1; fi
case "$1" in
    "cd / && rustc --version") echo "rustc ${STUB_RUSTC:-1.97.1} (stub)" ;;
    "cargo audit --version" | "cargo deny --version") echo "stub 0.0.0" ;;
    "cargo audit" | "cargo deny --locked check") ;;
    *) exit 99 ;;
esac
EOF
    cat >"$STUBS/npm" <<'EOF'
#!/usr/bin/env bash
[[ "$*" == audit ]] || exit 99
[[ -n "${STUB_NPM_FAIL_IN:-}" && "$PWD" == *"$STUB_NPM_FAIL_IN" ]] && exit 1
exit 0
EOF
    cat >"$STUBS/node" <<'EOF'
#!/usr/bin/env bash
echo "v${STUB_NODE:-22.12.0}"
EOF
    chmod +x "$STUBS"/*
    # The two below go on PATH for single cases only. df answers as GNU df does for any block size
    # (it rounds up), for the checkout and nothing else, or fails when it is given nothing to say.
    mkdir -p "$STUB_DF" "$STUB_GIT"
    cat >"$STUB_DF/df" <<'EOF'
#!/usr/bin/env bash
[[ -n "${STUB_DF_BYTES:-}" ]] || exit 1
[[ "$STUB_DF_BYTES" =~ ^[0-9]+$ ]] || { printf 'Avail\n%s\n' "$STUB_DF_BYTES"; exit 0; }
spec=1K paths=()
while (( $# )); do
    case "$1" in
        -k) spec=1K ;;
        -B) shift; spec="$1" ;;
        -B*) spec="${1#-B}" ;;
        --block-size=*) spec="${1#--block-size=}" ;;
        -*) ;;
        *) paths+=("$1") ;;
    esac
    shift
done
(( ${#paths[@]} == 1 )) || exit 1
[[ "$(cd "${paths[0]}" 2>/dev/null && pwd -P)" == "$(cd "$RESUME_REPO" && pwd -P)" ]] || exit 1
[[ "$spec" =~ ^([0-9]*)([KMG]?)$ ]] || exit 2
count="${BASH_REMATCH[1]}" unit="${BASH_REMATCH[2]}"
case "$unit" in K) scale=1024 ;; M) scale=1048576 ;; G) scale=1073741824 ;; *) scale=1 ;; esac
size=$(( ${count:-1} * scale ))
# GNU df rounds up, and prints the unit only when the block size names no count.
suffix=""
[[ -n "$count" ]] || suffix="$unit"
printf 'Avail\n%s%s\n' "$(( (STUB_DF_BYTES + size - 1) / size ))" "$suffix"
EOF
    # git fails the one call whose arguments match the STUB_GIT_FAIL pattern; the rest is real git.
    cat >"$STUB_GIT/git" <<EOF
#!/usr/bin/env bash
dir="\$PWD"; args=("\$@")
if [[ "\${1:-}" == -C ]]; then dir="\$2"; set -- "\${@:3}"; fi
[[ -n "\${STUB_GIT_FAIL:-}" && "\$(cd "\$dir" && pwd -P) \${1:-}" == "\$STUB_GIT_FAIL" ]] && exit 1
exec "$(command -v git)" "\${args[@]}"
EOF
    chmod +x "$STUB_DF/df" "$STUB_GIT/git"
}

commit() { git -C "$1" add -A && git -C "$1" -c user.name=t -c user.email=t@example.com commit -qm "$2"; }

fresh_repo() {
    rm -rf "$REPO"
    mkdir -p "$REPO/.github/workflows" "$REPO/backend" "$REPO/frontend" "$REPO/tools/email"
    printf 'jobs:\n  a:\n    toolchain: "1.97"\n    node-version: 22\n  b:\n    node-version: 22 # LTS\n' \
        >"$REPO/.github/workflows/ci.yml"
    printf '[toolchain]\nchannel = "1.97"\n' >"$REPO/backend/rust-toolchain.toml"
    echo '_bmad-output/' >"$REPO/.gitignore"
    git init -q "$REPO"
    commit "$REPO" base
    git -C "$REPO" update-ref refs/remotes/origin/main HEAD
    git init -q "$REPO/_bmad-output"
    touch "$REPO/_bmad-output/record.md"
    commit "$REPO/_bmad-output" base
}

# run_case <name> <expected exit> <expected ids> <command...>
# Expected ids are FAIL ids, or note:<id> for a note. FAIL and note lines are compared as one set,
# so a plant that reddens a second check, or turns a note into an ok, is caught too. Every
# --skip-image run notes the skipped image, so that note is expected implicitly.
run_case() {
    local name="$1" want_exit="$2" want_ids="$3" out status=0 got_ids line
    shift 3
    out="$("$@" 2>&1)" || status=$?
    got_ids="$(sed -nE 's/^FAIL +([^:]+):.*/\1/p; s/^note +([^:]+):.*/note:\1/p' <<<"$out" | sort | paste -sd' ')"
    [[ "$want_exit" == 2 || " ${ARGS[*]} " != *" --skip-image "* ]] || want_ids="$want_ids note:image"
    want_ids="$(tr ' ' '\n' <<<"$want_ids" | sed '/^$/d' | sort | paste -sd' ')"
    if [[ "$status" -eq "$want_exit" && "$got_ids" == "$want_ids" ]]; then
        echo "pass  $name"
    else
        echo "FAIL  $name: exit $status (want $want_exit), FAIL ids [$got_ids] (want [$want_ids])"
        while IFS= read -r line; do echo "      $line"; done <<<"$out"
        failures=$((failures + 1))
    fi
}

# Runs from the checkout unless RUN_FROM names another directory.
check() {
    (cd "${RUN_FROM:-$REPO}" && RESUME_REPO="$REPO" RESUME_MIN_FREE_GB="${MIN_FREE:-0}" \
        RESUME_DEV_CARGO="$STUBS/dev-cargo" RESUME_NPM="$STUBS/npm" \
        RESUME_NODE="${NODE_BIN:-$STUBS/node}" "$ROOT/scripts/resume-check.sh" "${ARGS[@]}")
}

# expect_uncalled <name> <command>: the stub dev-cargo was not handed <command> since the log began.
expect_uncalled() {
    if grep -qxF "$2" "$WORK/calls"; then
        echo "FAIL  $1: dev-cargo was asked to run '$2'"
        failures=$((failures + 1))
    else
        echo "pass  $1"
    fi
}

write_stubs
ARGS=(--skip-image)

fresh_repo
run_case "clean environment" 0 "" check
# dev-cargo.sh works on the repository of the directory it is called from, so the check has to
# reach the checkout itself: from outside any repository, and from inside the nested clone.
RUN_FROM="$WORK" run_case "run from outside the checkout" 0 "" check
RUN_FROM="$REPO/_bmad-output" run_case "run from inside the planning clone" 0 "" check
# The boundary on the checkout's own filesystem: a floor equal to its whole free gigabytes passes,
# one more fails. The scratch directory is rarely on the same filesystem as /, so measuring / is
# caught. Whole gigabytes are counted down: a part of a gigabyte is not a gigabyte of room.
AVAIL="$(( $(df --output=avail -B1 "$REPO" | tail -1 | tr -d ' ') / 1073741824 ))"
MIN_FREE="$AVAIL" run_case "a floor equal to the free space passes" 0 "" check
MIN_FREE="$((AVAIL + 1))" run_case "a floor one above the free space fails" 1 "disk" check
GIB30=$((30 * 1073741824))
PATH="$STUB_DF:$PATH" STUB_DF_BYTES="$GIB30" MIN_FREE=30 \
    run_case "exactly the floor free passes" 0 "" check
PATH="$STUB_DF:$PATH" STUB_DF_BYTES="$((GIB30 - 4096))" MIN_FREE=30 \
    run_case "one block under the floor fails" 1 "disk" check
PATH="$STUB_DF:$PATH" STUB_DF_BYTES="$GIB30" MIN_FREE=031 \
    run_case "a floor with a leading zero is decimal: 031 is above 30 free" 1 "disk" check
PATH="$STUB_DF:$PATH" STUB_DF_BYTES="$GIB30" MIN_FREE=0031 \
    run_case "a floor with two leading zeros is decimal: 0031 is above 30 free" 1 "disk" check
PATH="$STUB_DF:$PATH" STUB_DF_BYTES="$GIB30" MIN_FREE=08 \
    run_case "a floor with a leading zero is decimal: 08 is under 30 free" 0 "" check
PATH="$STUB_DF:$PATH" STUB_DF_BYTES="" run_case "df fails" 1 "disk" check
PATH="$STUB_DF:$PATH" STUB_DF_BYTES=garbage run_case "df prints no number" 1 "disk" check

STUB_RUSTC=1.96.0 run_case "rustc differs from ci.yml and the toolchain file" 1 \
    "rust/ci rust/toolchain-file" check
STUB_FAIL=rustc run_case "rustc unreadable" 1 "rust/rustc" check
STUB_RUSTC=garbage run_case "rustc printed but not a version" 1 "rust/rustc" check
STUB_RUSTC=1.970.0 run_case "a channel matches whole version parts only" 1 \
    "rust/ci rust/toolchain-file" check
sed -i 's/toolchain: "1.97"/toolchain: "1.98"/' "$REPO/.github/workflows/ci.yml"
commit "$REPO" plant; git -C "$REPO" update-ref refs/remotes/origin/main HEAD
run_case "ci.yml toolchain differs" 1 "rust/ci" check

fresh_repo
printf '    toolchain: "1.96"\n' >>"$REPO/.github/workflows/ci.yml"
commit "$REPO" plant; git -C "$REPO" update-ref refs/remotes/origin/main HEAD
run_case "ci.yml pins two toolchains" 1 "rust/ci" check

# A pin the check cannot read is still a pin: a second one in another spelling is drift too.
fresh_repo
printf "    toolchain: '1.90'\n" >>"$REPO/.github/workflows/ci.yml"
commit "$REPO" plant; git -C "$REPO" update-ref refs/remotes/origin/main HEAD
run_case "ci.yml pins a second toolchain in single quotes" 1 "rust/ci" check

fresh_repo
sed -i '/toolchain:/d' "$REPO/.github/workflows/ci.yml"
commit "$REPO" plant; git -C "$REPO" update-ref refs/remotes/origin/main HEAD
run_case "ci.yml pins no toolchain" 1 "rust/ci" check

fresh_repo
sed -i 's/1.97/1.98/' "$REPO/backend/rust-toolchain.toml"
commit "$REPO" plant; git -C "$REPO" update-ref refs/remotes/origin/main HEAD
run_case "toolchain file channel differs" 1 "rust/toolchain-file" check

fresh_repo
printf '[toolchain]\n' >"$REPO/backend/rust-toolchain.toml"
commit "$REPO" plant; git -C "$REPO" update-ref refs/remotes/origin/main HEAD
run_case "toolchain file has no channel" 1 "rust/toolchain-file" check

fresh_repo
STUB_NODE=26.14.0 run_case "host Node major differs: a note" 0 "note:node" check
NODE_BIN="$WORK/no-such-node" run_case "no node on the host" 1 "node" check
sed -i '0,/node-version: 22/s//node-version: 24/' "$REPO/.github/workflows/ci.yml"
commit "$REPO" plant; git -C "$REPO" update-ref refs/remotes/origin/main HEAD
run_case "ci.yml pins two node versions" 1 "node" check
fresh_repo
printf '    node-version: [20, 22]\n' >>"$REPO/.github/workflows/ci.yml"
commit "$REPO" plant; git -C "$REPO" update-ref refs/remotes/origin/main HEAD
run_case "ci.yml pins a node-version list as well" 1 "node" check
fresh_repo
printf '      - node-version: 18.x\n' >>"$REPO/.github/workflows/ci.yml"
commit "$REPO" plant; git -C "$REPO" update-ref refs/remotes/origin/main HEAD
run_case "ci.yml pins a node-version as a list item" 1 "node" check
fresh_repo
sed -i 's/node-version: 22/node-version: ${{ matrix.node }}/' "$REPO/.github/workflows/ci.yml"
commit "$REPO" plant; git -C "$REPO" update-ref refs/remotes/origin/main HEAD
run_case "ci.yml's only node-version is an expression" 1 "node" check
fresh_repo
sed -i '/node-version:/d' "$REPO/.github/workflows/ci.yml"
commit "$REPO" plant; git -C "$REPO" update-ref refs/remotes/origin/main HEAD
run_case "ci.yml pins no node-version" 1 "node" check

fresh_repo
STUB_RED="cargo audit" run_case "cargo audit red" 1 "audit/cargo-audit" check
STUB_RED="cargo deny --locked check" run_case "cargo deny red" 1 "audit/cargo-deny" check
# A tool that is not installed has no advisories to report: it fails as itself and is not run.
: >"$WORK/calls"
STUB_MISSING=audit STUB_LOG="$WORK/calls" run_case "cargo audit not installed" 1 "audit/cargo-audit" check
expect_uncalled "cargo audit not installed: the audit is not attempted" "cargo audit"
: >"$WORK/calls"
STUB_MISSING=deny STUB_LOG="$WORK/calls" run_case "cargo deny not installed" 1 "audit/cargo-deny" check
expect_uncalled "cargo deny not installed: the audit is not attempted" "cargo deny --locked check"
STUB_NPM_FAIL_IN=/frontend run_case "npm audit red in frontend" 1 "audit/npm-frontend" check
STUB_NPM_FAIL_IN=/tools/email run_case "npm audit red in tools/email" 1 "audit/npm-email" check

fresh_repo
touch "$REPO/stray"
run_case "dirty checkout" 1 "tree/checkout" check
fresh_repo
touch "$REPO/_bmad-output/stray"
run_case "dirty planning clone" 1 "tree/planning" check
fresh_repo
rm -rf "$REPO/_bmad-output"
run_case "no planning clone: a note" 0 "note:tree/planning" check
fresh_repo
echo x >"$REPO/f"
commit "$REPO" unsigned
run_case "unsigned commit ahead of origin/main" 1 "tree/signatures" check
# Signed, but by a key nobody trusts (%G? = U): only G passes, not merely "signed at all".
fresh_repo
ssh-keygen -q -t ed25519 -N '' -f "$WORK/key"
: >"$WORK/allowed_signers"
git -C "$REPO" config gpg.format ssh
git -C "$REPO" config gpg.ssh.allowedSignersFile "$WORK/allowed_signers"
echo x >"$REPO/f"
git -C "$REPO" add -A
git -C "$REPO" -c user.name=t -c user.email=t@example.com -c user.signingkey="$WORK/key" commit -qS -m untrusted
run_case "commit signed by an untrusted key" 1 "tree/signatures" check
# The same commit once its key is trusted (%G? = G): a good signature ahead of origin/main passes.
echo "t@example.com $(cat "$WORK/key.pub")" >"$WORK/allowed_signers"
run_case "commit signed by a trusted key" 0 "" check
fresh_repo
git -C "$REPO" update-ref -d refs/remotes/origin/main
run_case "no origin/main" 1 "tree/signatures" check
fresh_repo
PATH="$STUB_GIT:$PATH" STUB_GIT_FAIL="$(cd "$REPO" && pwd -P) status" \
    run_case "git status fails in the checkout" 1 "tree/checkout" check
PATH="$STUB_GIT:$PATH" STUB_GIT_FAIL="$(cd "$REPO/_bmad-output" && pwd -P) status" \
    run_case "git status fails in the planning clone" 1 "tree/planning" check
PATH="$STUB_GIT:$PATH" STUB_GIT_FAIL="$(cd "$REPO" && pwd -P) log" \
    run_case "git log fails" 1 "tree/signatures" check

ARGS=(--bogus)
run_case "unknown argument is a usage error" 2 "" check
ARGS=(--skip-image --skip-image)
run_case "two arguments is a usage error" 2 "" check
ARGS=(--skip-image)
MIN_FREE=thirty run_case "non-numeric floor is a usage error" 2 "" check
RESUME_HEALTH_TRIES=many run_case "non-numeric health tries is a usage error" 2 "" check
RESUME_HEALTH_TRIES=3s run_case "health tries with a unit is a usage error" 2 "" check
RESUME_HEALTH_TRIES=0 run_case "zero health tries is a usage error" 2 "" check

(( failures == 0 )) || { echo "$failures case(s) misbehaved"; exit 1; }
echo "every case behaved"
