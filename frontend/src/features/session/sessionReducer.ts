// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/**
 * The pure client-side event fold — a byte-for-byte re-implementation of
 * `netroll-domain::fold`. Given a session's ordered event log it projects a
 * [`SessionState`], mirroring the Rust rules EXACTLY:
 * - idempotency guard FIRST, every kind: `event.seq <= state.lastSeq` is an
 * inert no-op (`lastSeq` starts at 0; `seq` is 1-indexed);
 * - scalars are last-write-wins in `seq` order;
 * - the roster is append-with-dedupe keyed on `checkInId` (the entity id — NOT
 * `clientEventId`, which the fold never reads);
 * - `lastSeq` advances to the applied event's `seq`.
 *
 * Total and panic-free: it never rejects an ordering and never throws. Illegal
 * orderings (close-before-start) are PROJECTED, not refused — command-side
 * legality lives server-side (`session_sm.rs`) and is never re-implemented here.
 * Updates are immutable (a new state object is returned; the input is untouched)
 * per the architecture's Zustand immutability rule.
 *
 * The TS state keeps timestamps as their RFC 3339 wire strings (`WireEvent.at`),
 * NOT epoch millis: the snapshot seed (`SessionSummaryBody`) and the event
 * deltas both carry the same `rfc3339()`-formatted strings, so a seed-then-apply
 * path and a full-replay path produce identical state.
 */

import {
  viaLabel,
  type ViaWire,
} from "../nets/connectionPresentation";
import type { NetConnection } from "../nets/netsApi";
import type {
  CheckinAddedEvent,
  CheckinEnrichedEvent,
  CheckinRemovedEvent,
  CheckInSource,
  CheckinUpdatedEvent,
  ControlHandedOffEvent,
  ControlState,
  CursorMovedEvent,
  FrequencyChangedEvent,
  NcsStalledEvent,
  Precedence,
  RosterArrangedEvent,
  RosterOrderMode,
  RosterOrderModeSetEvent,
  RosterReorderedEvent,
  RoundStartedEvent,
  SessionClosedEvent,
  SessionLifecycle,
  SessionNoteSetEvent,
  SessionStartedEvent,
  StationOutcomeSetEvent,
  StationOutcomeToken,
  StationWorkedSetEvent,
  StayingStatus,
  WireEvent,
} from "./sessionWire";

/**
 * A `via`'s identity as one comparable string, so "did it change" is a value
 * comparison and not a reference one. `null` is its own key, distinct from every
 * connection id and every free text — the two facts never collapse.
 */
function viaKey(via: ViaWire | null): string {
  if (via === null) {
    return "";
  }
  return via.kind === "connection" ? `c:${via.connectionId}` : `u:${via.text}`;
}

/**
 * One derived field correction — the client mirror of the
 * Rust `Correction`. Derived by the fold when a `checkin.updated` changes a
 * field, NEVER carried in the event payload, so it reconstructs identically on
 * replay/resume (matching the backend byte-for-byte). `field` is the kebab
 * token; `from`/`to` are display strings (`null` = absent on that side).
 *
 * `via` is the ONE field whose two sides are not display strings at fold time.
 * A connection id becomes a label only against the session's connection set,
 * and that set moves under the fold — a mid-session QSY re-labels a way in. So
 * this carries the STRUCTURED value in `fromVia`/`toVia` and the surface
 * resolves it at RENDER, exactly as the Rust `CorrectionValue::Via` does at
 * projection time. Freezing the label here made the live socket and a reload
 * disagree about the same past event, against this module's own invariant.
 */
export interface Correction {
  readonly field:
    | "callsign"
    | "name"
    | "location"
    | "grid"
    | "signal-report"
    | "staying"
    | "precedence"
    | "traffic"
    | "via"
    | "relayedBy";
  readonly from: string | null;
  readonly to: string | null;
  /**
   * The STRUCTURED `via` on each side, present only on a `via` correction the
   * browser's own fold derived. Absent on a correction that arrived already
   * resolved from the server snapshot, whose `from`/`to` strings stand.
   *
   * `null` is a value here and means "no way in on that side"; `undefined` means
   * "this correction carries no structured value", which is a different thing.
   */
  readonly fromVia?: ViaWire | null;
  readonly toVia?: ViaWire | null;
  readonly at: string;
}

