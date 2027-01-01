# SPDX-License-Identifier: RPL-1.5
# Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
# Production .env template for NetRoll — rendered by `op inject` in CI (see
# .github/workflows/deploy.yml) and shipped to the deploy host as .env.next, which
# deploy/rollout.sh swaps into place.
#
# The 1Password secret references resolve against the vault "netroll-deploy" using
# the service account whose token lives in the OP_SERVICE_ACCOUNT_TOKEN secret of
# the deploy job's environment. deploy/README.md lists the items and fields. This
# file is safe to commit: it holds references and policy, never a secret or a value
# that identifies an instance.
#
# CI appends IMAGE_REF and IMAGE_TAG at deploy time to pin the image
# (deploy/compose.prod.yml references ${IMAGE_REF}:${IMAGE_TAG}).
#
# An optional value your instance doesn't use is DELETED from your copy, never
# pointed at an empty field. Every var the app reads is either set here or
# documented as deliberately left to its default (STATIC_DIR, AVATAR_DIR,
# RUST_LOG, and the CSP and SMTP_ALLOW_PLAINTEXT notes below). NOTE: op inject
# resolves secret references even in comments, so disabled refs must not use the
# real syntax.

# ---- Core ----
PORT=3000

# ---- Database ----
# compose.prod.yml interpolates POSTGRES_PASSWORD for the postgres service;
# the app consumes DATABASE_URL (whole URL in the vault, host `postgres`).
DATABASE_URL=op://netroll-deploy/database/url
POSTGRES_PASSWORD=op://netroll-deploy/database/password
# Pool size and the seconds a request waits for a free connection. Plain
# integers, NOT secrets. Unset ⇒ 10 connections and 5 seconds; 0, non-numeric,
# more than 1000 connections or more than 300 seconds aborts boot. Keep the pool
# well under Postgres's max_connections (default 100).
DATABASE_MAX_CONNECTIONS=10
DATABASE_ACQUIRE_TIMEOUT_SECS=5

# ---- SMTP (magic-link email delivery) ----
# Host and port are REQUIRED. So is the username, unless the relay is on
# loopback (in a container, the container itself) or the opt-in below is set:
# without one the app would send with no TLS and no login, and it refuses to
# boot instead. A password with no username is refused too.
SMTP_HOST=op://netroll-deploy/smtp/host
SMTP_PORT=op://netroll-deploy/smtp/port
SMTP_USERNAME=op://netroll-deploy/smtp/username
SMTP_PASSWORD=op://netroll-deploy/smtp/password
# For a relay that takes mail with no login and no TLS, on a network you trust:
# delete the SMTP_USERNAME and SMTP_PASSWORD lines above and uncomment this one.
# With a username set it changes nothing. true or false only; unset ⇒ false.
# SMTP_ALLOW_PLAINTEXT=true
# REQUIRED, non-secret: the From address on every outgoing email. The app
# refuses to boot while this is unset (no fallback sender). Must be an address
# the SMTP relay is authorised to send as, on a domain with SPF/DKIM for it.
MAIL_FROM=op://netroll-deploy/instance/mail-from

# ---- Public URL ----
# REQUIRED, non-secret: emailed magic links point here. The app refuses to
# boot while this is empty or unset (no silent dev-origin fallback), and
# refuses anything but an https:// origin — plain http is accepted only for
# loopback hosts, which a production value never is.
PUBLIC_BASE_URL=op://netroll-deploy/instance/public-base-url

# ---- Envelope encryption ----
# Instance key-encryption key for stored QRZ credentials — injected at runtime,
# never written to Postgres or backups, so it must NOT be rotated casually:
# every credential sealed under the old KEK becomes undecryptable. Base64 32
# bytes (`openssl rand -base64 32`). Absent ⇒ the app still boots and saving
# QRZ credentials returns 503; present-but-malformed is a hard boot error.
KEK=op://netroll-deploy/kek/key

# ---- Resource caps ----
# Per-account resource limits. Plain integers, NOT secrets. Both are set here
# rather than left unset so this file states the instance's policy outright — an
# absent value inherits a code default, which means the deployed limit lives in a
# source constant instead of in the deploy record, and changes without a deploy.
#
# Max active (non-archived) nets one account may own. CAUTION: the net-creation
# rate limiter's burst is a fixed 12 (rate_limit.rs::NET_CREATION_BURST) and is
# NOT env-configurable — raise this to 12 or above and a user filling their whole
# quota in one sitting can be throttled before reaching it. The app logs a boot
# warning if that happens; raising the burst requires a source change.
MAX_NETS_PER_USER=7
# Max owners per net.
MAX_OWNERS_PER_NET=5

