---
title: "Troubleshoot self-hosting"
description: "Fix a self-hosted NetRoll instance: containers that exit at boot, magic-link emails that never send, features returning 503, lost avatars, and blocked webhooks."
docType: "troubleshooting"
audience: ["self-hoster"]
lastVerified: "2027-01-01"
---

# Troubleshoot self-hosting

Problems running your own NetRoll instance. NetRoll validates its configuration at boot and
names the offending variable in the error, so start with the logs — that line usually identifies
the problem outright.

```bash
podman compose logs app | tail -30
```

## The container exits immediately at boot

**Symptoms:** The app container starts and stops. The log ends with a configuration error.

**Cause:** A required variable is missing, or an optional one is set to an invalid value. Both
are deliberate hard failures — a value that looks configured but silently does nothing is worse
than a refusal to start.

**Fix:** Match the error to the variable:

| Error mentions | Fix |
|----------------|-----|
| `DATABASE_URL` | Set a Postgres connection string. There is no fallback. |
| `MAIL_FROM` | Set one valid From address. There is no fallback sender. |
| `SMTP_HOST` must be set, or `SMTP_PORT` | Set both to your relay's host and port, the port a number from 1 to 65535. Neither has a fallback. |
| `SMTP_HOST` is not `localhost` | If the relay is on loopback, write the host as `localhost`, a `127.x.x.x` address or `::1`, with no brackets and no trailing dot. Otherwise set `SMTP_USERNAME` and `SMTP_PASSWORD`. If the relay takes mail without a login and you trust the network to it, set `SMTP_ALLOW_PLAINTEXT=true` instead. |
| `SMTP_PASSWORD` is set but `SMTP_USERNAME` is not | Set both, or neither. |
| `SMTP_ALLOW_PLAINTEXT` must be | Use `true` or `false`. Unset is fine and means `false`. |
| `PUBLIC_BASE_URL` | Set it to the public origin your proxy serves, as an `https://` URL. There is no fallback when unset. Plain `http://` is accepted only for loopback hosts (`localhost`, `127.0.0.1`, `[::1]`); any other scheme, or an empty host, is refused. |
| `PORT` | Use a number from 1 to 65535. `0` is refused because it would bind an ephemeral port. |
| `STATIC_DIR` | Don't set it empty. The path must contain `index.html`. |
| `KEK` | Base64-encoded 32 bytes. Unset is fine; malformed is not. |
| `BOT_MITIGATION_SECRET` | At least 16 bytes. Unset is fine; too short is not. |
| `MAX_NETS_PER_USER`, `MAX_OWNERS_PER_NET` | Positive integers. Zero, negative, and non-numeric are refused. |
| `ADMIN_ACCOUNT_EMAILS` | Remove the blank or malformed entry — often a trailing comma. |
| `AVATAR_DIR` | Give a writable path. The directory is created and probed at boot. |
| `CSP_POLICY` | Don't set it empty, keep it to a single line of visible ASCII, and make sure it names at least one recognised CSP directive. Unset is fine — the app derives its own policy. |
| `CSP_REPORT_ONLY` | Use `true` or `false`. Unset is fine and means enforce. |
| `TRUSTED_PROXIES` | Remove the blank, malformed or too-wide entry the message names. |
| Any other variable | The message says what value it wants; see the configuration reference. |

**Verify:** `podman compose logs app` shows a clean start, and
`curl -s http://localhost:8080/healthz` prints `{"status":"ok"}`.

See the [configuration reference](../reference/configuration.md).

---

## The app boots but no email is sent

**Symptoms:** The instance runs, sign-in requests report success, no email arrives.

**Cause:** The app checks at boot that the relay host is set, that the port is a number from 1 to
65535, and that `MAIL_FROM` is one address. It doesn't check that the host name is valid or that
the login works, and it doesn't connect to the relay, so it can't tell whether the relay answers
or accepts `MAIL_FROM`. Sign-in is a magic link, so this makes the instance unusable even though
it looks healthy.

**Fix:**

1. Check the app logs for SMTP errors. Credentials themselves are never logged.
2. Confirm `SMTP_HOST` and `SMTP_PORT` reach your relay from inside the container.
3. Confirm the relay is authorized to send as `MAIL_FROM`, and that the domain has SPF and DKIM
   for it.
