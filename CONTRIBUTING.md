# Contributing to NetRoll

The rules a first pull request meets, in the order they bite. The shape of the code is in
[ARCHITECTURE.md](ARCHITECTURE.md); the words it uses are in
[docs/reference/vocabulary.md](docs/reference/vocabulary.md).

## There are no private branches here

The repository is public. Every branch you push and every commit message on it is visible the
moment you push, and a commit stays fetchable by hash after its branch is deleted. Keep
experiments local until they are ready to be read by strangers. `scripts/bootstrap-hooks.sh`
sets `push.default nothing` in your clone, so a bare `git push` refuses and you name the ref you
are publishing every time.

## Tests first, and green

Write the failing test before the code, and watch it fail for the right reason before you make it
pass. A compile error is not a failing test. Tests assert behaviour and logic, never rendered
text or message strings: a test that pins a state transition survives a copy change; one that
pins a sentence does not.

One command, on the host, runs the gates a pull request must pass:

```
scripts/gates.sh
```

It runs the static checks together, then `npm test` alone, then `cargo test` alone. Every gate runs
even when an earlier one is red. Each prints its own `EXIT=` line and has its own log in
`backend/target/gates/`, and the red ones are named at the end. A new file is checked before you
stage it. Never run a test suite beside it: two at once starve each other into false reds.
`scripts/test-gates.sh` is its self-test.

To run one gate alone, run it unpiped and read its exit status. The backend ones run through
`scripts/dev-cargo.sh` from the repository root; the frontend ones run from `frontend/`, either
inside the devcontainer or on a host Node.

```
scripts/dev-cargo.sh "cargo fmt --all -- --check"
scripts/dev-cargo.sh "cargo clippy --workspace --all-targets --locked -- -D warnings"
scripts/dev-cargo.sh "cargo test --workspace --locked --no-fail-fast"
cd frontend && npm test
cd frontend && npx --no-install oxlint
cd frontend && npm run build
```

`dev-cargo.sh` exists because the PostgreSQL integration tests share one server per run. The script
starts a throwaway PostgreSQL on the image production runs, then runs its argument in a one-shot
devcontainer with the working directory at `backend/`. It passes the server's address as
`NETROLL_TEST_DATABASE_URL` and the checkout as `NETROLL_REPO_ROOT`, and removes the server when the
command ends, however it ends. Each test gets a database of its own, cloned from a template migrated
once per run. The server authenticates by trust, which the tests depend on: against a server that
asks for a password, a test stalls for a minute when it drops its database. There are no mocked SQL
tests; adapters are tested against a real PostgreSQL.
`scripts/test-dev-cargo.sh` proves the script cleans up after a pass, a failure and an interrupt.

The documentation is one of the gates, at the same pinned image CI uses:

```
podman run --rm -v "$PWD":/docs:ro docker.io/squidfunk/mkdocs-material@sha256:51b87149d227691486b5f08993d28c65ca7e4990010664b697265b8e6fcd5287 build --strict --site-dir /tmp/site
```

The other static gates are the scripts CI runs: `check-structure.sh`, `lint-comments.sh`,
`check-env-docs.sh`, `license-notices.sh check` and the `test-*.sh` self-tests CI lists, all in
`scripts/`.

CI adds what `gates.sh` leaves out: the security gates (`gitleaks git --redact --verbose`,
`cargo audit`, `cargo deny`, `npm audit`), the end-to-end Playwright run against a mocked server,
commitlint on every commit and on the pull request title, `check-structure.sh` over each pushed
commit, `cargo sqlx prepare --check`, the mail template regeneration, a link check on the built docs,
a check of the compose files, a smoke test of the release image, a coverage report, and an SBOM
freshness check. The dependency audits also run weekly against `main`. The end-to-end run and the
coverage report do not block a merge.

### The smoke test

One Playwright spec, `frontend/e2e-smoke/run-a-net.spec.ts`, drives the release image with nothing
mocked: it signs in by the mailed link, runs a net, watches a check-in arrive on the public page and
closes the net. It is what fails when the client and the server stop agreeing on a field that each
side's own tests still accept. CI runs it on every pull request. Run it yourself after a change to the
API, the WebSocket or sign-in:

