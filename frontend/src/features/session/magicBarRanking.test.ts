// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import { isCallsignShaped } from "./callsignMatch";
import { MAX_RESULTS, fuzzyMatch, rankStage, rankTopLevel } from "./magicBarRanking";
import type { ActionCandidate, StationCandidate, TopLevelInput } from "./magicBarRanking";

const ACTIONS: readonly ActionCandidate[] = [
  { id: "take-check-ins-on", label: "Take check-ins on…" },
  { id: "set-precedence", label: "Set precedence…" },
  { id: "add-traffic", label: "Add traffic…" },
  { id: "correct-field", label: "Correct a field…" },
  { id: "remove-check-in", label: "Remove check-in…" },
  { id: "change-frequency", label: "Change frequency…" },
  { id: "close-net", label: "Close net…" },
];

function station(key: string, callsign: string): StationCandidate {
  return { key, callsign };
}

function input(overrides: Partial<TopLevelInput>): TopLevelInput {
  return {
    text: "",
    canCheckIn: true,
    actions: ACTIONS,
    stations: [],
    recentActionIds: [],
    ...overrides,
  };
}

describe("isCallsignShaped (when the bar looks up and offers Check in)", () => {
  it("accepts a base call, any case, with or without designators", () => {
    expect(isCallsignShaped("KB1VTR")).toBe(true);
    expect(isCallsignShaped("w1aw")).toBe(true);
    expect(isCallsignShaped("W1AW/P")).toBe(true);
    expect(isCallsignShaped("DL/W1AW/P")).toBe(true);
  });

  it("refuses partial calls, bare prefixes and words", () => {
    expect(isCallsignShaped("W1")).toBe(false);
    expect(isCallsignShaped("DL")).toBe(false);
    expect(isCallsignShaped("close")).toBe(false);
    expect(isCallsignShaped("W1AW K")).toBe(false);
    expect(isCallsignShaped("")).toBe(false);
  });
});

describe("fuzzyMatch", () => {
  it("matches an ordered subsequence case-insensitively and reports its indices", () => {
    expect(fuzzyMatch("cn", "Close net…")?.indices).toEqual([0, 6]);
  });

  it("refuses text that does not contain the query in order", () => {
    expect(fuzzyMatch("xyz", "Close net…")).toBeNull();
    expect(fuzzyMatch("tc", "Close net…")).toBeNull();
  });

  it("ranks a contiguous run above the same letters scattered", () => {
    const run = fuzzyMatch("ab", "xab x");
    const scattered = fuzzyMatch("ab", "xa xb");
    expect(run).not.toBeNull();
    expect(scattered).not.toBeNull();
    expect(run!.score).toBeGreaterThan(scattered!.score);
  });

  it("ranks a word start above a mid-word letter", () => {
    const start = fuzzyMatch("r", "x Rover");
    const middle = fuzzyMatch("r", "x mart");
    expect(start!.score).toBeGreaterThan(middle!.score);
  });

  it("prefers the word-start occurrence when a letter appears earlier mid-word", () => {
    expect(fuzzyMatch("n", "Close net…")?.indices).toEqual([6]);
  });
});

