// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import {
  ALERT_HOLD_MS,
  ALERT_HOLD_PER_CALLSIGN_MS,
  ALERT_WINDOW_MS,
  EMPTY_ALERT_QUEUE,
  alertDueAt,
  alertText,
  enqueueAlert,
  fireAlert,
  withdrawLostServer,
} from "./alertQueue";
import type { AlertInput, AlertParts, AlertQueue } from "./alertQueue";

/**
 * The alert queue as pure data: when an alert is due, what it names, and that
 * nothing is dropped. Asserts the parts and the due times, never the sentences;
 * the one text function owns the copy.
 */

const emergency = (n: number): AlertInput => ({
  kind: "emergency",
  station: { checkInId: `ci-${n}`, callsign: `W${n}AW` },
});
const LOST: AlertInput = { kind: "lost-server" };

/** Enqueues every input at `at`, in order. */
function enqueueAll(queue: AlertQueue, inputs: readonly AlertInput[], at: number): AlertQueue {
  return inputs.reduce((current, input) => enqueueAlert(current, input, at), queue);
}

/** Fires the queue at its due time, failing when nothing is due. */
function fireWhenDue(queue: AlertQueue): { queue: AlertQueue; parts: AlertParts; at: number } {
  const at = alertDueAt(queue);
  expect(at).not.toBeNull();
  const fired = fireAlert(queue, at as number);
  expect(fired.parts).not.toBeNull();
  return { queue: fired.queue, parts: fired.parts as AlertParts, at: at as number };
}

describe("alertQueue — the window", () => {
  it("is due one window after its first event, and a later event joins without moving it", () => {
    const first = enqueueAlert(EMPTY_ALERT_QUEUE, emergency(1), 10_000);
    expect(alertDueAt(first)).toBe(10_000 + ALERT_WINDOW_MS);
    const second = enqueueAlert(first, emergency(2), 10_900);
    expect(alertDueAt(second)).toBe(10_000 + ALERT_WINDOW_MS);
  });

  it("has nothing due when nothing is pending, and nothing after it fires", () => {
    expect(alertDueAt(EMPTY_ALERT_QUEUE)).toBeNull();
    const fired = fireWhenDue(enqueueAlert(EMPTY_ALERT_QUEUE, emergency(1), 0));
    expect(alertDueAt(fired.queue)).toBeNull();
  });
});

describe("alertQueue — the hold-off", () => {
  it("holds the next alert at least the hold after one naming one callsign", () => {
    const fired = fireWhenDue(enqueueAlert(EMPTY_ALERT_QUEUE, emergency(1), 0));
    const next = enqueueAlert(fired.queue, emergency(2), fired.at + 100);
    expect(alertDueAt(next)).toBe(fired.at + ALERT_HOLD_MS);
  });

  it("holds the next alert longer after one naming four callsigns", () => {
    const fired = fireWhenDue(enqueueAll(EMPTY_ALERT_QUEUE, [1, 2, 3, 4].map(emergency), 0));
    expect(fired.parts.emergencies?.names).toHaveLength(4);
    const next = enqueueAlert(fired.queue, emergency(5), fired.at + 100);
    // 4 × 1.5 s outlasts the 4 s floor.
    expect(4 * ALERT_HOLD_PER_CALLSIGN_MS).toBeGreaterThan(ALERT_HOLD_MS);
    expect(alertDueAt(next)).toBe(fired.at + 4 * ALERT_HOLD_PER_CALLSIGN_MS);
  });

  it("holds after Lost the server too, which names no callsign", () => {
    const fired = fireWhenDue(enqueueAlert(EMPTY_ALERT_QUEUE, LOST, 0));
    const next = enqueueAlert(fired.queue, emergency(1), fired.at + 100);
    expect(alertDueAt(next)).toBe(fired.at + ALERT_HOLD_MS);
  });

  it("holds by the callsigns the alert named, not the ones it only counted", () => {
    const fired = fireWhenDue(enqueueAll(EMPTY_ALERT_QUEUE, [1, 2, 3, 4, 5, 6, 7].map(emergency), 0));
    expect(fired.parts.emergencies?.names).toHaveLength(5);
    const next = enqueueAlert(fired.queue, emergency(8), fired.at + 100);
    expect(alertDueAt(next)).toBe(fired.at + 5 * ALERT_HOLD_PER_CALLSIGN_MS);
  });

  it("keeps a whole window for an event that arrives as the hold is ending", () => {
    const fired = fireWhenDue(enqueueAlert(EMPTY_ALERT_QUEUE, emergency(1), 0));
    const arrives = fired.at + ALERT_HOLD_MS - ALERT_WINDOW_MS / 2;
    const next = enqueueAlert(fired.queue, emergency(2), arrives);
    expect(alertDueAt(next)).toBe(arrives + ALERT_WINDOW_MS);
  });

  it("is due at its own window's end once the hold has passed", () => {
    const fired = fireWhenDue(enqueueAlert(EMPTY_ALERT_QUEUE, emergency(1), 0));
    const late = fired.at + ALERT_HOLD_MS + 5_000;
    const next = enqueueAlert(fired.queue, emergency(2), late);
    expect(alertDueAt(next)).toBe(late + ALERT_WINDOW_MS);
  });
});