```
scripts/smoke.sh
```

The script builds the image from your working tree, starts it beside a throwaway PostgreSQL and
Mailpit, and runs the spec in the pinned Playwright container. It needs `npm ci` to have run in
`frontend/`. `--image <ref>` tests an image you already have. It exits with the spec's status and
removes its containers. A failed run prints the app's log and leaves a trace under
`frontend/test-results/smoke/`; open it with `npx --no-install playwright show-trace <trace.zip>`.

### Coverage

CI's `coverage` job measures both suites on a pull request and on `main`, puts the totals in the
run's summary, and uploads an lcov file and an HTML report for each side. It sets no threshold: read
it to find code nothing runs, not to reach a number. It counts a line as covered when a test runs it,
whether or not a test would notice it break; mutation testing answers that.

Frontend, into `frontend/coverage/`:

```
cd frontend && npm test -- --coverage
```

Backend, into `backend/target/llvm-cov/html/`. The devcontainer image has neither tool, so the command
installs both in its one-shot container:

```
scripts/dev-cargo.sh "rustup component add llvm-tools && \
  cargo install cargo-llvm-cov --version 0.9.1 --locked --root /tmp/cov && \
  PATH=/tmp/cov/bin:\$PATH && \
  cargo llvm-cov --workspace --locked --no-report && \
  cargo llvm-cov report --html && cargo llvm-cov report"
```

It builds into `backend/target/llvm-cov-target/`, apart from the ordinary build. Remove that directory
afterwards to get the disk space back.

### Mutation testing

A green test proves nothing until the code it guards is broken and it goes red. Before review,
mutate the code your change touched and read what survives. Every surviving mutant is killed by
a test or justified in the pull request, and the survivor list goes to the reviewer.

Backend, with cargo-mutants (pinned in the devcontainer image). Name the test files that cover your
change, without path or extension; the unit tests always run:

```
scripts/mutants.sh --since "$(git merge-base origin/main HEAD)" api_avatar pg_accounts
```

The scope is every backend source line that differs between that commit and your working tree, new
files included. Without `--since` it is your uncommitted work. Diff from the merge base, not from
the tip of `main`, or every commit `main` gained since you branched joins the scope.

Building is most of the cost, so the script builds only the test files you name. A mutant they miss
is run again against the whole workspace, so a short list costs time, not accuracy. Exit 0 means
every mutant was caught; otherwise `backend/target/mutants/mutants.out/` holds the outcomes
(`missed.txt` is the survivor list, `timeout.txt` the ones that hung). To mutate only a round of
fixes, take `id="$(scripts/mutants.sh --snapshot)"` before you start them and pass `--since "$id"`
after.

It builds and tests each mutant in a copy of `backend/`, never in your tree. Each of its two jobs
builds in its own copy, so keep about 50 GB free for a recheck: that was the peak for two jobs on
the full workspace on 2026-12-04. `scripts/test-mutants.sh` is its self-test.

Frontend, with Stryker (pinned in `frontend/package.json`, configured by
`frontend/stryker.config.mjs`), scoped to the source files your change touched. Stryker mutates
whole files, in place: start from a clean tree, run nothing else while it works, and check the tree
afterwards:

```
cd frontend
git status --porcelain .                   # must print nothing
files="$(git diff --name-only --diff-filter=d --relative "$(git merge-base origin/main HEAD)" -- 'src/*.ts' 'src/*.tsx' | grep -v '\.test\.' | paste -sd,)"
[ -n "$files" ] && npx --no-install stryker run --mutate "$files"   # empty: no source file changed
git status --porcelain .                   # must print nothing again
npm run build                              # restored files are newer than dist/
```

Survivors print to the console; the full report is `frontend/reports/mutation/mutation.html`.
The final build matters: the backend's CSP tests refuse a `dist/` older than the sources, and a
restored file has a new modification time.

### After time away

The environment drifts while the project sits idle. The first session after a gap starts with

```
scripts/resume-check.sh
```

