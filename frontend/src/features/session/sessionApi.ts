// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/** The net-session REST surface. The WS stream is handled separately in `sessionSocket.ts`. */

import { requestJson, requestJsonOrNull, requestNothing } from "../../api/client";
import type { ViaWire } from "../nets/connectionPresentation";
import type {
  Precedence,
  PublicSessionSummary,
  RosterOrderMode,
  SessionSummaryBody,
  StationOutcomeToken,
  StayingStatus,
  ViewerRole,
  WireEvent,
  EnrichmentSource,
} from "./sessionWire";

/** The two synchronous export representations (`?format=`). */
export type ExportFormat = "csv" | "adif";

/**
 * Builds the same-origin export download URL (`GET /api/net-sessions/{id}/export
 * ?format=`). A plain `<a download href>` navigation to this URL
 * carries the session cookie automatically, so there is no `fetch`/Blob dance —
 * the server streams the CSV/ADIF file with an `attachment` disposition. The
 * server still enforces NCS/owner authorization; this only composes the
 * link the closed-session UI points at.
 */
export function exportUrl(id: string, format: ExportFormat): string {
  return `/api/net-sessions/${id}/export?format=${format}`;
}

/**
 * The start-a-session request body (`POST /api/net-sessions`).
 *
 * There is no `operatingFrequency`: an internet-only net has no
 * frequency to give, and the session freezes the definition's whole connection
 * set instead. Retuning one of them mid-run is `changeFrequency` below.
 */
export interface StartSessionRequest {
  readonly definitionId: string;
}

/**
 * Fetches the folded session summary (`GET /api/net-sessions/{id}`). A 401 means
 * signed-out and resolves to `null` (mirroring `fetchCurrentAccount`); any other
 * failure throws `ProblemError`.
 */
export async function getSession(id: string): Promise<SessionSummaryBody | null> {
  return requestJsonOrNull(`/api/net-sessions/${id}`, 401);
}

/**
 * Fetches the catch-up event gap (`GET /api/net-sessions/{id}/events?since=`) —
 * the stateless HTTP resume seam. Returns the ordered `WireEvent[]`
 * (empty when caught up); throws `ProblemError` on failure.
 */
export async function getEventsSince(id: string, since: number): Promise<WireEvent[]> {
  return requestJson(`/api/net-sessions/${id}/events?since=${since}`);
}

/** Starts a session (`POST /api/net-sessions`) and returns the folded summary. */
export async function startSession(
  body: StartSessionRequest,
): Promise<SessionSummaryBody> {
  return requestJson("/api/net-sessions", { method: "POST", json: body });
}

/**
 * Retunes ONE of a live session's connections
 * (`POST /api/net-sessions/{id}/frequency`) and returns the folded summary.
 * `connectionId` names which way to reach the net moved — a net with three of
 * them has three frequencies. The
 * authoritative `frequency.changed` event also streams over the WS and folds the
 * pill last-write-wins; callers let that delta drive the display rather than
 * hand-setting store state. Throws `ProblemError` on failure (e.g. a 409 if the
 * session closed mid-edit).
 */
export async function changeFrequency(
  id: string,
  connectionId: string,
  operatingFrequency: string,
): Promise<SessionSummaryBody> {
  return requestJson(`/api/net-sessions/${id}/frequency`, {
    method: "POST",
    json: { connectionId, operatingFrequency },
  });
}

/** The add-a-check-in request options (an options object so the
 * growing field set stays self-documenting). Every field but `callsign` is
 * optional; `undefined` fields are dropped by `JSON.stringify`, so a
 * callsign-only add still POSTs `{ callsign }` byte-for-byte. */