/**
 * What happened when net control called a station this round — the TS mirror of
 * the Rust `StationOutcome`. A roster entry holds `null` until the station is
 * called, so "no outcome" has one representation.
 */
export type StationOutcome =
  | { readonly kind: "worked" }
  | { readonly kind: "no-answer"; readonly attempts: number };

/**
 * Whether a station was worked in any round: this round's outcome or any earlier
 * round's is `worked`. The ONE place the browser states the rule, as
 * `worked_in_any_round` is on the server, so a round start that moves a `worked`
 * into history cannot un-work the station here while the server still says
 * worked.
 */
export function workedInAnyRound(entry: {
  readonly outcome: StationOutcome | null;
  readonly outcomeHistory: readonly OutcomeHistoryItem[];
}): boolean {
  return (
    entry.outcome?.kind === "worked" ||
    entry.outcomeHistory.some(({ outcome }) => outcome.kind === "worked")
  );
}

/**
 * Parses an outcome token and attempt count, as the event payload and the owner
 * roster body both carry them, into the fold's value. `none` and any token this
 * client does not know read as `null`: the reducer stays total.
 */
export function outcomeFromWire(
  token: StationOutcomeToken | undefined,
  attempts: number | undefined,
): StationOutcome | null {
  switch (token) {
    case "worked":
      return { kind: "worked" };
    case "no-answer":
      return { kind: "no-answer", attempts: attempts ?? 0 };
    default:
      return null;
  }
}

/** One earlier round's outcome, as the Rust fold's `(round, outcome)` pair. */
export interface OutcomeHistoryItem {
  readonly round: number;
  readonly outcome: StationOutcome;
}

/** One projected roster station — shape-identical to the wire `RosterEntryBody`. */
export interface RosterEntry {
  readonly checkInId: string;
  readonly callsign: string;
  readonly addedAt: string;
  readonly addedBy: string | null;
  /** The callsign of the operator who logged a staff-entered check-in, when the server named one. */
  readonly addedByCallsign?: string | null;
  /** Who created this entry — `staff`/`self`. Defaults to `staff`
   * for a historical/omitted-source add (additive-compat). */
  readonly source: CheckInSource;
  /** The mode-shaped signal report, or `null` when absent. */
  readonly signalReport: string | null;
  /** The staying status. Defaults to `in-and-out` for an OLD entry — such a
   * `checkin.added` delta carries no key. Not for a public one: the public
   * `checkin.added` arm projects `staying`, so an
   * observer's live entry gets the operator's value, never this default. */
  readonly staying: StayingStatus;
  /** The operator name, or `null` (edit-only). */
  readonly name: string | null;
  /** The free-text location, or `null` (edit-only). */
  readonly location: string | null;
  /** The Maidenhead grid, or `null`. Deliberately widened
   * from the wire's omitted-when-absent `?: string` to `string | null` after the
   * fold, exactly as `location` is — distinct from it, never derived from it. */
  readonly grid: string | null;
  /** The traffic/emergency precedence; defaults to `routine` at add. */
  readonly precedence: Precedence;
  /** The declared traffic count, or `null` when none. */
  readonly traffic: number | null;
  /** The per-station STAFF note, or `null` (edit-only). REPLACE
   * semantics; derives NO correction (running commentary, not a corrected
   * mis-entry). Operator-only — the public wire never carries it. */
  readonly notes: string | null;
  /** The per-station PUBLIC note, or `null` (edit-only). Same
   * REPLACE semantics and same no-correction rule as `notes`; unlike `notes` it
   * rides the public wire, so every observer reads it. */
  readonly publicNote: string | null;
  /** WHICH way in this station arrived on, or `null` when
   * nobody recorded one — a FACT in its own right, never interchangeable with
   * "the net's first connection". Structured; the LABEL is a projection,
   * resolved against `connections` by `viaLabel`. */
  readonly via: ViaWire | null;
  /** WHICH STATION passed this check-in's traffic, or `null`
   * when nobody relayed it. A DIFFERENT fact from `via`: one says how the
   * traffic travelled, the other who passed it. A callsign needs no resolution,
   * so there is no label projection beside it. */
  readonly relayedBy: string | null;
  /** This round's outcome, or `null` until net control calls the station.
   * `worked` is derived from it by `workedInAnyRound`, never stored. */
  readonly outcome: StationOutcome | null;
  /** Earlier rounds' outcomes, oldest first, holding only rounds in which the
   * entry had one. Written only by `round.started`. */
  readonly outcomeHistory: readonly OutcomeHistoryItem[];
  /** The fold-derived CAS version: 1 at add, +1 per applied update or late
   * callbook fill. */
  readonly version: number;
  /** The derived per-field corrections, newest last. */
  readonly corrections: readonly Correction[];
}