describe("rankTopLevel", () => {
  it("ranks Check in first for a callsign not on the roster", () => {
    const ranking = rankTopLevel(input({ text: "KB1VTR", stations: [station("a", "W1AW")] }));
    expect(ranking.results[0]).toEqual({ kind: "check-in", callsign: "KB1VTR" });
  });

  it("ranks Go to first and Check in second for a callsign on the roster", () => {
    const ranking = rankTopLevel(input({ text: "w1aw", stations: [station("a", "W1AW")] }));
    expect(ranking.results[0]).toMatchObject({ kind: "go-to", key: "a" });
    expect(ranking.results[1]).toEqual({ kind: "check-in", callsign: "w1aw" });
  });

  it("matches a portable form against the base and the reverse", () => {
    const portableTyped = rankTopLevel(input({ text: "W1AW/P", stations: [station("a", "W1AW")] }));
    expect(portableTyped.results[0]).toMatchObject({ kind: "go-to", key: "a" });
    const portableRostered = rankTopLevel(
      input({ text: "W1AW", stations: [station("b", "w1aw/p")] }),
    );
    expect(portableRostered.results[0]).toMatchObject({ kind: "go-to", key: "b" });
  });

  it("does not match two stations sharing only a designator", () => {
    const ranking = rankTopLevel(input({ text: "W1AW/P", stations: [station("a", "K2ABC/P")] }));
    expect(ranking.results[0]).toEqual({ kind: "check-in", callsign: "W1AW/P" });
  });

  it("goes to the first row in roster order when the station is on it twice", () => {
    const ranking = rankTopLevel(
      input({ text: "W1AW", stations: [station("first", "W1AW"), station("second", "W1AW")] }),
    );
    expect(ranking.results[0]).toMatchObject({ kind: "go-to", key: "first" });
    expect(ranking.results.filter((result) => result.kind === "go-to")).toHaveLength(1);
  });

  it("offers no Check in while check-ins are suspended, but still Go to", () => {
    const free = rankTopLevel(input({ text: "KB1VTR", canCheckIn: false }));
    expect(free.results.some((result) => result.kind === "check-in")).toBe(false);
    const rostered = rankTopLevel(
      input({ text: "W1AW", canCheckIn: false, stations: [station("a", "W1AW")] }),
    );
    expect(rostered.results.map((result) => result.kind)).toEqual(["go-to"]);
  });

  it("fuzzy-ranks actions and stations for text that is not a callsign", () => {
    const ranking = rankTopLevel(
      input({ text: "w1", stations: [station("a", "W1AW"), station("b", "K2ABC")] }),
    );
    expect(ranking.results.some((result) => result.kind === "check-in")).toBe(false);
    expect(ranking.results).toContainEqual(
      expect.objectContaining({ kind: "go-to", key: "a" }),
    );
    expect(ranking.results.some((r) => r.kind === "go-to" && r.key === "b")).toBe(false);
  });

  it("puts the better match first", () => {
    const ranking = rankTopLevel(input({ text: "close" }));
    expect(ranking.results[0]).toMatchObject({ kind: "action", id: "close-net" });
  });

  it("caps the list and counts the rest", () => {
    const stations = Array.from({ length: 9 }, (_, i) => station(`k${i}`, `W1A${String.fromCharCode(65 + i)}`));
    const ranking = rankTopLevel(input({ text: "w1", stations }));
    expect(ranking.results).toHaveLength(MAX_RESULTS);
    expect(ranking.more).toBe(9 - MAX_RESULTS);
  });

  it("returns nothing for text nothing matches", () => {
    const ranking = rankTopLevel(input({ text: "zzz" }));
    expect(ranking.results).toEqual([]);
    expect(ranking.more).toBe(0);
  });

  it("lists the role's actions in order before any recent action", () => {
    const ranking = rankTopLevel(input({ text: "" }));
    expect(ranking.recent).toBe(false);
    expect(ranking.results.map((r) => (r.kind === "action" ? r.id : r.kind))).toEqual(
      ACTIONS.slice(0, MAX_RESULTS).map((action) => action.id),
    );
  });

  it("lists recent actions first-most-recent once there are any", () => {
    const ranking = rankTopLevel(
      input({ text: "  ", recentActionIds: ["close-net", "add-traffic"] }),
    );
    expect(ranking.recent).toBe(true);
    expect(ranking.results.map((r) => (r.kind === "action" ? r.id : r.kind))).toEqual([
      "close-net",
      "add-traffic",
    ]);
  });

  it("drops a recent action the role no longer holds", () => {
    const ranking = rankTopLevel(input({ text: "", recentActionIds: ["grant-role", "close-net"] }));
    expect(ranking.results.map((r) => (r.kind === "action" ? r.id : r.kind))).toEqual([
      "close-net",
    ]);
  });
});

describe("rankStage", () => {
  const options = [
    { id: "routine", label: "Routine" },
    { id: "priority", label: "Priority" },
    { id: "emergency", label: "Emergency" },
  ];

  it("lists every option for an empty query", () => {
    expect(rankStage("", options).results.map((r) => r.option.id)).toEqual([
      "routine",
      "priority",
      "emergency",
    ]);
  });

  it("filters to the options the query matches", () => {
    expect(rankStage("pri", options).results.map((r) => r.option.id)).toEqual(["priority"]);
    expect(rankStage("w9", options).results).toEqual([]);
  });

  it("caps the list and counts the rest", () => {
    const many = Array.from({ length: 8 }, (_, i) => ({ id: `${i}`, label: `Station ${i}` }));
    const ranking = rankStage("st", many);
    expect(ranking.results).toHaveLength(MAX_RESULTS);
    expect(ranking.more).toBe(2);
  });
});
