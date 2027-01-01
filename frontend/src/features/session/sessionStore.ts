// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/**
 * The single event-reducer store for a live session (Zustand 5). All
 * business logic lives in the pure `sessionReducer` fold; this store only
 * holds the folded state, the connection state, and the optimistic-write pending
 * map, routing every mutation through the reducer.
 *
 * A vanilla store FACTORY (`createSessionStore`) rather than a module-level hook:
 * the live-session page needs one store per session id, and a factory keeps each
 * instance isolated and unit-testable without React. The `useSessionStream` hook
 * binds an instance to a component via `useStore`.
 *
 * Optimistic writes are built and proven here as a STORE MECHANISM — there
 * is no live check-in send yet. The originating client inserts
 * a local pending entry keyed by `clientEventId`; when the authoritative
 * `checkin.added` echoes that same id, the pending entry is dropped and the
 * folded roster row renders (no duplicate). A viewer (empty pending map) renders
 * the authoritative roster only — it never shows another client's pending write.
 */

import { createStore } from "zustand/vanilla";
import type { StoreApi } from "zustand/vanilla";

import { viaLabel, type ViaWire } from "../nets/connectionPresentation";
import type { NetConnection } from "../nets/netsApi";
import { normalizedCallsignSegments, sharesABaseSegment } from "./callsignMatch";
import {
  DEFAULT_SESSION_STATE,
  fold,
  outcomeFromWire,
  permuted,
} from "./sessionReducer";
import type {
  Correction,
  OutcomeHistoryItem,
  RosterEntry,
  SessionState,
  StationOutcome,
} from "./sessionReducer";
import type {
  CheckInSource,
  ControlState,
  DefinitionSnapshot,
  NextMessage,
  OutcomeHistoryItemWire,
  Precedence,
  PublicSessionSummary,
  RosterOrderMode,
  SessionLifecycle,
  SessionSummaryBody,
  StationOutcomeToken,
  StayingStatus,
  ViewerRole,
  WireEvent,
} from "./sessionWire";

/**
 * The fixed connection-state vocabulary. No ad-hoc
 * booleans. `catching-up` is the initial state (establishing the stream) and
 * the reconnect state; `live` once a live frame flows; `out-of-sync` after
 * persistent recovery failure. `net-paused` is renderable but has NO server
 * trigger yet — nothing here ever sets it.
 */
export type ConnectionState =
  | "live"
  | "catching-up"
  | "out-of-sync"
  | "net-paused";

/** An un-echoed optimistic check-in the originating client inserted locally. */
export interface PendingEntry {
  readonly clientEventId: string;
  readonly callsign: string;
  /** The mode-shaped signal report the operator typed, or `null`. */
  readonly signalReport: string | null;
  /** The staying status the operator selected. */
  readonly staying: StayingStatus;
  /** Whether this optimistic row is a staff magic-bar check-in or a participant
   * self-check-in — drives the pending row's source badge. */
  readonly source: CheckInSource;
  /** WHICH way in the operator recorded for this station — the
   * session stamp or the per-station override, carried so the dimmed row shows
   * it at once instead of waiting for the echo to say what was already chosen. */
  readonly via: ViaWire | null;
  /** WHICH STATION the operator said passed this station's traffic, carried
   * so the dimmed row shows their answer at once rather than
   * waiting for the echo to confirm what they already typed. */
  readonly relayedBy: string | null;
}

/** Frozen per-session metadata carried by the snapshot but not by the fold. */
export interface SessionMeta {
  readonly id: string;
  readonly definition: DefinitionSnapshot;
  /**
   * The viewer's OWN resolved role, or `null` for the redacted
   * public snapshot (which carries no role). The console reads this to gate
   * role-aware affordances (UX only — the server stays authoritative).
   */
  readonly viewerRole: ViewerRole | null;
  /** Who closed the net, as the last closed summary seeded said; snapshot-only, never folded. */
  readonly closer: Closer;
}

/**
 * Who closed the net. `unknown` until a closed summary has been seeded, and for
 * a close whose operator the summary cannot name: a null `closedBy` reads as the
 * automatic close only with the summary's `closedAutomatically`.
 */
export type Closer =
  | { readonly kind: "unknown" }
  | { readonly kind: "operator"; readonly callsign: string }
  | { readonly kind: "automatic" };

/**
 * One ephemeral soft-lock lease held on a check-in, keyed
 * in the store's `locks` slice by `checkInId`. Advisory UI state ONLY — NOT part
 * of `SessionState`, NOT folded, NOT seeded from the snapshot.
 */
export interface LockEntry {
  readonly holderCallsign: string;
  readonly expiresAt: string;
}

/** The `lock` frame delta the socket routes to `applyLock`. */
export interface LockDelta {
  readonly checkInId: string;
  readonly holderCallsign: string | null;
  readonly expiresAt: string | null;
}

/**
 * Who net control calls next, as the server last said. Held beside the fold, as
 * `locks` is, because it is delivered and never folded: this client computes no
 * rule of its own.
 */
export interface NextStationSlice {
  /** The seq it answers for; a frame with a lower one is stale and dropped. */
  readonly seq: number;
  /** The check-in to call next, or `null`. */
  readonly checkInId: string | null;
  /** Everyone has been called this round; only the owner shape carries it. */
  readonly roundComplete: boolean;
}

const NO_NEXT_STATION: NextStationSlice = { seq: 0, checkInId: null, roundComplete: false };