describe("alertQueue — nothing dropped", () => {
  it("names five of seven in one window and counts the other two", () => {
    const fired = fireWhenDue(enqueueAll(EMPTY_ALERT_QUEUE, [1, 2, 3, 4, 5, 6, 7].map(emergency), 0));
    expect(fired.parts.emergencies?.names).toEqual(["W1AW", "W2AW", "W3AW", "W4AW", "W5AW"]);
    expect(fired.parts.emergencies?.more).toBe(2);
  });

  it("names every one of twelve stations once across three alerts", () => {
    let queue = EMPTY_ALERT_QUEUE;
    let at = 0;
    const named: string[] = [];
    for (const group of [[1, 2, 3, 4], [5, 6, 7, 8], [9, 10, 11, 12]]) {
      queue = enqueueAll(queue, group.map(emergency), at);
      const fired = fireWhenDue(queue);
      expect(fired.parts.emergencies?.more).toBe(0);
      named.push(...(fired.parts.emergencies?.names ?? []));
      queue = fired.queue;
      at = fired.at + 100;
    }
    expect(named).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12].map((n) => `W${n}AW`));
  });

  it("keeps events that arrive during the hold for the next alert", () => {
    const fired = fireWhenDue(enqueueAlert(EMPTY_ALERT_QUEUE, emergency(1), 0));
    const held = enqueueAll(fired.queue, [emergency(2), emergency(3)], fired.at + 50);
    const again = fireWhenDue(enqueueAlert(held, emergency(4), fired.at + 3_000));
    expect(again.parts.emergencies?.names).toEqual(["W2AW", "W3AW", "W4AW"]);
  });
});

describe("alertQueue — a mixed batch", () => {
  it("says a change to Emergency and Lost the server in one alert, Lost the server last", () => {
    const fired = fireWhenDue(enqueueAll(EMPTY_ALERT_QUEUE, [LOST, emergency(1)], 0));
    expect(fired.parts.emergencies?.names).toEqual(["W1AW"]);
    expect(fired.parts.lostServer).toBe(true);
    const text = alertText(fired.parts);
    const lostAlone = alertText({ emergencies: null, lostServer: true });
    const emergencyAlone = alertText({ emergencies: { names: ["W1AW"], more: 0 }, lostServer: false });
    expect(lostAlone).not.toBe("");
    expect(text.endsWith(lostAlone)).toBe(true);
    expect(text.startsWith(emergencyAlone)).toBe(true);
  });

  it("says Lost the server alone with no Emergency part", () => {
    const fired = fireWhenDue(enqueueAlert(EMPTY_ALERT_QUEUE, LOST, 0));
    expect(fired.parts).toEqual({ emergencies: null, lostServer: true });
  });
});

describe("alertQueue — one station, one name", () => {
  it("names a station flagged twice inside one window once", () => {
    const fired = fireWhenDue(enqueueAll(EMPTY_ALERT_QUEUE, [emergency(1), emergency(2), emergency(1)], 0));
    expect(fired.parts.emergencies).toEqual({ names: ["W1AW", "W2AW"], more: 0 });
  });
});

