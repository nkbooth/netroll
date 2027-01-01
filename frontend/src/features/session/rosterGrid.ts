// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// The console roster grid's arithmetic, kept pure so every key and focus rule
// is testable without a DOM.

import type { DisplayRosterEntry } from "./sessionStore";

/** The console grid's eight columns, in order. */
export const GRID_COLUMNS = [
  "position",
  "station",
  "source",
  "via",
  "report",
  "precedence",
  "state",
  "heard",
] as const;

/** The column focus enters the grid on: the callsign. */
export const STATION_COLUMN = 1;

/** The worked group's disclosure row, a row of its own in the grid. */
export const DISCLOSURE_ROW = "\u0000worked-group";

/** Where the grid's roving focus sits: a row by key and a column by index. */
export interface GridCursor {
  readonly key: string;
  readonly column: number;
}

/** One state per row, in the order the State column shows them. */
export type RowState = "pending" | "editing" | "no-answer" | "worked" | "none";

/** The roster heading's counts. */
export interface RosterCounts {
  readonly stations: number;
  readonly worked: number;
  readonly noAnswer: number;
}

/** The cursor after a grid key, or `null` when the key does nothing there. */
export function cursorAfterKey(
  rows: readonly string[],
  cursor: GridCursor,
  key: string,
  ctrl: boolean,
): GridCursor | null {
  const at = rows.indexOf(cursor.key);
  if (at < 0) {
    return null;
  }
  // The disclosure row is one cell wide; the column it keeps is the one the
  // next station row lands on.
  const lastColumn = cursor.key === DISCLOSURE_ROW ? cursor.column : GRID_COLUMNS.length - 1;
  const firstColumn = cursor.key === DISCLOSURE_ROW ? cursor.column : 0;
  const toRow = (index: number): GridCursor | null =>
    index === at || index < 0 || index >= rows.length ? null : { key: rows[index], column: cursor.column };
  const toColumn = (column: number): GridCursor | null =>
    column === cursor.column || column < firstColumn || column > lastColumn ? null : { key: cursor.key, column };
  if (ctrl) {
    return key === "Home" ? toRow(0) : key === "End" ? toRow(rows.length - 1) : null;
  }
  switch (key) {
    case "ArrowDown":
      return toRow(at + 1);
    case "ArrowUp":
      return toRow(at - 1);
    case "ArrowRight":
      return toColumn(cursor.column + 1);
    case "ArrowLeft":
      return toColumn(cursor.column - 1);
    case "Home":
      return toColumn(firstColumn);
    case "End":
      return toColumn(lastColumn);
    default:
      return null;
  }
}

/** The current row by key: kept, followed through an echo, else beside where it was. */
export function resolveCurrentRow(
  key: string | null,
  rows: readonly string[],
  previous: readonly string[],
  echoed: ReadonlyMap<string, string>,
): string | null {
  if (rows.length === 0) {
    return null;
  }
  if (key === null) {
    return rows[0];
  }
  if (rows.includes(key)) {
    return key;
  }
  const real = echoed.get(key);
  if (real !== undefined && rows.includes(real)) {
    return real;
  }
  return rowBeside(key, rows, previous) ?? rows[0];
}

/** The row next to where `key` stood in `order`: the next still drawn, else the previous. */
export function rowBeside(key: string, rows: readonly string[], order: readonly string[]): string | null {
  const at = order.indexOf(key);
  if (at < 0) {
    return null;
  }
  const after = order.slice(at + 1).find((candidate) => rows.includes(candidate));
  const before = order
    .slice(0, at)
    .reverse()
    .find((candidate) => rows.includes(candidate));
  return after ?? before ?? null;
}

/** `aria-rowcount`: the header row, the waiting rows, the disclosure row and every worked row. */
export function gridRowCount(waiting: number, worked: number): number {
  return 1 + waiting + (worked > 0 ? 1 + worked : 0);
}

/** The one state a row's State cell shows. */
export function rowState(entry: Pick<DisplayRosterEntry, "optimistic" | "lockedBy" | "outcome">): RowState {
  if (entry.optimistic) {
    return "pending";
  }
  if (entry.lockedBy !== null) {
    return "editing";
  }
  if (entry.outcome?.kind === "no-answer") {
    return "no-answer";
  }
  return entry.outcome?.kind === "worked" ? "worked" : "none";
}

/** The heading's station, worked and no-answer counts over the whole roster. */
export function rosterCounts(entries: readonly Pick<DisplayRosterEntry, "outcome">[]): RosterCounts {
  return {
    stations: entries.length,
    worked: entries.filter((entry) => entry.outcome?.kind === "worked").length,
    noAnswer: entries.filter((entry) => entry.outcome?.kind === "no-answer").length,
  };
}
