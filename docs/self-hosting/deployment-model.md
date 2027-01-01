---
title: "Deployment model"
description: "What's inside the NetRoll container image, where state lives, what the app does at boot, and why an instance needs nothing operated by N1CCK."
docType: "concept"
audience: ["self-hoster", "contributor"]
lastVerified: "2027-01-01"
---

# Deployment model

NetRoll is deliberately a single artifact: one binary that also serves the frontend. This page
explains what that image contains, what state exists around it, and what the app does for itself
at boot — so you know what you're responsible for and what you aren't.

## How it works

```mermaid
flowchart LR
    U[Browser] --> P[Your reverse proxy<br/>TLS + hostname]
    P --> A[netroll-app container<br/>binary + embedded SPA]
    A --> DB[(Postgres)]
    A --> V[/avatar volume/]
    A --> S[SMTP relay]
    A -.-> H[hamcall.dev]
    A -.optional.-> Q[QRZ]
    U -.optional.-> PL[Your Plausible]
```

The container runs one process. `STATIC_DIR` is baked into the image and points at the built SPA,
so the binary serves the API, the frontend, and this documentation on a single port.

The docs are built into `/app/static/docs` at image build time, which means **your own instance
serves them at `/docs`** — matched to the exact version you're running, with no network access
needed. The diagram renderer is bundled with the docs, so nothing is fetched from a CDN either.

Everything dotted is optional or outbound-only. Callsign lookups at hamcall.dev are always on; QRZ
is used only with a user's own login.

## Key terms

| Term | Definition |
|------|-----------|
| Image | `ghcr.io/nkbooth/netroll` — UBI9 build stage, ubi-minimal runtime, single binary with the SPA and docs. |
| Hero instance | The instance N1CCK operates at `netroll.n1cck.radio`. Operated on a best-effort basis with no availability guarantee — no SLA is offered. Not required by anyone else. |
| Egress client | The single SSRF-guarded HTTP client every outbound request goes through. |
| Boot migration | Schema migration applied by the app itself on startup. |

## What the app does for itself

**Applies migrations.** The app migrates its own schema at boot. There's no separate migration
command and no init container.

**Creates its own database extension.** One boot migration runs
`CREATE EXTENSION IF NOT EXISTS pg_trgm` — the trigram module behind the title searches on the
discovery page and in the admin console. `pg_trgm` is a *trusted* extension from PostgreSQL 13
on, so the role that owns the database is enough and no superuser step is needed, and the
official `postgres` image ships the files. It is still a hard boot requirement: a Postgres that
refuses the extension stops the upgrade at that migration, and the app does not start.

**Validates configuration and fails loudly.** Required variables missing, or optional ones set to
invalid values, are hard boot errors rather than silent fallbacks. A malformed encryption key stops
the app; a too-short bot-mitigation secret stops the app. The reasoning is that a value that looks
configured but silently does nothing is worse than a refusal to start. A few values aren't checked;
the [configuration reference](../reference/configuration.md) names them. Optional features that are
merely *unset* degrade cleanly instead — saving QRZ credentials returns HTTP 503 with no key
configured, and the admin surface is unreachable with no admin emails.

**Stops cleanly.** On `SIGTERM` or `SIGINT` the app stops accepting connections, closes every
live socket with the WebSocket `1001` "going away" code so clients reconnect, waits up to
8 seconds for in-flight requests and summary deliveries, and exits with status 0 whether or not
they have finished, under the 10 seconds a container runtime gives before `SIGKILL`. A delivery
not yet started when the signal arrives is left for the next boot to pick up. A delivery still
running at 8 seconds is cut: the next boot retries an email or webhook, and records a Discord
announcement whose post had already gone out as failed rather than risk a double post. Every net
that was live is paused when the new process starts, and resumes once net control's console has
reconnected.

**Guards its own outbound requests.** Webhook delivery and callbook lookups go through one
egress client: HTTPS-only, resolved IP pinned for the connection, bounded redirects and
timeouts, a response-size cap, and refusal of loopback, link-local, private, and cloud-metadata
addresses. That's what makes it safe to let a net owner type in a webhook URL.