export interface AddCheckInOptions {
  readonly callsign: string;
  /** The optimistic-write echo id the store reconciles on. */
  readonly clientEventId?: string;
  /** The mode-shaped signal report — staff-only server-side. */
  readonly signalReport?: string;
  /** The staying status; omitted → server defaults in-and-out. */
  readonly staying?: StayingStatus;
  /** The prefilled (or operator-typed) operator name; omitted
   * → the server stores no name. Dropped from the body by `JSON.stringify` when
   * `undefined`, so a callsign-only add is byte-identical to before. */
  readonly name?: string;
  /** The prefilled free-text location, mirroring `name`. */
  readonly location?: string;
  /** The Maidenhead grid; omitted → the server stores none.
   * A blank field must be sent as `undefined`, not `""`, so a callsign-only add
   * stays byte-identical to before this story. */
  readonly grid?: string;
  /** WHICH way in this station arrived on — the operator's
   * session stamp, or the per-station override. Structured, matching the key
   * {@link EditCheckInOptions.via} already carries: a `connection` id must be
   * one of THIS session's frozen snapshot or the server answers 404
   * `/errors/net-connection-not-found`, and free text is bounded (64 chars,
   * single line, blank is a 400 `/errors/via-invalid` — NOT "absent").
   *
   * There is no `null` on this path: the add contract has nothing to clear, so
   * "nobody recorded a way in" is the key being OMITTED, and a caller with an
   * empty free-text box must pass `undefined` rather than a value the server
   * will refuse — a rejected `via` fails the whole POST and loses the station. */
  readonly via?: ViaWire;
  /** WHICH STATION passed this station's traffic — a
   * callsign, validated server-side by the same `parse_callsign` the check-in's
   * own callsign uses and normalized to upper case on the way in.
   *
   * As with `via` there is no `null` on this path: "not relayed" is the key
   * being OMITTED. A caller whose box holds something the server would refuse
   * must pass `undefined` — this field rides the SAME POST as the callsign, so a
   * 400 on it loses the station too. */
  readonly relayedBy?: string;
}

/**
 * Adds a check-in to a live session (`POST /api/net-sessions/{id}/check-ins`)
 * and returns the folded summary. `clientEventId` is the optimistic
 * echo id the server threads into `checkin.added` so the store's
 * `reconcilePending` drops the matching pending row on echo. `signalReport` and
 * `staying` are additive fields captured at check-in. Throws
 * `ProblemError` on failure (a 400 callsign/report/staying-invalid, a 403 if a
 * non-staff actor set a report, or a 409 if the session closed mid-add).
 */
export async function addCheckIn(
  id: string,
  options: AddCheckInOptions,
): Promise<SessionSummaryBody> {
  const {
    callsign,
    clientEventId,
    signalReport,
    staying,
    name,
    location,
    grid,
    via,
    relayedBy,
  } = options;
  return requestJson(`/api/net-sessions/${id}/check-ins`, {
    method: "POST",
    // `undefined` fields are dropped by JSON.stringify, so a callsign-only add
    // still POSTs `{ callsign }` byte-for-byte.
    json: {
      callsign,
      clientEventId,
      signalReport,
      staying,
      name,
      location,
      grid,
      via,
      relayedBy,
    },
  });
}

/**
 * The remembered station identity returned by the roster-memory lookup —
 * name/location only (never operational fields). Both nullable: a miss
 * is `{ name: null, location: null }`.
 */
export interface RosterMemory {
  readonly name: string | null;
  readonly location: string | null;
}

/**
 * Looks up the per-net roster memory for a callsign
 * (`GET /api/net-sessions/{id}/roster-memory?callsign=`) — this net's own
 * memory alone. The console reads {@link lookupCheckInAutofill}, which merges it
 * with the profile and the callbook. BEST-EFFORT and NON-BLOCKING: any failure
 * (a miss, a 4xx/5xx, a network error or the bound) resolves to `null` rather than
 * throwing. A `null` result (or null fields) is simply not applied.
 */
export async function lookupRosterMemory(
  id: string,
  callsign: string,
): Promise<RosterMemory | null> {
  try {
    return await requestJsonOrNull(
      `/api/net-sessions/${id}/roster-memory?callsign=${encodeURIComponent(callsign)}`,
      "refused",
    );
  } catch {
    // A network failure or the bound is a silent no-op — manual entry is never blocked.
    return null;
  }
}

