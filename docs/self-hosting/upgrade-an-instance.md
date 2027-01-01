---
title: "Upgrade an instance"
description: "Pin a NetRoll image version, upgrade to a new release, verify the boot, and roll back to the previous tag when an upgrade goes wrong."
docType: "howto"
audience: ["self-hoster"]
lastVerified: "2027-01-01"
---

# Upgrade an instance

Move a running instance to a new NetRoll release, and get back to the previous one if you need
to.

## Prerequisites

- [A running instance](quickstart.md).
- A moment when no net is live. A restart pauses every live net for about 30 seconds, or longer if
  net control's console isn't open to reconnect. A session that stays paused for 15 minutes is
  closed and can't be reopened; the net has to start a new one.

## Steps

### Step 1: Pin a version

Pin an explicit tag rather than tracking `latest`, so an upgrade is something you choose:

```yaml
services:
    app:
        image: ${IMAGE_REF:-ghcr.io/nkbooth/netroll}:${IMAGE_TAG:-latest}
```

```bash
# .env
IMAGE_TAG=v1.4.0
```

Releases follow semantic versioning, derived from Conventional Commits. Check the
[CHANGELOG](https://github.com/nkbooth/netroll/blob/main/CHANGELOG.md) before moving
across a major version.

### Step 2: Back up Postgres

Take the dump just before you upgrade. Run every command on this page from the directory that holds
your Compose file, and add the same `-f` if you start the stack with one:

```bash
podman compose exec -T postgres pg_dump -U netroll netroll > netroll-$(date +%F-%H%M%S).sql
grep -l 'PostgreSQL database dump complete' netroll-*.sql
```

The second command lists every complete dump. If the one you just took isn't listed, it failed:
fix that and take it again before you go on. Keep the `-T`. A dump taken without it can hold
terminal line endings and fail to load, so replace any you took that way.

Keep the dump you took on the old release. If you start this guide again after the new release has
booted, a new dump holds the migrated database and can't take you back.

Migrations run automatically at boot, and no image can undo them. Going back across a release
that migrated the database means [restoring this dump](#roll-back), and anything written after
the dump is lost.

Back up the avatar volume too if you care about uploaded avatars — they're the only user data
outside Postgres.

### Step 3: Set the new tag and pull

```bash
# .env
IMAGE_TAG=v1.5.0
```

```bash
podman compose pull
```

Check the mail settings in `.env` before you recreate the container. From v2.0.0 the
app refuses to boot on settings that earlier releases accepted:

- `SMTP_HOST` and `SMTP_PORT` are required. Earlier releases fell back to `localhost:1025`.
- `SMTP_USERNAME` is required unless the relay is on loopback, which inside a container is the
  container itself. If your relay takes mail without a login, set `SMTP_ALLOW_PLAINTEXT=true`;
  mail to it is not encrypted.
- `SMTP_PASSWORD` without `SMTP_USERNAME` is refused. Earlier releases ignored the password.

[Encryption and login](../reference/configuration.md#encryption-and-login) has the exact rule.

Two other changes let the app boot and then limit it, or cut it off from your proxy, so check them
as well:

- **Set `TRUSTED_PROXIES` if the app is behind a proxy.** From v2.0.0 one client can hold 64 live
  connections at once. Left unset, every client behind your proxy counts as that one client, so the
  whole instance stops at 64 open consoles and live pages. `TRUSTED_PROXIES=10.0.0.0/8` fits the
  quickstart stack under Podman, but only if nobody except the proxy can reach the port: a client
  that reaches it directly can choose its own address. The quickstart for 1.0.3 published it on
  every interface (`'8080:3000'`). If your proxy runs on the same host, change that line to
  `'127.0.0.1:8080:3000'`; if not, firewall the port so that only the proxy gets in.
  [Trusted proxies](../reference/configuration.md#trusted-proxies) covers Docker and the rest.
- **Keep your compose file, or read the new one before you copy it.** From v2.0.0
  `deploy/compose.prod.yml` publishes on `127.0.0.1` unless `APP_BIND_ADDRESS` is set, so a proxy
  on another host can no longer reach the app. It also starts the app only once Postgres is
  ready. In your own file, give Postgres the same healthcheck: the app now waits 5 seconds for
  the database at boot, not 30, and then exits and relies on `restart:`.

### Step 4: Recreate the container

```bash
podman compose up -d
```

The new container applies any pending schema migrations at boot before serving traffic.

One of those migrations changes stored data, once. On-close summary email now goes only to a net's
staff: its owners, and accounts given net control, logger or relay on any of its sessions. The first
boot on a release with that rule removes every stored summary address that does not belong to its
net's staff at that moment. That includes staff whose account is disabled, waiting to be deleted or
not yet verified, and anyone whose only role is participant. The addresses are deleted, not hidden,
and rolling the image back does not restore them: only restoring your pre-upgrade backup brings them
back. Webhook and Discord targets are untouched. Tell your net owners to check their [delivery
lists](../nets/configure-delivery.md) after the upgrade and add back anyone who qualifies again.

From v2.0.0 on, stopping the old container is clean (1.0.3 and earlier ignore the signal and are
killed after 10 seconds). On `SIGTERM` (or `SIGINT`) the app stops accepting connections, closes
every live console and public page with the WebSocket `1001` "going away" code, lets in-flight
requests and summary deliveries finish for up to 8 seconds, then exits with status 0 whether or not
they have, inside the 10 seconds Podman and Compose wait before they kill a container. Open consoles
show **Catching up** and reconnect to the new container on their own, with nothing missed. A net
that was live is paused when the new container starts, and nobody can change its roster until it
resumes. It resumes by itself within about 30 seconds of net control's console reconnecting; an
owner, NCS or Logger can choose **Take control** to resume it sooner. If the new container is not
serving within about fifteen to thirty seconds, open consoles stop retrying and show **Out of
sync**; press **Resync** once it is up.

## Verify

```bash
podman compose logs app | tail -30   # no migration or boot errors
curl -s http://localhost:8080/healthz   # {"status":"ok"} once it serves and reaches the database
curl -sI https://netroll.example.com/ | head -1
```

Sign in, open a net, and start a session. If the app is serving pages but a specific feature returns
HTTP 503, an optional variable it depends on is unset — saving QRZ credentials does exactly that
without a `KEK`.

### If the container exits with an index migration error

NetRoll builds every index after the initial schema with `CREATE INDEX CONCURRENTLY`, so an
upgrade never takes a write lock on your live net and session data. The initial schema's own
indexes are plain builds, which costs nothing: that migration runs once, against the empty
database you are creating. The trade-off of the concurrent form is that a build which fails
partway — a lost connection, a restart mid-build, a `statement_timeout` — leaves an **invalid**
index behind. NetRoll cannot clean that up for you: the migration is re-run verbatim on the next
boot, and it then fails against the leftover, so the container keeps exiting until you remove it.

The symptom in `podman compose logs app` is a boot abort naming a `_v2` index:

```text
ERROR netroll_app: while executing migration ...: error returned from database: relation "idx_<name>_v2" already exists
```

!!! warning "A slow migration is not a failed one — check before you drop anything"

    `CREATE INDEX CONCURRENTLY` waits for every transaction that was already open when it
    started, so one long-running query elsewhere makes a perfectly healthy upgrade look
    stalled. A build that is still waiting reports `indisvalid = f` in the detection query
    below — **exactly like a failed one**. Dropping it aborts a build that would have
    succeeded and manufactures the very leftover this section exists to remove.

    Only continue once the app container has **exited** and no concurrent build is still
    running. Nothing below is safe to act on before that.

Confirm nothing is still building:

```bash
podman compose ps                      # the app container must be Exited, not Up
podman compose exec postgres psql -U netroll -d netroll -c \
  "SELECT pid, state, query FROM pg_stat_activity
    WHERE query ILIKE '%CONCURRENTLY%' AND pid <> pg_backend_pid();"
```

An exited app container plus zero rows here means no build is in flight, and anything the next
query reports is a leftover rather than work in progress.

Find the leftovers:

```bash
podman compose exec postgres psql -U netroll -d netroll -c \
  "SELECT indexrelid::regclass AS index_name, indrelid::regclass AS table_name,
          indisvalid, indisready
     FROM pg_index WHERE NOT indisvalid;"
```

`indisready` says how far the build got. It narrows down *where* a build stopped, but on its
own it does not prove that it stopped — the check above is what establishes that:

| `indisvalid` | `indisready` | Reading |
|---|---|---|
| `f` | `f` | Never completed its first build pass. Either it failed there, or it is still waiting for open transactions to finish. |
| `f` | `t` | Completed the build pass and then failed — or is still busy — validating rows. |

With the app container exited and no `CONCURRENTLY` query running, drop each index the query
reports. This is safe to run against a live database — it takes no lock that blocks reads or
writes:

```bash
podman compose exec postgres psql -U netroll -d netroll -c \
  "DROP INDEX CONCURRENTLY IF EXISTS idx_<name>_v2;"
```

Then start the container again. The migration re-runs from a clean slate:

```bash
podman compose up -d
```

If the query returns no rows, the boot failure is something other than a half-built index —
read the full log rather than applying this fix.

### If the container exits with an extension error

The initial schema creates the `pg_trgm` extension, which the title-search indexes are built
on, so this failure happens on a NEW instance's first boot rather than partway through an
upgrade.
The app cannot work around a database that refuses it, so the boot stops there. This is a
**different failure from a half-built index**: the detection query above returns no rows, there
is nothing to drop, and dropping anything would be wrong. The remedy is a privilege or a provider
setting, then a restart.

The symptom in `podman compose logs app` is one of two lines:

```text
ERROR netroll_app: while executing migration ...: error returned from database: permission denied to create extension "pg_trgm"
```

The role the app connects as lacks `CREATE` on the database. This cannot happen on the
quickstart stack — there `netroll` is the superuser the image created — so you are on a database
where the app's role was created separately with fewer rights. On PostgreSQL 13 or newer,
`pg_trgm` is a trusted extension, so `CREATE` on the database is all it needs. Grant it as a
role that can (`<superuser>` below is whatever your server calls that role) and restart:

```bash
podman compose exec postgres psql -U <superuser> -d netroll -c \
  "GRANT CREATE ON DATABASE netroll TO netroll;"
podman compose up -d
```

On PostgreSQL 12 or older, only a superuser can create the extension. Create it yourself once
and restart — the migration is written `IF NOT EXISTS`, so it then succeeds without doing
anything:

```bash
podman compose exec postgres psql -U <superuser> -d netroll -c \
  "CREATE EXTENSION IF NOT EXISTS pg_trgm;"
podman compose up -d
```

```text
ERROR netroll_app: while executing migration ...: error returned from database: could not open extension control file ".../pg_trgm.control"
```

The extension's files are not installed on the server at all. The official `postgres` image
ships them; a distribution package usually puts them in a separate `contrib` package; a managed
provider exposes them through its own extension allow-list. Install or enable `pg_trgm` there,
then restart. There is no in-app setting that turns the requirement off.

## Roll back

If the release you're leaving ran no migration, set `IMAGE_TAG` back to the previous version and
run `podman compose up -d`.

If it did run one, the older release doesn't start: it refuses a database that holds a migration
it doesn't know. Going back from v2.0.0 to 1.0.3 is such a case. The symptom in
`podman compose logs app` is:

```text
ERROR netroll_app: migration ... was previously applied but is missing in the resolved migrations
```

Going back means restoring the dump from Step 2. Everything written since that dump is lost to the
older release: accounts, nets and logged check-ins. You load the dump into a second database,
`netroll_restored`, and then swap it with the live one, `netroll`. Nothing changes until the swap,
and the swap can be undone. You need enough free disk for two copies.

The `image:` line must read `IMAGE_TAG`, as in [Step 1](#step-1-pin-a-version), or the newer release
starts again and migrates the restored database.

1. Load the dump into `netroll_restored`. Put the name of the dump you took on the old release in
   both places. Don't skip the `grep`: a dump that was cut off can load without an error.

    ```bash
    grep -l 'PostgreSQL database dump complete' netroll-YYYY-MM-DD-HHMMSS.sql &&
    podman compose exec -T postgres dropdb -U netroll --if-exists netroll_restored &&
    podman compose exec -T postgres createdb -U netroll netroll_restored &&
    podman compose exec -T postgres psql -q -U netroll -d netroll_restored -v ON_ERROR_STOP=1 \
      < netroll-YYYY-MM-DD-HHMMSS.sql && echo loaded
    ```

    If the last line isn't `loaded`, stop here. `netroll` hasn't changed. Fix the cause or use
    another dump, and run the block again.

2. Set the old tag:

    ```bash
    # .env
    IMAGE_TAG=v1.0.3
    ```

3. Remove the app's container and swap the two databases. Your newer data is then in
   `netroll_newer`:

    ```bash
    podman compose down app &&
    podman compose exec -T postgres psql -U netroll -d postgres -1 -v ON_ERROR_STOP=1 \
      -c 'ALTER DATABASE netroll RENAME TO netroll_newer' \
      -c 'ALTER DATABASE netroll_restored RENAME TO netroll' && echo swapped
    ```

    Use `down app`, which keeps the volumes, rather than `stop app`: a container that keeps failing
    to boot can be restarted after a `stop`, and its connection blocks the swap. If your Compose
    version refuses a service name after `down`, use `podman compose rm -s -f app`.

    If the last line isn't `swapped`, neither database was renamed. The error says why:

    - `netroll` is being accessed by other users: close whatever else is connected to it, and run
      the block again.
    - `netroll_newer` already exists: it is left from an earlier swap. Don't delete it, because it
      can hold your only copy of newer data. If this step already printed `swapped` during this
      rollback, [undo that swap](#undo-the-swap) and start again at step 1. If not, rename it to a
      name that isn't taken yet, and run the block again:

        ```bash
        podman compose exec -T postgres psql -U netroll -d postgres \
          -c 'ALTER DATABASE netroll_newer RENAME TO netroll_older_rollback'
        ```

    To give up, set `IMAGE_TAG` back to the newer release and run `podman compose up -d`.

4. Start the old release:

    ```bash
    podman compose up -d
    ```

5. Sign in and check your nets. Only once they are right, delete the newer database. You can't get
   it back:

    ```bash
    podman compose exec -T postgres dropdb -U netroll netroll_newer
    ```

### Undo the swap

Only do this if step 3 printed `swapped`. If it didn't, there is nothing to undo.

If the old release doesn't start after the swap, or your nets aren't right, the dump is probably not
from the old release. Swap the databases back:

```bash
podman compose down app &&
podman compose exec -T postgres psql -U netroll -d postgres -1 -v ON_ERROR_STOP=1 \
  -c 'ALTER DATABASE netroll RENAME TO netroll_undone' \
  -c 'ALTER DATABASE netroll_newer RENAME TO netroll' && echo undone
```

If the last line isn't `undone`, neither database was renamed:

- A database is being accessed by other users: close the connection and run the block again.
- `netroll_newer` does not exist: the swap is already undone.
- `netroll_undone` already exists: it is left from an earlier undo. Rename it as in step 3, and run
  the block again.

After `undone`, your newer data is in `netroll` again. Start again at step 1 with another dump, or
set `IMAGE_TAG` back to the newer release and run `podman compose up -d`. The restored copy you backed
out of is now `netroll_undone`. Delete it only once a release runs on `netroll` with the data you
expect.

## Related guides

- [Deployment model](deployment-model.md)
- [Configuration reference](../reference/configuration.md)
- [Troubleshooting self-hosting](../troubleshooting/self-hosting.md)
- [Releases](https://github.com/nkbooth/netroll/blob/main/CONTRIBUTING.md#releases) in CONTRIBUTING.md — how versions get cut
