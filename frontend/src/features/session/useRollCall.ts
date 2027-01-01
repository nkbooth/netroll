// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// The console's roll-call controller: one action in flight, the undo stack, and
// the decision status each roll-call action reports into.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { StoreApi } from "zustand/vanilla";

import { messageForProblem } from "../../errors/problemMessages";
import { ProblemError } from "../auth/authApi";
import type { DecisionStatus } from "./decisionStatus";
import {
  EMPTY_STACK,
  afterAdvance,
  afterBack,
  backRequest,
  decisionRequest,
  fenced,
  hasLanded,
  openingAdvance,
  receiptOf,
  restoreFor,
  startWithRequest,
} from "./rollCall";
import type { Receipt, RollCallView, UndoStack } from "./rollCall";
import {
  advance,
  back,
  getSession,
  setWorkedStation,
  startRound,
} from "./sessionApi";
import type { AdvanceOutcome, AdvanceRequest } from "./sessionApi";
import type { SessionStore } from "./sessionStore";
import type { SessionSummaryBody } from "./sessionWire";

/** Injectable timer (defaults to `window.setTimeout`) — fake-clock testable. */
export type ScheduleTimeout = (fn: () => void, ms: number) => () => void;

const defaultScheduleTimeout: ScheduleTimeout = (fn, ms) => {
  const id = window.setTimeout(fn, ms);
  return () => window.clearTimeout(id);
};

/**
 * How long a response may wait for its own events before the console refetches
 * the summary: the magic bar's echo bound, for the same lost-delta case.
 */
const LANDING_TIMEOUT_MS = 8000;

/** The server calls the roll call makes; injectable for tests. */
export interface RollCallApi {
  readonly advance: typeof advance;
  readonly back: typeof back;
  readonly startRound: typeof startRound;
  readonly setWorkedStation: typeof setWorkedStation;
  readonly getSession: typeof getSession;
}

/** The real calls. */
export const DEFAULT_ROLL_CALL_API: RollCallApi = {
  advance,
  back,
  startRound,
  setWorkedStation,
  getSession,
};

/** The console's roll call, shared by the strip, `w` and the bar's Set working…. */
export interface RollCall {
  /** What Back would undo, oldest first. */
  readonly stack: UndoStack;
  /** A roll-call action is in flight; another is ignored until it lands. */
  readonly busy: boolean;
  /** Heard, next: mark the working station worked and move on. */
  readonly heard: () => void;
  /** No answer: mark the working station no-answer and move on. */
  readonly noAnswer: () => void;
  /** Start with the server's next while nothing is working. */
  readonly startWith: () => void;
  /** Undo this console's last advance. */
  readonly back: () => void;
  /** Start the next round and open it with its first station. */
  readonly startRound: () => void;
  /**
   * Set a station working directly (`w`, the row's control, Set working…).
   * `false` when refused — not live, or a roll-call action still in flight —
   * and channel 1 then says why; the strip's own decisions are disabled instead.
   */
  readonly setWorking: (checkInId: string) => boolean;
}

/** What the controller needs. */
export interface RollCallOptions {
  readonly sessionId: string;
  readonly store: StoreApi<SessionStore>;
  readonly status: DecisionStatus;
  readonly api?: RollCallApi;
  readonly scheduleTimeout?: ScheduleTimeout;
}

/** One roll-call action from send until its events and `next` frame fold. */
interface Flight {
  receipt: Receipt | null;
  confirmation: ((state: SessionStore) => string) | null;
  cancelTimer: (() => void) | null;
}

function viewOf(state: SessionStore): RollCallView {
  return {
    workingCheckInId: state.session.workingCheckInId,
    next: state.next.checkInId,
    rollSeq: state.session.rollSeq,
  };
}

function rosterIdsOf(state: SessionStore): ReadonlySet<string> {
  return new Set(state.session.roster.map((entry) => entry.checkInId));
}

function callsignOf(state: SessionStore, checkInId: string | null): string | null {
  if (checkInId === null) {
    return null;
  }
  return state.session.roster.find((entry) => entry.checkInId === checkInId)?.callsign ?? null;
}