/** What a check-in autofill came to: a match, a definitive miss, or no answer. */
export type AutofillOutcome = "found" | "not-found" | "unavailable";

/** Which prefill source supplied the autofill's name (or its location). */
export type AutofillSource = EnrichmentSource;

/** The merged check-in autofill: the identity fields plus what the lookup came to. */
export interface CheckInAutofill extends RosterMemory {
  readonly outcome: AutofillOutcome;
  readonly source: AutofillSource | null;
}

const AUTOFILL_UNAVAILABLE: CheckInAutofill = {
  name: null,
  location: null,
  outcome: "unavailable",
  source: null,
};

/**
 * Looks up the MERGED best-effort check-in autofill for a callsign
 * (`GET /api/net-sessions/{id}/check-in-autofill?callsign=`) — the server
 * merges the callsign owner's NetRoll profile, this net's roster-memory and
 * the external callbook per field, and says whether the callbook found the
 * station, found nothing, or could not be asked. Merging server-side keeps the
 * acting operator's QRZ credentials off the client. Never throws: a non-OK
 * response or a failed request reads as `unavailable`, so a lookup can never
 * block the commit.
 */
export async function lookupCheckInAutofill(
  id: string,
  callsign: string,
): Promise<CheckInAutofill> {
  try {
    const autofill = await requestJsonOrNull<CheckInAutofill>(
      `/api/net-sessions/${id}/check-in-autofill?callsign=${encodeURIComponent(callsign)}`,
      "refused",
    );
    return autofill ?? AUTOFILL_UNAVAILABLE;
  } catch {
    return AUTOFILL_UNAVAILABLE;
  }
}

/**
 * Fetches the REDACTED public session view (`GET /api/net-sessions/{id}/live`)
 * — the account-less read. A 404 means the session does not exist
 * and resolves to `null` (an account-less visitor is NEVER redirected to
 * sign-in — the public view renders a not-found state instead); any other
 * failure throws `ProblemError` (e.g. a 429 when IP-rate-governed). Unlike
 * `getSession` there is no 401→null branch: this read carries no cookie.
 */
export async function getPublicSession(
  id: string,
): Promise<PublicSessionSummary | null> {
  return requestJsonOrNull(`/api/net-sessions/${id}/live`, 404);
}

/**
 * Fetches the REDACTED public catch-up gap
 * (`GET /api/net-sessions/{id}/live/events?since=`) — the
 * account-less resume seam. Returns the ordered redacted `WireEvent[]` (no
 * `actorId`, no internal net ids); throws `ProblemError` on failure.
 */
export async function getPublicEventsSince(
  id: string,
  since: number,
): Promise<WireEvent[]> {
  return requestJson(`/api/net-sessions/${id}/live/events?since=${since}`);
}

/** The edit-a-check-in request options — the post-edit editable
 * field set plus the optimistic-concurrency `expectedVersion`.
 *
 * Every editable field is three-state on the wire, and the three
 * states mean different things to the server:
 *
 * - **omitted** (`undefined`, dropped by `JSON.stringify`) → keep the stored
 * value. This is how the public staying toggle changes one field without
 * disturbing what staff logged.
 * - **`null` or `""`** → clear the field (PUT-replace).
 * - **a value** → replace the field.
 *
 * Passing `undefined` for a field the user deliberately emptied is therefore a
 * bug: it reads as "leave it alone", not as "clear it". */
