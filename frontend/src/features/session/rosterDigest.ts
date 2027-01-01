// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// The roster digest's batch: what other consoles did, what it says, and when.

import type { RosterAnnouncements } from "../../ui/a11y/rosterAnnouncements";
import type { Precedence } from "./sessionWire";

/** A station the digest names. */
export interface DigestStation {
  readonly checkInId: string;
  readonly callsign: string;
}

/** One thing another console did, as the digest counts it. */
export type DigestInput =
  | { readonly kind: "arrival"; readonly station: DigestStation }
  | { readonly kind: "removal"; readonly station: DigestStation }
  | { readonly kind: "advance"; readonly callsign: string }
  | { readonly kind: "precedence" };

/** What has happened since the last flush. */
export interface DigestBatch {
  readonly arrivals: readonly DigestStation[];
  readonly removals: readonly DigestStation[];
  /** The latest station the NCS moved to, or `null`. */
  readonly advance: string | null;
  readonly precedenceChanged: boolean;
  /** The server's next station when the batch began. */
  readonly nextAtStart: string | null;
  readonly firstAt: number;
  readonly lastAt: number;
}

/** The next station as it stands at the flush. */
export interface DigestNext {
  readonly checkInId: string;
  readonly callsign: string;
  readonly precedence: Precedence;
}

/** A group of stations: named up to three, counted beyond. */
export interface DigestGroup {
  readonly names: readonly string[];
  readonly count: number;
}

/** What one flush says, as data. */
export interface DigestParts {
  readonly arrivals: DigestGroup | null;
  readonly removals: DigestGroup | null;
  readonly advance: string | null;
  readonly next: DigestNext | null;
}

/** Quiet time after the last event before a batch is said. */
const QUIET_MS = 3_000;
/** The longest a busy batch waits, counted from its first event. */
const MAX_WAIT_MS = 10_000;
/** Beyond this many stations a group is counted, not named. */
const MAX_NAMED = 3;

/** Adds one input to the batch, starting one when there is none. */
export function addToBatch(
  batch: DigestBatch | null,
  input: DigestInput,
  at: number,
  nextAtStart: string | null,
): DigestBatch {
  const current: DigestBatch = batch ?? {
    arrivals: [],
    removals: [],
    advance: null,
    precedenceChanged: false,
    nextAtStart,
    firstAt: at,
    lastAt: at,
  };
  const touched = { ...current, lastAt: at };
  switch (input.kind) {
    case "arrival":
      return { ...touched, arrivals: [...current.arrivals, input.station] };
    case "removal": {
      // A station that came and went inside one batch is news to nobody.
      const arrived = current.arrivals.some((station) => station.checkInId === input.station.checkInId);
      return arrived
        ? {
            ...touched,
            arrivals: current.arrivals.filter((station) => station.checkInId !== input.station.checkInId),
          }
        : { ...touched, removals: [...current.removals, input.station] };
    }
    case "advance":
      return { ...touched, advance: input.callsign };
    case "precedence":
      return { ...touched, precedenceChanged: true };
  }
}

/** When the batch flushes; `releasedAt` is when the bar's held text emptied. */
export function flushDueAt(batch: DigestBatch, releasedAt: number | null): number {
  const due = Math.min(batch.lastAt + QUIET_MS, batch.firstAt + MAX_WAIT_MS);
  return releasedAt === null ? due : Math.max(due, releasedAt + QUIET_MS);
}

function group(stations: readonly DigestStation[]): DigestGroup | null {
  if (stations.length === 0) {
    return null;
  }
  return {
    names: stations.length > MAX_NAMED ? [] : stations.map((station) => station.callsign),
    count: stations.length,
  };
}

/** What the batch says under the setting, or `null` when it says nothing. */
export function digestParts(
  batch: DigestBatch,
  setting: RosterAnnouncements,
  announcesAdvance: boolean,
  next: DigestNext | null,
): DigestParts | null {
  if (setting === "off") {
    return null;
  }
  const all = setting === "all";
  const parts: DigestParts = {
    arrivals: group(batch.arrivals),
    removals: all ? group(batch.removals) : null,
    advance: all && announcesAdvance ? batch.advance : null,
    // An Emergency is never the digest's to say, even one flagged long before the move.
    next:
      all &&
      batch.precedenceChanged &&
      next !== null &&
      next.checkInId !== batch.nextAtStart &&
      next.precedence !== "emergency"
        ? next
        : null,
  };
  const saysSomething =
    parts.arrivals !== null || parts.removals !== null || parts.advance !== null || parts.next !== null;
  return saysSomething ? parts : null;
}

const PRECEDENCE_NAMES: Record<Precedence, string> = {
  routine: "Routine",
  priority: "Priority",
  emergency: "Emergency",
};

function groupText(stations: DigestGroup, did: string): string {
  return stations.names.length > 0
    ? `${stations.names.join(", ")} ${did}.`
    : `${stations.count} stations ${did}.`;
}

/** The parts as one text for the live region: arrivals, removals, advance, next. */
export function digestText(parts: DigestParts): string {
  return [
    parts.arrivals === null ? null : groupText(parts.arrivals, "checked in"),
    // A tombstone cannot say whether the station checked out or was removed.
    parts.removals === null ? null : groupText(parts.removals, "left the roster"),
    parts.advance === null ? null : `Now working ${parts.advance}.`,
    parts.next === null ? null : `Next is now ${parts.next.callsign}, ${PRECEDENCE_NAMES[parts.next.precedence]}.`,
  ]
    .filter((line): line is string => line !== null)
    .join(" ");
}