/** One roster row for display — authoritative or optimistic. */
export interface DisplayRosterEntry {
  /** Stable React key: the `checkInId` when authoritative, `clientEventId` when pending. */
  readonly key: string;
  readonly callsign: string;
  /** True for a not-yet-echoed local optimistic entry. */
  readonly optimistic: boolean;
  /**
   * When this station was added — the RFC 3339 wire string the "Heard" roster
   * column renders as a relative time (`humanizeTime`). An authoritative row
   * carries the fold's own `addedAt`; a still-pending optimistic row has no
   * server timestamp yet, so it is stamped with the render instant it was
   * built at (`buildRoster`'s `nowMillis`) — it was, after all, just added.
   */
  readonly addedAt: string;
  /**
   * Who created this check-in — the account id, or `null` on a still-pending
   * optimistic row (no server identity yet) or a historical/redacted entry
   * that carries none. Lets a consumer derive e.g. the post-net summary's NCS
   * callsign by matching this against `session.activeNcsAccountId`.
   */
  readonly addedBy: string | null;
  /** The callsign of the operator who logged a staff-entered check-in, when the server named one. */
  readonly addedByCallsign?: string | null;
  /**
   * Who created this check-in, for the source badge. Read
   * from the folded `entry.source` rather than a hard-coded `"staff"`: a
   * staff `LogCheckIn` add is `"staff"`, a participant self-check-in is
   * `"self"`. Rendered on BOTH the operator console AND the account-less public
   * roster via `RosterEntry`'s `showSource`.
   */
  readonly source: CheckInSource;
  /** The mode-shaped signal report to display verbatim, or `null`. */
  readonly signalReport: string | null;
  /** The staying status the roster indicator renders. */
  readonly staying: StayingStatus;
  /** The operator name, or `null` (edit-only). */
  readonly name: string | null;
  /** The free-text location, or `null` (edit-only). */
  readonly location: string | null;
  /** The Maidenhead grid, or `null`. Rendered in the detail modal;
   * deliberately NOT a roster column — `location` has none either. */
  readonly grid: string | null;
  /** The traffic/emergency precedence chip to render. */
  readonly precedence: Precedence;
  /** The declared traffic count, or `null` when none. */
  readonly traffic: number | null;
  /** The per-station STAFF note, or `null`. Operator-only: rendered
   * in the detail modal, never on a roster row and never on a public surface. */
  readonly notes: string | null;
  /** The per-station PUBLIC note, or `null`. Rendered on the roster
   * row for EVERY observer — the operator console, a signed-in participant and
   * an account-less visitor alike. */
  readonly publicNote: string | null;
  /** WHICH way in this station arrived on, structured — kept
   * beside the label so a later editor has the value to send back. */
  readonly via: ViaWire | null;
  /** The way in as a person reads it, or `null` when nobody recorded one.
   * Resolved HERE, against the session's own connections, so a component never
   * has to hold the set — and so a mid-net frequency move re-labels the row. */
  readonly viaLabel: string | null;
  /** WHICH STATION passed this station's traffic, or `null` when
   * nobody relayed it. No label sibling: a callsign is already what a person
   * reads, so there is nothing to resolve it against. */
  readonly relayedBy: string | null;
  /** True when this entry currently holds the working cursor —
   * derived from the session's `workingCheckInId`. */
  readonly working: boolean;
  /** This round's outcome, or `null` when the station has none yet (always
   * `null` on a pending row). The worked treatment, the no-answer marker and
   * the worked-sink view all read it: a round start clears every mark. */
  readonly outcome: StationOutcome | null;
  /** The fold-derived CAS version the detail modal sends as `expectedVersion`. */
  readonly version: number;
  /** The derived per-field corrections for the amber annotations. */
  readonly corrections: readonly Correction[];
  /**
   * The callsign of ANOTHER operator currently editing this entry, or `null`.
   * When set, the console's State column shows the row as editing and its keys
   * refuse it; a list roster shows a read-only lock flag. The entry THIS
   * operator has open in the modal is never flagged as locked-by-other.
   */
  readonly lockedBy: string | null;
}

/** A listener for live deltas: the event and the store as it was before the fold. */
export type LiveEventListener = (event: WireEvent, before: SessionStore) => void;