export interface EditCheckInOptions {
  readonly callsign: string;
  readonly name?: string | null;
  readonly location?: string | null;
  /** The Maidenhead grid; `""` or `null` clears it (PUT-replace),
   * like `name`/`location`. */
  readonly grid?: string | null;
  /** The mode-shaped signal report; `null` clears it. */
  readonly signalReport?: string | null;
  readonly staying?: StayingStatus;
  /** The traffic/emergency precedence; `null` resets to routine. */
  readonly precedence?: Precedence | null;
  /** The optional traffic count; `null`/0 → no traffic. */
  readonly traffic?: number | null;
  /** The per-station STAFF note; `""` or `null` clears it
   * (PUT-replace). Operator-private — it crosses no public surface. */
  readonly notes?: string | null;
  /** The per-station PUBLIC note; `""` or `null` clears it
   * (PUT-replace), exactly like the staff note. Rides the same `EditCheckIn`
   * (Logger+) gate; a participant on the self path is refused it server-side. */
  readonly publicNote?: string | null;
  /** WHICH way in this station arrived on; `null` clears it
   * (PUT-replace), an omitted key keeps the stored value. Structured — a
   * `connection` id must be one of THIS session's frozen snapshot, or the
   * server answers 404 `/errors/net-connection-not-found` and appends nothing. */
  readonly via?: ViaWire | null;
  /** WHICH STATION passed this station's traffic; `null` clears it
   * (PUT-replace), an omitted key keeps the stored value. A rejected callsign is
   * a 400 `/errors/relayed-by-invalid` — its OWN slug, so the operator is sent
   * to the control that is actually at fault. */
  readonly relayedBy?: string | null;
  /** The version the client last saw; a mismatch surfaces `stale-version` (409). */
  readonly expectedVersion: number;
}

/**
 * Edits an already-logged check-in
 * (`PUT /api/net-sessions/{id}/check-ins/{checkInId}`). Returns the folded summary. Throws `ProblemError` on failure: a
 * 400 (invalid callsign/report/staying), a 403 (non-Logger), a 409
 * `stale-version` (the `expectedVersion` no longer matches — reload), or a 409
 * `lock-held` (another operator is editing).
 */
export async function updateCheckIn(
  id: string,
  checkInId: string,
  options: EditCheckInOptions,
): Promise<SessionSummaryBody> {
  const {
    callsign,
    name,
    location,
    grid,
    signalReport,
    staying,
    precedence,
    traffic,
    notes,
    publicNote,
    via,
    relayedBy,
    expectedVersion,
  } = options;
  return requestJson(`/api/net-sessions/${id}/check-ins/${checkInId}`, {
    method: "PUT",
    // `undefined` fields drop out of JSON.stringify, and the server reads an
    // ABSENT key as "keep the stored value". A cleared field must
    // therefore be SENT: name/location/grid/notes as "" and report/traffic as
    // an explicit null. Dropping a key the operator emptied would silently
    // preserve the old value instead of erasing it.
    json: {
      callsign,
      name,
      location,
      grid,
      signalReport,
      staying,
      precedence,
      traffic,
      notes,
      publicNote,
      via,
      relayedBy,
      expectedVersion,
    },
  });
}

/**
 * Reorders the shared roster by precedence
 * (`POST /api/net-sessions/{id}/reorder`). NCS-only server-side
 * (`ReorderRoster`); the authoritative `roster.arranged` delta (with
 * `arranged: false`, which clears an arrangement) also streams over the WS and
 * folds for every console. Returns the folded summary; throws
 * `ProblemError` on failure (a 403 if the actor is not NCS, a 409 if the session
 * closed mid-reorder).
 */
export async function reorderRoster(
  id: string,
  by: "precedence" = "precedence",
): Promise<SessionSummaryBody> {
  return requestJson(`/api/net-sessions/${id}/reorder`, { method: "POST", json: { by } });
}

/**
 * Sets the session's standing roster ordering mode
 * (`POST /api/net-sessions/{id}/roster-order-mode`). NCS-only
 * server-side (`SetRosterOrderMode`); the authoritative `roster.order-mode-set`
 * delta also streams over the WS and folds for every console (the mode is a
 * view setting, so no reorder follows it). Returns the folded
 * summary; throws `ProblemError` on failure (403 for a non-NCS, 409 if the
 * session closed, 400 for a mode outside the vocabulary).
 */