which checks free disk (a 30 GB floor), the devcontainer's Rust and the host's Node against the
versions `ci.yml` uses, the dependency audits as CI runs them, an image build that boots to a
healthy `/healthz`, and a clean, signed tree. It prints one line per check and exits 1 if any
check fails. Fix or record each failure before other work. `--skip-image` leaves out the build,
which takes minutes; `scripts/test-resume-check.sh` is its self-test. The base images are pinned
by digest, so the build pulls one only when it is not here yet, and it leaves one image behind,
`localhost/netroll:resume-check`, whose layers the next run starts from.

## Commit messages

Commits follow [Conventional Commits](https://www.conventionalcommits.org/), enforced by the
`commit-msg` hook and again in CI. The subject describes the user-visible change; the body says
why. Pull request titles are commits too: the repository squash-merges, so the title becomes the
subject of the one commit that reaches `main`, and it is what the release tooling reads.

One rule is ours, and CI prints it as:

> `no-story-refs`: the subject and body must not reference internal planning identifiers (epic,
> story, AC, FR or NFR numbers); describe the user-visible change instead. GitHub issue references
> such as `Refs: #123` are fine.

## Docs move with the code

A user-visible change updates `docs/`. The documentation ships inside the image and is served at
`/docs` by every instance, so `mkdocs build --strict` is a gate: a broken internal link fails the
build, and a new page must be added to the `nav` in `mkdocs.yml` or the build fails on the omitted
file.

The how-to guides show each step in a screenshot from `docs/assets/screenshots/`, so a change to a
screen can make an image false. Not every guide has a capture yet. The captures are in
`scripts/docs-capture/captures/`; a file marked `review-evidence` there was made for a review, not
for a guide. To retake a guide's images:

```sh
scripts/docs-capture/run.sh configure-delivery
```

The script builds `frontend/dist`, starts a throwaway Postgres, Mailpit and backend (on port 3100,
or `CAPTURE_PORT`), seeds them through the API, and runs each named capture from
`scripts/docs-capture/captures/` in the pinned Playwright container. It writes the PNGs over the
committed ones; review them with `git diff`. `--out <dir>` writes elsewhere. Everything it starts
is removed when it exits. Do not run it during a backend test run, since both use the same
`cargo` build lock. Type-check the captures from `frontend/` with
`npx --no-install tsc -p ../scripts/docs-capture/tsconfig.json`. Seeded accounts other than the
owner use 0-district placeholder callsigns. A real callsign would pull real callbook data.

## Licence

NetRoll is licensed under the [Reciprocal Public License 1.5](LICENSE.md). It is a reciprocal
licence. The licence's word for running the software is "Deploy", which it defines as using,
serving, sublicensing or distributing it for anything other than your own personal use or
research, including use inside your own business or organisation. When you deploy a modified
version, the licence requires you to make your changes available in source form under the same
licence; its preamble puts it as "once you start running the software you have to start
sharing the software". By opening a pull request you offer your contribution under RPL-1.5,
which is the fourth box in the pull request template.

Every source file opens with the licence's two-line notice, an SPDX identifier and a copyright
line. `scripts/license-notices.sh apply` adds it to a new file, and CI fails a file without it.

## Review

`main` changes only through a pull request: required checks, no force-push, no deletion. Every
pull request is reviewed by the maintainer. The pull request template's four boxes are the
checklist: tests first and green, a conventional subject with no internal references, docs
updated for a user-visible change, and the contribution offered under RPL-1.5.
[SECURITY.md](SECURITY.md) says how to report a vulnerability privately, and
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) applies everywhere.

## Development environment

All toolchains live in the devcontainer, so nothing but the prerequisites below has to be
installed on the host.

**Prerequisites on the host:** Podman or Docker with compose, and `devpod`.

1. **Enable the git hooks**, once per clone, on the host:

   ```
   scripts/bootstrap-hooks.sh
   ```

   This points the clone at the repository's hooks (a gitleaks scan that blocks secret-shaped
   strings, and commitlint on every message) and sets `push.default nothing`. Both writes are
   local to the clone and safe to re-run.

   The `pre-push` hook refuses a `wip/*` branch (rename it to `pr/*` when it is ready to be
   seen) and runs gitleaks, commitlint and `scripts/check-structure.sh` over the commits you
   are about to publish. `git push --no-verify` skips it; CI runs the same checks anyway.

