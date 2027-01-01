// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import type { NetConnection } from "../nets/netsApi";
import type { DiscoveryNet } from "./discoveryApi";
import {
  announcementFor,
  buildTimeline,
  describeFilters,
  railParts,
  sortWithinSection,
} from "./timeline";

// Monday 2026-10-12 18:00 in New York (EDT, UTC-4) = 22:00Z.
const NOW = new Date("2026-10-12T22:00:00Z");
const ZONE = { timeZone: "America/New_York", locale: "en-US" };

function connection(overrides: Partial<NetConnection>): NetConnection {
  return {
    id: "c1",
    position: 0,
    kind: "rf",
    plannedFrequencyHz: 146_940_000,
    band: "2m",
    mode: "FM",
    repeaterOffsetHz: null,
    toneMode: null,
    toneValue: null,
    node: null,
    reflector: null,
    network: null,
    talkgroup: null,
    label: null,
    detail: null,
    ...overrides,
  } as NetConnection;
}

function net(id: string, startIso: string, overrides: Partial<DiscoveryNet> = {}): DiscoveryNet {
  return {
    id,
    definitionVersion: 1,
    occurrenceId: `occ-${id}`,
    scheduledStartAt: startIso,
    title: `Net ${id}`,
    description: null,
    country: "US",
    state: "CT",
    grid: "FN31",
    netCategory: "traffic",
    netType: "roll-call",
    expectedDurationMinutes: 60,
    linkToken: `tok-${id}`,
    connections: [connection({})],
    matchedConnectionId: null,
    ...overrides,
  };
}

const ids = (sections: ReturnType<typeof buildTimeline>): Record<string, string[]> =>
  Object.fromEntries(sections.map((s) => [s.id, s.entries.map((e) => e.net.id)]));

describe("buildTimeline", () => {
  it("puts every live net On the air and each upcoming net in the first local window containing its start", () => {
    const sections = buildTimeline(
      [net("live", "2026-10-12T21:19:00Z")],
      [
        net("soon", "2026-10-12T22:30:00Z"), // +30 min
        net("tonight", "2026-10-13T01:30:00Z"), // 21:30 local, same local day
        net("tomorrow", "2026-10-13T23:30:00Z"), // Tue 19:30 local
        net("thursday", "2026-10-15T23:30:00Z"), // Thu 19:30 local
      ],
      NOW,
      ZONE,
    );

    expect(ids(sections)).toEqual({
      onAir: ["live"],
      nextHour: ["soon"],
      laterToday: ["tonight"],
      tomorrow: ["tomorrow"],
      thisWeek: ["thursday"],
    });
  });

  it("uses local midnight, not UTC midnight, as the end of today", () => {
    // 23:30 local Monday is already Tuesday in UTC; it is still later today.
    const sections = buildTimeline([], [net("late", "2026-10-13T03:30:00Z")], NOW, ZONE);
    expect(ids(sections).laterToday).toEqual(["late"]);
  });

  it("hides a net whose start has passed but whose session has not started", () => {
    const sections = buildTimeline([], [net("late-start", "2026-10-12T21:55:00Z")], NOW, ZONE);
    expect(sections.flatMap((s) => s.entries)).toEqual([]);
  });

  it("drops nets beyond day 7", () => {
    const sections = buildTimeline([], [net("far", "2026-10-21T23:30:00Z")], NOW, ZONE);
    expect(sections.flatMap((s) => s.entries)).toEqual([]);
  });

  it("always returns the five sections in order, empty ones included", () => {
    expect(buildTimeline([], [], NOW, ZONE).map((s) => s.id)).toEqual([
      "onAir",
      "nextHour",
      "laterToday",
      "tomorrow",
      "thisWeek",
    ]);
  });

  it("shows an occurrence only once when it is both live and listed upcoming", () => {
    const live = net("dup", "2026-10-12T21:59:00Z");
    const sections = buildTimeline([live], [live], NOW, ZONE);
    expect(sections.flatMap((s) => s.entries).map((e) => e.net.id)).toEqual(["dup"]);
  });
});

describe("sortWithinSection", () => {
  const a = net("a", "2026-10-13T01:00:00Z", { title: "Zulu Net", netCategory: "ares", netType: "open" });
  const b = net("b", "2026-10-13T00:00:00Z", { title: "Alpha Net", netCategory: "traffic", netType: "roll-call" });

  it("orders by time by default and by the chosen key otherwise", () => {
    const entries = [a, b].map((n) => ({ net: n, live: false }));
    expect(sortWithinSection(entries, "time").map((e) => e.net.id)).toEqual(["b", "a"]);
    expect(sortWithinSection(entries, "name").map((e) => e.net.id)).toEqual(["b", "a"]);
    expect(sortWithinSection(entries, "category").map((e) => e.net.id)).toEqual(["a", "b"]);
    expect(sortWithinSection(entries, "type").map((e) => e.net.id)).toEqual(["a", "b"]);
  });

  it("orders by the instant, not the text, when two starts are written with different offsets", () => {
    // 20:00-04:00 is 00:00Z, half an hour AFTER 23:30Z, though it sorts first as text.
    const late = net("late", "2026-10-12T20:00:00-04:00");
    const early = net("early", "2026-10-12T23:30:00Z");
    const entries = [late, early].map((n) => ({ net: n, live: false }));
    expect(sortWithinSection(entries, "time").map((e) => e.net.id)).toEqual(["early", "late"]);
  });
});