/** The store's state + actions. */
export interface SessionStore {
  readonly session: SessionState;
  readonly connection: ConnectionState;
  readonly meta: SessionMeta | null;
  readonly pending: ReadonlyMap<string, PendingEntry>;
  /**
   * The ephemeral soft-lock slice, keyed by `checkInId` — a
   * SEPARATE store slice, NOT part of `SessionState`, NOT folded, NOT seeded
   * from the snapshot. Set only by the `lock` WS frame via `applyLock`; a
   * control seed keeps it, and the transport reset clears it.
   */
  readonly locks: ReadonlyMap<string, LockEntry>;
  /**
   * The server's next station, seeded from the snapshot and replaced by newer
   * `next` frames via `applyNext`. NOT part of `SessionState` and never folded.
   * A control seed never moves it backwards; the transport reset always replaces it.
   */
  readonly next: NextStationSlice;
  /**
   * `clientEventId` → `checkInId` for every `checkin.added` echo this store has
   * folded. The fold drops `clientEventId`, so this is the only record of which
   * authoritative row one of THIS client's own commits produced — what lets the
   * magic bar confirm its own check-in once the echo replaces the pending
   * entry. Survives both `seedFromSnapshot` and `resetFromSnapshot`: these are
   * server-confirmed ids, not optimistic state.
   */
  readonly echoed: ReadonlyMap<string, string>;
  /**
   * WHICH way in this operator is taking check-ins on right now — the
   * magic bar's default `via`, or `null` for "nobody has said".
   *
   * PER OPERATOR, IN MEMORY, and deliberately none of the three alternatives.
   * It is NOT a session event: a session-level fact is SHARED, and a Logger
   * monitoring EchoLink beside an NCS on HF would then have whichever of them
   * stamped last decide what the OTHER one's check-ins claim — a confidently
   * wrong band written into an append-only log that reaches LoTW and QRZ. It is
   * NOT persisted per session either: a stamp restored after a reload is a value
   * whose age the operator cannot see, which is the "stale sticky value" the
   * capture ruling exists to prevent. And it is NOT inside `session`, because
   * a seed that applies replaces that wholesale.
   *
   * A reload therefore returns it to `null`, and the check-ins that follow
   * record no way in until it is set again. That is the truthful answer, and
   * it is only acceptable because the control always says what is stamped.
   *
   * It survives a reseed, with ONE exception: a stamp
   * naming a connection the incoming snapshot no longer lists is dropped, so
   * the control can never claim a stamp is set while `sendableVia` refuses it.
   * See `survivingViaStamp`.
   */
  readonly viaStamp: ViaWire | null;
  /**
   * Seed from the summary a control's response carries. Changes nothing when
   * the summary is older than the fold: the socket kept folding while the
   * request was in flight, and nothing would replay a delta an older summary
   * rewound past. Otherwise it replaces the folded state and frozen metadata,
   * keeps this console's pending check-ins (their echoes still reconcile them)
   * and other operators' locks, and never moves `next` backwards.
   *
   * Accepts BOTH the owner `SessionSummaryBody` and the REDACTED
   * `PublicSessionSummary`. The redacted view omits `definitionId`/
   * `definitionVersion` and each roster entry omits `addedBy`, all of which
   * project to `null` here — the public live view needs none of them.
   */
  seedFromSnapshot(summary: SessionSummaryBody | PublicSessionSummary): void;
  /**
   * The transport's hard reset: the initial HTTP load and the socket's
   * `snapshot` frame. Applies whatever the summary says, even below the fold,
   * because the stale-cursor recovery ends in exactly that snapshot. Clears
   * pending check-ins (a fresh socket never sends an echo at or below its
   * snapshot) and locks (a release may have been lost in the gap).
   */
  resetFromSnapshot(summary: SessionSummaryBody | PublicSessionSummary): void;
  /** Fold one live delta, reconciling any matching optimistic pending entry. */
  applyEvent(event: WireEvent): void;
  /**
   * Hear each live delta `applyEvent` folds, after the fold, with the state as
   * it was before it. Never called for a catch-up batch or a snapshot reseed.
   * Returns the unsubscribe.
   */
  subscribeLiveEvents(listener: LiveEventListener): () => void;
  /** Fold a catch-up batch onto the current state, reconciling as it goes. */
  applyCatchUp(events: readonly WireEvent[]): void;
  /**
   * Insert a local optimistic pending entry keyed by `clientEventId`, carrying
   * the report/staying the operator entered so the dimmed row reflects them
   * Omitted report → `null`; omitted staying → `in-and-out`.
   */
  addPending(
    clientEventId: string,
    callsign: string,
    signalReport?: string | null,
    staying?: StayingStatus,
    source?: CheckInSource,
    via?: ViaWire | null,
    relayedBy?: string | null,
  ): void;
  /**
   * Roll back a local optimistic pending entry — the companion `addPending` has
   * always needed. Called on a failed send, and by
   * the magic bar's bounded timeout when an echo never arrives, so a dimmed row
   * cannot render forever. Symmetric to `addPending`: an immutable clone-and-
   * delete that returns the SAME map reference when the key is absent (mirroring
   * `reconcilePending`'s no-op preservation) so subscribers are not needlessly
   * re-notified. Reconciliation of an echoed entry stays automatic — this is
   * only the failure/timeout path.
   */
  removePending(clientEventId: string): void;
  /**
   * Apply a `lock` frame to the ephemeral `locks` slice: a
   * `holderCallsign` sets/renews the lease entry; a `null` holder (release)
   * drops it. Returns the SAME map reference when nothing changed so subscribers
   * are not needlessly re-notified. NEVER touches `session`/the fold.
   */
  applyLock(delta: LockDelta): void;
  /**
   * Apply a `next` frame: replaces the slice unless the frame's `seq` is below
   * the held one. A public frame's `viewOrder` also reorders the roster.
   */
  applyNext(frame: NextMessage): void;
  /** Move to a new connection state (the fixed vocabulary only). */
  setConnection(connection: ConnectionState): void;
  /**
   * Set (or clear, with `null`) the way in this operator is taking check-ins on.
   * Survives both seeds by design, except when that snapshot takes the
   * connection it names away — see {@link SessionStore.viaStamp}.
   */
  setViaStamp(via: ViaWire | null): void;
}

