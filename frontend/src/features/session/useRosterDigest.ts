// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useRef, useState } from "react";
import type { StoreApi } from "zustand/vanilla";

import { useRosterAnnouncements } from "../../ui/a11y/rosterAnnouncements";
import { canViewerDo } from "./capabilities";
import type { ViewerRole } from "./capabilities";
import { addToBatch, digestParts, digestText, flushDueAt } from "./rosterDigest";
import type { DigestBatch, DigestInput, DigestNext } from "./rosterDigest";
import type { SessionStore } from "./sessionStore";
import type { WireEvent } from "./sessionWire";

/** The region's current line, and which flush it came from. */
export interface RosterDigestLine {
  readonly text: string;
  /** Counts up on every flush, so a repeat of the same words is still a new line. */
  readonly seq: number;
}

/** What the digest needs from the console. */
export interface RosterDigestOptions {
  readonly store: StoreApi<SessionStore>;
  /** This console's account: its own events are never announced. */
  readonly accountId: string | null;
  readonly viewerRole: ViewerRole | null;
  /** The magic bar holds unsent text: the digest waits for it. */
  readonly barHoldsText: boolean;
}

/**
 * Whether another console did this: not this account, and not an actor-less
 * echo of a check-in this console has pending.
 */
function isOthers(event: WireEvent, before: SessionStore, accountId: string | null): boolean {
  if (event.actorId !== undefined) {
    // With no account yet there is no telling own from others': silence, not an echo.
    return accountId !== null && event.actorId !== accountId;
  }
  if (event.kind === "checkin.added" && event.payload.clientEventId !== undefined) {
    return !before.pending.has(event.payload.clientEventId);
  }
  return true;
}

/** The digest's reading of one live event, or `null` for one it does not count. */
function digestInput(event: WireEvent, before: SessionStore, after: SessionStore): DigestInput | null {
  switch (event.kind) {
    case "checkin.added":
      return { kind: "arrival", station: { checkInId: event.payload.checkInId, callsign: event.payload.callsign } };
    case "checkin.removed": {
      // The removal is a tombstone: only the roster before the fold names it.
      const gone = before.session.roster.find((entry) => entry.checkInId === event.payload.checkInId);
      return gone === undefined
        ? null
        : { kind: "removal", station: { checkInId: gone.checkInId, callsign: gone.callsign } };
    }
    case "station.worked-set":
    case "cursor.moved": {
      const working = after.session.roster.find((entry) => entry.checkInId === after.session.workingCheckInId);
      return working === undefined ? null : { kind: "advance", callsign: working.callsign };
    }
    case "checkin.updated":
      return event.payload.precedence === undefined ? null : { kind: "precedence" };
    case "checkin.enriched":
      // Never announced, by the spine: lookup progress and late callbook
      // patches. Named rather than left to the fall-through, so the rule reads.
      return null;
    default:
      return null;
  }
}

function nextStation(state: SessionStore): DigestNext | null {
  const entry = state.session.roster.find((row) => row.checkInId === state.next.checkInId);
  return entry === undefined
    ? null
    : { checkInId: entry.checkInId, callsign: entry.callsign, precedence: entry.precedence };
}

/**
 * The roster digest (live regions, channel 2): other consoles' roster changes,
 * batched so a busy net is one short sentence, never a stream. It hears only
 * live frames, never a replay, and never this console's own actions, which
 * channel 1 already confirms. Returns the region's current line.
 */
export function useRosterDigest({ store, accountId, viewerRole, barHoldsText }: RosterDigestOptions): RosterDigestLine {
  const [line, setLine] = useState<RosterDigestLine>({ text: "", seq: 0 });
  const [setting] = useRosterAnnouncements();
  const settingRef = useRef(setting);
  settingRef.current = setting;
  const holdsRef = useRef(barHoldsText);
  holdsRef.current = barHoldsText;
  const batchRef = useRef<DigestBatch | null>(null);
  const releasedAtRef = useRef<number | null>(null);
  const timerRef = useRef<number | null>(null);
  // The NCS makes the advance; anyone without that hand hears it.
  const announcesAdvance = !canViewerDo(viewerRole, "set-worked-station");
  const announcesAdvanceRef = useRef(announcesAdvance);
  announcesAdvanceRef.current = announcesAdvance;

  const clearTimer = (): void => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  };

  const flush = (): void => {
    timerRef.current = null;
    const batch = batchRef.current;
    batchRef.current = null;
    releasedAtRef.current = null;
    if (batch === null) {
      return;
    }
    const parts = digestParts(batch, settingRef.current, announcesAdvanceRef.current, nextStation(store.getState()));
    if (parts !== null) {
      const text = digestText(parts);
      setLine((current) => ({ text, seq: current.seq + 1 }));
    }
  };

  const schedule = (): void => {
    clearTimer();
    const batch = batchRef.current;
    if (batch === null || holdsRef.current) {
      return;
    }
    const wait = Math.max(0, flushDueAt(batch, releasedAtRef.current) - Date.now());
    timerRef.current = window.setTimeout(flush, wait);
  };
  const scheduleRef = useRef(schedule);
  scheduleRef.current = schedule;

  useEffect(
    () =>
      store.getState().subscribeLiveEvents((event, before) => {
        if (settingRef.current === "off" || before.connection !== "live" || !isOthers(event, before, accountId)) {
          return;
        }
        const input = digestInput(event, before, store.getState());
        if (input === null) {
          return;
        }
        batchRef.current = addToBatch(batchRef.current, input, Date.now(), before.next.checkInId);
        scheduleRef.current();
      }),
    [store, accountId],
  );

  useEffect(() => {
    if (barHoldsText) {
      clearTimer();
      return;
    }
    if (batchRef.current !== null) {
      releasedAtRef.current = Date.now();
      scheduleRef.current();
    }
  }, [barHoldsText]);

  useEffect(() => {
    if (setting === "off") {
      clearTimer();
      batchRef.current = null;
      releasedAtRef.current = null;
    }
  }, [setting]);

  useEffect(() => clearTimer, []);

  return line;
}