# ---- Aggregate magic-link cap ----
# Instance-wide ceiling on outbound magic-link email, in sends per hour. Plain
# integer, NOT a secret. Unset ⇒ 60/hour; a set-but-invalid value (0, negative,
# non-numeric) aborts boot rather than silently falling back.
#
# Separate from — never a replacement for — the fixed per-address quota (3 per
# address per 15 min): that one is independent per address, so a harvested list
# would otherwise drive unbounded mail through this relay. A blocklisted sending
# domain means no magic link reaches anyone, i.e. nobody can sign in at all.
#
# EVERY request within its client's share (10, then one per 6 minutes) draws on
# this budget. Capped requests get the ordinary 202 with no mail, so the cap
# cannot be used to probe which addresses have accounts.
MAGIC_LINK_AGGREGATE_SENDS_PER_HOUR=60

# Reserve budget drawn on ONLY once the cap above, or the client's share of it,
# is spent, and ONLY by addresses that signed in here within the last 30 days —
# so returning users still authenticate during a campaign (that proven-address
# set is in-memory and empties on restart). Unset ⇒ 120/hour; set-but-invalid
# aborts boot. Total outbound magic-link mail is bounded by the two together.
#
# NOT A GUARANTEE: it is a bounded budget, so it can be drained. ~20 addresses
# that have each signed in here once, each requesting 3 links per 15 min (within
# the per-address quota), ask for 240/hour, which empties the default reserve
# within the hour; a genuine returning user is then dropped too. Raising this
# raises the effort to drain it and the total outbound ceiling by the same
# amount.
#
# SIZING: each number is a bucket that starts FULL and refills at that rate, so a
# pool of N admits N at once plus up to another N over the next hour — up to 2N
# in the first hour after boot, then N/hour sustained. Defaults therefore admit
# UP TO 360 SENDS IN A FRESH-BOOT HOUR (120 general + 240 reserve) against a
# sustained 180/hour, and a crash-looping process resets every bucket every boot.
# Size your relay's reputation against 360, not 180, for sign-in mail; the
# summary budget below adds up to 120 more.
MAGIC_LINK_RESERVE_SENDS_PER_HOUR=120

# ---- On-close summary mail budget ----
# Instance-wide ceiling on on-close summary email, in sends per hour, one per
# recipient per close; a retry draws nothing. A plain integer (NOT a secret).
# Unset => 60/hour; a set-but-invalid value (0, negative, non-numeric) is a hard
# boot error. A SEPARATE pool from the two magic-link budgets above, so
# summaries never lock anyone out of sign-in. A recipient the budget refuses
# misses that summary: it is recorded failed and never retried. Below 10 (the
# most addresses one net can list) a net listing more addresses than the budget
# has some recipients refused on every close. Same bucket shape: up to 2N in the
# first hour after boot. With all three pools on their defaults, they admit up to
# 480 sends in a fresh-boot hour (120 + 240 + 120) against a sustained 240/hour.
# Retries of admitted summaries are not counted, so the hour after a relay outage
# can carry more.
SUMMARY_MAIL_SENDS_PER_HOUR=60

# ---- Retention ----
# Days that dead magic-link tokens, sessions and email-change tokens are kept
# before a background sweep deletes them. Plain integer, NOT a secret. Unset ⇒
# 30; a set-but-invalid value (0, negative, non-numeric) aborts boot rather than
# silently falling back — 0 would collapse the cutoff onto "now" and leave no
# retained history to correlate a sign-in against the audit log.
#
# Set here rather than left to its default because this instance carries real
# third-party clubs' nets and those three tables had no ceiling and no mechanism
# that would ever remove a row: the account-deletion cascade fires only on
# finalization, so it never runs for a live account and never reaches the
# email-keyed magic_link_tokens at all.
#
# ONE window for all three tables. Deletes tokens whose expiry is past the
# window, and sessions whose absolute 30-day cap OR whose revocation is past it.
# Idle sessions are NOT pruned — idle expiry is a per-request judgement against a
# different window. No signed-in user is signed out by this sweep.
#
# BEST-EFFORT: runs at startup then hourly, does not batch, is not awaited at
# shutdown, and a failed tick simply waits for the next hour. None of the three
# filtered columns is indexed either — deliberate, to keep write amplification
# off the sign-in path — so each tick is three sequential scans, hourly, forever.
#
# In steady state nothing observes a row between dying and being removed, so a
# missed sweep costs only delay. The FIRST sweep on a database that has never
# run one is different, because those limits compose: nothing was pruned, so it
# is the largest single DELETE the system will ever issue, it starts at boot,
# and one unbatched unawaited statement means a restart mid-sweep rolls back ALL
# of it. That costs a full rollback plus dead-tuple churn, re-incurred on every
# boot until one sweep completes. It will complete (no statement timeout is set)
# — let that first boot run through rather than restarting into it.
TOKEN_RETENTION_DAYS=30

