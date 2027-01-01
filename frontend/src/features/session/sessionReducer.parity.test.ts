// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
// Holds this reducer to the server's fold. The Rust side writes both fixtures
// (`ws/protocol/fold_parity.rs`): every event kind, and logs serialized through
// the real wire with the server's projection after each event.
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { isDeepStrictEqual } from "node:util";

import { describe, expect, it } from "vitest";

import type { NetConnection } from "../nets/netsApi";
import {
  DEFAULT_SESSION_STATE,
  fold,
  workedInAnyRound,
  type Correction,
  type RosterEntry,
  type SessionState,
} from "./sessionReducer";
import { rosterView } from "./sessionStore";
import type { SessionEventKind, WireEvent } from "./sessionWire";

// `npm run build` type-checks these: a kind missing from either union, or one
// the union has and the record lacks, is a tsc error. Vitest checks the keys
// against the server's list.
const WIRE_EVENT_KINDS = {
  "session.started": true,
  "frequency.changed": true,
  "checkin.added": true,
  "checkin.updated": true,
  "checkin.removed": true,
  "roster.reordered": true,
  "roster.arranged": true,
  "station.worked-set": true,
  "session.note-set": true,
  "roster.order-mode-set": true,
  "session.closed": true,
  "ncs.stalled": true,
  "ncs.resumed": true,
  "control.handed-off": true,
  "station.blocked": true,
  "station.outcome-set": true,
  "cursor.moved": true,
  "round.started": true,
  "checkin.enriched": true,
} satisfies Record<WireEvent["kind"], true>;

const SESSION_EVENT_KINDS = {
  "session.started": true,
  "frequency.changed": true,
  "checkin.added": true,
  "checkin.updated": true,
  "checkin.removed": true,
  "roster.reordered": true,
  "roster.arranged": true,
  "station.worked-set": true,
  "session.note-set": true,
  "roster.order-mode-set": true,
  "session.closed": true,
  "ncs.stalled": true,
  "ncs.resumed": true,
  "control.handed-off": true,
  "station.blocked": true,
  "station.outcome-set": true,
  "cursor.moved": true,
  "round.started": true,
  "checkin.enriched": true,
} satisfies Record<SessionEventKind, true>;

// Keyed by plain string so a declaration naming no kind is a red here rather
// than a type error nobody reads as a parity failure.
const DECLARED_NO_OP_KINDS: Readonly<Record<string, string>> = {
  "station.blocked":
    "the server enforces the block and the roster change rides checkin.removed",
};

interface ParityLog {
  readonly case: string;
  readonly connections: readonly NetConnection[];
  readonly events: readonly WireEvent[];
  readonly expected: readonly unknown[];
}

const LOG_KEYS = ["case", "connections", "events", "expected"];
const EVENT_KEYS = ["actorId", "at", "kind", "payload", "seq"];
const REQUIRED_EVENT_KEYS = ["at", "kind", "payload", "seq"];

function fixture(name: string): unknown {
  const testPath = expect.getState().testPath;
  if (!testPath) {
    throw new Error("vitest testPath unavailable — cannot locate the repo root");
  }
  // <repo>/frontend/src/features/session/<this file>
  const repoRoot = resolve(dirname(testPath), "..", "..", "..", "..");
  const path = resolve(repoRoot, "backend/crates/netroll-app/tests/fixtures", name);
  return JSON.parse(readFileSync(path, "utf8")) as unknown;
}

function readKinds(): string[] {
  const kinds = fixture("session_event_kinds.json");
  if (!Array.isArray(kinds) || !kinds.every((kind) => typeof kind === "string")) {
    throw new Error("session_event_kinds.json is not a list of kind tokens");
  }
  return kinds;
}

function keysOf(value: unknown): string[] {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error(`expected an object, got ${JSON.stringify(value)}`);
  }
  return Object.keys(value).sort();
}