describe("describeFilters", () => {
  it("summarizes active filters in a fixed order and phrases them for an empty On the air", () => {
    expect(describeFilters({ state: "CT", mode: "FM", band: "2m" })).toEqual({
      summary: "2m FM CT",
      crumb: "2m · FM · CT",
      phrase: "on 2m FM in CT",
    });
  });

  it("names a connection kind in words and keeps radio data in its own case", () => {
    expect(describeFilters({ kind: "echolink", grid: "FN31" })).toEqual({
      summary: "EchoLink FN31",
      crumb: "EchoLink · FN31",
      phrase: "on EchoLink in FN31",
    });
  });

  it("phrases filters that are not connection or place as a match", () => {
    expect(describeFilters({ q: "traffic", category: "ares" })?.phrase).toBe('matching "traffic" ares');
  });

  it("returns null when no filter is set, and ignores sort", () => {
    expect(describeFilters({ sort: "name" })).toBeNull();
  });
});

describe("announcementFor", () => {
  const sections = buildTimeline(
    [net("live", "2026-10-12T21:19:00Z")],
    [net("soon", "2026-10-12T22:30:00Z"), net("thursday", "2026-10-15T23:30:00Z")],
    NOW,
    ZONE,
  );

  it("states the total and every window's count, zeros included", () => {
    expect(announcementFor(sections, {}, { activeNow: false, upcoming: false })).toBe(
      "3 nets: 1 on the air, 1 next hour, 0 later today, 0 tomorrow, 1 this week",
    );
  });

  it("names the filters when nothing matches", () => {
    const empty = buildTimeline([], [], NOW, ZONE);
    expect(announcementFor(empty, { band: "2m", mode: "FM", state: "CT" }, { activeNow: false, upcoming: false })).toBe(
      "No nets match 2m FM CT",
    );
  });

  it("says when this week holds more than shown", () => {
    expect(announcementFor(sections, {}, { activeNow: false, upcoming: true })).toBe(
      "3 nets: 1 on the air, 1 next hour, 0 later today, 0 tomorrow, 1 this week; more this week than shown",
    );
  });

  // The live list is cut before it is filtered, so a filtered "0 on the air"
  // under a cut does not mean no live net matches.
  it("says when more nets are on the air than shown, even when none shown match", () => {
    const empty = buildTimeline([], [], NOW, ZONE);
    expect(announcementFor(empty, { band: "2m" }, { activeNow: true, upcoming: false })).toBe(
      "0 nets: 0 on the air, 0 next hour, 0 later today, 0 tomorrow, 0 this week; more on the air than shown",
    );
  });

  it("names both cuts when both windows hold more than shown", () => {
    expect(announcementFor(sections, {}, { activeNow: true, upcoming: true })).toBe(
      "3 nets: 1 on the air, 1 next hour, 0 later today, 0 tomorrow, 1 this week; more on the air and this week than shown",
    );
  });
});

describe("railParts", () => {
  // A row held in its window while focus is in the results can outlive its
  // start; its countdown stops at zero rather than running negative.
  it("never counts an upcoming row below its start", () => {
    const atStart = railParts(net("a", NOW.toISOString()), false, NOW, ZONE);
    const pastStart = railParts(net("a", "2026-10-12T21:55:00Z"), false, NOW, ZONE);
    expect(pastStart).toMatchObject({ relative: (atStart as { relative: string | null }).relative });
  });

  it("gives a live row its word and elapsed time", () => {
    expect(railParts(net("a", "2026-10-12T21:19:00Z"), true, NOW, ZONE)).toEqual({
      kind: "live",
      elapsed: "41 min in",
    });
  });

  it("gives an upcoming row today its local clock, UTC clock and relative time, with no weekday", () => {
    expect(railParts(net("a", "2026-10-12T22:22:00Z"), false, NOW, ZONE)).toEqual({
      kind: "upcoming",
      day: null,
      clock: "6:22 PM",
      utc: "22:22",
      utcDay: null,
      relative: "in 22 min",
    });
  });

  it("names the UTC day on the UTC line whenever it differs from the local day", () => {
    expect(railParts(net("a", "2026-10-13T00:00:00Z"), false, NOW, ZONE)).toMatchObject({
      day: null,
      clock: "8:00 PM",
      utc: "00:00",
      utcDay: "Tue",
      relative: "in 2 hr",
    });
  });

  it("follows the viewer's locale for the local clock", () => {
    const parts = railParts(net("a", "2026-10-12T22:22:00Z"), false, NOW, { timeZone: "Europe/London", locale: "en-GB" });
    expect(parts).toMatchObject({ clock: "23:22" });
  });

  it("uses hours and minutes from an hour on, never 'm'", () => {
    expect(railParts(net("a", "2026-10-12T20:38:00Z"), true, NOW, ZONE)).toEqual({ kind: "live", elapsed: "1 hr 22 min in" });
  });

  it("leads a row beyond today with its local weekday and drops the relative time", () => {
    expect(railParts(net("a", "2026-10-15T23:30:00Z"), false, NOW, ZONE)).toEqual({
      kind: "upcoming",
      day: "Thu",
      clock: "7:30 PM",
      utc: "23:30",
      utcDay: null,
      relative: null,
    });
  });
});