## Where state lives

| State | Where | Backup |
|-------|-------|--------|
| Everything about accounts, nets, sessions, and event logs | Postgres | `pg_dump` |
| Uploaded avatars | The `AVATAR_DIR` volume | Volume snapshot |
| Session event ordering | Postgres, authoritative | Covered by `pg_dump` |
| Encryption key for QRZ credentials | Injected at runtime only | Your secret store — never in Postgres or backups |

The encryption key is the one piece deliberately outside your database backup. Restoring a dump
onto an instance without the original key leaves stored QRZ credentials permanently
undecryptable, which is the intended property: a database leak alone doesn't expose them. Don't
rotate that key casually.

## Limits and considerations

**Run one app process.** More than one replica is not supported. Live updates, edit locks, net
control's heartbeat and the rate limits are kept in one process's memory, so a second replica
misses live events, pauses running nets whose net control is connected to the other, and counts
its own limits.

**Reverse proxy required in practice.** The app serves plain HTTP on one port. TLS and the public
hostname are your proxy's job, and so is HSTS (`Strict-Transport-Security`), because the proxy is
what terminates TLS. The app sends `X-Content-Type-Options` and `Referrer-Policy` itself, on
[every response its router produces](../reference/configuration.md#security-headers). The Content
Security Policy is **not** your proxy's job either: the app sends its own on every HTML page,
derived from `PUBLIC_BASE_URL` and your analytics settings, and your proxy must not set one — two
CSP headers on a response are enforced together, and the intersection breaks the app. A starting
point that gets the split right is
[`deploy/reverse-proxy/Caddyfile.example`](https://github.com/nkbooth/netroll/blob/main/deploy/reverse-proxy/Caddyfile.example).

**The proxy is the only way in, or the limits do not hold.** The rate limiters key on the client
address, which behind a proxy comes from a forwarded header that any client can write. Publish
the app's port where only the proxy can reach it: loopback when the proxy shares the host, a
private address the proxy alone can reach when it does not. Then set `TRUSTED_PROXIES` so the
app believes that header only from the proxy. Under rootless podman's port publishing the app
sees its own container address for every connection, so the bind does the keeping-out and the
setting only picks the hop; the
[configuration reference](../reference/configuration.md#trusted-proxies) explains both.

**Email is not optional.** Sign-in is a magic link. The app refuses to boot without a relay host
and port, or with settings that would send mail unencrypted to another host unless you
[opted in](../reference/configuration.md#encryption-and-login). It doesn't contact the relay at
boot, so an instance with a wrong password still starts, and nobody can log in to it.

**`pg_trgm` must be available.** Managed Postgres providers that allow-list extensions may not
offer it, and PostgreSQL 12 and older only let a superuser create it. There is no fallback path —
the title searches are written for the trigram indexes and the app does not run without them.
Confirm the extension before pointing NetRoll at a database you don't operate yourself; the
[upgrade guide](upgrade-an-instance.md#if-the-container-exits-with-an-extension-error) covers
the boot failure and its remedy.

**Keep the database's default `en_US.utf8` locale.** Discovery filters upcoming nets in SQL and
nets on the air in the app, and the two agree on upper- and lowercase only under the libc
`en_US.utf8` character type. That is what the official `postgres` image creates, so the compose
files need nothing. A cluster initialized with a C or POSIX locale, or with the ICU provider, can
make a search for a dotted capital İ or a Greek Σ match an upcoming net and miss the same net once
it is on the air. On a database you don't operate, check before connecting:
`SELECT datctype, datlocprovider FROM pg_database WHERE datname = current_database();` should
return `en_US.utf8` and `c` (libc).

## Related tasks

- [Self-hosting quickstart](quickstart.md)
- [Upgrade an instance](upgrade-an-instance.md)
- [Configuration reference](../reference/configuration.md)
- [ARCHITECTURE.md](https://github.com/nkbooth/netroll/blob/main/ARCHITECTURE.md) on GitHub — the internal shape of the binary