/**
 * The state projected from a session's ordered event log — the TS mirror of the
 * Rust `SessionState`. Unset scalars are `null` (TS-idiomatic); `lastSeq` is the
 * snapshot cursor (0 = no events applied); `roster` preserves `seq` order.
 */
export interface SessionState {
  readonly lifecycle: SessionLifecycle;
  readonly startedAt: string | null;
  readonly closedAt: string | null;
  /**
   * Every way the session is reachable right now, in the owner's order — seeded
   * from the snapshot and moved by `frequency.changed`.
   *
   * Empty before a snapshot seeds it. The reducer NEVER invents a connection:
   * a `frequency.changed` naming an id the list does not hold is inert, which
   * is the same answer the server gives that write.
   */
  readonly connections: readonly NetConnection[];
  readonly definitionId: string | null;
  readonly definitionVersion: number | null;
  readonly roster: readonly RosterEntry[];
  /** The single working-station cursor, or `null` — the `checkInId`
   * of the station being worked. "At most one" holds by construction. */
  readonly workingCheckInId: string | null;
  /** The net-level note, or `null`. */
  readonly netNote: string | null;
  /** The standing roster ordering mode. INERT in this reducer, as
   * it is in the Rust fold: no case reads it and no case sorts, so `roster` is
   * the base order. `rosterView` reads it. */
  readonly rosterOrderMode: RosterOrderMode;
  /** The projected control status: `active` (default) or
   * `stalled`. Orthogonal to `lifecycle` — a stalled session is still `live`.
   * The `net-paused` connection render derives from this (`displayedConnection`). */
  readonly controlState: ControlState;
  /** The single active NCS's account id, or `null`. Operator id —
   * present on the owner fold, always `null` on the redacted public fold. */
  readonly activeNcsAccountId: string | null;
  /** Net control's callsign as stored on the start or hand-off that put them
   * in control; `null` when none was stored, and on the public fold. */
  readonly activeNcsCallsign: string | null;
  /** When the session stalled, RFC 3339 wire string (the `ncs.stalled` event's
   * `at`), or `null` while active. */
  readonly stalledAt: string | null;
  /** The roll call's current round: 1 until a `round.started` applies. */
  readonly round: number;
  /** The roll seq: the `seq` of the last APPLIED `station.worked-set`,
   * `station.outcome-set`, `cursor.moved` or `round.started`, 0 before any. The
   * token the roll-call commands send back as `expectedRollSeq`; an event its
   * case ignores moves nothing, as in the Rust fold. Meaningful on the owner
   * stream only: the public stream's empty `station.outcome-set` and
   * `round.started` payloads are ignored here, and nothing on the public view
   * reads it. */
  readonly rollSeq: number;
  /** The order seq: the `seq` of the last `checkin.added`, `checkin.removed`,
   * `roster.arranged` or `roster.reordered` that changed the base order's
   * membership or order, 0 before any — the token an arrangement sends back as
   * `expectedOrderSeq`. A skipped add or a removal of an absent id moves
   * nothing, as in the Rust fold. */
  readonly orderSeq: number;
  /** Whether net control chose the base order. Only `roster.arranged` moves it,
   * and only when its payload carries the flag: the public payload omits it. */
  readonly arranged: boolean;
  readonly lastSeq: number;
}

/** The default projection before any event folds — `scheduled`, empty, cursor 0. */
export const DEFAULT_SESSION_STATE: SessionState = {
  lifecycle: "scheduled",
  startedAt: null,
  closedAt: null,
  connections: [],
  definitionId: null,
  definitionVersion: null,
  roster: [],
  workingCheckInId: null,
  netNote: null,
  rosterOrderMode: "manual",
  controlState: "active",
  activeNcsAccountId: null,
  activeNcsCallsign: null,
  stalledAt: null,
  round: 1,
  rollSeq: 0,
  orderSeq: 0,
  arranged: false,
  lastSeq: 0,
};