// History holds only rounds that had an outcome, so an item whose token this
// client cannot read is dropped rather than recorded as no outcome.
function historyFromWire(
  items: readonly OutcomeHistoryItemWire[] | undefined,
): readonly OutcomeHistoryItem[] {
  return (items ?? []).flatMap(({ round, outcome, attempts }) => {
    const parsed = outcomeFromWire(outcome, attempts);
    return parsed === null ? [] : [{ round, outcome: parsed }];
  });
}

/**
 * Projects the folded-state fields carried by a snapshot summary. Tolerant of
 * the REDACTED public view: a missing `definitionId` /
 * `definitionVersion` / roster `addedBy` projects to `null` (the owner summary
 * always carries them; the public one never does).
 */
function stateFromSummary(
  summary: SessionSummaryBody | PublicSessionSummary,
): SessionState {
  const redactable = summary as Partial<SessionSummaryBody>;
  return {
    lifecycle: summary.lifecycle,
    startedAt: summary.startedAt,
    closedAt: summary.closedAt,
    // `?? []` like every neighbour here: a summary without the key would make
    // `viaLabel` call `.find` on `undefined` and throw the whole roster render.
    connections: summary.connections ?? [],
    definitionId: redactable.definitionId ?? null,
    definitionVersion: redactable.definitionVersion ?? null,
    roster: summary.roster.map((entry) => ({
      checkInId: entry.checkInId,
      callsign: entry.callsign,
      addedAt: entry.addedAt,
      addedBy: (entry as { addedBy?: string | null }).addedBy ?? null,
      // Owner roster only, and only for a staff row whose logger had a callsign.
      addedByCallsign: (entry as { addedByCallsign?: string }).addedByCallsign ?? null,
      // `source` is projected on BOTH the owner and the public roster
      // An older snapshot entry without the key folds to `staff`.
      source: (entry as { source?: CheckInSource }).source ?? "staff",
      // The public roster omits both; the owner roster carries them. Default a
      // missing report to null and a missing staying to in-and-out.
      signalReport: (entry as { signalReport?: string }).signalReport ?? null,
      staying: (entry as { staying?: StayingStatus }).staying ?? "in-and-out",
      // Owner-summary-only fields, absent on the public
      // view (which never renders name/location/corrections). `version` is on
      // BOTH views since 2026-11-22; the `?? 1` below is for an older snapshot.
      name: (entry as { name?: string }).name ?? null,
      location: (entry as { location?: string }).location ?? null,
      // Present on the owner summary, absent on the public view.
      grid: (entry as { grid?: string }).grid ?? null,
      // Precedence and traffic — present on the owner summary, absent on the public
      // view. Default a missing precedence to routine and traffic to null.
      precedence: (entry as { precedence?: Precedence }).precedence ?? "routine",
      traffic: (entry as { traffic?: number }).traffic ?? null,
      // The STAFF note is present on the owner summary and
      // absent on the public view; the outcome likewise. Default a missing note
      // to null and a missing outcome to none so a public snapshot folds cleanly.
      notes: (entry as { notes?: string }).notes ?? null,
      // The PUBLIC note is present on BOTH views (omitted only when
      // the operator has not written one), so this `?? null` is the
      // absent-value path, not a redaction fallback.
      publicNote: (entry as { publicNote?: string }).publicNote ?? null,
      // `via` is present on BOTH the owner and the public roster
      // (omitted only when nobody recorded one), so this `?? null` is the
      // absent-value path and not a redaction fallback.
      via: (entry as { via?: ViaWire }).via ?? null,
      // Present on the OWNER summary only — the public view refuses
      // it, so this `?? null` IS a redaction fallback as well as the
      // absent-value path, and the two are the same fact for a reader.
      relayedBy: (entry as { relayedBy?: string }).relayedBy ?? null,
      // The owner body's own tokens, parsed by the reducer's one parser. The
      // body's `worked` is not read: the browser derives it from the outcome
      // and the history below.
      outcome: outcomeFromWire(
        (entry as { outcome?: StationOutcomeToken }).outcome,
        (entry as { attempts?: number }).attempts,
      ),
      outcomeHistory: historyFromWire(
        (entry as { outcomeHistory?: readonly OutcomeHistoryItemWire[] }).outcomeHistory,
      ),
      version: (entry as { version?: number }).version ?? 1,
      corrections: (entry as { corrections?: readonly Correction[] }).corrections ?? [],
    })),
    // The worked-station cursor is public radio data (present on both views);
    // the net note is owner-only (absent on the public view → null).
    workingCheckInId: summary.workingCheckInId ?? null,
    netNote: (summary as Partial<SessionSummaryBody>).netNote ?? null,
    // BOTH summaries carry the mode, so the `?? "manual"` is a fallback for an
    // older snapshot, not a redaction. The public page still renders neither the toggle nor the
    // collapse.
    rosterOrderMode:
      (summary as Partial<SessionSummaryBody>).rosterOrderMode ?? "manual",
    // controlState is public radio data (present on BOTH views;
    // default active for an older snapshot). activeNcsAccountId is owner-only —
    // a public snapshot omits it → null (redacted).
    controlState: summary.controlState ?? "active",
    activeNcsAccountId: redactable.activeNcsAccountId ?? null,
    // Owner-only like the id: a public snapshot names nobody.
    activeNcsCallsign: redactable.activeNcsCallsign ?? null,
    stalledAt: null,
    // Owner summary only; an older or public snapshot seeds round 1. Without
    // it a console loaded mid-net would ignore the next real round start.
    round: redactable.round ?? 1,
    // Owner summary only; the commands that read it are NCS-only.
    rollSeq: redactable.rollSeq ?? 0,
    // Owner summary only, like the roll seq: arranging is NCS-only.
    orderSeq: redactable.orderSeq ?? 0,
    arranged: redactable.arranged ?? false,
    lastSeq: summary.latestSeq,
  };
}

