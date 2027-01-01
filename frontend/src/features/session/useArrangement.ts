// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// The console's arrangement controller: the moves shown over the fold, one PUT
// per settled move, one in flight, and the 409 path.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import type { StoreApi } from "zustand/vanilla";

import { messageForProblem, messageForProblemType } from "../../errors/problemMessages";
import { ProblemError } from "../auth/authApi";
import type { DecisionStatus } from "./decisionStatus";
import {
  droppedIntents,
  groupsOf,
  landingOf,
  resolveOrder,
  stepTarget,
} from "./rosterArrangement";
import type { GroupName, Landing, MoveIntent, RosterGroups } from "./rosterArrangement";
import { arrangeRoster, getSession } from "./sessionApi";
import type { SessionState } from "./sessionReducer";
import { permuted } from "./sessionReducer";
import type { SessionStore } from "./sessionStore";
import type { SessionSummaryBody } from "./sessionWire";
import type { ScheduleTimeout } from "./useRollCall";

/** How long keyboard and bar moves wait for the next before they are sent. */
export const SETTLE_MS = 500;

const defaultScheduleTimeout: ScheduleTimeout = (fn, ms) => {
  const id = window.setTimeout(fn, ms);
  return () => window.clearTimeout(id);
};

/** The server calls the controller makes; injectable for tests. */
export interface ArrangementApi {
  readonly arrangeRoster: typeof arrangeRoster;
  readonly getSession: typeof getSession;
}

/** The real calls. */
export const DEFAULT_ARRANGEMENT_API: ArrangementApi = { arrangeRoster, getSession };

/** What the controller needs. */
export interface ArrangementOptions {
  readonly sessionId: string;
  readonly store: StoreApi<SessionStore>;
  readonly status: DecisionStatus;
  /** The viewer may arrange now; a move still waiting when this closes is dropped, not sent. */
  readonly canArrange: boolean;
  /** What channel 1 says for a move dropped that way, or `null` to say nothing. */
  readonly refusal: string | null;
  readonly api?: ArrangementApi;
  readonly scheduleTimeout?: ScheduleTimeout;
}

/** The console's arrangement: what it shows and how a move is made. */
export interface Arrangement {
  /** The moves shown over the fold: the one in flight, then those waiting. */
  readonly intents: readonly MoveIntent[];
  /** The base order with the shown moves applied, or `null` when there are none. */
  readonly shownOrder: readonly string[] | null;
  /** Records a move: shown at once, sent once the moves settle, or at once (a drop). */
  readonly move: (intent: MoveIntent, timing: "settle" | "now") => void;
  /** One place up or down within the station's group; the edge says so. */
  readonly step: (key: string, direction: "up" | "down") => void;
}

/** Channel 1 when the net is paused and a move is asked for. */
export const PAUSED_LINE = "Net paused — the roster can't be arranged right now.";

const FIRST_ARRANGEMENT_LINE = "The roster is arranged: next follows your order, Emergency first.";

function baseOf(session: SessionState): readonly string[] {
  return session.roster.map((entry) => entry.checkInId);
}

function foldGroups(session: SessionState): RosterGroups {
  return groupsOf(session.roster, session.workingCheckInId, session.rosterOrderMode, session.lifecycle);
}

function shownOrderOf(session: SessionState, intents: readonly MoveIntent[]): readonly string[] | null {
  return intents.length === 0 ? null : resolveOrder(baseOf(session), intents, foldGroups(session));
}

// The groups as the grid draws them, the shown moves applied.
function shownGroupsOf(session: SessionState, intents: readonly MoveIntent[]): RosterGroups {
  const order = shownOrderOf(session, intents);
  const roster = order === null ? session.roster : permuted(session.roster, order);
  return groupsOf(roster, session.workingCheckInId, session.rosterOrderMode, session.lifecycle);
}

function callsignOf(session: SessionState, key: string): string {
  return session.roster.find((entry) => entry.checkInId === key)?.callsign ?? "the station";
}

function moveLine(session: SessionState, key: string, landing: Landing): string {
  const callsign = callsignOf(session, key);
  switch (landing.kind) {
    case "top":
      return `Moved ${callsign} to the top.`;
    case "end":
      return `Moved ${callsign} to the end.`;
    case "above":
      return `Moved ${callsign} above ${callsignOf(session, landing.key)}.`;
  }
}

function edgeLine(callsign: string, edge: "first" | "last", group: GroupName, sinking: boolean): string {
  return sinking
    ? `${callsign} is already ${edge} of the ${group} stations.`
    : `${callsign} is already ${edge} on the roster.`;
}

