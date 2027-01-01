// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import { droppedIntents, groupsOf, landingOf, resolveOrder, stepTarget } from "./rosterArrangement";
import type { MoveIntent, RosterGroups } from "./rosterArrangement";

const one = (...waiting: string[]): RosterGroups => ({ waiting, worked: [], sinking: false });
const two = (waiting: string[], worked: string[]): RosterGroups => ({ waiting, worked, sinking: true });
const move = (key: string, anchor: MoveIntent["anchor"]): MoveIntent => ({ key, anchor });

describe("groupsOf", () => {
  const entry = (checkInId: string, worked = false) => ({
    checkInId,
    outcome: worked ? ({ kind: "worked" } as const) : null,
  });

  it("is one group in base order with the sink off, the working station left out", () => {
    const groups = groupsOf([entry("A"), entry("W"), entry("B", true)], "W", "manual", "live");
    expect(groups).toEqual({ waiting: ["A", "B"], worked: [], sinking: false });
  });

  it("splits waiting from worked under worked-sink, each in base order", () => {
    const groups = groupsOf([entry("X", true), entry("A"), entry("Y", true), entry("B")], null, "worked-sink", "live");
    expect(groups).toEqual({ waiting: ["A", "B"], worked: ["X", "Y"], sinking: true });
  });
});

describe("resolveOrder", () => {
  it("with the sink off, puts the station immediately before the one shown under it", () => {
    expect(resolveOrder(["A", "B", "C", "D"], [move("D", { kind: "before", key: "B" })], one("A", "B", "C", "D"))).toEqual(
      ["A", "D", "B", "C"],
    );
    expect(resolveOrder(["A", "B", "C", "D"], [move("A", { kind: "after", key: "B" })], one("A", "B", "C", "D"))).toEqual(
      ["B", "A", "C", "D"],
    );
  });

  it("puts a station that becomes the last of its group immediately after the one shown above it", () => {
    expect(resolveOrder(["A", "B", "C"], [move("A", { kind: "bottom" })], one("A", "B", "C"))).toEqual(["B", "C", "A"]);
    expect(resolveOrder(["A", "B", "C"], [move("A", { kind: "after", key: "C" })], one("A", "B", "C"))).toEqual([
      "B",
      "C",
      "A",
    ]);
  });

  it("keeps a worked station's base place when a waiting station crosses it under worked-sink", () => {
    // Base [A, X, B, C], X worked: shown waiting [A, B, C], worked [X].
    const groups = two(["A", "B", "C"], ["X"]);
    const order = resolveOrder(["A", "X", "B", "C"], [move("C", { kind: "top" })], groups);
    expect(order).toEqual(["C", "A", "X", "B"]);
    // The stable partition of the result is what the operator sees.
    expect(order.filter((key) => groups.waiting.includes(key))).toEqual(["C", "A", "B"]);
    expect(order.filter((key) => groups.worked.includes(key))).toEqual(["X"]);
  });

  it("moves a worked station within the worked group", () => {
    const groups = two(["A", "B"], ["X", "Y"]);
    expect(resolveOrder(["X", "A", "Y", "B"], [move("Y", { kind: "top" })], groups)).toEqual(["Y", "X", "A", "B"]);
  });

  it("shifts the working station by one only when the moved station crosses it", () => {
    // W is working: in the base, in no group.
    expect(resolveOrder(["A", "W", "B", "C"], [move("A", { kind: "after", key: "B" })], one("A", "B", "C"))).toEqual([
      "W",
      "B",
      "A",
      "C",
    ]);
    expect(resolveOrder(["A", "W", "B", "C"], [move("C", { kind: "after", key: "B" })], one("A", "B", "C"))).toEqual([
      "A",
      "W",
      "B",
      "C",
    ]);
  });

  it("leaves a newcomer at the end where it landed between the intent and the build", () => {
    const intent = move("A", { kind: "after", key: "B" });
    expect(resolveOrder(["A", "B", "C", "N"], [intent], one("A", "B", "C", "N"))).toEqual(["B", "A", "C", "N"]);
  });

  it("applies two intents on two stations in order", () => {
    const intents = [move("C", { kind: "top" }), move("A", { kind: "bottom" })];
    expect(resolveOrder(["A", "B", "C"], intents, one("A", "B", "C"))).toEqual(["C", "B", "A"]);
  });

  it("applies the latest of two intents on one station last", () => {
    const intents = [move("A", { kind: "bottom" }), move("A", { kind: "before", key: "C" })];
    expect(resolveOrder(["A", "B", "C"], intents, one("A", "B", "C"))).toEqual(["B", "A", "C"]);
  });

  it("moves to the top and the bottom of each group", () => {
    const groups = two(["A", "B"], ["X", "Y"]);
    const base = ["A", "X", "B", "Y"];
    expect(resolveOrder(base, [move("B", { kind: "top" })], groups)).toEqual(["B", "A", "X", "Y"]);
    expect(resolveOrder(base, [move("A", { kind: "bottom" })], groups)).toEqual(["X", "B", "A", "Y"]);
    expect(resolveOrder(base, [move("Y", { kind: "top" })], groups)).toEqual(["A", "Y", "X", "B"]);
    expect(resolveOrder(base, [move("X", { kind: "bottom" })], groups)).toEqual(["A", "B", "Y", "X"]);
  });

  it("skips an intent whose anchor left, and still applies the others", () => {
    const intents = [move("A", { kind: "before", key: "GONE" }), move("C", { kind: "top" })];
    expect(resolveOrder(["A", "B", "C"], intents, one("A", "B", "C"))).toEqual(["C", "A", "B"]);
  });

  it("skips an intent whose anchor is in the other group", () => {
    const groups = two(["A", "B"], ["X"]);
    expect(resolveOrder(["A", "X", "B"], [move("A", { kind: "after", key: "X" })], groups)).toEqual(["A", "X", "B"]);
  });
});

