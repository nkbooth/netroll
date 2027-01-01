// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useRef, useState } from "react";
import type { StoreApi } from "zustand/vanilla";

import {
  EMPTY_ALERT_QUEUE,
  alertDueAt,
  alertText,
  connectionText,
  enqueueAlert,
  fireAlert,
  withdrawLostServer,
} from "./alertQueue";
import type { AlertInput, AlertQueue, ChannelLine, ConnectionNews } from "./alertQueue";
import { canViewerDo } from "./capabilities";
import type { ViewerRole } from "./capabilities";
import type { ConnectionState, SessionStore } from "./sessionStore";
import type { WireEvent } from "./sessionWire";

/** What the alert and connection channels need from the page. */
export interface SessionAlertsOptions {
  readonly store: StoreApi<SessionStore>;
  /** This console's account, `null` while unknown: its own Emergency is never alerted. */
  readonly accountId: string | null;
  /** The viewer's role; `null` (the participant page included) hears no Emergency. */
  readonly viewerRole: ViewerRole | null;
}

/** The current lines of channel 4 (alert) and channel 3 (connection). */
export interface SessionAlerts {
  readonly alert: ChannelLine;
  readonly connection: ChannelLine;
}

const EMPTY_LINE: ChannelLine = { text: "", seq: 0 };

// Only a live delta reaches here, never a catch-up or a snapshot, and a check-in never arrives
// as Emergency: precedence is not an add-time field.
function emergencyInput(
  event: WireEvent,
  before: SessionStore,
  accountId: string | null,
  knownEmergencies: ReadonlySet<string>,
): AlertInput | null {
  if (event.kind !== "checkin.updated" || event.payload.precedence !== "emergency") {
    return null;
  }
  // Every edit carries the precedence, so a change is told from a name edit by what was known
  // before the frame. The store's own entry cannot tell: a control reply can seed another
  // operator's change before its frame arrives.
  const entry = before.session.roster.find((row) => row.checkInId === event.payload.checkInId);
  if (entry === undefined || knownEmergencies.has(entry.checkInId)) {
    return null;
  }
  // With the account unknown an operator's own change is alerted: a duplicate costs one
  // sentence, a missed Emergency from another console is what this channel exists for.
  if (accountId !== null && event.actorId === accountId) {
    return null;
  }
  return { kind: "emergency", station: { checkInId: entry.checkInId, callsign: event.payload.callsign } };
}

function emergencyIds(state: SessionStore): Set<string> {
  return new Set(state.session.roster.filter((row) => row.precedence === "emergency").map((row) => row.checkInId));
}

function connectionNews(from: ConnectionState, to: ConnectionState, troubleSpoken: boolean): ConnectionNews | null {
  if (from === "live" && to === "catching-up") {
    return "catching-up";
  }
  return to === "live" && troubleSpoken ? "live-again" : null;
}

/**
 * Channels 3 and 4 of the live session: another operator's change to
 * Emergency and the move to out-of-sync, batched into alerts that drop
 * nothing; catching up and live again, said politely. Neither is governed by
 * the Roster announcements setting nor paused by unsent bar text.
 */
export function useSessionAlerts({ store, accountId, viewerRole }: SessionAlertsOptions): SessionAlerts {
  const [alert, setAlert] = useState<ChannelLine>(EMPTY_LINE);
  const [connection, setConnection] = useState<ChannelLine>(EMPTY_LINE);
  const accountRef = useRef(accountId);
  accountRef.current = accountId;
  const hearsEmergencyRef = useRef(canViewerDo(viewerRole, "log-check-in"));
  hearsEmergencyRef.current = canViewerDo(viewerRole, "log-check-in");
  const queueRef = useRef<AlertQueue>(EMPTY_ALERT_QUEUE);
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    // Whether channel 3 or 4 has said the connection is in trouble: "Live again" answers only that.
    let troubleSpoken = false;
    const fire = (): void => {
      timerRef.current = null;
      const fired = fireAlert(queueRef.current, Date.now());
      queueRef.current = fired.queue;
      if (fired.parts !== null) {
        if (fired.parts.lostServer) {
          troubleSpoken = true;
        }
        const text = alertText(fired.parts);
        setAlert((current) => ({ text, seq: current.seq + 1 }));
      }
    };
    const enqueue = (input: AlertInput): void => {
      queueRef.current = enqueueAlert(queueRef.current, input, Date.now());
      const due = alertDueAt(queueRef.current);
      if (due === null || timerRef.current !== null) {
        // A timer already runs for this alert, and later events never move it.
        return;
      }
      timerRef.current = window.setTimeout(fire, Math.max(0, due - Date.now()));
    };
    const say = (news: ConnectionNews): void => {
      const text = connectionText(news);
      setConnection((current) => ({ text, seq: current.seq + 1 }));
    };

    // The page mounts this hook before its first snapshot, so this starts empty there.
    let knownEmergencies = emergencyIds(store.getState());
    const track = (event: WireEvent): void => {
      // Only an edit carries a precedence. A removed station's id never returns, so it may stay.
      if (event.kind !== "checkin.updated") {
        return;
      }
      if (event.payload.precedence === "emergency") {
        knownEmergencies.add(event.payload.checkInId);
      } else {
        knownEmergencies.delete(event.payload.checkInId);
      }
    };
    const stopEvents = store.getState().subscribeLiveEvents((event, before) => {
      const input = emergencyInput(event, before, accountRef.current, knownEmergencies);
      // Tracked whatever the viewer's role and whoever the actor: a role can rise mid-session,
      // and an edit of a station flagged before then is not a change.
      track(event);
      if (input !== null && hearsEmergencyRef.current) {
        enqueue(input);
      }
    });
    const stopConnection = store.subscribe((state, previous) => {
      if (state.connection === previous.connection) {
        return;
      }
      if (state.connection === "out-of-sync") {
        enqueue({ kind: "lost-server" });
        return;
      }
      if (state.connection === "live") {
        // A catch-up or a fresh snapshot lands only while not live, and a move to live follows
        // each: what it brought is known from here on, and is never alerted.
        knownEmergencies = emergencyIds(state);
        // Said after "Live again", a loss still pending would be the last word, and false.
        queueRef.current = withdrawLostServer(queueRef.current);
        if (queueRef.current.pending === null && timerRef.current !== null) {
          // Left running, it would say the next alert at this one's time, short of its window.
          window.clearTimeout(timerRef.current);
          timerRef.current = null;
        }
      }
      const news = connectionNews(previous.connection, state.connection, troubleSpoken);
      if (news !== null) {
        // Never reset: past the first load, every way back to live passes a spoken "Catching up".
        troubleSpoken = true;
        say(news);
      }
    });

    return () => {
      stopEvents();
      stopConnection();
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
        timerRef.current = null;
      }
    };
  }, [store]);

  return { alert, connection };
}