/**
 * Drops a pending entry when its `clientEventId` is echoed by an applied
 * `checkin.added` event. Returns the same map reference when nothing changed so
 * subscribers are not needlessly re-notified.
 */
function reconcilePending(
  pending: ReadonlyMap<string, PendingEntry>,
  event: WireEvent,
): ReadonlyMap<string, PendingEntry> {
  if (event.kind !== "checkin.added") {
    return pending;
  }
  const echoed = event.payload.clientEventId;
  if (echoed === undefined || !pending.has(echoed)) {
    return pending;
  }
  const next = new Map(pending);
  next.delete(echoed);
  return next;
}

/**
 * Remembers which `checkInId` a `checkin.added` echo's `clientEventId` became.
 * Returns the same map reference when the event carries no `clientEventId`.
 *
 * Recorded whether or not a pending entry was still there to reconcile: an echo
 * arriving after the timeout rollback is exactly the case where the pending key
 * alone can no longer identify this client's own row.
 */
function recordEcho(
  echoed: ReadonlyMap<string, string>,
  event: WireEvent,
): ReadonlyMap<string, string> {
  if (event.kind !== "checkin.added" || event.payload.clientEventId === undefined) {
    return echoed;
  }
  const next = new Map(echoed);
  next.set(event.payload.clientEventId, event.payload.checkInId);
  return next;
}

/**
 * The way-in stamp that should still be in force after an authoritative reseed.
 *
 * The stamp survives both seeds on purpose, so a mid-net resync does not
 * silently stop recording what the operator set. The cost of that: when the
 * owner edits the connection list mid-net, the
 * surviving stamp can name a connection the new snapshot no longer lists —
 * `sendableVia` then refuses the dangling id and EVERY subsequent check-in
 * records no way in, while the control still reports a stamp is set. The
 * stranded state is not worded better; it is made impossible.
 *
 * Narrower than "clear on reseed", deliberately. Free text names no connection
 * so no snapshot can strand it, and a still-listed connection is still a valid
 * answer; wiping either would take back the very thing the stamp's exclusion
 * from the reset exists to protect. This is also the ONLY place that sees both
 * the surviving stamp and the incoming connection set — doing it in a component
 * would be a render-time side effect that the magic bar's own picker races.
 */
function survivingViaStamp(
  stamp: ViaWire | null,
  connections: readonly NetConnection[],
): ViaWire | null {
  if (stamp === null || stamp.kind !== "connection") {
    return stamp;
  }
  return connections.some((c) => c.id === stamp.connectionId) ? stamp : null;
}

// Only a closed owner summary knows its closer: a live one's `closedBy` is
// null too, and the public view does not carry the key. A null `closedBy` is
// the automatic close only when the summary says so: an operator whose account
// is gone leaves it null as well, and that close was not automatic.
function closerOf(summary: SessionSummaryBody | PublicSessionSummary): Closer {
  const { closedBy, closedAutomatically } = summary as Partial<SessionSummaryBody>;
  if (summary.lifecycle !== "closed") {
    return { kind: "unknown" };
  }
  if (typeof closedBy === "string") {
    return { kind: "operator", callsign: closedBy };
  }
  return closedAutomatically === true ? { kind: "automatic" } : { kind: "unknown" };
}

// What both seeds take from a summary: the fold, the frozen metadata, and the
// way-in stamp judged against the summary's connections.
function seededSlices(
  state: SessionStore,
  summary: SessionSummaryBody | PublicSessionSummary,
): Pick<SessionStore, "session" | "meta" | "viaStamp"> {
  const session = stateFromSummary(summary);
  return {
    session,
    meta: {
      id: summary.id,
      definition: summary.definition,
      // Present on the staff summary; absent on the redacted public view →
      // null (a public viewer holds no role).
      viewerRole: (summary as Partial<SessionSummaryBody>).viewerRole ?? null,
      closer: closerOf(summary),
    },
    // `viaStamp` deliberately SURVIVES a seed — it is the operator's own input
    // default, not a fact the snapshot carries, and a mid-net resync must not
    // silently stop recording what they set. It is dropped ONLY when this
    // snapshot has taken the connection it names away; see `survivingViaStamp`.
    viaStamp: survivingViaStamp(state.viaStamp, session.connections),
  };
}

function nextFromSummary(summary: SessionSummaryBody | PublicSessionSummary): NextStationSlice {
  return {
    seq: summary.latestSeq,
    checkInId: summary.next ?? null,
    roundComplete: (summary as Partial<SessionSummaryBody>).roundComplete ?? false,
  };
}

