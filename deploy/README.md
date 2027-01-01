# Deploying NetRoll

What is in this directory and at the repository root, for someone who wants to run their own
NetRoll instance. The narrative walkthrough is the
[self-hosting quickstart](../docs/self-hosting/quickstart.md); this file is the record of what
each shipped file is, which one you copy, every environment variable the templates set, and
how the reverse proxy and the app split the work.

## The files

| File | What it is |
|---|---|
| `Containerfile` | The image recipe. `podman build -f Containerfile .` builds the Rust binary, the frontend and the documentation into one image. |
| `compose.yaml` (root) | Development backing services only: PostgreSQL and the Mailpit mail catcher. It runs no app container. Not a deployment file. |
| `deploy/compose.prod.yml` | The app stack: an `app` service on the published image and a `postgres` service. This is the file a self-hoster copies. |
| `.env.template` (root) | The development values for the variables the app reads. If you start your own `.env` from it, delete `AVATAR_DIR` (the image sets it), replace `MAIL_FROM` and every value that points at `localhost` or `admin@example.com`, and add `POSTGRES_PASSWORD`. A handful the app reads but neither template sets — `STATIC_DIR`, `RUST_LOG`, `CSP_POLICY`, `CSP_REPORT_ONLY`, `SMTP_ALLOW_PLAINTEXT` — are in the [configuration reference](../docs/reference/configuration.md). |
| `deploy/.env.production.tpl` | The production set for the GitHub workflow: secrets and instance values as 1Password `op://netroll-deploy/…` references, policy values in plain text. Rendered with `op inject`; inert without a 1Password service account. |
| `deploy/rollout.sh` | The host side of the GitHub workflow: swaps in a new `.env` and compose file, waits for `/healthz`, and rolls back both when the new release never turns healthy. |
| `deploy/reverse-proxy/Caddyfile.example` | A Caddy 2 front door that terminates TLS, sets the headers the app does not, and deliberately sets no Content Security Policy. |

## Run it