/**
 * The ONE permutation both order events apply, as the Rust fold's `permuted`:
 * the named ids in order, unknown ids ignored, unnamed entries after them in
 * their prior relative order. The public store applies a `next` frame's view
 * order through it too, so a frame can never drop or invent a row.
 */
export function permuted(
  roster: readonly RosterEntry[],
  order: readonly string[],
): RosterEntry[] {
  const remaining = [...roster];
  const reordered: RosterEntry[] = [];
  for (const id of order) {
    const pos = remaining.findIndex((entry) => entry.checkInId === id);
    if (pos !== -1) {
      reordered.push(remaining.splice(pos, 1)[0]);
    }
  }
  return [...reordered, ...remaining];
}

/**
 * Projects a single wire event onto the state, returning the new state. Events
 * whose `seq` does not advance `lastSeq` are inert no-ops (the SAME reference is
 * returned). Mirrors `netroll_domain::fold::fold` exactly.
 */
export function fold(state: SessionState, event: WireEvent): SessionState {
  // Monotonic idempotency guard: a non-advancing seq is inert for every kind.
  if (event.seq <= state.lastSeq) {
    return state;
  }

  const advanced = { ...state, lastSeq: event.seq };

  switch (event.kind) {
    case "session.started":
      return applySessionStarted(advanced, event);
    case "frequency.changed":
      return applyFrequencyChanged(advanced, event);
    case "checkin.added":
      return applyCheckinAdded(advanced, event);
    case "checkin.updated":
      return applyCheckinUpdated(advanced, event);
    case "checkin.enriched":
      return applyCheckinEnriched(advanced, event);
    case "checkin.removed":
      return applyCheckinRemoved(advanced, event);
    case "station.worked-set":
      return applyStationWorkedSet(advanced, event);
    case "station.outcome-set":
      return applyStationOutcomeSet(advanced, event);
    case "cursor.moved":
      return applyCursorMoved(advanced, event);
    case "round.started":
      return applyRoundStarted(advanced, event);
    case "session.note-set":
      return applySessionNoteSet(advanced, event);
    case "roster.order-mode-set":
      return applyRosterOrderModeSet(advanced, event);
    case "roster.reordered":
      return applyRosterReordered(advanced, event);
    case "roster.arranged":
      return applyRosterArranged(advanced, event);
    case "session.closed":
      return applySessionClosed(advanced, event);
    case "ncs.stalled":
      return applyNcsStalled(advanced, event);
    case "ncs.resumed":
      return applyNcsResumed(advanced);
    case "control.handed-off":
      return applyControlHandedOff(advanced, event);
    case "station.blocked":
      // An NCS blocked a disruptive account for this
      // session. The block is enforced SERVER-SIDE (a blocked account's
      // self-check-in returns 403) and its roster effect rides the accompanying
      // `checkin.removed` — so the client needs NO blocklist state. Fold it as an
      // advancing no-op (mirrors the Rust fold's dedup push, which is invisible to
      // the projection the UI renders). The public wire redacts `accountId` to
      // `{}` anyway, so there is nothing identity-bearing to record here.
      return advanced;
    default:
      // Kind tokens are an additive-only server contract (sessionWire.ts):
      // an old client can receive a `kind` newer than its own union before it
      // has redeployed. Total/panic-free means absorbing it as a no-op that
      // still advances the cursor, not throwing or returning `undefined`.
      return advanced;
  }
}

// Each of these receives the state with `lastSeq` already advanced, so returning it unchanged is an
// advancing no-op. None may read it: the Rust fold advances `last_seq` only after its function.
function applySessionStarted(state: SessionState, event: SessionStartedEvent): SessionState {
  return {
    ...state,
    lifecycle: "live",
    startedAt: event.at,
    definitionId: event.payload.definitionId,
    definitionVersion: event.payload.definitionVersion,
    // The starter (envelope actorId) is the initial active
    // NCS; controlState defaults active. On the redacted public wire actorId
    // is null, so a public fold seeds a null active NCS (correct).
    activeNcsAccountId: event.actorId ?? null,
    // Stored at start on the owner payload; the public wire and an older
    // start carry no key and name nobody.
    activeNcsCallsign: event.payload.ncsCallsign ?? null,
    controlState: "active",
    stalledAt: null,
  };
}