/** Creates an isolated live-session store instance. */
export function createSessionStore(): StoreApi<SessionStore> {
  // Per store, outside the state: listeners are wiring, not session facts.
  const liveListeners = new Set<LiveEventListener>();
  return createStore<SessionStore>((set, get) => ({
    session: DEFAULT_SESSION_STATE,
    connection: "catching-up",
    meta: null,
    pending: new Map<string, PendingEntry>(),
    locks: new Map<string, LockEntry>(),
    next: NO_NEXT_STATION,
    echoed: new Map<string, string>(),
    // Seeded EMPTY and never derived from the snapshot: defaulting it to the
    // net's only connection (or its first, or its RF one) turns every check-in
    // nobody recorded a way in for into a confident wrong answer.
    viaStamp: null,

    seedFromSnapshot: (summary) =>
      set((state) => {
        if (summary.latestSeq < state.session.lastSeq) {
          // The same state object: no slice changes and no subscriber wakes.
          return state;
        }
        return {
          ...seededSlices(state, summary),
          next: summary.latestSeq < state.next.seq ? state.next : nextFromSummary(summary),
        };
      }),

    resetFromSnapshot: (summary) =>
      // Not an incremental fold: a not-yet-echoed optimistic entry from before
      // it could never be reconciled and would stay as an orphaned row.
      set((state) => ({
        ...seededSlices(state, summary),
        pending: new Map<string, PendingEntry>(),
        locks: new Map<string, LockEntry>(),
        next: nextFromSummary(summary),
      })),

    applyEvent: (event) => {
      const before = get();
      set((state) => ({
        session: fold(state.session, event),
        pending: reconcilePending(state.pending, event),
        echoed: recordEcho(state.echoed, event),
      }));
      for (const listener of liveListeners) {
        listener(event, before);
      }
    },

    subscribeLiveEvents: (listener) => {
      liveListeners.add(listener);
      return () => {
        liveListeners.delete(listener);
      };
    },

    applyCatchUp: (events) =>
      set((state) => {
        let session = state.session;
        let pending = state.pending;
        let echoed = state.echoed;
        for (const event of events) {
          session = fold(session, event);
          pending = reconcilePending(pending, event);
          echoed = recordEcho(echoed, event);
        }
        return { session, pending, echoed };
      }),

    addPending: (
      clientEventId,
      callsign,
      signalReport = null,
      staying = "in-and-out",
      source = "staff",
      via = null,
      relayedBy = null,
    ) =>
      set((state) => {
        const next = new Map(state.pending);
        next.set(clientEventId, {
          clientEventId,
          callsign,
          signalReport,
          staying,
          source,
          via,
          relayedBy,
        });
        return { pending: next };
      }),

    removePending: (clientEventId) =>
      set((state) => {
        if (!state.pending.has(clientEventId)) {
          // Same-ref no-op: the entry already reconciled or was removed, so
          // there is nothing to roll back and no reason to re-notify.
          return { pending: state.pending };
        }
        const next = new Map(state.pending);
        next.delete(clientEventId);
        return { pending: next };
      }),

    applyLock: (delta) =>
      set((state) => {
        if (delta.holderCallsign === null || delta.expiresAt === null) {
          // Release: drop the entry. Same-ref no-op when it was never held.
          if (!state.locks.has(delta.checkInId)) {
            return { locks: state.locks };
          }
          const next = new Map(state.locks);
          next.delete(delta.checkInId);
          return { locks: next };
        }
        const next = new Map(state.locks);
        next.set(delta.checkInId, {
          holderCallsign: delta.holderCallsign,
          expiresAt: delta.expiresAt,
        });
        return { locks: next };
      }),

    applyNext: (frame) =>
      set((state) => {
        if (frame.seq < state.next.seq) {
          return { next: state.next };
        }
        const next: NextStationSlice = {
          seq: frame.seq,
          checkInId: frame.next,
          roundComplete: "roundComplete" in frame ? frame.roundComplete : false,
        };
        if (!("viewOrder" in frame)) {
          return { next };
        }
        // The public stream carries no outcomes, so the frame's order is the only
        // way this roster re-sinks between snapshots. Most frames confirm the
        // order the roster already has; a fresh `session` for those would
        // invalidate every memo keyed on it once per commit.
        const roster = permuted(state.session.roster, frame.viewOrder);
        const unchanged =
          roster.length === state.session.roster.length &&
          roster.every((entry, index) => entry === state.session.roster[index]);
        if (unchanged) {
          return { next };
        }
        return { next, session: { ...state.session, roster } };
      }),

    setConnection: (connection) => set({ connection }),

    setViaStamp: (via) => set({ viaStamp: via }),
  }));
}

/**
 * True when a lock entry's own `expiresAt` (the TTL the server already
 * broadcast) has passed `nowMillis`. An unparseable/placeholder
 * timestamp (`Date.parse` → `NaN`) is treated as NOT expired rather than
 * silently dropped — this only ever fires on a real ISO timestamp from the
 * server.
 *
 * This is the client-side self-heal for the lock slice's known staleness
 * gap: locks are ephemeral/never event-sourced, so a resumed WS
 * connection (`since>0`, no snapshot) or a broadcast-channel `Lagged` drop can
 * leave a stale entry in the `locks` map with no future frame guaranteed to
 * ever correct it (a release frame lost in the same gap never arrives). Since
 * every `LockEntry` already carries the server's own expiry, honoring it
 * client-side bounds the worst-case staleness to the lease's own TTL instead
 * of "indefinitely".
 */
function isLockExpired(expiresAt: string, nowMillis: number): boolean {
  const parsed = Date.parse(expiresAt);
  return !Number.isNaN(parsed) && parsed <= nowMillis;
}

