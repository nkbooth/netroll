---
title: "Configuration"
description: "Every environment variable NetRoll reads, its type, default, and whether an invalid value is a hard boot error or degrades the feature that uses it."
docType: "reference"
audience: ["self-hoster", "contributor"]
lastVerified: "2027-01-01"
---

# Configuration

NetRoll is configured entirely through environment variables. This page lists every variable the
app reads.

Two behaviours recur throughout and are worth knowing before you read the tables:

- **Unset optional variables degrade cleanly.** No encryption key means saving QRZ credentials
  returns HTTP 503; no admin emails means the admin surface is unreachable; no analytics domain
  means no tracker is ever downloaded.
- **Set-but-invalid values are hard boot errors.** A value that looks configured but silently
  does nothing is treated as worse than a refusal to start. Some values aren't checked:
  `PLAUSIBLE_DOMAIN`, `KOFI_USERNAME` and `RUST_LOG`. A wrong SMTP host name or login shows only
  when mail is sent.

## Core

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `PORT` | integer | No | `3000` | TCP listen port. Non-numeric, out of range, or `0` is a boot error. |
| `STATIC_DIR` | path | No | `frontend/dist` | Directory holding the built SPA. Baked into the container image. Set-but-empty is a boot error, as is a path with no `index.html`. |
| `DATABASE_URL` | string | **Yes** | — | Postgres connection string. Unset or empty is a boot error — there is no fallback. |
| `DATABASE_MAX_CONNECTIONS` | integer | No | `10` | The most connections the server holds open to Postgres at once. A whole number from 1 to 1000; `0`, a negative or non-numeric value, or anything above 1000 is a boot error. See [Database pool](#database-pool). |
| `DATABASE_ACQUIRE_TIMEOUT_SECS` | integer | No | `5` | Seconds a request waits for a free connection when every one is in use, before it fails. A whole number from 1 to 300; `0`, a fraction, a negative or non-numeric value, or anything above 300 is a boot error. |
| `PUBLIC_BASE_URL` | URL | **Yes** | — | Base URL emailed magic links point at; set it to the public origin your reverse proxy serves. Unset or empty is a boot error — there is no dev-server fallback. Must be an `https://` origin: any other scheme, an empty host, or plain `http://` on anything but a loopback host (`localhost`, `127.0.0.1`, `[::1]`) is a boot error. A trailing slash is stripped. |
| `RUST_LOG` | string | No | `info` | What the app logs: a level, or `target=level` pairs separated by commas, such as `netroll_app=debug`. An invalid value falls back to `info`. |

### Database pool

Every request that reads or writes data, every WebSocket connect, each authenticated socket's
30-second re-check and the background jobs (account deletion, recurring occurrences, the presence
monitor, retention and the delivery sweeper) share the one pool `DATABASE_MAX_CONNECTIONS` sizes.

Postgres refuses a connection past its own `max_connections` (100 by default), counting every
client: this server, a second instance, a backup job, a `psql` session, and the slots Postgres
keeps for superusers (`superuser_reserved_connections`, 3 by default). Keep
`DATABASE_MAX_CONNECTIONS` times the number of NetRoll processes well below what those leave. The
default of 10 is the pool size every earlier release ran with.

When every connection is busy, a request waits up to `DATABASE_ACQUIRE_TIMEOUT_SECS` for one and
then fails with `503 /errors/storage-unavailable` and `Retry-After: 5` (fixed; it does not follow
this setting). The default wait is 5 seconds. Earlier releases waited 30 seconds, the database
library's own default, so a starved pool now fails a request sooner than it did. At the default
the wait is shorter than the server's 30-second request timeout, so a starved pool fails the
request before that bound answers. Set to 30 or more, the request timeout answers first, with
`503 /errors/request-timeout`, while the request is still waiting for a connection.

## Email

Sign-in is a magic link, so an instance without working SMTP is one nobody can log in to. The app
refuses to boot without `SMTP_HOST`, `SMTP_PORT` and `MAIL_FROM`, or with settings that would send
mail in clear to another host without your opt-in. It opens no SMTP connection at boot, so a wrong
host, port or password shows up only when a message fails to send.

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `SMTP_HOST` | hostname | **Yes** | — | SMTP relay host. Unset or blank is a boot error — there is no `localhost` fallback. |
| `SMTP_PORT` | integer | **Yes** | — | SMTP relay port, usually `587`. Unset, non-numeric or out of range is a boot error. |
| `SMTP_USERNAME` | string | Unless the relay is on loopback or `SMTP_ALLOW_PLAINTEXT=true` | empty | Login for the relay. Setting it also turns on TLS; see [Encryption and login](#encryption-and-login). Blank counts as empty. |
| `SMTP_PASSWORD` | string | No | empty | Password for `SMTP_USERNAME`. Set without a username, it is a boot error. A username without a password is not, and the relay decides. |
| `SMTP_ALLOW_PLAINTEXT` | `true` / `false` | No | `false` | `true` accepts a relay that is not on loopback with no login and no TLS. Case and surrounding spaces don't matter. Any other value, blank included, is a boot error. |
| `MAIL_FROM` | string | **Yes** | — | The From address on every outgoing email, bare or as `Display Name <user@domain>`. Unset or malformed is a boot error — there is no fallback sender. Must be an address the relay is authorized to send as. |

### Encryption and login

`SMTP_USERNAME` decides how the app talks to the relay:

- **Set:** the app requires STARTTLS, then logs in. If the relay doesn't offer STARTTLS, or its
  certificate isn't trusted, the send fails; the login and the message are never sent in clear.
  The certificate must be for the name in `SMTP_HOST` and come from a public CA: the app carries
  its own list of CAs and doesn't read the system trust store.
  A connection that is TLS from the start (port 465) isn't supported.
- **Empty:** the app sends with no TLS and no login. Boot refuses this unless `SMTP_HOST` is
  loopback or you opt in with `SMTP_ALLOW_PLAINTEXT=true`. Loopback means `localhost`, a
  `127.x.x.x` address or `::1`, written without brackets or a trailing dot; names are compared,
  not looked up.

Inside a container, loopback is the container itself. A relay in another container or on the
host is not on loopback, so it needs a login, or the opt-in if it takes mail without one. Opt in
only when you trust the network between the app and the relay: sign-in links cross it unencrypted.
With a username set, the opt-in changes nothing and TLS is still required.

## Envelope encryption

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `KEK` | base64 | No | none | Instance key-encryption key for stored QRZ credentials. Base64-encoded 32 bytes for AES-256. Unset means the app boots normally and saving QRZ credentials returns HTTP 503. Present but malformed — bad base64 or wrong length — is a boot error. |

Mint one with:

```bash
openssl rand -base64 32
```

The key is injected at runtime and never written to Postgres or backups. **Do not rotate it
casually**: every credential sealed under the old key becomes permanently undecryptable.

## Resource caps

Plain integers, not secrets. Unset uses the documented default; a set-but-invalid value — zero,
negative, or non-numeric — is a boot error rather than a silent fallback.

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `MAX_NETS_PER_USER` | integer | No | `7` | Maximum active, non-archived nets one account may own. |
| `MAX_OWNERS_PER_NET` | integer | No | `5` | Maximum owners on one net. |

**Caution on raising `MAX_NETS_PER_USER`.** The net-creation rate limiter has a fixed burst of
12, which is not configurable by environment. Set the cap to 12 or higher and a user filling
their whole quota in one sitting may be throttled before reaching it. The app logs a boot-time
warning when the two are in that relationship; raising the burst itself requires a source change.

## Outbound mail budgets

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `MAGIC_LINK_AGGREGATE_SENDS_PER_HOUR` | integer | No | `60` | Instance-wide ceiling on outbound magic-link email, in sustained sends per hour across all addresses combined. The first hour after a restart allows up to twice this — see "What these numbers actually cap". Zero, negative, or non-numeric is a boot error. |
| `MAGIC_LINK_RESERVE_SENDS_PER_HOUR` | integer | No | `120` | Second-tier budget, in sustained sends per hour, drawn on only once the ceiling above, or the client's share of it, is spent, and only for addresses that signed in on this instance recently (or, on the authenticated email-change path, for any signed-in caller). Same first-hour doubling. Zero, negative, or non-numeric is a boot error. |
| `SUMMARY_MAIL_SENDS_PER_HOUR` | integer | No | `60` | Instance-wide ceiling on on-close summary email, in sustained sends per hour, one per recipient per close. A separate pool from the two above. Same first-hour doubling. Zero, negative, or non-numeric is a boot error. |

The two magic-link budgets are **independent of, and not a replacement for, the per-address
quota** of 3 magic-link requests per address per 15 minutes. That quota is fixed in source and has its own budget for
every address, so cycling a harvested address list would otherwise drive unbounded mail through
your SMTP relay. Both limits are in force, and the per-address one is evaluated first — a
single-address abuser still gets an honest `429`.

The two budgets work as one two-tier cap. **Every** magic-link request within its client's share
(below) draws on `MAGIC_LINK_AGGREGATE_SENDS_PER_HOUR` first, whoever it is for. Only when that
budget or that share is spent may an address that completed a sign-in on this instance within the
last 30 days fall back to `MAGIC_LINK_RESERVE_SENDS_PER_HOUR`. Everything else is dropped.

That reserve is what keeps an abuse campaign against unknown addresses from locking your own
users out of the only sign-in path the app has — but it is a budget, not a guarantee, and it can
itself be drained. See "What the reserve does and does not promise" below. The set of
recently-signed-in addresses is held in memory and is emptied by a restart.

Requests over both budgets get the same `202 Accepted`, with no mail sent and no token issued,
that a successful request gets. This is deliberate: a distinguishable response would let a caller
probe which addresses have accounts.

**The authenticated email-change path spends these same two budgets.** `POST
/api/accounts/me/email-change` mails a confirmation link to the new address, and that send draws
on `MAGIC_LINK_AGGREGATE_SENDS_PER_HOUR` first and `MAGIC_LINK_RESERVE_SENDS_PER_HOUR` second, the
same order a magic-link request uses — so confirmation-link sends across both endpoints stay
bounded by general + reserve, whichever endpoint drove them. (The one courtesy notice mailed to
the *old* address when a change is confirmed is not drawn from either budget; it is bounded by the
confirmations, at most one per admitted request.) Who may fall back to the reserve differs: any
signed-in, consented caller qualifies, not the recently-signed-in-address set above. The caller's
live session is the proof of control; the address being mailed is not one the caller has proven
control of, and gating on whether *it* has signed in here would let the response reveal that.
A capped email-change request is the same silent `202` — no mail, no token, and the
"is that address already taken" check is skipped too, so the cap cannot be used to probe accounts.

**One client gets only a share of the general budget.** A magic-link request may draw on
`MAGIC_LINK_AGGREGATE_SENDS_PER_HOUR` only while its client address has share left: a bucket of
10 per client that refills one every 6 minutes. The share is fixed in source and
not configurable, because its job is to stop one source using up first-time sign-in for everyone.
An IPv4 client is one address. IPv6 clients are grouped by their /64, the block one subscriber is
normally given, so rotating addresses inside it buys nothing. The client address is the one
`TRUSTED_PROXIES` decides. Unset, that is the leftmost address in `X-Forwarded-For`, so a client
that can write that header can choose its bucket. Set to a list that doesn't name your proxy, every
client behind the proxy shares one bucket. A request past its share still falls back to
`MAGIC_LINK_RESERVE_SENDS_PER_HOUR` if the email address it asks for has signed in here in the
last 30 days (and the reserve has room), and otherwise gets the same silent `202` as any capped
request.

That has a cost for clients behind one shared address, like a club on one NAT or a hamfest's
Wi-Fi: once more than 10 sign-in requests (anyone's, returning members' included) arrive from
that address faster than one per 6 minutes, the next first-time sign-ins get no mail and no
error until the share refills, however much of the general budget is left. Members who have
signed in here in the last 30 days still get through on the reserve, while the reserve lasts
(see below).

The email-change path carries the same share keyed on the account; today the per-account quota
below is tighter, so the share only matters if that quota is ever loosened.

So that one account cannot drain the shared budget by itself, the email-change path also carries
a **per-account quota**, fixed in source: a burst of 5 requests per account, then one every 10
minutes. It is checked before the shared budgets, so a throttled account spends none of them, and
it answers an honest `429` with `Retry-After` — the key is the caller's own account, so the answer
says nothing about the target address.

**On-close summary mail has a budget of its own.** When a session closes, each address on the
net's delivery list that still belongs to the net's staff is sent the summary (an address that
no longer does is skipped and draws nothing), and each recipient draws one cell from
`SUMMARY_MAIL_SENDS_PER_HOUR` the first time its summary comes up for sending, never from the
two magic-link budgets, so summaries can never lock anyone out of signing in. A recipient the
budget refuses at that point is recorded as failed and is not retried: that recipient misses
that summary. A recipient the budget admits keeps the usual retries, for about two hours, and a
retry draws nothing more, so a relay outage does not spend the budget on mail that never left.
The close itself never waits on the budget, and webhook and Discord deliveries do not draw on
it. A net can list up to 10 addresses, so a value below 10 means a net listing more addresses than
the budget has some recipients refused on every close, and which ones is not guaranteed. How many summaries one account can
trigger is also bounded, by a per-account limit on starting sessions fixed in source: a burst of
6 starts, then one every 20 minutes.

### What these numbers actually cap

Each budget is a token bucket that **starts full** and then refills at its configured rate. A
pool of N therefore admits N sends immediately, plus up to another N replenished over the
following hour — **up to 2N in the first hour after the process starts**, settling to N per hour
sustained after that.

| Budget | Sustained | First hour after boot |
|--------|-----------|------------------------|
| `MAGIC_LINK_AGGREGATE_SENDS_PER_HOUR` (default 60) | 60/hour | up to 120 |
| `MAGIC_LINK_RESERVE_SENDS_PER_HOUR` (default 120) | 120/hour | up to 240 |
| `SUMMARY_MAIL_SENDS_PER_HOUR` (default 60) | 60/hour | up to 120 |
| **Total** | **240/hour** | **up to 480** |

These figures count the sends the budgets admit. A summary the budget has admitted is retried
without drawing again, so in the hour after a relay outage the summaries owed from earlier hours
are sent on top of the new ones.

A crash-looping process resets every bucket on every boot, so the burst figure is not a one-time
startup allowance — it is repeatable. **If you are sizing what your SMTP relay's sending
reputation has to survive, use the burst number (480 on the defaults), not the sustained one.**
Both figures scale linearly with the three variables.

The magic-link default of 60 per hour sits far above a small instance's real signup and sign-in
volume while bounding an email-bombing campaign to a volume a relay's sending reputation
survives. Raise both magic-link budgets if you run a large instance.

### What the reserve does and does not promise

The reserve makes a returning user's sign-in survive a campaign against *unknown* addresses,
which is what it exists for. It does not make sign-in unconditionally available, because the
reserve is a finite budget and a determined attacker can drain it too.

The concrete shape: an attacker who controls a catch-all domain signs in once from each of about
twenty addresses (a one-time cost of twenty cells from the general pool), which puts all twenty
into the recently-signed-in set. Each of those addresses may then request a link 3 times per 15
minutes without tripping the per-address quota: 240 requests per hour across the twenty, twice
the reserve's default refill rate, which empties a full reserve within the hour. A genuine
returning user then gets the silent `202`: the outcome the reserve exists to prevent. Ten
addresses only match the refill rate.

Raising `MAGIC_LINK_RESERVE_SENDS_PER_HOUR` raises how much draining it takes, and it raises the
outbound ceiling by the same amount. The two move together; there is no setting that buys one
without the other. This is a deliberate trade against the alternative — an unlimited exemption
for recently-signed-in addresses, which could not be drained but left total outbound mail
unbounded once an attacker had established exemptions.

## Retention

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `TOKEN_RETENTION_DAYS` | integer | No | `30` | How long dead magic-link tokens, sessions, and email-change tokens are kept before a background sweep deletes them. A whole number from 1 to 36500; anything else is a boot error. |

One window covers all three tables. A sweep runs at startup and then hourly, deleting:

- magic-link tokens and email-change tokens whose expiry is older than the window,
- sessions whose absolute 30-day cap, or whose revocation, is older than the window.

Sessions are **not** pruned on idle time. A session you have not used in months but whose
absolute cap has not been reached is left alone — idle expiry is decided per request, and
deleting the row would tie its lifetime to a policy the sweep does not own. Nothing this sweep
deletes can sign a signed-in user out.

The sweep is best-effort. It does not batch its deletes, it is not waited for at shutdown, and a
tick that fails is not retried until the next hour. None of the three columns it filters on is
indexed, deliberately — an index would add write amplification to the sign-in path — so every
tick is three sequential scans, hourly, for as long as the process runs. At any realistic
instance size that cost is negligible, and it is what keeps the tables bounded in the first
place.

In steady state, losing a sweep costs nothing but a delay: nothing observes a row between the
moment it dies and the moment it is removed. The **first** sweep is the exception, because those
limits compose. On tables that have never been pruned it is the largest single `DELETE` the
system will ever issue; it starts at boot rather than an hour in; and because it is one
unbatched statement that nothing waits for, a restart in the middle of it rolls back the whole
thing rather than part of it. An interrupted first sweep therefore costs a full rollback plus
the dead tuples it churned, re-incurred on every boot until one sweep runs to completion. It
will complete — no statement timeout is configured — so on a large backlog, let the first boot
after upgrading finish rather than restarting into it.

What the sweep cannot do is get in a signed-in user's way. Nothing foreign-keys to these three
tables, and it only ever selects rows already past the retention window — rows no live request
can be holding — so its row locks cannot collide with session refresh on an authenticated
request or with consuming a magic link. The worst case is one pooled connection held for the
duration and a burst of write-ahead log.

Lower the window if you want tighter data minimisation; raise it if you want more history to
correlate a sign-in against the audit log. Existing rows already past a newly-lowered window go
on the next sweep.

## Bot mitigation

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `BOT_MITIGATION_SECRET` | string | No | none | HMAC signing secret for the honeypot and timing form tokens on signup and net creation. Its presence is the on/off switch: unset or empty disables mitigation. Must be at least 16 bytes — present but shorter is a boot error. |

The minimum length is enforced because `GET /api/form-tokens` hands out token and signature
pairs publicly. A short key is brute-forceable from those pairs, which would defeat mitigation
while appearing configured.

Mint one with `openssl rand -base64 32`. Mitigation is self-hosted — there is no external CAPTCHA
vendor.

## Trusted proxies

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `TRUSTED_PROXIES` | list | No | none | Comma-separated CIDRs or bare IPs (a bare IP is one host) of the proxies whose `X-Forwarded-For` the rate limiters and the live-socket cap believe. Unset or empty, the rate limiters believe every peer, the live-socket cap believes none, and one warning is logged at boot. Any blank or unparseable entry, a trailing comma included, is a boot error naming the entry; so is a zero-length prefix, and an IPv6 range holding the IPv4-mapped block. |

Every IP-keyed rate limiter decides the client address the same way. With `TRUSTED_PROXIES`
set, a connection from outside the list is its own client, whatever headers it sends. From
inside the list, the app reads every `X-Forwarded-For` line as one list and walks it right to
left, skipping trusted hops; the first untrusted hop is the client. If every hop is trusted, the
leftmost one is. A hop that is not an address stops the walk at the nearest trusted address to
its right, so a garbage string never becomes a rate-limit bucket. `X-Real-Ip` and `Forwarded`
are ignored. Unset, the app keeps its earlier reading: the leftmost address in
`X-Forwarded-For`, then `X-Real-Ip`, then `Forwarded`, then the connection's own address.

The cap on live WebSocket connections (64 per client, see the
[HTTP API](http-api.md#websocket)) reads the same setting, with two differences from the rate
limiters' address reading. Like the sign-in share, it counts an IPv6 client by its /64. With
`TRUSTED_PROXIES` unset, it counts a socket against the connection's own address and ignores
every forwarded header, because a held socket does not refill the way a rate bucket does, so a
header the client chose must not decide whose share it spends. Behind a proxy with `TRUSTED_PROXIES`
unset, every client therefore shares the proxy's 64 sockets, which caps the whole instance at
64. With it set but not naming the address your proxy connects from, the same happens, and
every client shares one rate-limit bucket as well.

Name the address your app actually sees, which is not always your proxy's. Under rootless
podman's port publishing on a compose network, every connection reaches the app from the app
container's own address, whoever made it. Trusting that address trusts everyone who can reach
the published port, so there the bind address is the control and this setting only decides which
hop to believe. The production template trusts `10.0.0.0/8` for that reason: the container's
address changes whenever compose recreates it, and podman allocates compose networks from that
range.

Choose the list with these in mind:

- **It must hold proxies only.** A client whose own address is inside a trusted range can forge
  a hop and choose its bucket. `10.0.0.0/8` is safe only where the bind address or a firewall
  keeps every client inside it off the port.
- **`10.0.0.0/8` fits podman's address pool.** Docker allocates its default networks from
  `172.16.0.0/12` first, and an IPv6-enabled network uses unique local addresses (`fd00::/8`).
- **Unset is safe only behind a proxy that overwrites `X-Forwarded-For`**, as Caddy does.
  Behind one that appends to it (nginx's `$proxy_add_x_forwarded_for`), the unset reading takes
  the leftmost address, which the client wrote.
- **Two kinds of entry are refused at boot**, naming the entry. A zero-length prefix
  (`0.0.0.0/0`, `::/0`) would trust every address. An IPv6 range that holds the IPv4-mapped
  block `::ffff:0:0/96`, such as `::/64`, looks as if it covers IPv4 and would match no IPv4
  peer.
- **An IPv4-mapped entry is read as IPv4.** `::ffff:192.0.2.0/120` means `192.0.2.0/24`,
  and `::ffff:192.0.2.7` means `192.0.2.7`, because the app compares IPv4-mapped peers as IPv4.

With the setting on, the app logs one warning per boot, naming the peer, the first time a
rate-limited request or a live-socket connection shows the list does not fit the deployment:

- forwarded headers arrived from a peer outside the list, and were ignored;
- a peer inside the list sent no usable `X-Forwarded-For`, so it was limited as one client.

Either means clients may be sharing one rate-limit bucket and one client's 64 live sockets. Loading the site directly on the
published port can spend the warning too: under rootless port publishing it arrives from inside
the trusted range with no `X-Forwarded-For`. A `/healthz` probe can't, because it isn't
rate-limited.

To find the address your app sees, set `TRUSTED_PROXIES` to a placeholder that holds no real
peer, such as `127.0.0.1/32`, and open the site through your proxy. The warning names the
peer, and with `RUST_LOG=netroll_app=debug` so does a line for every later request of that
kind. Nothing is logged per request while the setting is unset, or once the peer is inside the
list.

## Uploaded avatars

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `AVATAR_DIR` | path | No | `data/avatars` | Directory uploaded avatars are written to and served from, as `/avatars/<account-id>.<ext>`. Set-but-empty is a boot error, as is an unwritable path. |

The directory is created at boot and probed for writability, so a misconfigured volume fails at
startup rather than on a user's first upload.

**Mount a volume here in production.** Avatars are the only user data outside Postgres, and
without a volume they're lost whenever the container is replaced.

Uploads are capped at 1 MB and accepted only when the file's own magic bytes say PNG, JPEG,
WebP, or GIF. The filename and `Content-Type` are never trusted.

## Platform admins

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `ADMIN_ACCOUNT_EMAILS` | comma-separated emails | No | none | Accounts granted the bounded admin surface. Matched case-insensitively against the account's normalized stored email. |

Unset or empty means no admins are configured — the app boots and the admin surface is
unreachable. A list containing a blank or non-address entry, such as one left by a trailing
comma, is a boot error rather than a silent partial parse.

The listed address grants nothing until an account registers under it. Platform admin is a
separate axis from [per-net roles](roles-and-permissions.md).

```bash
ADMIN_ACCOUNT_EMAILS=admin@example.com,ops@example.com
```

## Analytics

Off by default. See [enable analytics](../self-hosting/enable-analytics.md).

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `PLAUSIBLE_DOMAIN` | domain | No | none | The site domain this instance reports as. Must match a site registered in the Plausible instance, or events are rejected. Unset or empty means no analytics: the tracker chunk is never downloaded and nothing is requested from any external host. |
| `PLAUSIBLE_SCRIPT_HOST` | origin | No | Plausible Cloud | Origin of a self-hosted Plausible. Events are posted to `<origin>/api/event`. Not used when `PLAUSIBLE_DOMAIN` is unset, but checked at boot either way: a value that is not an `http://` or `https://` URL with a host is a boot error. |

The tracker ships in NetRoll's own bundle, so no script is fetched from this host.

## Content Security Policy

The app sends its own `Content-Security-Policy` on every response whose `Content-Type` is
`text/html` — the app shell, every client-side route, and the documentation under `/docs`. Responses
of any other type — API JSON, the `/healthz` probe, JavaScript, CSS, images, avatars — carry none,
except that a `304 Not Modified` for a static file carries it, having no type. The header follows
the content type, not the path: a request for a path no API route matches, such as `GET /api/typo`,
falls through to the SPA shell, which is HTML, and so returns `200` with the header. Your reverse
proxy must **not** set a CSP: two CSP headers on one response are both enforced, and the
intersection is a policy nobody tested.

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `CSP_POLICY` | string | No | derived | Replaces the whole policy verbatim, trimmed — no merging with the default. Set-but-empty is a boot error, as is a value containing a carriage return, a line feed, or any byte outside visible ASCII, or one naming no recognised CSP directive. |
| `CSP_REPORT_ONLY` | `true` / `false` | No | `false` | `true` sends the same policy as `Content-Security-Policy-Report-Only`: the browser logs violations to its console and enforces nothing. Case-insensitive, trimmed. Anything other than `true` or `false` is a boot error. |

The default policy, for `PUBLIC_BASE_URL=https://netroll.example` with analytics off, is:

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; style-src-elem 'self'; style-src-attr 'unsafe-inline'; img-src 'self' data: https:; font-src 'self'; connect-src 'self' wss://netroll.example; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'
```

Directive by directive:

- **Scripts** come from the app's own origin only. The built shell has no inline script, so there
  is no hash, no nonce, and no `'unsafe-inline'`.
- **Styles are not origin-only.** `<style>` elements and stylesheets come from the app's origin
  only (`style-src-elem 'self'`), but inline `style=""` attributes are allowed
  (`style-src-attr 'unsafe-inline'`) because React sets them throughout the UI. The split is
  deliberate: an attribute cannot carry a selector, so it cannot do the attribute-selector
  exfiltration an injected `<style>` element can. The plain `style-src 'self' 'unsafe-inline'` is
  the fallback for browsers that predate the CSP level 3 elem/attr split; on those, injected
  `<style>` elements are not refused.
- **Images** come from the app's origin, `data:` URIs (Material for MkDocs embeds its icons in
  CSS under `/docs`), and any `https:` host, because an avatar may point at any HTTPS URL and
  Gravatar is one.
- **Fonts** come from the app's origin only.
- **`connect-src`** names the app's origin, the WebSocket origin derived from `PUBLIC_BASE_URL`
  (`wss://` for `https://`, `ws://` for a loopback `http://`; host and port kept, path dropped),
  and — only when `PLAUSIBLE_DOMAIN` is set — the analytics origin (`PLAUSIBLE_SCRIPT_HOST`, or
  Plausible's cloud host when that is unset). Change those two variables and `connect-src`
  follows; nothing else needs editing.
- **Plugins, framing and `<base>`** are refused outright (`object-src 'none'`,
  `frame-ancestors 'none'`, `base-uri 'none'`), and forms may submit to the app's origin only.

Use `CSP_REPORT_ONLY=true` to watch a browser console for violations during a rollout, then
remove it. There is no reporting endpoint. Report-only enforces nothing, `frame-ancestors 'none'`
included — and the app sets no `X-Frame-Options` of its own — so while it is on, the page is
frameable unless your proxy sets `X-Frame-Options: DENY` (the example Caddyfile does). Keep the
window short.

## Security headers

The app sends two more headers, and unlike the Content Security Policy they are on **every**
response its router produces: pages, API responses and errors, scripts, avatars and the WebSocket
handshake. A request the HTTP layer rejects before it reaches the router (malformed, or with too
many headers: more than 100 over HTTP/1.1) is refused without them. No variable changes them.

| Header | Value | Effect |
|--------|-------|--------|
| `X-Content-Type-Options` | `nosniff` | The browser uses the content type the app declares and does not guess another from the bytes. |
| `Referrer-Policy` | `strict-origin-when-cross-origin` | A link or request to another site carries only your instance's origin, never the path or query, so a permalink's access token stays private. Nothing is sent from HTTPS to HTTP. Requests within the instance carry the full URL, which the "Report abuse" page uses to say which page was reported. |

Your proxy does not need to set either. HSTS (`Strict-Transport-Security`) is the proxy's to set,
because the proxy terminates TLS and the app does not.

## Donations

| Variable | Type | Required | Default | Description |
|----------|------|----------|---------|-------------|
| `KOFI_USERNAME` | string | No | none | Ko-fi username behind the footer's support link. The app builds `https://ko-fi.com/<username>`. Unset or empty renders no link. |

A plain link only — no third-party widget, no overlay script, nothing that can track a visitor.

## Constraints

- Every variable is read at boot. Changing one requires restarting the app.
- The container side of your port mapping must equal `PORT`, or the host port forwards to
  nothing.
- Secrets are supplied as literal values by self-hosters. The `op://` references in
  `deploy/.env.production.tpl` are 1Password bindings for the hero instance
  and are not a required mechanism.

## See also

- [Self-hosting quickstart](../self-hosting/quickstart.md)
- [Deployment model](../self-hosting/deployment-model.md)
- [Troubleshooting self-hosting](../troubleshooting/self-hosting.md)