export async function setRosterOrderMode(
  id: string,
  mode: RosterOrderMode,
): Promise<SessionSummaryBody> {
  return requestJson(`/api/net-sessions/${id}/roster-order-mode`, {
    method: "POST",
    json: { mode },
  });
}

/**
 * Sets the working station (`POST /api/net-sessions/{id}/worked-station`): the
 * station the cursor leaves is marked worked, the target becomes working.
 * `expectedRollSeq` is the owner summary's `rollSeq` this console has folded; a
 * move it has not seen answers `409 /errors/stale-cursor`. NCS-only server-side
 * (`SetWorkedStation`). Returns the folded summary; throws `ProblemError` on
 * failure (403 not NCS, 404 off-roster target, 409 closed or stale).
 */
export async function setWorkedStation(
  id: string,
  checkInId: string,
  expectedRollSeq: number,
): Promise<SessionSummaryBody> {
  return postForSummary(`/api/net-sessions/${id}/worked-station`, {
    checkInId,
    expectedRollSeq,
  });
}

/** How a station answered when net control called it. */
export type AdvanceOutcome = "worked" | "no-answer";

/** The `advance` body: mark `from` and make `to` working, in one step. */
export interface AdvanceRequest {
  readonly outcome: AdvanceOutcome;
  /** The working station, or `null` when none is set ("Start with"). */
  readonly from: string | null;
  /** The next station, or `null` to end the round's calling. */
  readonly to: string | null;
  readonly expectedRollSeq: number;
}

/** The outcome a station had before an advance overwrote it, in the wire's pairs. */
export interface RestorePair {
  readonly outcome: StationOutcomeToken;
  readonly attempts: number;
}

/** The `back` body: make `to` working again with the outcome it had before. */
export interface BackRequest {
  readonly to: string;
  readonly restore: RestorePair;
  readonly expectedRollSeq: number;
}

/**
 * Marks the working station and moves the roll call on
 * (`POST /api/net-sessions/{id}/advance`). NCS-only server-side. Returns the
 * owner summary; throws `ProblemError` on failure (409 `stale-cursor`,
 * `station-gone` or `session-paused`, 400, 403, 404).
 */
export async function advance(id: string, request: AdvanceRequest): Promise<SessionSummaryBody> {
  return postForSummary(`/api/net-sessions/${id}/advance`, request);
}

/**
 * Steps the roll call back one advance (`POST /api/net-sessions/{id}/back`).
 * NCS-only server-side. Returns the owner summary; throws `ProblemError` on
 * failure (409 `stale-cursor` or `station-gone`, 400, 403, 404).
 */
export async function back(id: string, request: BackRequest): Promise<SessionSummaryBody> {
  return postForSummary(`/api/net-sessions/${id}/back`, request);
}

/**
 * Starts the next round (`POST /api/net-sessions/{id}/start-round`). NCS-only
 * server-side. Returns the owner summary; throws `ProblemError` on failure (409
 * `cursor-set` while a station is being worked, `stale-cursor`, 403, 404).
 */
export async function startRound(id: string, expectedRollSeq: number): Promise<SessionSummaryBody> {
  return postForSummary(`/api/net-sessions/${id}/start-round`, { expectedRollSeq });
}

// The four roll-call commands share one shape: a JSON POST answered by the
// owner summary or a problem.
async function postForSummary(url: string, body: object): Promise<SessionSummaryBody> {
  return requestJson(url, { method: "POST", json: body });
}

/**
 * Sets (or clears) the net-level note (`PUT /api/net-sessions/{id}/net-note`).
 * Pass the note text, or `null`/`""` to clear it. Logger+ server-side
 * (`AnnotateSession`). Returns the folded summary; throws `ProblemError` on
 * failure (a 403 if below Logger, a 400 `note-invalid` if over-bound, a 409 if
 * closed).
 */