/**
 * The roster for render from its two stable inputs — the authoritative folded
 * roster followed by the originating client's own un-echoed optimistic entries.
 * Kept separate from `selectRoster` so React callers can memoize on the stable
 * `roster` / `pending` references (a Zustand selector must NOT return a fresh
 * array each call — that loops `useSyncExternalStore`).
 *
 * `nowMillis` (defaults to `Date.now()`) is the wall-clock instant used to
 * self-expire a stale `locks` entry (see `isLockExpired`) — callers that want
 * this to actually re-derive as time passes (rather than once per unrelated
 * re-render) should re-invoke this on a periodic tick, as `LiveSessionPage`
 * does.
 */
export function buildRoster(
  roster: readonly RosterEntry[],
  pending: ReadonlyMap<string, PendingEntry>,
  locks: ReadonlyMap<string, LockEntry> = new Map(),
  editingCheckInId: string | null = null,
  nowMillis: number = Date.now(),
  workingCheckInId: string | null = null,
  // REQUIRED, unlike the six before it. A `[]` default would be wrong, because
  // an empty connection set is not "no way in shown" — it resolves every
  // RECORDED `via` to `UNRESOLVABLE_VIA_LABEL`, so every row claims the net has
  // lost the way it came in on. All three production call sites already pass it;
  // a fourth that forgets should not compile.
  connections: readonly NetConnection[],
): DisplayRosterEntry[] {
  // Each row's `source` is read from the folded entry: a staff
  // `LogCheckIn` add is `staff`, a participant self-check-in is `self`. It drives
  // the source badge on BOTH the operator console and the account-less public
  // roster. The ephemeral lock slice merges in here: an
  // entry another
  // operator is editing renders read-only — EXCEPT the one THIS operator has
  // open in the modal (`editingCheckInId`), which is never flagged self-locked.
  const authoritative: DisplayRosterEntry[] = roster.map((entry) => {
    const lock = locks.get(entry.checkInId);
    const lockActive = lock !== undefined && !isLockExpired(lock.expiresAt, nowMillis);
    const lockedBy =
      lockActive && entry.checkInId !== editingCheckInId ? lock.holderCallsign : null;
    return {
      key: entry.checkInId,
      callsign: entry.callsign,
      optimistic: false,
      addedAt: entry.addedAt,
      addedBy: entry.addedBy,
      addedByCallsign: entry.addedByCallsign ?? null,
      // Read the folded provenance (retiring the hard-coded
      // "staff") — a self-check-in row now advertises "self".
      source: entry.source,
      signalReport: entry.signalReport,
      staying: entry.staying,
      name: entry.name,
      location: entry.location,
      grid: entry.grid,
      precedence: entry.precedence,
      traffic: entry.traffic,
      notes: entry.notes,
      publicNote: entry.publicNote,
      via: entry.via,
      viaLabel: viaLabel(entry.via, connections),
      relayedBy: entry.relayedBy,
      working: entry.checkInId === workingCheckInId,
      outcome: entry.outcome,
      version: entry.version,
      // A `via` correction's two sides are resolved HERE,
      // against the connection set as it stands right now, not at fold time. A
      // mid-session QSY re-labels a way in, and this memo re-runs on
      // `connections`, so the annotation moves with it. A correction that came
      // from the server snapshot carries no structured value and keeps the
      // strings the server already resolved.
      corrections: entry.corrections.map((correction) =>
        correction.fromVia === undefined && correction.toVia === undefined
          ? correction
          : {
              ...correction,
              from: viaLabel(correction.fromVia ?? null, connections),
              to: viaLabel(correction.toVia ?? null, connections),
            },
      ),
      lockedBy,
    };
  });
  const optimistic: DisplayRosterEntry[] = [...pending.values()].map((entry) => ({
    key: entry.clientEventId,
    callsign: entry.callsign,
    optimistic: true,
    addedAt: new Date(nowMillis).toISOString(),
    addedBy: null,
    addedByCallsign: null,
    source: entry.source,
    signalReport: entry.signalReport,
    staying: entry.staying,
    // An un-echoed optimistic row has no server identity yet — no name/location/
    // corrections, version 0, and it can never be locked by another operator.
    // Precedence/traffic are edit-only, so a fresh pending row is routine/none.
    name: null,
    location: null,
    grid: null,
    precedence: "routine",
    traffic: null,
    // Notes/worked/working are edit-or-cursor state a pending row cannot have yet.
    notes: null,
    publicNote: null,
    // The operator chooses the way in BEFORE the POST, so the dimmed row
    // carries their choice from the first paint; the echo still replaces the
    // whole row with the server's own answer. Resolved against the live
    // connection set exactly as an authoritative row is, so a mid-net QSY
    // re-labels a pending row too.
    via: entry.via,
    viaLabel: viaLabel(entry.via, connections),
    // The operator typed it before the POST, so the dimmed row
    // carries it from the first paint; the echo still replaces the whole row.
    relayedBy: entry.relayedBy,
    working: false,
    outcome: null,
    version: 0,
    corrections: [],
    lockedBy: null,
  }));
  return [...authoritative, ...optimistic];
}

/** A row the worked-sink view can place: its key and this round's outcome. */
export interface ViewEntry {
  /** The check-in id (a pending row's client id never matches the cursor). */
  readonly key: string;
  /** This round's outcome; only `worked` sinks. */
  readonly outcome: StationOutcome | null;
}

/** The roster split as the console shows it: `waiting` above, `worked` below. */
export interface RosterView<T> {
  /** Every row still to be called this round, in base order. */
  readonly waiting: readonly T[];
  /** The rows worked this round, in base order; empty unless the view applies. */
  readonly worked: readonly T[];
}

