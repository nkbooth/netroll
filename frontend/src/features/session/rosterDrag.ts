// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// A roster drag's geometry, kept pure: where a pointer drops a lifted row
// within its group, and how fast the page scrolls near the viewport's edges.

import type { MoveAnchor } from "./rosterArrangement";

/** One drawn row's vertical extent, in viewport pixels. */
export interface RowBox {
  readonly key: string;
  readonly top: number;
  readonly bottom: number;
}

/** Where a drop lands among the group's other rows: the slot index and the move it makes. */
export interface DropSlot {
  readonly index: number;
  readonly anchor: MoveAnchor;
}

/** Within this many pixels of the viewport's top or bottom edge, a lifted row scrolls the page. */
export const EDGE_ZONE_PX = 48;

/** The fastest edge scroll, in pixels per animation frame, right at the edge. */
export const EDGE_SPEED_PX = 20;

/**
 * The slot a pointer at `y` drops the lifted row into among its group's other
 * rows (in shown order), or `null` when the pointer is outside the group.
 */
export function dropSlot(y: number, lifted: RowBox, others: readonly RowBox[]): DropSlot | null {
  if (others.length === 0) {
    return null;
  }
  const top = Math.min(lifted.top, ...others.map((row) => row.top));
  const bottom = Math.max(lifted.bottom, ...others.map((row) => row.bottom));
  if (y < top || y > bottom) {
    return null;
  }
  const index = others.filter((row) => (row.top + row.bottom) / 2 < y).length;
  const under = others[index];
  return under === undefined
    ? { index, anchor: { kind: "after", key: others[others.length - 1].key } }
    : { index, anchor: { kind: "before", key: under.key } };
}

/** Pixels per frame to scroll: negative near the top edge, positive near the bottom, else 0. */
export function edgeScrollVelocity(y: number, viewportHeight: number): number {
  const fromTop = y;
  const fromBottom = viewportHeight - y;
  if (fromTop < EDGE_ZONE_PX) {
    return -EDGE_SPEED_PX * (1 - Math.max(0, fromTop) / EDGE_ZONE_PX);
  }
  if (fromBottom < EDGE_ZONE_PX) {
    return EDGE_SPEED_PX * (1 - Math.max(0, fromBottom) / EDGE_ZONE_PX);
  }
  return 0;
}