/** "W1AW, Hiram Maxim, Newington": the working station as channel 1 names it. */
function workingDescription(state: SessionStore): string | null {
  const entry = state.session.roster.find(
    (candidate) => candidate.checkInId === state.session.workingCheckInId,
  );
  if (entry === undefined) {
    return null;
  }
  return [entry.callsign, entry.name, entry.location].filter(Boolean).join(", ");
}

function afterMoveSentence(state: SessionStore): string {
  const working = workingDescription(state);
  if (working !== null) {
    return `Now working ${working}.`;
  }
  return state.next.roundComplete ? `Round ${state.session.round} complete.` : "Nothing working.";
}

function problemOf(error: unknown): ProblemError["problem"] | undefined {
  return error instanceof ProblemError ? error.problem : undefined;
}

/** The console's roll-call controller. */
export function useRollCall({
  sessionId,
  store,
  status,
  api = DEFAULT_ROLL_CALL_API,
  scheduleTimeout = defaultScheduleTimeout,
}: RollCallOptions): RollCall {
  const [stack, setStack] = useState<UndoStack>(EMPTY_STACK);
  const [busy, setBusy] = useState(false);
  // The status object is new every render; its functions are stable, so the
  // callbacks below depend on these and the roll call keeps its identity.
  const { set, confirm, reportFailure, liftHold } = status;
  // Refs, because store callbacks and responses must see the state as it is now.
  const stackRef = useRef<UndoStack>(EMPTY_STACK);
  const flightRef = useRef<Flight | null>(null);
  // While a response is outstanding the fold may already hold this console's
  // own events, which would read as someone else's move and fence the stack.
  const outstandingRef = useRef(0);

  const commitStack = useCallback((next: UndoStack): void => {
    stackRef.current = next;
    setStack(next);
  }, []);

  const endFlight = useCallback((flight: Flight): void => {
    if (flightRef.current !== flight) {
      return;
    }
    flight.cancelTimer?.();
    flightRef.current = null;
    setBusy(false);
  }, []);

  const settleIfLanded = useCallback(
    (flight: Flight): void => {
      const state = store.getState();
      if (flightRef.current !== flight || flight.receipt === null) {
        return;
      }
      if (!hasLanded(flight.receipt, { rollSeq: state.session.rollSeq, nextSeq: state.next.seq })) {
        return;
      }
      endFlight(flight);
      if (flight.confirmation !== null) {
        confirm(flight.confirmation(state));
      }
    },
    [store, endFlight, confirm],
  );

  const fenceStack = useCallback((): void => {
    if (outstandingRef.current > 0) {
      return;
    }
    const state = store.getState();
    const next = fenced(stackRef.current, state.session.rollSeq, rosterIdsOf(state));
    if (next !== stackRef.current) {
      commitStack(next);
    }
  }, [store, commitStack]);

  useEffect(
    () =>
      store.subscribe((state, previous) => {
        const flight = flightRef.current;
        if (flight !== null && state.connection !== "live") {
          endFlight(flight);
        }
        if (flightRef.current !== null) {
          settleIfLanded(flightRef.current);
        }
        if (
          state.session.rollSeq !== previous.session.rollSeq ||
          state.session.roster !== previous.session.roster
        ) {
          fenceStack();
        }
        const left = previous.session.workingCheckInId;
        if (
          left !== null &&
          state.session.workingCheckInId === null &&
          !state.session.roster.some((entry) => entry.checkInId === left)
        ) {
          const callsign = callsignOf(previous, left);
          // Neither a success nor a failure: said whatever stands on channel 1,
          // without lifting a failure's hold.
          if (callsign !== null) {
            set(`${callsign} left the roster.`);
          }
        }
      }),
    [store, endFlight, settleIfLanded, fenceStack, set],
  );

  useEffect(
    () => () => {
      // A response landing after unmount must arm nothing: `land` checks the ref.
      flightRef.current?.cancelTimer?.();
      flightRef.current = null;
    },
    [],
  );

  /** Why no roll-call action can start now, or `null` when one can. */
  const refusal = useCallback((): string | null => {
    if (flightRef.current !== null) {
      return "Still landing the last decision — try again in a moment.";
    }
    const connection = store.getState().connection;
    if (connection === "out-of-sync") {
      return "Out of sync — decisions resume when live.";
    }
    return connection === "live" ? null : "Catching up — decisions resume when live.";
  }, [store]);

  /** Starts a flight, or `null` while one is up or the transport is not live. */
  const begin = useCallback((): Flight | null => {
    if (flightRef.current !== null || store.getState().connection !== "live") {
      return null;
    }
    const flight: Flight = { receipt: null, confirmation: null, cancelTimer: null };
    flightRef.current = flight;
    setBusy(true);
    return flight;
  }, [store]);

  const refetch = useCallback(
    async (flight: Flight): Promise<void> => {
      try {
        const summary = await api.getSession(sessionId);
        if (summary === null) {
          // Signed out meanwhile: nothing to seed, so nothing to confirm from.
          endFlight(flight);
          return;
        }
        // The seed may itself land the flight through the store subscription.
        store.getState().seedFromSnapshot(summary);
        if (flightRef.current !== flight) {
          return;
        }
        endFlight(flight);
        if (flight.confirmation !== null) {
          confirm(flight.confirmation(store.getState()));
        }
      } catch (error: unknown) {
        endFlight(flight);
        reportFailure(messageForProblem(problemOf(error)));
      }
    },
    [api, sessionId, store, endFlight, confirm, reportFailure],
  );

  /** A response arrived: wait for the fold, bounded by the refetch. */
  const land = useCallback(
    (flight: Flight, receipt: Receipt, confirmation: (state: SessionStore) => string): void => {
      flight.receipt = receipt;
      flight.confirmation = confirmation;
      settleIfLanded(flight);
      if (flightRef.current === flight) {
        flight.cancelTimer = scheduleTimeout(() => {
          flight.cancelTimer = null;
          if (flightRef.current === flight) {
            void refetch(flight);
          }
        }, LANDING_TIMEOUT_MS);
      }
    },
    [settleIfLanded, scheduleTimeout, refetch],
  );

  /** Runs one request with the fence suspended until its response is in. */
  const request = useCallback(
    async (call: () => Promise<SessionSummaryBody>): Promise<Receipt> => {
      outstandingRef.current += 1;
      try {
        return receiptOf(await call());
      } finally {
        outstandingRef.current -= 1;
      }
    },
    [],
  );

  const failed = useCallback(
    (flight: Flight, error: unknown, onStationGone?: () => void): void => {
      endFlight(flight);
      const problem = problemOf(error);
      if (problem?.type === "/errors/stale-cursor") {
        commitStack(EMPTY_STACK);
      } else if (problem?.type === "/errors/station-gone") {
        onStationGone?.();
      }
      reportFailure(messageForProblem(problem));
      fenceStack();
    },
    [endFlight, commitStack, reportFailure, fenceStack],
  );

  const sendAdvance = useCallback(
    (build: (view: RollCallView) => AdvanceRequest | null, outcome: AdvanceOutcome | null): void => {
      const state = store.getState();
      const body = build(viewOf(state));
      if (body === null) {
        return;
      }
      const flight = begin();
      if (flight === null) {
        return;
      }
      liftHold();
      const fromEntry = state.session.roster.find((entry) => entry.checkInId === body.from);
      const restore = restoreFor(fromEntry?.outcome ?? null);
      const fromCallsign = fromEntry?.callsign ?? null;
      void request(() => api.advance(sessionId, body))
        .then((receipt) => {
          commitStack(afterAdvance(stackRef.current, { from: body.from, to: body.to, restore }, receipt));
          fenceStack();
          land(flight, receipt, (landed) => {
            const moved = afterMoveSentence(landed);
            if (fromCallsign === null) {
              return moved;
            }
            if (outcome === "no-answer") {
              return `No answer from ${fromCallsign}. ${moved}`;
            }
            // Only promise an undo the stack can still give (a fence may have emptied it).
            const undoable = stackRef.current.entries.length > 0;
            return `Heard ${fromCallsign}. ${moved}${undoable ? " Back to undo." : ""}`;
          });
        })
        .catch((error: unknown) => failed(flight, error));
    },
    [store, begin, liftHold, request, api, sessionId, commitStack, fenceStack, land, failed],
  );

  const heard = useCallback(
    () => sendAdvance((view) => decisionRequest(view, "worked"), "worked"),
    [sendAdvance],
  );
  const noAnswer = useCallback(
    () => sendAdvance((view) => decisionRequest(view, "no-answer"), "no-answer"),
    [sendAdvance],
  );
  const startWith = useCallback(() => sendAdvance(startWithRequest, null), [sendAdvance]);

  const stepBack = useCallback((): void => {
    const body = backRequest(stackRef.current, store.getState().session.rollSeq);
    if (body === null) {
      return;
    }
    const flight = begin();
    if (flight === null) {
      return;
    }
    liftHold();
    const dropTop = (): void => commitStack({ ...stackRef.current, entries: stackRef.current.entries.slice(0, -1) });
    void request(() => api.back(sessionId, body))
      .then((receipt) => {
        commitStack(afterBack(stackRef.current, receipt));
        fenceStack();
        land(flight, receipt, (landed) => {
          const to = callsignOf(landed, body.to) ?? "";
          const next = callsignOf(landed, landed.next.checkInId);
          return next === null ? `Back to ${to}.` : `Back to ${to}. ${next} is next.`;
        });
      })
      .catch((error: unknown) => failed(flight, error, dropTop));
  }, [store, begin, liftHold, request, api, sessionId, commitStack, fenceStack, land, failed]);

  const startNextRound = useCallback((): void => {
    const state = store.getState();
    if (state.session.workingCheckInId !== null || !state.next.roundComplete) {
      return;
    }
    const flight = begin();
    if (flight === null) {
      return;
    }
    liftHold();
    const round = state.session.round + 1;
    const opened = (landed: SessionStore): string =>
      `Round ${round} started. ${afterMoveSentence(landed)}`;
    void (async (): Promise<void> => {
      let started: Receipt;
      try {
        started = await request(() => api.startRound(sessionId, state.session.rollSeq));
      } catch (error: unknown) {
        failed(flight, error);
        return;
      }
      // A round is a fence: nothing before it can be undone.
      commitStack({ entries: [], token: started.rollSeq });
      // Built from the round start's own receipt: the fold and `next` both lag it.
      const opening = openingAdvance(started);
      if (opening === null) {
        land(flight, started, opened);
        return;
      }
      try {
        const receipt = await request(() => api.advance(sessionId, opening));
        commitStack(afterAdvance(stackRef.current, { from: null, to: opening.to, restore: restoreFor(null) }, receipt));
        fenceStack();
        land(flight, receipt, opened);
      } catch (error: unknown) {
        failed(flight, error);
      }
    })();
  }, [store, begin, liftHold, request, api, sessionId, commitStack, fenceStack, land, failed]);

  const setWorking = useCallback(
    (checkInId: string): boolean => {
      const state = store.getState();
      if (state.session.workingCheckInId === checkInId) {
        return false;
      }
      // A refusal is neither a success nor a failure: said, the hold untouched.
      const why = refusal();
      if (why !== null) {
        set(why);
        return false;
      }
      const flight = begin();
      if (flight === null) {
        return false;
      }
      // The operator acted: a standing failure stops standing (as for a strip decision).
      liftHold();
      void request(() => api.setWorkedStation(sessionId, checkInId, state.session.rollSeq))
        .then((receipt) => {
          // Setting working by hand is not an advance Back can take back.
          commitStack(EMPTY_STACK);
          land(flight, receipt, afterMoveSentence);
        })
        .catch((error: unknown) => failed(flight, error));
      return true;
    },
    [store, refusal, set, liftHold, begin, request, api, sessionId, commitStack, land, failed],
  );

  return useMemo(
    () => ({
      stack,
      busy,
      heard,
      noAnswer,
      startWith,
      back: stepBack,
      startRound: startNextRound,
      setWorking,
    }),
    [stack, busy, heard, noAnswer, startWith, stepBack, startNextRound, setWorking],
  );
}