2. **Open the devcontainer:**

   ```
   devpod up .
   ```

   The image in `.devcontainer/` provides rustup, Node and npm.

3. **Start the backing services**, on the host:

   ```
   podman compose up -d
   ```

   PostgreSQL listens on 5432 and Mailpit, a mail catcher, on 1025 with a web UI at
   `http://localhost:8025`. Development mail lands there, so magic links do too.

4. **Build the frontend once, then run the backend**, inside the devcontainer, from the
   repository root:

   ```
   (cd frontend && npm install && npm run build)
   set -a; . ./.env.template; set +a; cargo run --manifest-path backend/Cargo.toml
   ```

   The binary serves the built single-page app, so it needs `frontend/dist` to exist: without
   it the app exits at boot with `static dir "frontend/dist" does not exist or has no
   index.html`. Set `STATIC_DIR` to serve from somewhere else. The cargo workspace is
   `backend/`, which is why the manifest path is explicit while the working directory stays at
   the root where `.env.template` lives.

   `.env.template` is enough to boot as it is. The blank variables are optional, and each one's
   comment says what it does. Leave the SMTP login blank: with one set,
   the app requires STARTTLS, which Mailpit doesn't offer.

5. **Run the frontend dev server**, from `frontend/`, to iterate on the SPA:

   ```
   npm run dev
   ```

   It serves from memory on 5173 and never writes `frontend/dist`, so it does not replace the
   build in step 4.

   Vite serves on 5173, which is what `PUBLIC_BASE_URL` in the template points at, so magic
   links generated in development open the dev server. Request one at `http://localhost:5173`
   and find it in Mailpit.

**Troubleshooting.**

- *PostgreSQL refuses to start after an image bump.* PostgreSQL 18 images keep data in a
  version-specific directory under a single `/var/lib/postgresql` mount; the compose file mounts
  there. A volume created against an older `.../data` path makes the entrypoint refuse to start.
- *Mail to Mailpit fails.* Leave `SMTP_USERNAME` and `SMTP_PASSWORD` empty. A set username makes
  the app require STARTTLS, which the development Mailpit does not offer.
- *The app refuses to boot.* Read the message. A required variable missing, or an optional one
  set to an invalid value, is a deliberate hard boot error; the
  [configuration reference](docs/reference/configuration.md) lists every rule.
- *The app refuses to boot with "migration … was previously applied but is missing in the
  resolved migrations".* Your development database was created by an older migration set. Point
  `DATABASE_URL` at a fresh database (`podman exec netroll-postgres createdb -U netroll <name>`)
  or recreate the volume.
- *A backend test panics naming `NETROLL_TEST_DATABASE_URL` or `NETROLL_REPO_ROOT`.* Run it
  through `scripts/dev-cargo.sh`, which starts the run's PostgreSQL and sets both.

## Pinned build inputs

Every outside image that the build, CI, the compose files and the scripts name is pinned by digest,
and the tools CI installs are pinned by version, apart from the exceptions below. The backend's
`conventions_build_inputs_are_pinned` test refuses an image with no digest, two different references
to one image, a workflow `tool:` with no full version, and `@latest` in a workflow. Name an image
with its registry (`docker.io/…`) in a command or a script: the test cannot see a short name
there, nor a registry that its own list leaves out.
Some things still move between builds: the packages `dnf` and `microdnf` install, the Rust patch
release under `1.97`, the Node release under `22`, the 1Password CLI that `deploy.yml` installs, the
BuildKit image that `docker/setup-buildx-action` starts, and the `ubuntu-latest` runner.

A pin also stops fixes: a patched base image ships only after its pin moves and a release is cut.

**Dependabot moves,** weekly, on `main`: GitHub Actions, the cargo and npm dependencies, the UBI base
images in both Containerfiles, and the outside images in the two compose files. Only patch and minor
GitHub Actions updates merge by themselves. Merge the others by hand with the command in the header of
`.github/workflows/dependabot-auto-merge.yml`, which also says when to give a merge its own subject.

