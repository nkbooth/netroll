// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// One retry of a field commit that met a stale version: the callbook's late fill
// bumps a just-added row's version, so the console's first commit can lose to it.

import type { StoreApi } from "zustand/vanilla";

import { ProblemError } from "../auth/authApi";
import type { RosterEntry } from "./sessionReducer";
import type { SessionStore } from "./sessionStore";
import type { SessionSummaryBody } from "./sessionWire";

/** The row fields a console commit sets, each the guard of its own retry. */
export type GuardedField = "precedence" | "traffic" | "signalReport" | "staying";

/** One field commit, and what its retry needs. */
export interface StaleRetryCommit<T> {
  /** Sends the change at a version. */
  readonly send: (expectedVersion: number) => Promise<T>;
  /** The owner summary, or `null` when signed out. */
  readonly refetch: () => Promise<SessionSummaryBody | null>;
  readonly store: StoreApi<SessionStore>;
  readonly checkInId: string;
  /** The version the first send carries. */
  readonly version: number;
  /** The field being set, and the value the operator chose from. */
  readonly field: GuardedField;
  readonly chosenFrom: RosterEntry[GuardedField];
  /** The callsign every send carries, as captured at commit. */
  readonly callsign: string;
}

/**
 * Sends `commit` at its version; on a `stale-version` refusal only, refetches, folds, and sends
 * once more at the folded version if the row still holds the value the operator chose from in
 * the field being set and the callsign the send carries. Anything else rejects with the original
 * refusal; the retry's own outcome stands, so there is never a third send.
 */
export async function sendRetryingStale<T>(commit: StaleRetryCommit<T>): Promise<T> {
  try {
    return await commit.send(commit.version);
  } catch (refusal: unknown) {
    const folded = await foldedVersionFor(commit, refusal);
    if (folded === null) {
      throw refusal;
    }
    return commit.send(folded);
  }
}

// Read from the store after seeding, never from the refetched body: the guarded
// seed refuses a summary the fold has passed, and the fold is what the server holds.
async function foldedVersionFor<T>(commit: StaleRetryCommit<T>, refusal: unknown): Promise<number | null> {
  if (!(refusal instanceof ProblemError) || refusal.problem.type !== "/errors/stale-version") {
    return null;
  }
  // A failed refetch reports the commit's own refusal, not the refetch's.
  const fresh = await commit.refetch().catch(() => null);
  if (fresh === null) {
    return null;
  }
  if (!seeded(commit, fresh)) {
    return null;
  }
  const row = commit.store.getState().session.roster.find((entry) => entry.checkInId === commit.checkInId);
  // Another operator moving the same field is a real conflict: retrying would overwrite it.
  if (row === undefined || row[commit.field] !== commit.chosenFrom || row.version <= commit.version) {
    return null;
  }
  // The send carries the callsign too: retrying would write back over a correction made meanwhile.
  if (row.callsign !== commit.callsign) {
    return null;
  }
  return row.version;
}

function seeded<T>(commit: StaleRetryCommit<T>, fresh: SessionSummaryBody): boolean {
  try {
    commit.store.getState().seedFromSnapshot(fresh);
    return true;
  } catch (error: unknown) {
    // The commit's own refusal is what the operator can act on; the fold's error is for the log.
    console.error("stale retry: the refetched summary could not be folded", error);
    return false;
  }
}