1. Copy `deploy/compose.prod.yml` to a directory on the host and write a `.env` beside it.
2. Set the values the stack refuses to start without: `DATABASE_URL`, `MAIL_FROM`,
   `PUBLIC_BASE_URL`, `SMTP_HOST`, `SMTP_PORT` and `POSTGRES_PASSWORD` (the password in
   `DATABASE_URL` and `POSTGRES_PASSWORD` must agree, since the compose file hands the second to
   PostgreSQL). Set `SMTP_USERNAME` and `SMTP_PASSWORD` too: without a login the app refuses any
   relay that is not on loopback, unless you set `SMTP_ALLOW_PLAINTEXT=true`. The app starts
   without `TRUSTED_PROXIES`, but then everyone behind your proxy shares one client's 64 live
   sockets; see [The reverse proxy](#the-reverse-proxy).
3. Check the port line. The shipped file publishes `3001:3000` on `APP_BIND_ADDRESS`, which
   defaults to `127.0.0.1`. The host side is yours to change; the container side must equal
   `PORT`, which defaults to `3000`. A proxy on another host needs `APP_BIND_ADDRESS` set to an
   address it can reach; see [The reverse proxy](#the-reverse-proxy).
4. `podman compose -f compose.prod.yml up -d`. The app applies its own schema at boot; there is
   no separate migration step. `curl -s http://localhost:3001/healthz` prints
   `{"status":"ok"}` once it is serving and can reach the database. If you set
   `APP_BIND_ADDRESS`, nothing listens on loopback: put that address in place of `localhost`.
5. Point your reverse proxy at the published port and terminate TLS there. Open your public
   URL, request a magic link, and open the emailed link.

Every variable is described in the [configuration reference](../docs/reference/configuration.md).

## Environment variables

The table names every variable the two templates set. `scripts/check-env-docs.sh` compares its
first column with the templates and exits non-zero when they disagree; run it after adding a
variable to a template, and add the row here in the same change. The `Required` column says whether the stack refuses to
start without a value — for every variable but `POSTGRES_PASSWORD` that means the app's own
boot check; `POSTGRES_PASSWORD` is required by the `postgres` service, and the app only ever
sees it inside `DATABASE_URL`.

<!-- env-table:start -->
| Variable | Required | What it is |
|---|---|---|
| `ADMIN_ACCOUNT_EMAILS` | no | Comma-separated emails granted the admin surface once an account exists under them. Empty means no admins. |
| `APP_BIND_ADDRESS` | no | Host address `compose.prod.yml` publishes the app's port on. Read by compose, never by the app. Default `127.0.0.1`; set it to a private address only your proxy can reach when the proxy is on another host. |
| `AVATAR_DIR` | no | Directory uploaded avatars are written to. Baked into the image as `/app/data/avatars`; mount a volume there. |
| `BOT_MITIGATION_SECRET` | no | HMAC secret for the signup and net-creation form tokens. Empty disables the mitigation; at least 16 bytes when set. |
| `DATABASE_ACQUIRE_TIMEOUT_SECS` | no | Seconds a request waits for a free database connection before it fails. Default 5. |
| `DATABASE_MAX_CONNECTIONS` | no | Most connections the app holds open to Postgres. Default 10; keep it well under Postgres's `max_connections`. |
| `DATABASE_URL` | yes | PostgreSQL connection URL. In the compose stack the host is `postgres`. |
| `KEK` | no | Base64 32-byte key that seals stored QRZ credentials. Empty leaves QRZ features off. Not rotatable: every stored credential is sealed under it. |
| `KOFI_USERNAME` | no | Ko-fi username behind the footer support link. Empty renders no link. |
| `MAGIC_LINK_AGGREGATE_SENDS_PER_HOUR` | no | Instance-wide ceiling on magic-link email per hour. Default 60. |
| `MAGIC_LINK_RESERVE_SENDS_PER_HOUR` | no | Reserve budget for addresses that signed in recently, drawn on once the ceiling, or the client's share of it, is spent. Default 120. |
| `MAIL_FROM` | yes | The From address on every outgoing email. |
| `MAX_NETS_PER_USER` | no | Active nets one account may own. Default 7. |
| `MAX_OWNERS_PER_NET` | no | Owners one net may have. Default 5. |
| `PLAUSIBLE_DOMAIN` | no | Site domain reported to a Plausible instance. Empty means analytics is entirely off. |
| `PLAUSIBLE_SCRIPT_HOST` | no | Origin of a self-hosted Plausible. Not used when `PLAUSIBLE_DOMAIN` is empty, but must be an http(s) URL if set. |
| `PORT` | no | Port the binary listens on inside the container. Default 3000; must match the container side of the compose port mapping. |
| `POSTGRES_PASSWORD` | yes | Password the compose file hands the `postgres` service. Must match the password inside `DATABASE_URL`. |
| `PUBLIC_BASE_URL` | yes | The public origin emailed magic links point at. Must be `https://` except on loopback. |
| `SMTP_HOST` | yes | SMTP relay host. Without a working relay nobody can sign in. |
| `SMTP_PASSWORD` | no | SMTP password. Refused at boot when `SMTP_USERNAME` is empty. |
| `SMTP_PORT` | yes | SMTP relay port. |
| `SMTP_USERNAME` | unless the relay is on loopback or `SMTP_ALLOW_PLAINTEXT=true` | SMTP username. Set, the app requires STARTTLS and logs in. Empty, it sends with neither, which boot refuses off loopback unless `SMTP_ALLOW_PLAINTEXT=true`. In a container, loopback is the container itself. |
| `SUMMARY_MAIL_SENDS_PER_HOUR` | no | Instance-wide ceiling on on-close summary email per hour, one per recipient per close. Separate from the magic-link budgets. Default 60. |
| `TOKEN_RETENTION_DAYS` | no | Days dead sign-in tokens and sessions are kept before the hourly sweep deletes them. Default 30. |
| `TRUSTED_PROXIES` | no | Comma-separated CIDRs or IPs of the proxies whose `X-Forwarded-For` the app believes. Empty, the rate limiters believe every peer, every client behind a proxy shares one client's 64 live sockets, and boot logs a warning. |
<!-- env-table:end -->

The `CSP_POLICY` and `CSP_REPORT_ONLY` overrides are documented in the configuration reference
and left unset in both templates on purpose; the derived policy is the one to run.
`SMTP_ALLOW_PLAINTEXT` is a commented-out line in both, for a relay that takes mail without a login.

### Compose-only values

- `IMAGE_REF` is the image repository `compose.prod.yml` pulls, without a tag. It defaults to
  `ghcr.io/nkbooth/netroll`; set it when you run an image you built and pushed yourself.
- `IMAGE_TAG` is interpolated by `compose.prod.yml` and is not read by the app. It defaults to
  `latest`; set it to a version tag for a pinned deploy. The GitHub workflow writes it as
  `<tag>@sha256:…`, so a rollback names the exact image even after a tag is re-pushed.
- `APP_BIND_ADDRESS` is interpolated by `compose.prod.yml` into the port line and is not read by
  the app. It defaults to `127.0.0.1`. An IPv6 address must be written in brackets
  (`[fd00::10]`), or compose cannot tell its colons from the port separators.
- `POSTGRES_PASSWORD` does double duty: the compose file passes it to the `postgres` service,
  and the app reads the same password inside `DATABASE_URL`.

## The reverse proxy

The proxy and the app split the response headers, and the split matters.

- **The proxy sets** HSTS, because it terminates TLS, plus `Permissions-Policy`,
  `X-Frame-Options`, and `X-Robots-Tag: noindex` on `/nets/t/*` so a permalink carrying its
  access token stays out of search indexes.
- **The app sets** `X-Content-Type-Options` and `Referrer-Policy` on every response its router
  produces, so the proxy does not need to. It also sends a Content Security Policy on every HTML
  response, derived from `PUBLIC_BASE_URL` and `PLAUSIBLE_SCRIPT_HOST`. A proxy that sets a CSP
  too produces two, and a browser enforces their intersection, which breaks the app the first
  time the two disagree. Do not set a CSP at the proxy.

The app must be reachable only through the proxy. The rate limiters key on the client address,
and behind a proxy that address comes from `X-Forwarded-For`, which any client can write. Two
settings hold the line:

- **The bind address keeps clients out.** `compose.prod.yml` publishes on `APP_BIND_ADDRESS`,
  loopback by default. When the proxy is on another host, bind a private address and let that
  network's policy (a tailnet ACL, say) or the host firewall admit only the proxy. Rootless
  podman does not bypass firewalld.
- **`TRUSTED_PROXIES` says whose header to believe.** With it set, forwarded headers count only
  from a peer inside it, and the client is the rightmost `X-Forwarded-For` hop outside it;
  `X-Real-Ip` and `Forwarded` are ignored. Unset, the rate limiters believe every peer's header, as
  before the setting existed, and the app logs a warning at boot. The cap on live sockets, 64 per
  client, believes none: behind a proxy every client then shares those 64, and that caps the whole
  instance.

Name the address your app actually sees, which is not always the proxy's. Under rootless port
publishing on a compose network, every connection reaches the app from its own container
address, whoever made it. That is why the production template trusts podman's private
`10.0.0.0/8`, where compose allocates that address, and why the bind address, not
`TRUSTED_PROXIES`, is what stops a direct client.

Three things to know before choosing the value:

- **The range must hold proxies only.** A client whose own address is inside it can forge a
  hop. `10.0.0.0/8` is safe on the shipped stack because the bind address keeps everyone but the
  proxy off the port; do not use it where clients on a `10.x` LAN can reach the app directly.
- **`10.0.0.0/8` fits podman.** Docker allocates its default networks from `172.16.0.0/12` first,
  and an IPv6-enabled network hands out unique local addresses (`fd00::/8`). Name the range
  your runtime uses.
- **Some entries are refused at boot.** A zero-length prefix (`0.0.0.0/0`, `::/0`) would trust
  every address. An IPv6 range that holds the IPv4-mapped block `::ffff:0:0/96` (`::/64`, say)
  looks as if it covers IPv4 and would match no IPv4 peer. The app names the entry and exits.
  An IPv4-mapped entry such as `::ffff:192.0.2.0/120` is read as its IPv4 range, `192.0.2.0/24`.

For the rate limiters, leaving it unset is only safe behind a proxy that overwrites
`X-Forwarded-For`, as Caddy does. Behind one that appends to it (nginx's
`$proxy_add_x_forwarded_for`), the unset reading takes the leftmost address, which the client wrote,
so a client chooses its own bucket.

The app tells you when the value does not fit. With `TRUSTED_PROXIES` set, the first rate-limited
request or live-socket connection that shows one of these logs one warning per boot, naming the
peer:

- forwarded headers arrived from a peer outside the set, and were ignored;
- a peer inside the set sent no usable `X-Forwarded-For`, so it was limited as one client.

Either means clients may be sharing one rate-limit bucket and one client's 64 live sockets. On the shipped stack, loading the site
directly on the published port arrives from inside `10.0.0.0/8` with no `X-Forwarded-For` and can be
what spends the warning; a `/healthz` probe can't. To find the address your app sees, set
`TRUSTED_PROXIES` to a placeholder that holds no real peer (`127.0.0.1/32`) and open the site
through the proxy: the warning, and a `RUST_LOG=netroll_app=debug` line for every later such
request, name the peer. Nothing is logged per request while the setting is unset, or once the peer
is inside the set.

If the bind address is a tailnet address, the app's container can start before the tailnet is
up after a reboot and fail to bind; either set `net.ipv4.ip_nonlocal_bind=1` on the host or
order podman's restart unit after `tailscaled`.

`deploy/reverse-proxy/Caddyfile.example` is that split written down; the configuration
reference's "Content Security Policy" section covers the derived policy.

## Upgrading and rolling back

**Take a database dump first**, as [upgrade an instance](../docs/self-hosting/upgrade-an-instance.md)
shows in Step 2, adding `-f compose.prod.yml` to its commands. Without one there is no way back across a release that carried a migration.

Then set `IMAGE_TAG` to the release you want, then `podman compose -f compose.prod.yml pull` and
`up -d`. Roll back by editing `IMAGE_TAG` down and running the same two commands. The app
migrates its schema forward at boot and never backward, so
across a release that carried a migration, follow that page's "Roll back" section instead.

## Deploying with the GitHub workflow

`.github/workflows/deploy.yml` builds the image, pushes it, and rolls it out on one host over
SSH. It deploys the public instance, and every value specific to that instance is something you
set, not something you edit out. Nothing in it is required to self-host; the steps above are
the whole of that.

### What it does

- **When it runs:** a published release, or a manual dispatch from the Actions tab with an
  optional tag. It never runs for a pull request, and a merge to `main` doesn't deploy.
- **`build`** (`contents: read`, `packages: write`): generates the cargo and npm SBOMs, builds and
  pushes `IMAGE_REF:<tag>`, and attaches the SBOMs to the pushed image. `latest` moves for a
  published release tagged plain `vX.Y.Z` that is not a prerelease, and for any plain `vX.Y.Z` you
  dispatch, an older one included. It never moves for a dispatch with no tag. `latest` itself is
  refused as a tag.
- **`deploy`** (`contents: read`, `packages: read`, `id-token: write`, environment
  `hero-production`): loads the host details and SSH key from 1Password, joins Tailscale if you
  configured it, renders `.env.next` from `deploy/.env.production.tpl` with `IMAGE_TAG` pinned to
  the pushed digest, copies it into the deploy directory with `compose.prod.yml` (as
  `compose.yml.next`) and `rollout.sh`, logs the host into GHCR with the run's own short-lived
  token, and runs `rollout.sh`.
- **`rollout.sh`** pulls the new image, keeps the current `.env` and `compose.yml` as
  `.previous`, moves the `.next` pair into place, runs `up -d`, and polls `/healthz` for two
  minutes. If the new release never answers `ok`, it puts the `.previous` pair back, runs
  `up -d` again, and polls that. It exits `0` when the new release is healthy, `1` when nothing
  changed (no `.next` files, or the pull failed), `2` when it rolled back to a healthy stack,
  `3` when the rollback is unhealthy too, and `4` when a first deploy failed with nothing to
  roll back to.
  It never touches the database and takes no dump, so take one yourself before you publish or dispatch
  a release that carries a migration. A rollback across a release that carried a migration fails its
  own health check by design, because the older binary refuses the newer schema; restore the
  dump as [upgrade an instance](../docs/self-hosting/upgrade-an-instance.md) describes.

The host, user and path live in the vault, not in repository variables: loaded secrets are
masked in the run log, variables are not, and a public repository's run logs are public.

### A fork is inert until you arm it

- GitHub disables Actions on a fork until you enable them.
- A fork inherits no secrets, no variables and no environment rules.
- Without `OP_SERVICE_ACCOUNT_TOKEN` the `deploy` job stops at its first 1Password step. The
  `op://` references in the repository are names, not values.

### Arm it for your own host

1. **Create a 1Password vault named `netroll-deploy`** holding these items. Item and field names
   are what the workflow and the template read, so keep them exactly.

    | Item | Fields | Read by |
    |---|---|---|
    | `deploy-target` | `host`, `user`, `path` | the workflow: the SSH host, the deploy user, and the deploy directory relative to that user's home |
    | `deploy-ssh` | `private-key`, `host-key` | the workflow: an SSH private key the deploy user accepts, and the host's full `known_hosts` line |
    | `database` | `url`, `password` | `.env`: `DATABASE_URL` (host `postgres`) and `POSTGRES_PASSWORD` |
    | `smtp` | `host`, `port`, `username`, `password` | `.env`: the `SMTP_*` values |
    | `kek` | `key` | `.env`: `KEK` |
    | `bot-mitigation` | `secret` | `.env`: `BOT_MITIGATION_SECRET` |
    | `instance` | `mail-from`, `public-base-url`, `admin-emails`, `plausible-domain`, `plausible-script-host`, `kofi-username`, `bind-address` | `.env`: the values that identify your instance |

    For an optional integration you don't use — analytics, the Ko-fi link, `KEK`, bot
    mitigation — delete its line from your copy of `deploy/.env.production.tpl` rather than
    leaving the field empty. Delete the `APP_BIND_ADDRESS` line too if your proxy runs on the
    same host as the app.
2. **Create a service account that can read that one vault and nothing else:**
   `op service-account create netroll-deploy-ci --vault netroll-deploy:read_items`. A service
   account can't be re-scoped after it's created, so get this right the first time; a leaked
   token then reads deploy secrets and writes nothing.
3. **Create the environment `hero-production`** in the repository's settings and add the
   token as the environment secret `OP_SERVICE_ACCOUNT_TOKEN`, so only the `deploy` job can
   read it. On a public repository, give the environment a required reviewer: no secret is
   loaded until someone approves the run.
4. **Set the repository variable `IMAGE_REF`** to an image repository your workflow can push to,
   such as `ghcr.io/<owner>/netroll`. The default is the upstream repository, which a fork can't
   push to. If the host is reachable only over Tailscale, create a Tailscale federated identity
   credential for GitHub Actions instead of storing a secret. Give it the `auth_keys` scope and
   the tags the runner should carry. Its subject must be this repository's OIDC subject for the
   environment, `repo:<owner>/<repo>:environment:hero-production` (repositories using immutable
   subjects need the `repo:<owner>@<id>/<repo>@<id>:` prefix that
   `gh api repos/<owner>/<repo>/actions/oidc/customization/sub` reports). Then set
   `TS_OIDC_CLIENT_ID`, `TS_OIDC_AUDIENCE`, and `TS_TAGS` (comma-separated) from it.
5. **Prepare the host.** `rollout.sh` needs rootless Podman with `podman compose`, `curl`
   inside the image (it ships one), and a lingering systemd user session for the deploy user
   (`loginctl enable-linger <user>`) so containers and their health checks keep running with
   nobody logged in. The deploy user must accept the `deploy-ssh` key. Choose the deploy
   directory once: the compose project, and so the names of the data volumes, come from its
   basename, and moving it later starts the stack on empty volumes.
6. **Publish a release, or dispatch the workflow.** The first deploy has no `.env` to roll back
   to; `rollout.sh` says so if it fails.
7. **Optional: automatic releases.** `release-please.yml` opens release PRs and publishes the
   release when one merges, running as a GitHub App because the repository forbids Actions from
   creating pull requests. Create an App with repository permissions `contents`, `issues` and
   `pull-requests` set to write, install it on your repository only, and set the repository
   variable `RELEASE_APP_CLIENT_ID` and the repository secret `RELEASE_APP_PRIVATE_KEY`. Until
   that variable is set the workflow is skipped, and you publish releases by hand.

## What the public instance does that this workflow doesn't

The instance at `netroll.n1cck.radio` adds three things around the same image and compose file:

- TLS termination and HSTS at a separate reverse proxy.
- Database backups taken and kept off the repository.
- A private network as the transport between the deploy workflow and the host.

Nothing in this repository depends on any of them.