function readCorpus(): ParityLog[] {
  const corpus = fixture("fold_parity_corpus.json");
  if (!Array.isArray(corpus)) {
    throw new Error("fold_parity_corpus.json is not a list of logs");
  }
  for (const log of corpus) {
    expect(keysOf(log)).toEqual(LOG_KEYS);
    const { events } = log as ParityLog;
    for (const event of events) {
      const keys = keysOf(event);
      expect(keys.filter((key) => !EVENT_KEYS.includes(key))).toEqual([]);
      expect(REQUIRED_EVENT_KEYS.filter((key) => !keys.includes(key))).toEqual([]);
    }
  }
  return corpus as ParityLog[];
}

function seeded(log: ParityLog): SessionState {
  return { ...DEFAULT_SESSION_STATE, connections: log.connections };
}

// The order the console shows, through the same function its split uses.
function viewOrder(state: SessionState): string[] {
  const entries = state.roster.map((entry) => ({
    key: entry.checkInId,
    outcome: entry.outcome,
  }));
  const { waiting, worked } = rosterView(
    entries,
    state.workingCheckInId,
    state.rosterOrderMode,
    state.lifecycle,
  );
  return [...waiting, ...worked].map((entry) => entry.key);
}

// The browser half of the shared projection. The return type makes a new
// reducer field a tsc error here until someone decides how it compares;
// `viewOrder` is derived, as the server derives it.
function projectState(
  state: SessionState,
): Record<keyof SessionState | "viewOrder", unknown> {
  return {
    lifecycle: state.lifecycle,
    startedAt: state.startedAt,
    closedAt: state.closedAt,
    connections: state.connections,
    definitionId: state.definitionId,
    definitionVersion: state.definitionVersion,
    roster: state.roster.map(projectEntry),
    viewOrder: viewOrder(state),
    workingCheckInId: state.workingCheckInId,
    netNote: state.netNote,
    rosterOrderMode: state.rosterOrderMode,
    controlState: state.controlState,
    activeNcsAccountId: state.activeNcsAccountId,
    activeNcsCallsign: state.activeNcsCallsign,
    stalledAt: state.stalledAt,
    round: state.round,
    rollSeq: state.rollSeq,
    orderSeq: state.orderSeq,
    arranged: state.arranged,
    lastSeq: state.lastSeq,
  };
}

// `worked` and `attempts` are the server's keys beside the shared `outcome`:
// `worked` is derived, never stored, and `attempts` is the no-answer count the
// browser keeps inside its outcome value.
function projectEntry(
  entry: RosterEntry,
): Record<keyof RosterEntry | "worked" | "attempts", unknown> {
  return {
    checkInId: entry.checkInId,
    callsign: entry.callsign,
    addedAt: entry.addedAt,
    addedBy: entry.addedBy,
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
    relayedBy: entry.relayedBy,
    addedByCallsign: entry.addedByCallsign,
    worked: workedInAnyRound(entry),
    outcome: entry.outcome === null ? "none" : entry.outcome.kind,
    attempts: entry.outcome?.kind === "no-answer" ? entry.outcome.attempts : 0,
    outcomeHistory: entry.outcomeHistory.map(({ round, outcome }) => ({
      round,
      outcome: outcome.kind,
      attempts: outcome.kind === "no-answer" ? outcome.attempts : 0,
    })),
    version: entry.version,
    corrections: entry.corrections.map(projectCorrection),
  };
}

// A `via` side compares structured, never as its label: this reducer freezes the
// label at fold time and the server resolves it against the live set, which
// differ after a mid-session QSY and are already recorded as a known gap. The
// structured sides stand in for `from`/`to`, so they are the two keys the
// return type leaves out; any other new field is a tsc error here.
function projectCorrection(
  correction: Correction,
): Record<Exclude<keyof Correction, "fromVia" | "toVia">, unknown> {
  if (correction.field !== "via") {
    return {
      field: correction.field,
      from: correction.from,
      to: correction.to,
      at: correction.at,
    };
  }
  return {
    field: correction.field,
    from: correction.fromVia === undefined ? "no structured via" : correction.fromVia,
    to: correction.toVia === undefined ? "no structured via" : correction.toVia,
    at: correction.at,
  };
}