function applyFrequencyChanged(state: SessionState, event: FrequencyChangedEvent): SessionState {
  // Moves the ONE connection the event names and no other. A net with three
  // ways to reach it retunes one of them without the other two silently
  // inheriting the number.
  return {
    ...state,
    connections: state.connections.map((connection) =>
      connection.id === event.payload.connectionId
        ? {
            ...connection,
            plannedFrequencyHz: event.payload.operatingFrequencyHz,
          }
        : connection,
    ),
  };
}

function applyCheckinAdded(state: SessionState, event: CheckinAddedEvent): SessionState {
  // Entity-level dedupe on checkInId (NOT clientEventId): a duplicate id,
  // even at a distinct advancing seq, does not grow the roster.
  const alreadyPresent = state.roster.some(
    (entry) => entry.checkInId === event.payload.checkInId,
  );
  if (alreadyPresent) {
    return state;
  }
  return {
    ...state,
    roster: [
      ...state.roster,
      {
        checkInId: event.payload.checkInId,
        callsign: event.payload.callsign,
        addedAt: event.at,
        // OMITTED actorId → null-when-absent roster addedBy.
        addedBy: event.actorId ?? null,
        // The logger's callsign, stored at add on the owner payload only; a
        // self, older or public add carries no key and folds to null.
        addedByCallsign: event.payload.addedByCallsign ?? null,
        // The staff/self provenance; an omitted-source legacy add folds
        // to `staff` (additive-compat).
        source: event.payload.source ?? "staff",
        // OMITTED signalReport → null (still the public case: the report is
        // one of the fields that stayed redacted). Absent staying → the
        // in-and-out default, which is the HISTORICAL case only — an older
        // delta with no key. The public add arm now projects `staying`, so
        // a live observer folds the operator's value here (additive-compat).
        signalReport: event.payload.signalReport ?? null,
        staying: event.payload.staying ?? "in-and-out",
        // Name/location are captured at add time from the per-net roster
        // memory prefill; an absent key (older, public or callsign-only)
        // folds to null. The CAS version starts at 1 and each applied
        // update or late fill bumps it; corrections accrue only via updates.
        name: event.payload.name ?? null,
        location: event.payload.location ?? null,
        // An absent key (older, public or grid-less add) folds
        // to null, the same additive-compat rule name/location follow.
        grid: event.payload.grid ?? null,
        // Precedence/traffic are edit-only — the conservative
        // routine default, no declared traffic, at add.
        precedence: "routine",
        traffic: null,
        // Both notes are edit-only, and a fresh check-in has not been
        // called in any round.
        notes: null,
        publicNote: null,
        // The way in is captured AT ADD, unlike the
        // edit-only fields; an absent key (older, or a check-in nobody
        // recorded a way in for) folds to null.
        via: event.payload.via ?? null,
        // Set AT ADD like `via`. A public delta never carries
        // the key, so this `?? null` is both the redacted-wire path
        // and the genuine "not relayed" one — which are the same fact here.
        relayedBy: event.payload.relayedBy ?? null,
        outcome: null,
        outcomeHistory: [],
        version: 1,
        corrections: [],
      },
    ],
    orderSeq: event.seq,
  };
}