**A person moves** what Dependabot cannot read or is told to leave:

- images in `ci.yml`, in `scripts/` and in the commands in this file and `mkdocs.yml`. A Dependabot
  pull request for PostgreSQL or Mailpit therefore stays red until someone moves the other references
  on its branch;
- the docs image, which also needs `overrides/` and the mermaid bundle checked (see `mkdocs.yml`);
- PostgreSQL majors, which need a data migration;
- three crates, each for the reason beside it in `backend/Cargo.toml`: `tokio` between long-term
  support lines, `aes` only with `aes-gcm`, and `forwarded-header-value` only with `tower_governor`;
- the Playwright image and `sqlx-cli`, which must match `playwright` in `frontend/package-lock.json`
  and `sqlx` in `backend/Cargo.lock`. The `conventions_pins_match_the_lockfiles` test refuses a
  mismatch, so a Dependabot pull request that moves either package stays red until someone moves its
  pin on the same branch;
- `npm` and the `tool:` versions in the workflows, the cargo-llvm-cov version in the command under
  "Coverage", which must match CI's, and rustup, gitleaks, `pre-commit`,
  cargo-mutants and cargo-nextest where the Containerfiles and `ci.yml` install them.

To move one image everywhere, look up the new digest by tag, then replace the old `tag@digest` from
the repository root:

```
skopeo inspect --no-tags --format '{{.Digest}}' docker://<registry>/<image>:<new tag>
old='<old tag>@sha256:<old digest>'
new='<new tag>@sha256:<new digest>'
git grep -lF "$old" -- ':!docs' | xargs sed -i "s|$old|$new|g"
```

For the docs image, which has no tag, `old` and `new` start at `sha256:`. The convention tests fail
if a reference was missed. Podman ignores a tag that stands beside a digest, so nothing notices a tag
that names another release than its digest: copy both from the same lookup.

## Repository layout

| Path | What is in it |
|---|---|
| `backend/crates/netroll-domain` | The rules: types, state machines, fold and replay, port traits. No I/O. |
| `backend/crates/netroll-adapters` | Implementations of the ports: PostgreSQL, SMTP, the egress client, crypto, callbook lookups. |
| `backend/crates/netroll-app` | The axum binary: HTTP routes, the WebSocket, middleware, jobs, composition. |
| `backend/migrations` | sqlx migrations, applied by the app at boot. One initial schema plus whatever has been added since; forward-only, never edited once applied. A plain `CREATE INDEX` is legal only in the initial schema; every later index is `CREATE INDEX CONCURRENTLY` in a `-- no-transaction` file holding exactly one statement. `backend/migrations/README.md` has the rules and the rebuild recipe. |
| `frontend/src/api` | The one HTTP client that every feature API module making a request calls, with the time limit on each request, and the problem type a refused or timed-out one throws. |
| `frontend/src/features` | Feature slices, such as auth, nets, session, discovery, profile and admin. |
| `frontend/src/ui` | Design tokens, layout primitives, shared components, accessibility helpers. |
| `docs/` | The documentation site, built with MkDocs and served by the app at `/docs`. |
| `deploy/` | The production compose file, the env template for an operator, and the example reverse proxy. |
| `scripts/` | Host-side glue: hooks bootstrap, the cargo runner, the checks CI also runs. |

**Conventions.** API paths are kebab-case and plural; JSON is camelCase; errors are RFC 9457
problem+json with a stable `type` slug. Database names are snake_case and ids are UUIDv7. Events
are named `noun.verb` in the past tense: `checkin.added`, `session.closed`. Errors propagate:
domain errors are typed with `thiserror` and never swallowed. Comments explain why, never what.

## Releases

release-please cuts a release from the Conventional Commits on `main`: `fix:` bumps the patch
version, `feat:` the minor, `feat!:` the major, and `docs:` bumps the patch because the
documentation ships inside the image. A published release builds the container image and
deploys the public instance. Batch documentation edits into one change, or you cut a release
per typo.
