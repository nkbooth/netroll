// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import type { ViewerContext } from "./magicBarActions";
import { sessionMenuItems } from "./sessionMenuItems";

/**
 * The Session menu's items: which actions each role and state lists, in the
 * menu's order, and which are inert. Asserted as action ids and flags, never
 * as wording.
 */

function viewer(overrides: Partial<ViewerContext> = {}): ViewerContext {
  return {
    viewerRole: "net-control",
    isActiveNcs: true,
    stalled: false,
    rosterOrderMode: "manual",
    hasTunableConnection: true,
    hasHandoffTarget: true,
    ...overrides,
  };
}

const ids = (v: ViewerContext, transport: "live" | "catching-up" | "out-of-sync" = "live"): string[] =>
  sessionMenuItems(v, transport).map((item) => item.id);

const NCS_ITEMS = [
  "take-check-ins-on",
  "change-frequency",
  "close-net",
  "hand-off",
  "grant-role",
  "revoke-role",
  "remove-station",
  "block-station",
  "move-station",
  "reorder-by-precedence",
  "sink-worked",
  "net-note",
];

describe("sessionMenuItems (each role's items, in the menu's order)", () => {
  it("lists a Relay its stamp only", () => {
    expect(ids(viewer({ viewerRole: "relay", isActiveNcs: false }))).toEqual(["take-check-ins-on"]);
  });

  it("adds the net note for a Logger", () => {
    expect(ids(viewer({ viewerRole: "logger", isActiveNcs: false }))).toEqual(["take-check-ins-on", "net-note"]);
  });

  it("lists the active NCS and an active Owner every session action, never a roster-row action but Move station…", () => {
    expect(ids(viewer())).toEqual(NCS_ITEMS);
    expect(ids(viewer({ viewerRole: "owner" }))).toEqual(NCS_ITEMS);
  });

  it("leaves Hand off NCS… off a non-active NCS's menu", () => {
    expect(ids(viewer({ isActiveNcs: false }))).toEqual(NCS_ITEMS.filter((id) => id !== "hand-off"));
  });

  it("lists nothing for a viewer with no staff role", () => {
    expect(ids(viewer({ viewerRole: "participant", isActiveNcs: false }))).toEqual([]);
    expect(ids(viewer({ viewerRole: null, isActiveNcs: false }))).toEqual([]);
  });

  it("while stalled lists Take control and only what the server takes while stalled", () => {
    expect(ids(viewer({ stalled: true }))).toEqual(["take-control", "close-net", "grant-role", "revoke-role"]);
    expect(ids(viewer({ viewerRole: "logger", isActiveNcs: false, stalled: true }))).toEqual(["take-control"]);
    expect(ids(viewer({ viewerRole: "relay", isActiveNcs: false, stalled: true }))).toEqual([]);
  });

  it("shows Sink worked stations as a checkbox whose state is the folded mode, starting the action that flips it", () => {
    const sink = (mode: "manual" | "worked-sink") =>
      sessionMenuItems(viewer({ rosterOrderMode: mode }), "live").find((item) => item.kind === "checkbox");
    expect(sink("manual")).toMatchObject({ id: "sink-worked", checked: false });
    expect(sink("worked-sink")).toMatchObject({ id: "show-call-order", checked: true });
    const sinkPosition = (mode: "manual" | "worked-sink") =>
      ids(viewer({ rosterOrderMode: mode })).findIndex((id) => id === "sink-worked" || id === "show-call-order");
    expect(sinkPosition("worked-sink")).toBe(sinkPosition("manual"));
  });

  it("keeps a write listed but inert while the console is not live, the stamp still usable", () => {
    for (const transport of ["catching-up", "out-of-sync"] as const) {
      const items = sessionMenuItems(viewer(), transport);
      expect(items.map((item) => item.id)).toEqual(NCS_ITEMS);
      expect(items.filter((item) => !item.disabled).map((item) => item.id)).toEqual(["take-check-ins-on"]);
    }
    expect(sessionMenuItems(viewer(), "live").every((item) => !item.disabled)).toBe(true);
  });
});