function placedLine(session: SessionState, key: string, side: "before" | "after", neighbour: string): string {
  const where = side === "before" ? "above" : "below";
  return `${callsignOf(session, key)} is already ${where} ${callsignOf(session, neighbour)}.`;
}

function staleLine(callsign: string): string {
  return `The roster changed while you were moving ${callsign} — showing the current order.`;
}

function sameOrder(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((key, index) => key === right[index]);
}

/** The console's arrangement controller. */
export function useArrangement({
  sessionId,
  store,
  status,
  canArrange,
  refusal,
  api = DEFAULT_ARRANGEMENT_API,
  scheduleTimeout = defaultScheduleTimeout,
}: ArrangementOptions): Arrangement {
  const session = useStore(store, (state) => state.session);
  const [intents, setIntents] = useState<readonly MoveIntent[]>([]);
  // Refs, not state: the timer and the response read the moves as they are now.
  const queuedRef = useRef<readonly MoveIntent[]>([]);
  const flightRef = useRef<readonly MoveIntent[] | null>(null);
  const cancelTimerRef = useRef<(() => void) | null>(null);
  const lastLineRef = useRef("");
  // A refused order's refetch is out: the roster it will show is not known yet.
  const refetchingRef = useRef(false);
  const gateRef = useRef({ canArrange, refusal });
  gateRef.current = { canArrange, refusal };
  // The status functions are stable; the object around them is not.
  const { set, confirm, reportFailure, liftHold } = status;
  const apiRef = useRef(api);
  apiRef.current = api;
  const scheduleRef = useRef(scheduleTimeout);
  scheduleRef.current = scheduleTimeout;

  const current = useCallback(
    (): readonly MoveIntent[] => [...(flightRef.current ?? []), ...queuedRef.current],
    [],
  );
  const publish = useCallback((): void => setIntents(current()), [current]);
  const cancelTimer = useCallback((): void => {
    cancelTimerRef.current?.();
    cancelTimerRef.current = null;
  }, []);
  const seed = useCallback(
    (summary: SessionSummaryBody): void => store.getState().seedFromSnapshot(summary),
    [store],
  );

  // Forward-declared so the response can send what waited behind it.
  const flushRef = useRef<() => void>(() => {});

  const landed = useCallback(
    (
      summary: SessionSummaryBody,
      before: { readonly next: string | null; readonly arranged: boolean; readonly line: string },
    ): void => {
      try {
        // Seeded before the intents clear, so no frame draws the old order.
        seed(summary);
      } catch (error: unknown) {
        // A flight never released would show and announce every later move and send none.
        flightRef.current = null;
        queuedRef.current = [];
        publish();
        reportFailure(messageForProblemType(undefined));
        console.error("arrangement: the order's response could not be seeded", error);
        return;
      }
      flightRef.current = null;
      publish();
      const after = store.getState();
      const extras: string[] = [];
      const next = after.next.checkInId;
      if (next !== null && next !== before.next) {
        extras.push(`Next is now ${callsignOf(after.session, next)}.`);
      }
      if (!before.arranged && after.session.arranged) {
        extras.push(FIRST_ARRANGEMENT_LINE);
      }
      if (extras.length > 0) {
        confirm([before.line, ...extras].join(" "));
      }
      if (queuedRef.current.length > 0 && cancelTimerRef.current === null) {
        flushRef.current();
      }
    },
    [seed, publish, store, confirm, reportFailure],
  );

  const refused = useCallback(
    async (error: unknown, movedKey: string): Promise<void> => {
      const problem = error instanceof ProblemError ? error.problem : undefined;
      const callsign = callsignOf(store.getState().session, movedKey);
      reportFailure(problem?.type === "/errors/stale-order" ? staleLine(callsign) : messageForProblem(problem));
      cancelTimer();
      refetchingRef.current = true;
      try {
        const fresh = await apiRef.current.getSession(sessionId);
        if (fresh !== null) {
          seed(fresh);
        }
      } catch (refetchError: unknown) {
        reportFailure(
          messageForProblem(refetchError instanceof ProblemError ? refetchError.problem : undefined),
        );
      } finally {
        refetchingRef.current = false;
      }
      // No automatic retry: every move made meanwhile goes with the refused one.
      flightRef.current = null;
      queuedRef.current = [];
      publish();
    },
    [store, reportFailure, cancelTimer, sessionId, seed, publish],
  );

  const flush = useCallback((): void => {
    cancelTimer();
    const queued = queuedRef.current;
    if (flightRef.current !== null || queued.length === 0) {
      return;
    }
    if (!gateRef.current.canArrange) {
      // The net paused or the transport dropped inside the window: the order token
      // can no longer be vouched for, so the moves go rather than meet a refusal.
      queuedRef.current = [];
      publish();
      if (gateRef.current.refusal !== null) {
        reportFailure(gateRef.current.refusal);
      }
      return;
    }
    const state = store.getState();
    const base = baseOf(state.session);
    const groups = foldGroups(state.session);
    // Resolved now, not at the keystroke: a fold since then has moved the base.
    const dropped = droppedIntents(base, queued, groups);
    if (dropped.length > 0) {
      reportFailure(staleLine(callsignOf(state.session, dropped[0].key)));
    }
    const sendable = queued.filter((intent) => !dropped.includes(intent));
    queuedRef.current = [];
    const order = resolveOrder(base, sendable, groups);
    if (sendable.length === 0 || sameOrder(order, base)) {
      publish();
      return;
    }
    flightRef.current = sendable;
    publish();
    // The line is the landed move's own: a move made during the flight has replaced the last one.
    const before = { next: state.next.checkInId, arranged: state.session.arranged, line: lastLineRef.current };
    const movedKey = sendable[sendable.length - 1].key;
    void apiRef.current
      .arrangeRoster(sessionId, { order, expectedOrderSeq: state.session.orderSeq })
      .then(
        (summary) => landed(summary, before),
        (error: unknown) => refused(error, movedKey),
      );
  }, [cancelTimer, store, reportFailure, publish, sessionId, landed, refused]);
  flushRef.current = flush;

  const move = useCallback(
    (intent: MoveIntent, timing: "settle" | "now"): void => {
      const session = store.getState().session;
      if (refetchingRef.current) {
        reportFailure(staleLine(callsignOf(session, intent.key)));
        return;
      }
      const groups = shownGroupsOf(session, current());
      const landing = landingOf(intent, groups);
      if (landing === null) {
        // The station or its anchor left, or changed group, since it was chosen.
        set(staleLine(callsignOf(session, intent.key)));
        return;
      }
      if (!landing.moved) {
        if (intent.anchor.kind === "top" || intent.anchor.kind === "bottom") {
          const group: GroupName = groups.waiting.includes(intent.key) ? "waiting" : "worked";
          const edge = intent.anchor.kind === "top" ? "first" : "last";
          set(edgeLine(callsignOf(session, intent.key), edge, group, groups.sinking));
          return;
        }
        // A row dropped back in its own place is its own answer; a chain that
        // asked for the place the station has would otherwise close in silence.
        if (timing === "settle") {
          set(placedLine(session, intent.key, intent.anchor.kind, intent.anchor.key));
        }
        return;
      }
      // Only the station's own latest move may be replaced: an earlier one that
      // another station's move was anchored on still has to resolve first.
      const queued = queuedRef.current;
      const supersedes = queued.length > 0 && queued[queued.length - 1].key === intent.key;
      queuedRef.current = [...(supersedes ? queued.slice(0, -1) : queued), intent];
      publish();
      lastLineRef.current = moveLine(session, intent.key, landing.landing);
      liftHold();
      confirm(lastLineRef.current);
      if (timing === "now") {
        flush();
        return;
      }
      cancelTimer();
      cancelTimerRef.current = scheduleRef.current(() => {
        cancelTimerRef.current = null;
        flushRef.current();
      }, SETTLE_MS);
    },
    [store, current, set, reportFailure, publish, liftHold, confirm, flush, cancelTimer],
  );

  const step = useCallback(
    (key: string, direction: "up" | "down"): void => {
      const session = store.getState().session;
      const groups = shownGroupsOf(session, current());
      const target = stepTarget(key, direction, groups);
      if (target === null) {
        set(staleLine(callsignOf(session, key)));
        return;
      }
      if (target.kind === "edge") {
        set(edgeLine(callsignOf(session, key), target.edge, target.group, groups.sinking));
        return;
      }
      move({ key, anchor: target.anchor }, "settle");
    },
    [store, current, set, move],
  );

  // A move announced inside the window is owed to the server even if the console goes first.
  useEffect(
    () => () => {
      if (cancelTimerRef.current !== null) {
        flushRef.current();
      }
    },
    [],
  );

  const shownOrder = useMemo(() => shownOrderOf(session, intents), [session, intents]);
  return { intents, shownOrder, move, step };
}