function applyCheckinUpdated(state: SessionState, event: CheckinUpdatedEvent): SessionState {
  // Find the entry by its stable id; a no-op when absent (the add-dedupe
  // posture — total, mirroring the Rust fold).
  const index = state.roster.findIndex(
    (entry) => entry.checkInId === event.payload.checkInId,
  );
  if (index === -1) {
    return state;
  }
  const prev = state.roster[index];
  const nextCallsign = event.payload.callsign;
  const nextName = event.payload.name ?? null;
  const nextLocation = event.payload.location ?? null;
  const nextGrid = event.payload.grid ?? null;
  const nextReport = event.payload.signalReport ?? null;
  const nextStaying = event.payload.staying ?? "in-and-out";
  // Do not assume the account-less `checkin.updated` payload omits
  // `precedence`: it does not. The public `checkin.updated` arm projects
  // `checkInId`, `callsign`, `staying`, `precedence` and — when present —
  // `traffic` and `publicNote`. A live public delta CARRIES the precedence
  // the operator set, and that value, not this fallback, is what an
  // observer sees.
  //
  // The fallback stays and its reason narrows to HISTORICAL payloads, exactly
  // as `nextPublicNote`'s does below: an older `checkin.updated`
  // event in the append-only log has no `precedence` key at all, and without
  // this `??` it would fold to `undefined`, corrupting the entry's type and
  // deriving a bogus correction on replay. It is never the source of a live
  // observer's value.
  const nextPrecedence = event.payload.precedence ?? "routine";
  const nextTraffic = event.payload.traffic ?? null;
  // Notes REPLACE last-write-wins with NO correction derived:
  // a note is running commentary, not a corrected mis-entry. `?? null` for the
  // same omit-optional / redacted-public-wire discipline every optional uses.
  const nextNotes = event.payload.notes ?? null;
  // The PUBLIC note rides the public delta, so unlike `notes`
  // this `?? null` is the HISTORICAL-payload path only — a live public
  // delta carries the key. The fallback stays because an older event in
  // the log has no key at all.
  const nextPublicNote = event.payload.publicNote ?? null;
  // `via` rides the public delta too, so this `?? null` is the
  // historical-payload path AND the genuine "cleared it" path — an explicit
  // clear omits the key, exactly as every other optional does.
  const nextVia = event.payload.via ?? null;
  // The historical-payload path AND the genuine "cleared it"
  // path — an explicit clear omits the key, as every other optional does.
  const nextRelayedBy = event.payload.relayedBy ?? null;
  // Derive a Correction per CHANGED field, in the SAME order as the Rust
  // fold (callsign, name, location, grid, signal-report, staying,
  // precedence, traffic, via, relaying station) so the derived annotations
  // reconstruct byte-identically.
  const corrections: Correction[] = [...prev.corrections];
  const at = event.at;
  if (prev.callsign !== nextCallsign) {
    corrections.push({ field: "callsign", from: prev.callsign, to: nextCallsign, at });
  }
  if (prev.name !== nextName) {
    corrections.push({ field: "name", from: prev.name, to: nextName, at });
  }
  if (prev.location !== nextLocation) {
    corrections.push({ field: "location", from: prev.location, to: nextLocation, at });
  }
  if (prev.grid !== nextGrid) {
    corrections.push({ field: "grid", from: prev.grid, to: nextGrid, at });
  }
  if (prev.signalReport !== nextReport) {
    corrections.push({ field: "signal-report", from: prev.signalReport, to: nextReport, at });
  }
  if (prev.staying !== nextStaying) {
    corrections.push({ field: "staying", from: prev.staying, to: nextStaying, at });
  }
  if (prev.precedence !== nextPrecedence) {
    corrections.push({ field: "precedence", from: prev.precedence, to: nextPrecedence, at });
  }
  if (prev.traffic !== nextTraffic) {
    corrections.push({
      field: "traffic",
      // `from`/`to` are display strings; a null count renders as absent.
      from: prev.traffic === null ? null : String(prev.traffic),
      to: nextTraffic === null ? null : String(nextTraffic),
      at,
    });
  }
  // `via` annotates after the fields above, mirroring the Rust fold's order byte-for-byte.
  //
  // The STRUCTURED value rides along and is what a surface resolves. The
  // labels below are a fold-time snapshot for any consumer that only reads
  // strings; `buildRoster` re-resolves from `fromVia`/`toVia` against the
  // connection set as it stands AT RENDER. Freezing the label here made the
  // live socket and a reload disagree about the same past event after a
  // mid-session QSY — the server resolves at projection time, so it always
  // showed the current label and the browser showed a stale one.
  if (viaKey(prev.via) !== viaKey(nextVia)) {
    corrections.push({
      field: "via",
      from: viaLabel(prev.via, state.connections),
      to: viaLabel(nextVia, state.connections),
      fromVia: prev.via,
      toVia: nextVia,
      at,
    });
  }
  // Annotates LAST, after `via`, mirroring the Rust fold's
  // order byte-for-byte. `from`/`to` are the callsigns themselves — there is
  // no structured sibling to carry, because there is nothing to re-resolve.
  if (prev.relayedBy !== nextRelayedBy) {
    corrections.push({
      field: "relayedBy",
      from: prev.relayedBy,
      to: nextRelayedBy,
      at,
    });
  }
  const roster = [...state.roster];
  roster[index] = {
    ...prev,
    callsign: nextCallsign,
    name: nextName,
    location: nextLocation,
    grid: nextGrid,
    signalReport: nextReport,
    staying: nextStaying,
    precedence: nextPrecedence,
    traffic: nextTraffic,
    // Notes are replaced with no correction pushed above.
    notes: nextNotes,
    publicNote: nextPublicNote,
    via: nextVia,
    relayedBy: nextRelayedBy,
    version: prev.version + 1,
    corrections,
  };
  return { ...state, roster };
}

