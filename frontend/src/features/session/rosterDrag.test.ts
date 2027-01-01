// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import { EDGE_SPEED_PX, EDGE_ZONE_PX, dropSlot, edgeScrollVelocity } from "./rosterDrag";

// Rows 40px tall from y=100: A 100–140, B 140–180, C 180–220, D 220–260.
const box = (key: string, index: number) => ({ key, top: 100 + index * 40, bottom: 140 + index * 40 });
const [A, B, C, D] = ["A", "B", "C", "D"].map(box);

describe("dropSlot", () => {
  it("drops before the first other row whose middle is below the pointer", () => {
    // A lifted; others B, C, D. Pointer at 190 is past B's middle (160), above C's (200).
    expect(dropSlot(190, A, [B, C, D])).toEqual({ index: 1, anchor: { kind: "before", key: "C" } });
    expect(dropSlot(145, A, [B, C, D])).toEqual({ index: 0, anchor: { kind: "before", key: "B" } });
  });

  it("drops after the last row once the pointer is past its middle", () => {
    expect(dropSlot(250, A, [B, C, D])).toEqual({ index: 3, anchor: { kind: "after", key: "D" } });
  });

  it("counts the lifted row's own slot as part of the group", () => {
    // D lifted, pointer over its own source slot: the place it already has.
    expect(dropSlot(255, D, [A, B, C])).toEqual({ index: 3, anchor: { kind: "after", key: "C" } });
  });

  it("draws nothing outside the group: above its first row or below its last", () => {
    expect(dropSlot(99, A, [B, C, D])).toBeNull();
    // Below the last waiting row is the worked group's: no slot here.
    expect(dropSlot(261, A, [B, C, D])).toBeNull();
  });

  it("has no slot in a group of one", () => {
    expect(dropSlot(120, A, [])).toBeNull();
  });
});

describe("edgeScrollVelocity", () => {
  it("is still away from the edges", () => {
    expect(edgeScrollVelocity(300, 800)).toBe(0);
    expect(edgeScrollVelocity(EDGE_ZONE_PX, 800)).toBe(0);
  });

  it("scrolls up near the top and down near the bottom, faster nearer the edge", () => {
    expect(edgeScrollVelocity(24, 800)).toBeLessThan(0);
    expect(edgeScrollVelocity(0, 800)).toBe(-EDGE_SPEED_PX);
    expect(Math.abs(edgeScrollVelocity(10, 800))).toBeGreaterThan(Math.abs(edgeScrollVelocity(30, 800)));
    expect(edgeScrollVelocity(790, 800)).toBeGreaterThan(0);
    expect(edgeScrollVelocity(800, 800)).toBe(EDGE_SPEED_PX);
  });
});