export async function setNetNote(
  id: string,
  note: string | null,
): Promise<SessionSummaryBody> {
  return requestJson(`/api/net-sessions/${id}/net-note`, { method: "PUT", json: { note } });
}

/**
 * Removes (tombstones) a check-in
 * (`DELETE /api/net-sessions/{id}/check-ins/{checkInId}`). The `expectedVersion` CAS guards it exactly as the edit does.
 */
export async function removeCheckIn(
  id: string,
  checkInId: string,
  expectedVersion: number,
): Promise<SessionSummaryBody> {
  return requestJson(`/api/net-sessions/${id}/check-ins/${checkInId}`, {
    method: "DELETE",
    json: { expectedVersion },
  });
}

/**
 * Moderates a check-in
 * (`POST /api/net-sessions/{id}/check-ins/{checkInId}/moderate`) — the NCS disciplinary remove, optionally blocking the
 * target's account from re-checking-in for the rest of the session. DISTINCT from
 * {@link removeCheckIn} (the Logger-floor correction remove): this is
 * `Capability::Moderate` (NetControl floor), gated server-side. The
 * `expectedVersion` CAS guards it exactly as remove does. Returns the folded
 * summary; throws `ProblemError` on failure — a 403 (`forbidden` for a non-NCS,
 * or `account-blocked` on the enforced side), a 409 `stale-version`, or a 422
 * `nothing-to-block` when `block` was requested against an account-less entry.
 */
export async function moderateCheckIn(
  id: string,
  checkInId: string,
  options: { readonly block: boolean; readonly expectedVersion: number },
): Promise<SessionSummaryBody> {
  return requestJson(`/api/net-sessions/${id}/check-ins/${checkInId}/moderate`, {
    method: "POST",
    json: {
      block: options.block,
      expectedVersion: options.expectedVersion,
    },
  });
}

/** The soft-lock lease the acquire endpoint returns. */
export interface LockLease {
  readonly holderCallsign: string;
  readonly expiresAt: string;
}

/**
 * Acquires (or renews) the soft-lock lease on a check-in
 * (`POST /api/net-sessions/{id}/check-ins/{checkInId}/lock`). Returns
 * the lease; throws `ProblemError` with `lock-held` (409) when a DIFFERENT
 * operator holds it.
 */
export async function acquireLock(
  id: string,
  checkInId: string,
): Promise<LockLease> {
  return requestJson(`/api/net-sessions/${id}/check-ins/${checkInId}/lock`, { method: "POST" });
}

/**
 * Releases the soft-lock lease (`DELETE …/lock`). Best-effort and
 * idempotent (a 204 either way); never throws on the expected paths so a modal
 * close / unload cleanup can fire and forget. `keepalive: true` lets the
 * browser complete this request
 * even when it is issued from a `pagehide` handler during navigation/tab-close
 * — without it, an in-flight fetch is liable to be aborted mid-unload, so the
 * documented "release on close" path would silently degrade to the 15s TTL
 * wait every time.
 */
export async function releaseLock(id: string, checkInId: string): Promise<void> {
  return requestNothing(
    `/api/net-sessions/${id}/check-ins/${checkInId}/lock`,
    { method: "DELETE", keepalive: true },
    [401, 404],
  );
}

/**
 * One explicit per-net role grant on the roles-list wire. The
 * console renders `callsign` + `role`; `callsign`/`grantedBy` are `null` when
 * absent (a grantee without a reserved callsign; a deleted grantor).
 */
export interface RoleGrant {
  readonly accountId: string;
  readonly callsign: string | null;
  readonly role: ViewerRole;
  readonly grantedBy: string | null;
  readonly grantedAt: string;
}

/**
 * The roles an operator may GRANT through the console: the staff tiers, Net
 * control to an Owner only (the console offers it to no one else). `owner` is
 * never granted here — owner-set changes go through the net-definition owner
 * endpoints. The server's `can_manage_role` ceiling is the real authority.
 */
export type GrantableRole = "relay" | "logger" | "net-control";

