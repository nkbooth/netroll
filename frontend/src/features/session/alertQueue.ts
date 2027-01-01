// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// The alert channel's queue: what is pending, when it is said, and its words.

/** The window the first event opens; later events join it without extending it. */
export const ALERT_WINDOW_MS = 1_000;
/** The least time between two alerts. */
export const ALERT_HOLD_MS = 4_000;
/** Per callsign the previous alert named: a long alert holds the next longer. */
export const ALERT_HOLD_PER_CALLSIGN_MS = 1_500;
/** The gap between emptying a region and writing it, so a repeat is a change. */
export const CLEAR_THEN_WRITE_MS = 100;

/** A station an alert names. */
export interface AlertStation {
  readonly checkInId: string;
  readonly callsign: string;
}

/** One thing the alert channel hears. */
export type AlertInput =
  | { readonly kind: "emergency"; readonly station: AlertStation }
  | { readonly kind: "lost-server" };

/** A group of stations in one sentence: the names said, and how many beyond them. */
export interface AlertGroup {
  readonly names: readonly string[];
  readonly more: number;
}

/** What one alert says, as data. */
export interface AlertParts {
  readonly emergencies: AlertGroup | null;
  readonly lostServer: boolean;
}

interface PendingAlert {
  readonly emergencies: readonly AlertStation[];
  readonly lostServer: boolean;
  readonly firstAt: number;
}

interface FiredAlert {
  readonly at: number;
  readonly named: number;
}

/** The alerts waiting to be said, and the last one that was. */
export interface AlertQueue {
  readonly pending: PendingAlert | null;
  readonly previous: FiredAlert | null;
}

/** A queue with nothing pending and nothing said. */
export const EMPTY_ALERT_QUEUE: AlertQueue = { pending: null, previous: null };

// Beyond this many stations a sentence counts them instead of naming them.
const MAX_NAMED = 5;

/** Adds one input to the pending alert, opening one when there is none. */
export function enqueueAlert(queue: AlertQueue, input: AlertInput, at: number): AlertQueue {
  const pending: PendingAlert = queue.pending ?? { emergencies: [], lostServer: false, firstAt: at };
  if (input.kind === "lost-server") {
    return { ...queue, pending: { ...pending, lostServer: true } };
  }
  // A station flagged twice before the alert is said is one name; the roster shows where it ended.
  const known = pending.emergencies.some((station) => station.checkInId === input.station.checkInId);
  return known
    ? { ...queue, pending }
    : { ...queue, pending: { ...pending, emergencies: [...pending.emergencies, input.station] } };
}

function holdAfter(previous: FiredAlert): number {
  return previous.at + Math.max(ALERT_HOLD_MS, ALERT_HOLD_PER_CALLSIGN_MS * previous.named);
}

/** When the pending alert is said, or `null` when nothing is pending. */
export function alertDueAt(queue: AlertQueue): number | null {
  if (queue.pending === null) {
    return null;
  }
  const windowEnd = queue.pending.firstAt + ALERT_WINDOW_MS;
  return queue.previous === null ? windowEnd : Math.max(windowEnd, holdAfter(queue.previous));
}

function group(stations: readonly AlertStation[]): AlertGroup | null {
  if (stations.length === 0) {
    return null;
  }
  return {
    names: stations.slice(0, MAX_NAMED).map((station) => station.callsign),
    more: Math.max(0, stations.length - MAX_NAMED),
  };
}

/** Says the pending alert at `at`: its parts, and the queue after it. */
export function fireAlert(queue: AlertQueue, at: number): { readonly queue: AlertQueue; readonly parts: AlertParts | null } {
  if (queue.pending === null) {
    return { queue, parts: null };
  }
  const parts: AlertParts = { emergencies: group(queue.pending.emergencies), lostServer: queue.pending.lostServer };
  // The hold counts the callsigns said, not the ones only counted.
  const named = parts.emergencies?.names.length ?? 0;
  return { queue: { pending: null, previous: { at, named } }, parts };
}

/** Takes a pending Lost the server back: the server was reached again before it was said. */
export function withdrawLostServer(queue: AlertQueue): AlertQueue {
  if (queue.pending === null || !queue.pending.lostServer) {
    return queue;
  }
  // The hold belongs to the alert already said, so `previous` stays whatever is withdrawn.
  return queue.pending.emergencies.length === 0
    ? { ...queue, pending: null }
    : { ...queue, pending: { ...queue.pending, lostServer: false } };
}

function namesText(group: AlertGroup): string {
  const names = [...group.names];
  if (group.more > 0) {
    return `${names.join(", ")} and ${group.more} more`;
  }
  const last = names.pop();
  return names.length === 0 ? `${last}` : `${names.join(", ")} and ${last}`;
}

// The out-of-sync banner shows these words too, so the eye and the ear get one message.
const LOST_SERVER_TEXT = "Lost the server. Showing the last known roster.";

/** The parts as one text for the alert region: the Emergencies, then Lost the server. */
export function alertText(parts: AlertParts): string {
  return [
    parts.emergencies === null ? null : `${namesText(parts.emergencies)} now Emergency.`,
    parts.lostServer ? LOST_SERVER_TEXT : null,
  ]
    .filter((sentence): sentence is string => sentence !== null)
    .join(" ");
}

/** A change of connection the polite channel speaks. */
export type ConnectionNews = "catching-up" | "live-again";

const CONNECTION_TEXT: Record<ConnectionNews, string> = {
  "catching-up": "Catching up",
  "live-again": "Live again",
};

/** The connection channel's text for one change. */
export function connectionText(news: ConnectionNews): string {
  return CONNECTION_TEXT[news];
}

/** A region's current line, and which write it came from. */
export interface ChannelLine {
  readonly text: string;
  /** Counts up on every write, so a repeat of the same words is still a new line. */
  readonly seq: number;
}