describe("droppedIntents", () => {
  it("names the intents whose station or anchor is no longer in the group", () => {
    const gone = move("A", { kind: "before", key: "GONE" });
    const left = move("GONE", { kind: "top" });
    const fine = move("C", { kind: "after", key: "A" });
    expect(droppedIntents(["A", "B", "C"], [gone, left, fine], one("A", "B", "C"))).toEqual([gone, left]);
  });
});

describe("stepTarget", () => {
  it("answers one place down as after the next station, and up as before the previous", () => {
    expect(stepTarget("B", "down", one("A", "B", "C"))).toEqual({
      kind: "anchor",
      anchor: { kind: "after", key: "C" },
    });
    expect(stepTarget("B", "up", one("A", "B", "C"))).toEqual({
      kind: "anchor",
      anchor: { kind: "before", key: "A" },
    });
  });

  it("answers the edge of the station's own group", () => {
    const groups = two(["A", "B"], ["X", "Y"]);
    expect(stepTarget("B", "down", groups)).toEqual({ kind: "edge", edge: "last", group: "waiting" });
    expect(stepTarget("A", "up", groups)).toEqual({ kind: "edge", edge: "first", group: "waiting" });
    expect(stepTarget("X", "up", groups)).toEqual({ kind: "edge", edge: "first", group: "worked" });
    expect(stepTarget("Y", "down", groups)).toEqual({ kind: "edge", edge: "last", group: "worked" });
  });

  it("answers null for a station in no group", () => {
    expect(stepTarget("W", "down", one("A", "B"))).toBeNull();
  });
});

describe("landingOf", () => {
  it("says the station shown under it, the top or the end", () => {
    const groups = one("A", "B", "C");
    expect(landingOf(move("C", { kind: "before", key: "B" }), groups)).toEqual({
      landing: { kind: "above", key: "B" },
      moved: true,
    });
    expect(landingOf(move("C", { kind: "top" }), groups)).toEqual({ landing: { kind: "top" }, moved: true });
    expect(landingOf(move("A", { kind: "bottom" }), groups)).toEqual({ landing: { kind: "end" }, moved: true });
  });

  it("says nothing moved for To top on the first station and To bottom on the last", () => {
    const groups = one("A", "B", "C");
    expect(landingOf(move("A", { kind: "top" }), groups)?.moved).toBe(false);
    expect(landingOf(move("C", { kind: "bottom" }), groups)?.moved).toBe(false);
    expect(landingOf(move("B", { kind: "after", key: "A" }), groups)?.moved).toBe(false);
  });

  it("is null when the intent does not resolve", () => {
    expect(landingOf(move("A", { kind: "before", key: "GONE" }), one("A", "B"))).toBeNull();
  });
});
