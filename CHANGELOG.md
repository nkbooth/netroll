# Changelog

## [2.0.0](https://github.com/nkbooth/netroll/compare/v1.0.3...v2.0.0) (2027-01-01)


### ⚠ BREAKING CHANGES

* the UX redesign. Operators meet a new console: the quick-add row, the set-working control and the role panel are gone, and their work is done from the strip, the magic bar and the Session menu. The directory replaces the live and upcoming panels with timeline sections. The CSV export gains an outcomes column after worked, so a reader that maps columns by position must re-map, and the on-close webhook adds an outcomes field to each roster entry called in a round. Stream and event-log readers meet more: a precedence reorder now appends roster.arranged and nothing writes roster.reordered; the station a station.worked-set leaves now gets the outcome worked, replacing a no-answer; the discovery filters narrow activeNow as well as upcoming; and sinking worked stations no longer changes the stored roster order, so the webhook, the exports and the owner snapshot keep the base order and no event records a sink; and the roll call now moves with cursor.moved, station.outcome-set and round.started, which a reader that follows the working station or the worked flags must fold beside station.worked-set. API clients meet three more: a server stop closes every live socket with 1001, so a client that treats any close as an error sees one on each deploy; the owner session summary gains closedBy and closedAutomatically; and a Relay may now edit and lock the staying status, way in and relaying station of a check-in it logged itself. Owner payloads gain the stored callsigns activeNcsCallsign on the session summary, ncsCallsign on session.started, newNcsCallsign on control.handed-off, for a hand-off or a claim, and addedByCallsign on roster rows and checkin.added.

### Features

* run nets from a keyboard-first console and find them in a timeline directory ([#45](https://github.com/nkbooth/netroll/issues/45)) ([e21d0c8](https://github.com/nkbooth/netroll/commit/e21d0c8ba1f2898d632ccf4c01c0f555ba12e749))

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