function applyCheckinEnriched(state: SessionState, event: CheckinEnrichedEvent): SessionState {
  // A late callbook answer. Mirrors the Rust fold: each carried field fills
  // only while the entry's own is still empty, so an edit that landed
  // while the lookup ran is never overwritten; the version bumps whether
  // or not anything filled (the public delta carries only the id and must
  // bump in step with the server); no correction derives, because a fill
  // is not a corrected mis-entry. An absent id is a no-op.
  const index = state.roster.findIndex(
    (entry) => entry.checkInId === event.payload.checkInId,
  );
  if (index === -1) {
    return state;
  }
  const prev = state.roster[index];
  const roster = [...state.roster];
  roster[index] = {
    ...prev,
    name: prev.name ?? event.payload.name ?? null,
    location: prev.location ?? event.payload.location ?? null,
    grid: prev.grid ?? event.payload.grid ?? null,
    version: prev.version + 1,
  };
  return { ...state, roster };
}

function applyCheckinRemoved(state: SessionState, event: CheckinRemovedEvent): SessionState {
  // Tombstone: drop the row from the projected roster (the log retains it).
  // A removed entry must not remain the phantom cursor target:
  // clear the cursor if it pointed at the removed row.
  const roster = state.roster.filter(
    (entry) => entry.checkInId !== event.payload.checkInId,
  );
  return {
    ...state,
    roster,
    workingCheckInId:
      state.workingCheckInId === event.payload.checkInId
        ? null
        : state.workingCheckInId,
    orderSeq: roster.length === state.roster.length ? state.orderSeq : event.seq,
  };
}

function applyStationWorkedSet(state: SessionState, event: StationWorkedSetEvent): SessionState {
  // Move the SINGLE working-cursor pointer, mirroring the
  // Rust fold byte-for-byte. This never reorders, bumps a version, or
  // derives corrections. An off-roster / unknown target is a total no-op.
  // Under worked-sink the station sinks only in `rosterView`; a log written
  // before that may still follow this with a roster.reordered.
  const target = event.payload.checkInId;
  if (target !== null) {
    const onRoster = state.roster.some((e) => e.checkInId === target);
    if (!onRoster) {
      return state;
    }
  }
  const prev = state.workingCheckInId;
  // The cursor LEAVING a different entry records it worked, overwriting a
  // no-answer; the entry moved onto keeps its outcome.
  const roster =
    prev !== null && prev !== target
      ? state.roster.map((e) =>
          e.checkInId === prev ? { ...e, outcome: { kind: "worked" as const } } : e,
        )
      : state.roster;
  return { ...state, roster, workingCheckInId: target, rollSeq: event.seq };
}

function applyStationOutcomeSet(state: SessionState, event: StationOutcomeSetEvent): SessionState {
  // ABSOLUTE, never counted, mirroring the Rust fold. The public payload is
  // `{}` (outcomes are staff-console data), and a payload naming no entry
  // or no outcome is an advancing no-op, as an off-roster id is.
  const { checkInId, outcome, attempts } = event.payload;
  if (checkInId === undefined || outcome === undefined) {
    return state;
  }
  if (!state.roster.some((e) => e.checkInId === checkInId)) {
    return state;
  }
  const set = outcomeFromWire(outcome, attempts);
  return {
    ...state,
    roster: state.roster.map((e) => (e.checkInId === checkInId ? { ...e, outcome: set } : e)),
    rollSeq: event.seq,
  };
}

function applyCursorMoved(state: SessionState, event: CursorMovedEvent): SessionState {
  // A pointer move that marks NOTHING, the whole difference from
  // station.worked-set. An off-roster target is ignored; a clear applies.
  const target = event.payload.checkInId;
  if (target !== null && !state.roster.some((e) => e.checkInId === target)) {
    return state;
  }
  return { ...state, workingCheckInId: target, rollSeq: event.seq };
}