/**
 * The worked-sink view over the base order the reducer folds, the browser twin
 * of the server's `roster_view`, held equal to it by the fold parity corpus.
 * While the session is live under `worked-sink`, a station worked THIS round
 * moves to `worked`, keeping base order in each group; the cursor's row stays
 * waiting even when worked. Otherwise everything is `waiting` in base order.
 */
export function rosterView<T extends ViewEntry>(
  roster: readonly T[],
  workingCheckInId: string | null,
  rosterOrderMode: RosterOrderMode,
  lifecycle: SessionLifecycle,
): RosterView<T> {
  if (lifecycle !== "live" || rosterOrderMode !== "worked-sink") {
    return { waiting: roster, worked: [] };
  }
  const sinks = (entry: T): boolean =>
    entry.outcome?.kind === "worked" && entry.key !== workingCheckInId;
  return {
    waiting: roster.filter((entry) => !sinks(entry)),
    worked: roster.filter(sinks),
  };
}

/** Whether a typed callsign is already on this session's roster. */
export type DuplicateCheckInState = "none" | "unworked" | "worked";

/**
 * Whether the callsign being typed is already on this session's roster, and if
 * so whether that station still awaits its turn — the pure derivation behind the
 * magic bar's Go to option, which says whether the station is waiting or worked.
 *
 * `"unworked"` when ANY matching entry has not been worked THIS round, `"worked"`
 * when every match has, `"none"` when the callsign is blank or absent. A station
 * worked only in an earlier round is waiting again: a round start calls everyone. The
 * unworked-wins rule is deliberate: with the same station on the roster twice,
 * the operationally relevant fact is the outstanding entry, and reporting the
 * worked one would tell the NCS a station is finished while another awaits.
 *
 * Local and synchronous by design: every fact it needs is already in the
 * browser and no endpoint carries this answer, so it never waits on the network.
 * The roster it reads is not uniformly authoritative, though — `selectRoster`
 * folds in this client's own un-echoed optimistic rows, which is exactly why
 * BOTH sides are normalized below rather than only the typed one.
 */
export function selectDuplicateCheckIn(
  roster: readonly DisplayRosterEntry[],
  callsign: string,
): DuplicateCheckInState {
  const typed = normalizedCallsignSegments(callsign);
  if (typed.length === 0) {
    return "none";
  }
  const matches = roster.filter((entry) =>
    sharesABaseSegment(typed, normalizedCallsignSegments(entry.callsign)),
  );
  if (matches.length === 0) {
    return "none";
  }
  return matches.some((entry) => entry.outcome?.kind !== "worked") ? "unworked" : "worked";
}

/**
 * The roster for render from a full store state (the unit-test/non-React entry
 * point). A viewer with an empty pending map sees only the authoritative roster
 * Locks merge in from the ephemeral slice, self-expired against
 * `nowMillis` (see `isLockExpired`).
 *
 * Every row here is available synchronously, with no fetch — but they are not
 * all authoritative. The pending rows are this client's own un-echoed adds,
 * carrying raw operator input the server has not seen or normalized. Anything
 * deriving identity from this roster must normalize it (see
 * `selectDuplicateCheckIn`).
 */
export function selectRoster(
  state: SessionStore,
  nowMillis: number = Date.now(),
): DisplayRosterEntry[] {
  return buildRoster(
    state.session.roster,
    state.pending,
    state.locks,
    null,
    nowMillis,
    state.session.workingCheckInId,
    state.session.connections,
  );
}

/**
 * The connection status to RENDER, derived from the pure TRANSPORT state and the
 * folded control status. This is the FIRST producer of the
 * long-reserved `net-paused` render, which had no trigger until now:
 *
 * - My own TRANSPORT degradation dominates: if I'm not seeing live data
 * (`catching-up`/`out-of-sync`), that wins — a paused net I can't even see
 * live is moot, so my degraded transport is the honest signal.
 * - Else, a `stalled` control status surfaces as `net-paused` (the net's NCS
 * dropped; the roster is frozen), for ALL viewers including account-less.
 * - Else `live`.
 *
 * Pure over its two inputs — the socket controller's `connection` slice stays the
 * pure transport state (it sets `live` on every good frame), so `net-paused` is
 * DERIVED here, never stored, and can never be clobbered by the next live frame.
 */
export function displayedConnection(
  transport: ConnectionState,
  controlState: ControlState,
): ConnectionState {
  if (transport !== "live") {
    return transport;
  }
  return controlState === "stalled" ? "net-paused" : "live";
}

/**
 * The post-net summary's "States / provinces" stat: a count of distinct
 * states/provinces represented across the roster. There is no structured
 * per-check-in state field (only the net DEFINITION carries one, and it
 * describes the net, not each operator) — this is a best-effort parse of each
 * entry's free-text `location` ("Atlanta GA", "Ottawa, ON"), reading the
 * trailing two-letter token as the code. A `null` location, or one with no
 * such trailing token, contributes nothing.
 */
export function countDistinctStates(locations: readonly (string | null)[]): number {
  const codes = new Set<string>();
  for (const location of locations) {
    if (location === null) {
      continue;
    }
    const match = /\b([A-Za-z]{2})$/.exec(location.trim());
    if (match !== null) {
      codes.add(match[1].toUpperCase());
    }
  }
  return codes.size;
}
