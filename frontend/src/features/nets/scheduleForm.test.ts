// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import { fromSchedule, scheduleDefaults, toSchedule } from "./scheduleForm";

// A zone no machine running this is likely to be in: the defaults carry the
// machine's own, and would hide a zone that got lost on the way.
const draft = { ...scheduleDefaults(), timezone: "Pacific/Chatham" };

describe("a schedule draft and the rule it is stored as", () => {
  // The zone's offset that day decides the instant: within hours of a clock
  // change, a half-hour zone, the far side of UTC's date. By hand: 03:30 at UTC-4 and at
  // UTC-5, 20:00 at UTC+5:30, 03:30 at UTC+12.
  it.each([
    ["America/New_York", "2027-03-14T03:30", "2027-03-14T07:30:00.000Z"],
    ["America/New_York", "2027-11-07T03:30", "2027-11-07T08:30:00.000Z"],
    ["Asia/Kolkata", "2027-06-15T20:00", "2027-06-15T14:30:00.000Z"],
    ["Pacific/Auckland", "2027-04-04T03:30", "2027-04-03T15:30:00.000Z"],
  ])("stores the instant of the wall clock typed in %s (%s) and gives it back", (timezone, oneOffStartAt, instant) => {
    const typed = { ...draft, kind: "one-off", timezone, oneOffStartAt };
    const stored = toSchedule(typed);

    expect(stored).toEqual({ kind: "one-off", timezone, oneOffStartAt: instant });
    expect(fromSchedule(stored, scheduleDefaults())).toEqual(typed);
  });

  it.each([
    [{ frequency: "daily", timeOfDay: "06:15" }],
    [{ frequency: "weekly", timeOfDay: "06:15", weekday: "friday" }],
    [{ frequency: "monthly", timeOfDay: "06:15", dayOfMonth: "31" }],
  ])("stores only what a recurring draft of %o needs and gives it back", (chosen) => {
    const typed = { ...draft, ...chosen };
    const stored = toSchedule(typed);

    expect(stored).toEqual({ kind: "recurring", timezone: "Pacific/Chatham", ...chosen });
    expect(fromSchedule(stored, scheduleDefaults())).toEqual(typed);
  });
});
