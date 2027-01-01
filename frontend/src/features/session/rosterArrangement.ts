// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// The roster arrangement's arithmetic: a move is a station and an anchor,
// resolved against the base order only when the PUT is built.

import type { RosterEntry } from "./sessionReducer";
import type { RosterOrderMode, SessionLifecycle } from "./sessionWire";
import { rosterView } from "./sessionStore";

/** Where a moved station goes, relative to its own group. */
export type MoveAnchor =
  | { readonly kind: "top" }
  | { readonly kind: "bottom" }
  | { readonly kind: "before" | "after"; readonly key: string };

/** One station's move: the station and its anchor. */
export interface MoveIntent {
  readonly key: string;
  readonly anchor: MoveAnchor;
}

/** The groups as the console shows them: the working station and pending rows are in neither. */
export interface RosterGroups {
  readonly waiting: readonly string[];
  readonly worked: readonly string[];
  /** Worked-sink applies, so the roster shows two groups. */
  readonly sinking: boolean;
}

/** Which group a station is in. */
export type GroupName = "waiting" | "worked";

/** One place up or down: the anchor that does it, or the edge that stops it. */
export type StepTarget =
  | { readonly kind: "anchor"; readonly anchor: MoveAnchor }
  | { readonly kind: "edge"; readonly edge: "first" | "last"; readonly group: GroupName };

/** The shown groups of a base order. */
export function groupsOf(
  roster: readonly Pick<RosterEntry, "checkInId" | "outcome">[],
  workingCheckInId: string | null,
  mode: RosterOrderMode,
  lifecycle: SessionLifecycle,
): RosterGroups {
  const view = rosterView(
    roster.map((entry) => ({ key: entry.checkInId, outcome: entry.outcome })),
    workingCheckInId,
    mode,
    lifecycle,
  );
  const keys = (entries: readonly { readonly key: string }[]): readonly string[] =>
    entries.map((entry) => entry.key).filter((key) => key !== workingCheckInId);
  return {
    waiting: keys(view.waiting),
    worked: keys(view.worked),
    sinking: lifecycle === "live" && mode === "worked-sink",
  };
}

function groupNameOf(key: string, groups: RosterGroups): GroupName | null {
  if (groups.waiting.includes(key)) {
    return "waiting";
  }
  return groups.worked.includes(key) ? "worked" : null;
}

// `null` when the anchor is not one of the group's other stations.
function targetIndex(others: readonly string[], anchor: MoveAnchor): number | null {
  switch (anchor.kind) {
    case "top":
      return 0;
    case "bottom":
      return others.length;
    case "before":
    case "after": {
      const at = others.indexOf(anchor.key);
      if (at < 0) {
        return null;
      }
      return anchor.kind === "before" ? at : at + 1;
    }
  }
}

// The station's group as shown without it, and where the anchor puts it there.
function placement(
  order: readonly string[],
  intent: MoveIntent,
  groups: RosterGroups,
): { readonly others: readonly string[]; readonly at: number } | null {
  const group = groupNameOf(intent.key, groups);
  if (group === null || !order.includes(intent.key)) {
    return null;
  }
  const members = groups[group];
  const others = order.filter((key) => key !== intent.key && members.includes(key));
  const at = targetIndex(others, intent.anchor);
  return at === null ? null : { others, at };
}

function applyIntent(order: readonly string[], intent: MoveIntent, groups: RosterGroups): readonly string[] {
  const placed = placement(order, intent, groups);
  if (placed === null) {
    return order;
  }
  const { others, at } = placed;
  const without = order.filter((key) => key !== intent.key);
  // Before the station shown under it; when it ends its group, after the one
  // above. Every other pair keeps its relative order, the working station too.
  const under = others[at];
  if (under !== undefined) {
    const index = without.indexOf(under);
    return [...without.slice(0, index), intent.key, ...without.slice(index)];
  }
  const above = others[at - 1];
  if (above === undefined) {
    return order;
  }
  const index = without.indexOf(above) + 1;
  return [...without.slice(0, index), intent.key, ...without.slice(index)];
}

/** The base order with every resolvable intent applied, in order. */
export function resolveOrder(
  base: readonly string[],
  intents: readonly MoveIntent[],
  groups: RosterGroups,
): readonly string[] {
  return intents.reduce<readonly string[]>((order, intent) => applyIntent(order, intent, groups), base);
}

/** The intents that no longer resolve: the station or its anchor left, or changed group. */
export function droppedIntents(
  base: readonly string[],
  intents: readonly MoveIntent[],
  groups: RosterGroups,
): readonly MoveIntent[] {
  return intents.filter((intent) => placement(base, intent, groups) === null);
}

/** The anchor for one place up or down within the station's group, or the edge. */
export function stepTarget(key: string, direction: "up" | "down", groups: RosterGroups): StepTarget | null {
  const group = groupNameOf(key, groups);
  if (group === null) {
    return null;
  }
  const members = groups[group];
  const at = members.indexOf(key);
  if (direction === "down") {
    const below = members[at + 1];
    return below === undefined
      ? { kind: "edge", edge: "last", group }
      : { kind: "anchor", anchor: { kind: "after", key: below } };
  }
  const above = members[at - 1];
  return above === undefined
    ? { kind: "edge", edge: "first", group }
    : { kind: "anchor", anchor: { kind: "before", key: above } };
}

/** Where a move leaves the station in its group, as channel 1 says it. */
export type Landing =
  | { readonly kind: "top" }
  | { readonly kind: "end" }
  | { readonly kind: "above"; readonly key: string };

/**
 * Where an intent lands the station, and whether its group's order changes;
 * `null` when the intent does not resolve.
 */
export function landingOf(
  intent: MoveIntent,
  groups: RosterGroups,
): { readonly landing: Landing; readonly moved: boolean } | null {
  const group = groupNameOf(intent.key, groups);
  if (group === null) {
    return null;
  }
  const placed = placement(groups[group], intent, groups);
  if (placed === null) {
    return null;
  }
  const { others, at } = placed;
  const moved = groups[group].indexOf(intent.key) !== at;
  const under = others[at];
  if (at === 0) {
    return { landing: { kind: "top" }, moved };
  }
  return { landing: under === undefined ? { kind: "end" } : { kind: "above", key: under }, moved };
}