function applyRoundStarted(state: SessionState, event: RoundStartedEvent): SessionState {
  // Mirrors the Rust fold: applied only when `round` is the round after the
  // current one, so an out-of-order start the server ignored is ignored
  // here too. The public payload is `{}` (history is staff-console data),
  // which folds as an advancing no-op.
  const { round } = event.payload;
  if (round === undefined || round !== state.round + 1) {
    return state;
  }
  const ended = state.round;
  return {
    ...state,
    roster: state.roster.map((e) =>
      e.outcome === null
        ? e
        : {
            ...e,
            outcome: null,
            outcomeHistory: [...e.outcomeHistory, { round: ended, outcome: e.outcome }],
          },
    ),
    workingCheckInId: null,
    round,
    rollSeq: event.seq,
  };
}

function applySessionNoteSet(state: SessionState, event: SessionNoteSetEvent): SessionState {
  // REPLACE the net-level note last-write-wins; an omitted
  // note key (cleared) folds to null via the same `?? null` discipline.
  return { ...state, netNote: event.payload.note ?? null };
}

function applyRosterOrderModeSet(state: SessionState, event: RosterOrderModeSetEvent): SessionState {
  // REPLACE the standing ordering mode last-write-wins,
  // mirroring the Rust fold. An absent key or a token from a newer server
  // folds to the legacy default — the reducer is total. The base ORDER is
  // untouched either way, because it changes only by roster.reordered and
  // roster.arranged; but the console's view and the public page's your-turn
  // selector READS this field, so a wrong MODE is a wrong answer. That is
  // why the public delta now carries the token (it used to project `{}`) —
  // the fallback here is defensive, not an expected shape.
  return {
    ...state,
    rosterOrderMode:
      event.payload.mode === "worked-sink" ? "worked-sink" : "manual",
  };
}

function applyRosterReordered(state: SessionState, event: RosterReorderedEvent): SessionState {
  // Mirrors the Rust fold — no version bump, no corrections.
  return {
    ...state,
    roster: permuted(state.roster, event.payload.order),
    orderSeq: event.seq,
  };
}

function applyRosterArranged(state: SessionState, event: RosterArrangedEvent): SessionState {
  // The public wire omits `arranged` (an NCS fact), so an absent key is
  // redaction, not a clear: the flag moves only when the payload carries it.
  return {
    ...state,
    roster: permuted(state.roster, event.payload.order),
    arranged: event.payload.arranged ?? state.arranged,
    orderSeq: event.seq,
  };
}

function applySessionClosed(state: SessionState, event: SessionClosedEvent): SessionState {
  // A closed session accepts no further station.worked-set events
  // (review finding): clear a lingering working cursor the same way
  // checkin.removed does, so "currently working" never renders as a
  // permanent artifact on a closed roster. There is no closedBy.
  return {
    ...state,
    lifecycle: "closed",
    closedAt: event.at,
    workingCheckInId: null,
    // A closed net is neither active nor stalled — reset the
    // control axis to its inert defaults so a closed session never renders
    // net-paused.
    controlState: "active",
    stalledAt: null,
  };
}

function applyNcsStalled(state: SessionState, event: NcsStalledEvent): SessionState {
  // The active NCS's presence dropped. The lifecycle is
  // UNTOUCHED (still live) — this is the orthogonal control axis.
  return { ...state, controlState: "stalled", stalledAt: event.at };
}

function applyNcsResumed(state: SessionState): SessionState {
  // The active NCS returned before auto-close — back to
  // active under the SAME NCS; clear the stall instant.
  return { ...state, controlState: "active", stalledAt: null };
}

function applyControlHandedOff(state: SessionState, event: ControlHandedOffEvent): SessionState {
  // A handoff or claim moves the active NCS and always
  // brings the net back to active under the new controller. On the redacted
  // public wire `newNcsAccountId` is omitted → null (the fold still derives
  // controlState = active from the kind).
  return {
    ...state,
    activeNcsAccountId: event.payload.newNcsAccountId ?? null,
    // A hand-off that stored no callsign names nobody, never the previous NCS.
    activeNcsCallsign: event.payload.newNcsCallsign ?? null,
    controlState: "active",
    stalledAt: null,
  };
}

/**
 * Reconstructs session state by folding the events with `seq > since` from the
 * default state. `replay(log, 0)` is the full reconstruction; `replay(log,
 * since)` is the delta a resuming client applies. Events MUST already be in
 * non-decreasing `seq` order (this filters and folds; it does not sort).
 * Mirrors `netroll_domain::fold::replay`.
 */
export function replay(events: readonly WireEvent[], since: number): SessionState {
  return events
    .filter((event) => event.seq > since)
    .reduce(fold, DEFAULT_SESSION_STATE);
}