/** The grant response (`{ accountId, role }`) from `POST …/roles`. */
export interface GrantedRole {
  readonly accountId: string;
  readonly role: ViewerRole;
}

/**
 * Lists the explicit role grants on a session
 * (`GET /api/net-sessions/{id}/roles`). Staff-gated server-side
 * (`ManageRoles`); returns the grants with callsigns for display. Throws
 * `ProblemError` on failure (a 403 for a non-manager, a 404 for a missing
 * session).
 */
export async function listRoles(id: string): Promise<RoleGrant[]> {
  return requestJson(`/api/net-sessions/${id}/roles`);
}

/**
 * Grants a per-net role to a station by callsign
 * (`POST /api/net-sessions/{id}/roles`).
 * Returns the granted `{ accountId, role }`. Throws `ProblemError` on failure: a
 * 404 `/errors/owner-not-found` (no account with that callsign), a 400
 * `/errors/role-invalid` (unknown role), or a 403 `/errors/forbidden` (the
 * actor may not grant that role — over its `can_manage_role` ceiling).
 */
export async function grantRole(
  id: string,
  body: { readonly callsign: string; readonly role: GrantableRole },
): Promise<GrantedRole> {
  return requestJson(`/api/net-sessions/${id}/roles`, { method: "POST", json: body });
}

/**
 * Revokes a per-net role grant
 * (`DELETE /api/net-sessions/{id}/roles/{accountId}`). A 204 on success. Throws `ProblemError` on failure: a 404
 * `/errors/role-grant-not-found` (no such grant), or a 403 `/errors/forbidden`
 * (the actor may not revoke that role).
 */
export async function revokeRole(id: string, accountId: string): Promise<void> {
  return requestNothing(`/api/net-sessions/${id}/roles/${accountId}`, { method: "DELETE" });
}

/** Closes a session (`POST /api/net-sessions/{id}/close`) and returns the summary. */
export async function closeSession(id: string): Promise<SessionSummaryBody> {
  return requestJson(`/api/net-sessions/${id}/close`, { method: "POST" });
}

/**
 * VOLUNTARY handoff of a HEALTHY session to a qualified target. Returns the
 * folded summary. Throws `ProblemError` on failure: a 403
 * if the caller is not the current active NCS, a 422 `handoff-target-unqualified`
 * if the target is below the NetControl tier, a 409 if the session is not
 * active/live at write time.
 */
export async function handOffControl(
  id: string,
  targetAccountId: string,
): Promise<SessionSummaryBody> {
  return requestJson(`/api/net-sessions/${id}/handoff`, {
    method: "POST",
    json: { targetAccountId },
  });
}

/**
 * INVOLUNTARY claim of a STALLED session. The claimer
 * becomes the active NCS and the net returns to active. No body — the claimer IS
 * the target. Throws `ProblemError` on failure: a 403 if the caller lacks the
 * `claim-control` capability (Relay/Participant), a 409 `control-not-stalled` if
 * the session is not stalled.
 */
export async function claimControl(id: string): Promise<SessionSummaryBody> {
  return requestJson(`/api/net-sessions/${id}/claim-control`, { method: "POST" });
}

/** The base order net control sets, and the order token it was read at. */
export interface ArrangeRosterRequest {
  readonly order: readonly string[];
  readonly expectedOrderSeq: number;
}

/**
 * Net control sets the roster's base order (`PUT /api/net-sessions/{id}/roster-order`):
 * a permutation of every check-in id, the working station included. A token the
 * server has moved past answers `409 /errors/stale-order`; a lost response's
 * re-send answers the same, since the commit moved the token. Returns the owner
 * summary; throws `ProblemError` on failure.
 */
export async function arrangeRoster(id: string, request: ArrangeRosterRequest): Promise<SessionSummaryBody> {
  return requestJson(`/api/net-sessions/${id}/roster-order`, {
    method: "PUT",
    json: { order: request.order, expectedOrderSeq: request.expectedOrderSeq },
  });
}
