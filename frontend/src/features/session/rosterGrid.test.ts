// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import {
  DISCLOSURE_ROW,
  GRID_COLUMNS,
  STATION_COLUMN,
  cursorAfterKey,
  gridRowCount,
  resolveCurrentRow,
  rosterCounts,
  rowState,
} from "./rosterGrid";

const rows = ["a", "b", "c"];
const LAST = GRID_COLUMNS.length - 1;

describe("cursorAfterKey", () => {
  it("moves up and down a row, keeping the column", () => {
    expect(cursorAfterKey(rows, { key: "b", column: 4 }, "ArrowDown", false)).toEqual({ key: "c", column: 4 });
    expect(cursorAfterKey(rows, { key: "b", column: 4 }, "ArrowUp", false)).toEqual({ key: "a", column: 4 });
  });

  it("moves left and right a cell within the row", () => {
    expect(cursorAfterKey(rows, { key: "b", column: 4 }, "ArrowRight", false)).toEqual({ key: "b", column: 5 });
    expect(cursorAfterKey(rows, { key: "b", column: 4 }, "ArrowLeft", false)).toEqual({ key: "b", column: 3 });
  });

  it("goes to the first and last cell of the row on Home and End", () => {
    expect(cursorAfterKey(rows, { key: "b", column: 4 }, "Home", false)).toEqual({ key: "b", column: 0 });
    expect(cursorAfterKey(rows, { key: "b", column: 4 }, "End", false)).toEqual({ key: "b", column: LAST });
  });

  it("goes to the first and last row's same column on Ctrl+Home and Ctrl+End", () => {
    expect(cursorAfterKey(rows, { key: "b", column: 4 }, "Home", true)).toEqual({ key: "a", column: 4 });
    expect(cursorAfterKey(rows, { key: "b", column: 4 }, "End", true)).toEqual({ key: "c", column: 4 });
  });

  it("does nothing at an edge", () => {
    expect(cursorAfterKey(rows, { key: "a", column: 1 }, "ArrowUp", false)).toBeNull();
    expect(cursorAfterKey(rows, { key: "c", column: 1 }, "ArrowDown", false)).toBeNull();
    expect(cursorAfterKey(rows, { key: "b", column: 0 }, "ArrowLeft", false)).toBeNull();
    expect(cursorAfterKey(rows, { key: "b", column: LAST }, "ArrowRight", false)).toBeNull();
    expect(cursorAfterKey(rows, { key: "b", column: 0 }, "Home", false)).toBeNull();
    expect(cursorAfterKey(rows, { key: "b", column: LAST }, "End", false)).toBeNull();
    expect(cursorAfterKey(rows, { key: "a", column: 2 }, "Home", true)).toBeNull();
    expect(cursorAfterKey(rows, { key: "c", column: 2 }, "End", true)).toBeNull();
  });

  it("leaves every other key unhandled, and Ctrl only pairs with Home and End", () => {
    for (const key of ["j", "k", "f", "w", "Enter", "PageDown"]) {
      expect(cursorAfterKey(rows, { key: "b", column: 1 }, key, false)).toBeNull();
    }
    expect(cursorAfterKey(rows, { key: "b", column: 1 }, "ArrowDown", true)).toBeNull();
  });

  it("crosses the disclosure row with ↑ ↓, which holds one cell", () => {
    const withGroup = ["a", DISCLOSURE_ROW, "w1"];
    const onGroup = cursorAfterKey(withGroup, { key: "a", column: 5 }, "ArrowDown", false);
    expect(onGroup).toEqual({ key: DISCLOSURE_ROW, column: 5 });
    expect(cursorAfterKey(withGroup, { key: DISCLOSURE_ROW, column: 5 }, "ArrowDown", false)).toEqual({
      key: "w1",
      column: 5,
    });
    for (const key of ["ArrowLeft", "ArrowRight", "Home", "End"]) {
      expect(cursorAfterKey(withGroup, { key: DISCLOSURE_ROW, column: 5 }, key, false)).toBeNull();
    }
    expect(cursorAfterKey(withGroup, { key: "a", column: 5 }, "End", true)).toEqual({ key: "w1", column: 5 });
    expect(cursorAfterKey(["a", DISCLOSURE_ROW], { key: "a", column: 5 }, "End", true)).toEqual({
      key: DISCLOSURE_ROW,
      column: 5,
    });
  });

  it("enters on the Station column", () => {
    expect(GRID_COLUMNS[STATION_COLUMN]).toBe("station");
    expect(GRID_COLUMNS).toHaveLength(8);
  });
});

describe("resolveCurrentRow", () => {
  const none = new Map<string, string>();

  it("keeps the current row by key wherever it moved", () => {
    expect(resolveCurrentRow("b", ["x", "a", "b", "c"], rows, none)).toBe("b");
  });

  it("starts on the first row when nothing is current", () => {
    expect(resolveCurrentRow(null, rows, [], none)).toBe("a");
  });

  it("follows a pending row's key to its real id on echo", () => {
    expect(resolveCurrentRow("client-1", ["a", "real-1"], ["a", "client-1"], new Map([["client-1", "real-1"]]))).toBe(
      "real-1",
    );
  });

  it("moves to the next row still drawn when the current row leaves", () => {
    expect(resolveCurrentRow("b", ["a", "c"], rows, none)).toBe("c");
  });

  it("moves to the previous row when the current row was the last", () => {
    expect(resolveCurrentRow("c", ["a", "b"], rows, none)).toBe("b");
  });

  it("skips rows that left with it", () => {
    expect(resolveCurrentRow("b", ["a"], rows, none)).toBe("a");
  });

  it("has no current row in an empty roster", () => {
    expect(resolveCurrentRow("b", [], rows, none)).toBeNull();
  });
});

describe("gridRowCount", () => {
  it("counts the header, the waiting rows, the disclosure row and every worked row", () => {
    expect(gridRowCount(3, 2)).toBe(1 + 3 + 1 + 2);
  });

  it("has no disclosure row without worked rows", () => {
    expect(gridRowCount(3, 0)).toBe(4);
    expect(gridRowCount(0, 0)).toBe(1);
  });
});

describe("rowState", () => {
  const plain = { optimistic: false, lockedBy: null, outcome: null };

  it("is empty for a confirmed row with no outcome", () => {
    expect(rowState(plain)).toBe("none");
  });

  it("shows worked and no answer from this round's outcome", () => {
    expect(rowState({ ...plain, outcome: { kind: "worked" } })).toBe("worked");
    expect(rowState({ ...plain, outcome: { kind: "no-answer", attempts: 1 } })).toBe("no-answer");
  });

  it("puts editing over an outcome, and pending over everything", () => {
    expect(rowState({ ...plain, lockedBy: "KC1ABC", outcome: { kind: "worked" } })).toBe("editing");
    expect(rowState({ ...plain, optimistic: true, lockedBy: "KC1ABC" })).toBe("pending");
  });
});

describe("rosterCounts", () => {
  it("counts every station, and this round's worked and no-answer outcomes", () => {
    expect(
      rosterCounts([
        { outcome: { kind: "worked" } },
        { outcome: { kind: "worked" } },
        { outcome: { kind: "no-answer", attempts: 2 } },
        { outcome: null },
      ]),
    ).toEqual({ stations: 4, worked: 2, noAnswer: 1 });
  });
});