describe("alertQueue — the text", () => {
  it("is non-empty for every part, names each callsign, and differs between one and two names", () => {
    const one = alertText({ emergencies: { names: ["W1AW"], more: 0 }, lostServer: false });
    const two = alertText({ emergencies: { names: ["W1AW", "K1ABC"], more: 0 }, lostServer: false });
    const many = alertText({ emergencies: { names: ["A1A", "B1B", "C1C", "D1D", "E1E"], more: 7 }, lostServer: false });
    for (const text of [one, two, many]) {
      expect(text).not.toBe("");
    }
    expect(one).toContain("W1AW");
    expect(two).toContain("W1AW");
    expect(two).toContain("K1ABC");
    expect(one).not.toBe(two);
    for (const name of ["A1A", "B1B", "C1C", "D1D", "E1E"]) {
      expect(many).toContain(name);
    }
    expect(many).toContain("7");
  });
});

describe("alertQueue — what it says, beyond the names", () => {
  it("says nothing when fired with nothing pending, and keeps the hold it had", () => {
    const fired = fireWhenDue(enqueueAlert(EMPTY_ALERT_QUEUE, emergency(1), 0));
    const empty = fireAlert(fired.queue, fired.at + 10);
    expect(empty.parts).toBeNull();
    const next = enqueueAlert(empty.queue, emergency(2), fired.at + 100);
    expect(alertDueAt(next)).toBe(fired.at + ALERT_HOLD_MS);
  });

  it("keeps every named callsign a word of its own", () => {
    const text = alertText({ emergencies: { names: ["A1A", "B1B", "C1C"], more: 0 }, lostServer: false });
    const words = text.split(/[\s,.]+/);
    for (const name of ["A1A", "B1B", "C1C"]) {
      expect(words).toContain(name);
    }
    const counted = alertText({ emergencies: { names: ["A1A", "B1B", "C1C", "D1D", "E1E"], more: 2 }, lostServer: false });
    expect(counted.split(/[\s,.]+/)).toEqual(expect.arrayContaining(["A1A", "B1B", "C1C", "D1D", "E1E", "2"]));
  });

  it("says a mixed alert as its two sentences, one space apart, each trimmed", () => {
    const emergencyAlone = alertText({ emergencies: { names: ["W1AW"], more: 0 }, lostServer: false });
    const lostAlone = alertText({ emergencies: null, lostServer: true });
    expect(emergencyAlone).toBe(emergencyAlone.trim());
    expect(lostAlone).toBe(lostAlone.trim());
    expect(alertText({ emergencies: { names: ["W1AW"], more: 0 }, lostServer: true })).toBe(
      `${emergencyAlone} ${lostAlone}`,
    );
  });
});

describe("alertQueue — withdrawing Lost the server", () => {
  it("leaves nothing due when Lost the server was all that was pending", () => {
    const withdrawn = withdrawLostServer(enqueueAlert(EMPTY_ALERT_QUEUE, LOST, 0));
    expect(alertDueAt(withdrawn)).toBeNull();
    expect(fireAlert(withdrawn, ALERT_WINDOW_MS).parts).toBeNull();
  });

  it("keeps the hold of the alert said before", () => {
    const fired = fireWhenDue(enqueueAlert(EMPTY_ALERT_QUEUE, emergency(1), 0));
    const withdrawn = withdrawLostServer(enqueueAlert(fired.queue, LOST, fired.at + 100));
    const next = enqueueAlert(withdrawn, emergency(2), fired.at + 200);
    expect(alertDueAt(next)).toBe(fired.at + ALERT_HOLD_MS);
  });

  it("keeps the Emergencies pending beside it, and the window they opened", () => {
    const mixed = enqueueAlert(enqueueAll(EMPTY_ALERT_QUEUE, [emergency(1), emergency(2)], 10_000), LOST, 10_500);
    const withdrawn = withdrawLostServer(mixed);
    expect(alertDueAt(withdrawn)).toBe(10_000 + ALERT_WINDOW_MS);
    expect(fireWhenDue(withdrawn).parts).toEqual({ emergencies: { names: ["W1AW", "W2AW"], more: 0 }, lostServer: false });
  });

  it("gives back the same queue when there is no Lost the server to withdraw", () => {
    expect(withdrawLostServer(EMPTY_ALERT_QUEUE)).toBe(EMPTY_ALERT_QUEUE);
    const emergencies = enqueueAlert(EMPTY_ALERT_QUEUE, emergency(1), 0);
    expect(withdrawLostServer(emergencies)).toBe(emergencies);
    const fired = fireWhenDue(emergencies).queue;
    expect(withdrawLostServer(fired)).toBe(fired);
  });
});
