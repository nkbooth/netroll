// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import { addToBatch, digestParts, digestText, flushDueAt } from "./rosterDigest";
import type { DigestBatch, DigestInput } from "./rosterDigest";

/**
 * The roster digest's batch as data: who is named, who is counted, what each
 * setting lets through, and when a batch flushes. Never the sentence itself.
 */

const station = (n: number, callsign: string) => ({ checkInId: `ci-${n}`, callsign });
const arrival = (n: number, callsign: string): DigestInput => ({ kind: "arrival", station: station(n, callsign) });
const removal = (n: number, callsign: string): DigestInput => ({ kind: "removal", station: station(n, callsign) });

function batchOf(inputs: readonly DigestInput[], startAt = 0, nextAtStart: string | null = null): DigestBatch {
  let batch: DigestBatch | null = null;
  inputs.forEach((input, index) => {
    batch = addToBatch(batch, input, startAt + index * 1000, nextAtStart);
  });
  if (batch === null) {
    throw new Error("empty batch");
  }
  return batch;
}

describe("addToBatch and digestParts", () => {
  it("names up to three arrivals", () => {
    const parts = digestParts(batchOf([arrival(1, "W1AW"), arrival(2, "K2ABC"), arrival(3, "N1CCK")]), "arrivals", false, null);
    expect(parts?.arrivals).toEqual({ names: ["W1AW", "K2ABC", "N1CCK"], count: 3 });
  });

  it("counts more than three arrivals instead of naming them", () => {
    const five = [1, 2, 3, 4, 5].map((n) => arrival(n, `K${n}AA`));
    expect(digestParts(batchOf(five), "arrivals", false, null)?.arrivals).toEqual({ names: [], count: 5 });
  });

  it("leaves out a station that arrives and leaves inside one batch", () => {
    const parts = digestParts(batchOf([arrival(1, "W1AW"), arrival(2, "K2ABC"), removal(1, "W1AW")]), "all", false, null);
    expect(parts?.arrivals).toEqual({ names: ["K2ABC"], count: 1 });
    expect(parts?.removals).toBeNull();
  });

  it("says removals under all, never under arrivals only", () => {
    const batch = batchOf([removal(1, "W1AW")]);
    expect(digestParts(batch, "all", false, null)?.removals).toEqual({ names: ["W1AW"], count: 1 });
    expect(digestParts(batch, "arrivals", false, null)).toBeNull();
  });

  it("says nothing when off", () => {
    expect(digestParts(batchOf([arrival(1, "W1AW")]), "off", false, null)).toBeNull();
  });

  it("says the NCS's advance once, the latest, and only to a console that does not advance", () => {
    const batch = batchOf([{ kind: "advance", callsign: "W1AW" }, { kind: "advance", callsign: "K2ABC" }]);
    expect(digestParts(batch, "all", true, null)?.advance).toBe("K2ABC");
    expect(digestParts(batch, "all", false, null)).toBeNull();
    expect(digestParts(batch, "arrivals", true, null)).toBeNull();
  });

  it("says the next station when another console's precedence change moved it", () => {
    const next = { checkInId: "ci-2", callsign: "K2ABC", precedence: "priority" as const };
    const changed = batchOf([{ kind: "precedence" }], 0, "ci-1");
    expect(digestParts(changed, "all", false, next)?.next).toEqual(next);
    // The change left the same station next.
    expect(digestParts(batchOf([{ kind: "precedence" }], 0, "ci-2"), "all", false, next)).toBeNull();
    // Next moved, but by no precedence change (an arrival, say).
    expect(digestParts(batchOf([arrival(9, "K9NEW")], 0, "ci-1"), "all", false, next)?.next).toBeNull();
    expect(digestParts(changed, "arrivals", false, next)).toBeNull();
  });

  it("says no next when there is none, whatever moved", () => {
    expect(digestParts(batchOf([{ kind: "precedence" }], 0, "ci-1"), "all", false, null)).toBeNull();
  });

  it("leaves out a moved next that is an Emergency, and keeps the rest of the batch", () => {
    const next = { checkInId: "ci-2", callsign: "K2ABC", precedence: "emergency" as const };
    expect(digestParts(batchOf([{ kind: "precedence" }], 0, "ci-1"), "all", false, next)).toBeNull();
    const mixed = digestParts(batchOf([arrival(9, "K9NEW"), { kind: "precedence" }], 0, "ci-1"), "all", false, next);
    expect(mixed?.next).toBeNull();
    expect(mixed?.arrivals?.names).toEqual(["K9NEW"]);
  });

  it("joins every part into one text, naming what it names", () => {
    const parts = digestParts(
      batchOf([arrival(1, "W1AW"), removal(2, "K2ABC"), { kind: "advance", callsign: "N1CCK" }]),
      "all",
      true,
      null,
    );
    const text = digestText(parts!);
    const at = (callsign: string): number => text.indexOf(callsign);
    expect([at("W1AW"), at("K2ABC"), at("N1CCK")].every((index) => index >= 0)).toBe(true);
    expect(at("W1AW")).toBeLessThan(at("K2ABC"));
    expect(at("K2ABC")).toBeLessThan(at("N1CCK"));
  });
});

describe("flushDueAt", () => {
  it("flushes 3 s after the last event", () => {
    expect(flushDueAt(batchOf([arrival(1, "W1AW")], 5_000), null)).toBe(8_000);
  });

  it("flushes at most 10 s after the first event, however busy", () => {
    const busy = batchOf([1, 2, 3, 4, 5, 6, 7, 8, 9].map((n) => arrival(n, `K${n}AA`)), 0);
    expect(flushDueAt(busy, null)).toBe(10_000);
  });

  it("flushes 3 s after held text empties", () => {
    expect(flushDueAt(batchOf([arrival(1, "W1AW")], 0), 20_000)).toBe(23_000);
  });
});