function firstDifference(expected: unknown, actual: unknown, path: string): string | null {
  if (Array.isArray(expected) && Array.isArray(actual)) {
    if (expected.length !== actual.length) {
      return `${path}: expected ${expected.length} items, got ${actual.length}`;
    }
    for (const [index, item] of expected.entries()) {
      const found = firstDifference(item, actual[index], `${path}[${index}]`);
      if (found !== null) {
        return found;
      }
    }
    return null;
  }
  const isRecord = (value: unknown): value is Record<string, unknown> =>
    typeof value === "object" && value !== null && !Array.isArray(value);
  if (isRecord(expected) && isRecord(actual)) {
    const keys = [...new Set([...Object.keys(expected), ...Object.keys(actual)])].sort();
    for (const key of keys) {
      if (!(key in expected) || !(key in actual)) {
        return `${path}.${key}: expected ${JSON.stringify(expected[key])}, got ${JSON.stringify(actual[key])}`;
      }
      const found = firstDifference(expected[key], actual[key], `${path}.${key}`);
      if (found !== null) {
        return found;
      }
    }
    return null;
  }
  return isDeepStrictEqual(expected, actual)
    ? null
    : `${path}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`;
}

function withoutLastSeq(state: SessionState): Omit<SessionState, "lastSeq"> {
  const { lastSeq: _cursor, ...rest } = state;
  return rest;
}

describe("sessionReducer parity with the server fold", () => {
  it("names exactly the server's event kinds in both kind unions", () => {
    const kinds = [...readKinds()].sort();
    expect(kinds.length).toBeGreaterThan(0);
    expect(Object.keys(WIRE_EVENT_KINDS).sort()).toEqual(kinds);
    expect(Object.keys(SESSION_EVENT_KINDS).sort()).toEqual(kinds);
  });

  it("changes state for every kind it does not declare a no-op, and only for those", () => {
    const kinds = readKinds();
    const declared = Object.keys(DECLARED_NO_OP_KINDS);
    expect(declared.filter((kind) => !kinds.includes(kind))).toEqual([]);

    const folded = new Set<string>();
    const effective = new Set<string>();
    for (const log of readCorpus()) {
      let state = seeded(log);
      for (const event of log.events) {
        const next = fold(state, event);
        if (event.seq > state.lastSeq) {
          folded.add(event.kind);
          if (!isDeepStrictEqual(withoutLastSeq(state), withoutLastSeq(next))) {
            effective.add(event.kind);
          }
        }
        state = next;
      }
    }
    const undeclaredInert = kinds.filter(
      (kind) => !declared.includes(kind) && !effective.has(kind),
    );
    expect(undeclaredInert).toEqual([]);
    expect(declared.filter((kind) => !folded.has(kind))).toEqual([]);
    expect(declared.filter((kind) => effective.has(kind))).toEqual([]);
  });

  it("folds every corpus log to the server's projection after every event", () => {
    const corpus = readCorpus();
    const divergences: string[] = [];
    let logsCompared = 0;
    let eventsCompared = 0;
    for (const log of corpus) {
      expect(log.expected.length).toBe(log.events.length);
      let state = seeded(log);
      for (const [index, event] of log.events.entries()) {
        state = fold(state, event);
        const found = firstDifference(log.expected[index], projectState(state), "$");
        if (found !== null) {
          divergences.push(`${log.case}: seq ${event.seq}: ${found}`);
        }
        eventsCompared += 1;
      }
      logsCompared += 1;
    }
    expect(divergences).toEqual([]);
    const corpusEvents = corpus.reduce((sum, log) => sum + log.events.length, 0);
    expect(logsCompared).toBeGreaterThan(0);
    expect(logsCompared).toBe(corpus.length);
    expect(eventsCompared).toBeGreaterThan(0);
    expect(eventsCompared).toBe(corpusEvents);
  });
});