# ---- Bot mitigation ----
# HMAC secret for the honeypot + timing form tokens on signup and net creation.
# Its PRESENCE is the on/off switch: absent ⇒ mitigation DISABLED. Must be at
# least 16 bytes, since GET /api/form-tokens hands out token/signature pairs a
# short key is brute-forceable from. `openssl rand -base64 32`.
BOT_MITIGATION_SECRET=op://netroll-deploy/bot-mitigation/secret

# ---- Platform admins ----
# Comma-separated admin emails, matched case-insensitively against the account's
# normalized stored email — so this only grants anything once an account has
# registered under it. Not a secret, but it identifies the instance's people, so
# it lives in the vault. Unset ⇒ the bounded admin surface (abuse reports,
# disable/re-enable accounts) is unreachable.
ADMIN_ACCOUNT_EMAILS=op://netroll-deploy/instance/admin-emails

# ---- Reverse proxy ----
# The address compose.prod.yml publishes the app's port on. Compose reads it;
# the app never does. Unset means 127.0.0.1, right for a proxy on this host. The
# public instance's proxy is another tailnet host, so this is the deploy host's
# tailnet address: it identifies the instance, so it lives in the vault. An IPv6
# address must be in brackets ([fd00::10]), or compose misreads its colons.
APP_BIND_ADDRESS=op://netroll-deploy/instance/bind-address
# Peers whose X-Forwarded-For the rate limiters and the live-socket cap (64 per
# client) believe. Rootless port publishing hands the app every connection from
# its own container address, which changes whenever compose recreates the
# container, inside a project network podman allocates from 10.0.0.0/8; so this
# names that whole private range, and the bind address above is what keeps
# direct clients out. A fixed network range was rejected: `up -d` keeps an
# existing network's range. 10.0.0.0/8 fits podman only (docker allocates from
# 172.16.0.0/12 first), and is safe only while no client inside it can reach the
# port directly: such a client could forge a hop.
TRUSTED_PROXIES=10.0.0.0/8

# ---- Analytics (self-hosted Plausible; cookieless) ----
# Unset ⇒ analytics entirely off: the tracker chunk is never downloaded and
# nothing is requested from any external host. PLAUSIBLE_DOMAIN is the site this
# instance reports as and MUST match a site registered in the Plausible
# instance; PLAUSIBLE_SCRIPT_HOST is that instance's origin (events go to
# /api/event there) and is not used without a domain to report as, but must be
# an http(s) URL if set.
PLAUSIBLE_DOMAIN=op://netroll-deploy/instance/plausible-domain
PLAUSIBLE_SCRIPT_HOST=op://netroll-deploy/instance/plausible-script-host

# ---- Content Security Policy ----
# CSP_POLICY and CSP_REPORT_ONLY are DELIBERATELY UNSET: the derived default is
# the policy of record. Its two instance-specific origins are derived — the
# WebSocket origin from PUBLIC_BASE_URL, the analytics origin from
# PLAUSIBLE_SCRIPT_HOST — so connect-src follows those two variables and a change
# to either needs no proxy edit and no entry here. Setting CSP_POLICY would
# replace the whole policy and forfeit that derivation; CSP_REPORT_ONLY=true would
# stop enforcing it, frame-ancestors included.

# ---- Footer support link ----
# The Ko-fi USERNAME, not a URL — the app builds https://ko-fi.com/<username>
# and renders a plain link (no third-party widget). Unset ⇒ no link at all.
KOFI_USERNAME=op://netroll-deploy/instance/kofi-username

# ---- Uploaded avatars ----
# AVATAR_DIR is baked into the image as /app/data/avatars and backed by the
# netroll-avatars volume in compose.prod.yml; override here only to move it.