4. With `SMTP_USERNAME` set, confirm the relay offers STARTTLS on `SMTP_PORT`, with a certificate
   from a public CA for the name in `SMTP_HOST`. If either is missing, every send fails. If the relay needs no login, leave
   `SMTP_USERNAME` and `SMTP_PASSWORD` empty; unless the relay is on loopback, that also needs
   `SMTP_ALLOW_PLAINTEXT=true`. See
   [Encryption and login](../reference/configuration.md#encryption-and-login).

**Verify:** Request a magic link and confirm delivery, then follow it to sign in.

---

## A feature returns HTTP 503

**Symptoms:** The app works, but one endpoint consistently returns 503.

**Cause:** An optional feature whose configuration is absent. This is the designed degradation
path, distinct from a boot error.

**Fix:**

- **Saving QRZ credentials:** set `KEK` to a base64-encoded 32 bytes. Once set, don't rotate
  it casually — credentials sealed under the old key become permanently undecryptable.

If the body's `type` is `/errors/request-timeout`, the server took over 30 seconds to answer.
`/errors/socket-limit` means too many live connections: 2,048 for the instance (1,536 for public
live pages), or 64 from one client address. If every visitor hits the second, set
[`TRUSTED_PROXIES`](../reference/configuration.md#trusted-proxies).

**Verify:** The endpoint responds normally after a restart.

---

## Requests fail with 500 or 503 and the log names a class

**Symptoms:** Requests answer `500 /errors/internal` or `503 /errors/storage-unavailable`, and the
app log shows `request failed` lines.

**Cause:** Each 500, and each `503 /errors/storage-unavailable`, leaves one `error` line. It
carries:

- `class`: the kind of fault. `pool-timeout`, `pool-closed`, `connection` and
  `server-unavailable` mean the app could not get or keep a database connection: none was ready in
  time, the pool was closed, the connection broke, or Postgres refused or ended it; these answer
  503. `constraint`, `query`, `decode`, `not-found`, `protocol` and `other` are storage errors
  that answer 500. `internal` and `panic` are failures in the app itself.
- `route`: the route template, such as `/api/net-sessions/{id}/live`, never the requested path.
- `method`: the HTTP method.
- `sqlstate`: the Postgres error code, when the database answered with one.
- `reason`: a fixed description, for `internal` and `panic` only.

A background task that fails logs an `error` line with `loop` (for example `token-retention` or
`delivery-executor`), `class` and `sqlstate`. The maintenance loops run again on their next tick.
A maintenance tick that panics logs an `error` line with its `loop` and `class` as `panicked`, and
that loop also runs its next tick. A `presence-monitor` line that carries `net_session_id` is about
that one session: the tick went on to the others. If the database cannot be reached, the tick
stops and logs one line without `net_session_id`, and the loop tries again on its next tick.

A delivery started when a session closes is not a loop: its line also carries `net_session_id`,
and the delivery sweep picks up what it left. A delivery run the sweep started that did not finish
logs `class` as `panicked` or `cancelled`. A callbook lookup that did not finish logs the same two
classes on a `warn` line.

A live socket logs three kinds of line, each with `net_session_id`:

- `warn`, "socket storage read failed": a database read for the socket failed. `class` and
  `sqlstate` are the storage values above.
- `info`, "socket transport failed": a send or receive on the connection failed. `class` is `io`
  when the connection itself broke, such as a reset, and `protocol` otherwise, such as a
  connection that ended without a close frame. This is usually a client going away, not a fault.
- `info`, "socket fell behind; recovering from storage": `skipped` is the number of live messages
  the socket missed before it caught up from the database.

`protocol` therefore has two meanings. On an `error` or `warn` line it is the storage class: the
database driver could not follow what the server sent. On the `info` transport line it is about
the WebSocket connection, not the database.

None of these lines carry row data, the database's error message, or a panic's text. Rust's own
panic message, written to standard error beside a `panic` or `panicked` line, still can.

**Fix:** For the reachability classes, check that the database is running and accepting
connections. For `pool-timeout`, no connection was ready within `DATABASE_ACQUIRE_TIMEOUT_SECS`:
either every pooled one stayed busy, so look for slow queries or size `DATABASE_MAX_CONNECTIONS`
as the [configuration reference](../reference/configuration.md#database-pool) describes, or the
database refused new connections, so check that it is running and not at its connection limit.
For `constraint` or `query`, look the `sqlstate` up in the Postgres error-code list and report it
with the `route`.

**Verify:** The same request succeeds, and no new `request failed` line appears.

---

## The admin surface is unreachable

**Symptoms:** No admin endpoints work, and the app booted cleanly.

**Cause:** `ADMIN_ACCOUNT_EMAILS` is unset, or an address is listed but no account has
registered under it. Listing an address grants nothing until the account exists.

**Fix:**

1. Add the address to `ADMIN_ACCOUNT_EMAILS` and restart.
2. Sign in at least once with that address to create the account.

**Verify:** The admin endpoints respond for that account.

---

## Avatars disappeared after an upgrade

**Symptoms:** Uploaded avatars are gone; users show Gravatar defaults.

**Cause:** No volume mounted at `AVATAR_DIR`. Avatars are the only user data outside Postgres,
and a deploy replaces the container rather than updating it in place.

**Fix:**

1. Mount a named volume at the avatar directory, `/app/data/avatars` in the published image.
2. Bring the stack up again.

Avatars uploaded before the volume existed are not recoverable. Users can re-upload.

**Verify:** Upload an avatar, recreate the container, and confirm it survives.

---

## The app renders but the console shows CSP violations

**Symptoms:** The page loads, but the browser console reports `Content-Security-Policy`
violations — blocked scripts or styles, or analytics events that never send.

**Cause:** Your reverse proxy is also setting a `Content-Security-Policy`. The app sends its own,
and a browser given two enforces both: the effective policy is their intersection, which nobody
wrote.

**Fix:**

1. Remove the CSP from your proxy configuration. `curl -sI https://your-host/` should show
   exactly one `content-security-policy` header — the app's.
2. To diagnose without blocking anything, set `CSP_REPORT_ONLY=true` and restart: the same
   policy is sent as report-only, so the console shows what *would* be blocked while the page
   keeps working. **Report-only enforces nothing, `frame-ancestors 'none'` included.** That
   directive is the app's only anti-framing rule — it sets no `X-Frame-Options` — so while the
   flag is on, the page is frameable unless your proxy sets `X-Frame-Options: DENY` (the example
   Caddyfile does). Keep the window short, and remove the flag once the proxy is clean.

**Verify:** The console is quiet and, with analytics enabled, events reach your Plausible origin.

---

## The host port serves nothing

**Symptoms:** The container is running and healthy; connecting to the host port gives nothing.

**Cause:** The container side of the port mapping doesn't equal `PORT`.

**Fix:** Make them match. With `PORT=3000`, the mapping is `'127.0.0.1:8080:3000'`. If you
change `PORT`, change the container side of the mapping too. Keep the `127.0.0.1:`: without it
the port is published on every interface, and a client that reaches it directly can write its
own forwarded headers.

**Verify:** `curl -sI http://localhost:8080/` returns 200.

---

## A webhook URL is rejected

**Symptoms:** Saving a delivery webhook fails with a specific message, or delivery never fires.

**Cause:** The egress client refuses URLs it isn't allowed to call. All outbound HTTP shares one
SSRF-guarded client, which is what makes it safe to let net owners type in a URL.

**Fix:**

1. Use HTTPS. Plain HTTP is refused.
2. Use a publicly-routable host. Loopback, link-local, private (RFC 1918 and ULA), and
   cloud-metadata addresses are all refused.
3. Remember the check runs again at delivery time against the pinned resolved IP, so a hostname
   that later resolves into a denied range is still blocked.

**Verify:** The URL saves, and closing a session delivers a signed POST to it.

---

## Live updates or rate limits behave oddly across replicas

**Symptoms:** Nets pause while net control is connected, viewers miss updates, or limits appear
looser than configured.

**Cause:** Live updates, edit locks, net control's heartbeat and the rate limits are kept in one
process's memory. A second replica knows nothing of the first one's.

**Fix:** Run a single app replica. More than one is not supported.

**Verify:** With one replica, nets stay live and limits behave as configured.

---

## Get help

File an issue at
[github.com/nkbooth/netroll/issues](https://github.com/nkbooth/netroll/issues).

Include the image tag you're running, the exact boot error line if there is one, and your
compose file with secrets redacted.

## Related pages

- [Configuration reference](../reference/configuration.md)
- [Self-hosting quickstart](../self-hosting/quickstart.md)
- [Deployment model](../self-hosting/deployment-model.md)
- [Upgrade an instance](../self-hosting/upgrade-an-instance.md)
