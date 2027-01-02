# Changelog

## [2.0.1](https://github.com/nkbooth/netroll/compare/v2.0.0...v2.0.1) (2027-01-02)


### Bug Fixes

* keep apostrophes and other escaped characters in names looked up on QRZ ([#69](https://github.com/nkbooth/netroll/issues/69)) ([438010b](https://github.com/nkbooth/netroll/commit/438010b657ccaf527b2743124da6ea3f2389c315))

## [2.0.0](https://github.com/nkbooth/netroll/compare/v1.0.3...v2.0.0) (2027-01-01)

NetRoll 2 has a new console for running a net, a new directory for finding one, and stricter
defaults for anyone hosting it.

**If you host an instance, read [Upgrade an instance][upgrade] first.** Take a database dump before
you upgrade: 1.0.3 does not start on a database that 2.0.0 has migrated.

### Running a net

- **Check in from one bar.** Type a callsign and press `Enter`. The same bar runs every other action
  your role allows.
- **Work stations from a strip at the top of the console.** It holds the station you are working,
  with **Heard, next**, **No answer**, traffic and precedence. **Back** undoes your last decision.
- **Call the roster in rounds.** Each round keeps its own worked and no-answer outcomes, and a
  station that didn't answer is offered once more at the end of the round.
- **Put the roster in the order you want to call it.** Everyone watching sees the same order and the
  same next station.
- **Run the whole console from the keyboard.** The [keyboard reference][keyboard] lists every key.
- **Late callbook answers fill in the blanks.** If a lookup finishes after you saved a check-in, it
  fills only the fields that are still empty.
- **Hear when something is wrong.** Screen readers announce an Emergency set from another console
  and a lost connection to the server.
- **Use more of the console on a phone.** You can add a check-in's details after you save it.
- **Make another operator net control** from the console, if you own the net.

The quick-add row, the set-working control and the role panel are gone. The bar, the strip and the
**Session** menu do their work.

### Finding a net

- **The directory is now a timeline:** on the air, next hour, later today, tomorrow and beyond, in
  your local time and UTC.
- **Filters stay beside the list** and now narrow live nets as well as upcoming ones.
- **The directory has keyboard shortcuts too.** You can turn off the ones that act from anywhere on
  the page.

### Changes for net owners

- **Summary email goes only to a net's staff:** its owners, and anyone given net control, logger or
  relay on one of its sessions. The upgrade deletes every other stored address, so check your
  [delivery list][delivery].
- **Exports and webhooks show what happened in each round.** The CSV has a new `outcomes` column
  straight after `worked`, which moves every later column. If you read columns by position, update
  your script.
- **Worked stations that you sink keep their place** in exports and webhooks.

### Fixed

- A net keeps running after someone takes over net control.
- Two self check-ins sent at the same moment make one entry, not two.
- A reply that arrives late no longer replaces a newer roster.
- The console gives up on a request after 10 seconds instead of waiting forever.
- A closed net shows as closed on its participant link.
- An account can no longer delete another account's uploaded avatar.
- Known vulnerabilities in several dependencies are patched.

### Before you upgrade an instance

- **Mail:** `SMTP_HOST` and `SMTP_PORT` are required. So is `SMTP_USERNAME`, unless the relay is on
  loopback or you set `SMTP_ALLOW_PLAINTEXT=true`. A password without a username stops the app from
  starting.
- **Proxy:** set `TRUSTED_PROXIES` to the proxy address the app sees. Without it, everyone behind the
  proxy shares one limit of 64 live connections. If you set it but leave your proxy out, they also
  share one sign-in allowance.
- **Port:** the shipped compose file publishes on loopback unless you set `APP_BIND_ADDRESS`.
- **Database:** the app waits 5 seconds for a connection, not 30, and exits if the database isn't
  ready at startup. Set `DATABASE_ACQUIRE_TIMEOUT_SECS` to change the wait. If you have your own
  compose file, add the Postgres healthcheck from the shipped one.
- **Sign-in mail:** each client address gets 10 links, then one every 6 minutes. Past that, a link
  goes only to an address that signed in within the last 30 days and since the last restart, while
  a reserve lasts.
- **Summary mail:** `SUMMARY_MAIL_SENDS_PER_HOUR` allows 60 at once, then one a minute by default. A
  summary past the limit is not sent later.
- **Stopping:** the app now shuts down cleanly on `SIGTERM`, and open consoles reconnect by
  themselves.

### ⚠ Breaking changes for API and stream clients

The [HTTP API][http], [WebSocket protocol][ws] and [webhook payload][webhook] references have the
details.

**Live stream and event log**

- New event kinds: `checkin.enriched`, `cursor.moved`, `roster.arranged`, `round.started` and
  `station.outcome-set`. There is also a new `next` frame.
- To follow the working station or the worked flags, read `cursor.moved`, `station.outcome-set` and
  `round.started` as well as `station.worked-set`.
- Reordering by precedence writes `roster.arranged`. Nothing writes `roster.reordered` any more.
- When `station.worked-set` moves on from a station, that station's outcome becomes worked, even if
  it was no-answer.
- Sinking worked stations no longer changes the stored order, and no event records it.
- A server stop closes every socket with code 1001. Reconnect instead of reporting an error.
- An inbound message over 4 KiB ends the connection.

**HTTP answers**

- 503 `/errors/storage-unavailable` when the database can't be reached, `/errors/request-timeout`
  after 30 seconds, and `/errors/socket-limit` past the live connection limit.
- 429 when an account starts sessions too quickly.
- 422 `/errors/delivery-recipient-not-staff` for a summary address that isn't the net's staff.
- 400 for a profile that names another account's avatar.
- 200 for the second of two self check-ins sent at once.
- 202 for a sign-in request past the client's allowance, whether or not a link was sent. The older
  limits per email address and per network address still answer 429.

**Commands, fields and permissions**

- New session commands: `advance`, `back`, `start-round` and `roster-order`.
- The discovery filters now apply to `activeNow` as well as `upcoming`.
- Webhook roster entries gain `outcomes` for each station called in a round.
- The owner's session summary gains `closedBy`, `closedAutomatically` and `activeNcsCallsign`.
- `session.started` gains `ncsCallsign`, `control.handed-off` gains `newNcsCallsign`, and roster rows
  and `checkin.added` gain `addedByCallsign`.
- A Relay can edit and lock the staying status, way in and relaying station of a check-in it logged
  itself.

Everything is in [#45](https://github.com/nkbooth/netroll/issues/45)
([e21d0c8](https://github.com/nkbooth/netroll/commit/e21d0c8ba1f2898d632ccf4c01c0f555ba12e749)).

[upgrade]: https://github.com/nkbooth/netroll/blob/v2.0.0/docs/self-hosting/upgrade-an-instance.md
[keyboard]: https://github.com/nkbooth/netroll/blob/v2.0.0/docs/reference/keyboard.md
[delivery]: https://github.com/nkbooth/netroll/blob/v2.0.0/docs/nets/configure-delivery.md
[http]: https://github.com/nkbooth/netroll/blob/v2.0.0/docs/reference/http-api.md
[ws]: https://github.com/nkbooth/netroll/blob/v2.0.0/docs/reference/websocket-protocol.md
[webhook]: https://github.com/nkbooth/netroll/blob/v2.0.0/docs/reference/webhook-payload.md

## [1.0.3](https://github.com/nkbooth/netroll/compare/v1.0.2...v1.0.3) (2026-11-05)


### Bug Fixes

* **deps:** combined Dependabot bumps and audit fixes ([9b1e5ce](https://github.com/nkbooth/netroll/commit/9b1e5cebb76ec9e9d764ba275cf0fb82f857e948))
* **deps:** patch the RustSec and npm advisories failing the audit check ([f5b2277](https://github.com/nkbooth/netroll/commit/f5b2277a5715e75e1a5ebbd5a40c79bf42743d4f))

## [1.0.2](https://github.com/nkbooth/netroll/compare/v1.0.1...v1.0.2) (2026-10-06)


### Documentation

* name the components bundled inside the vendored mermaid file ([#10](https://github.com/nkbooth/netroll/issues/10)) ([070340a](https://github.com/nkbooth/netroll/commit/070340a99e28768b36302eab79dc25e7c8e7ab0e))

## [1.0.1](https://github.com/nkbooth/netroll/compare/v1.0.0...v1.0.1) (2026-10-04)


### Bug Fixes

* harden the deploy dispatch, settings writes and licence check ([f04e221](https://github.com/nkbooth/netroll/commit/f04e221f65680f5debd09496eb3247a1a35e27b4))

## [1.0.0]

NetRoll was developed in a private repository through version 1.11.0; this is its first public release.

- A public directory of live and upcoming nets, filterable by name, band, mode, connection
  kind and country.
- Net definitions with one or more ways in: HF, repeater, EchoLink, AllStar, DMR, D-STAR, YSF,
  URF or another you name.
- Schedules with recurrence that follows the net's own time zone through daylight-saving
  changes.
- Live sessions with a shared roster, a working station and rounds, updated in every open
  browser as they happen.
- Self check-in from a participant's own browser, marked as such on the roster.
- Per-net roles: owner, net control, logger and relay, each with its own permissions.
- Hand-off of net control to another operator, and a claim path when net control drops out.
- Moderation of a session: check-ins can be hidden or removed by the people running it.
- CSV and ADIF export of the roster when a net closes.
- On-close delivery by email, signed webhook or Discord.
- QRZ callbook lookups, with credentials stored encrypted under an instance key.
- Passwordless sign-in by magic link.
- A small admin surface for abuse reports and account disabling.
- One container image plus PostgreSQL, self-hostable, serving its own documentation at `/docs`.
