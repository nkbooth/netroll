// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { createRef } from "react";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ARRANGED_NOTE_ARRANGER, ARRANGED_NOTE_OBSERVER, RosterGrid } from "./RosterGrid";
import type { RosterGridHandle, RosterGridProps } from "./RosterGrid";
import { DISCLOSURE_ROW, GRID_COLUMNS, STATION_COLUMN } from "./rosterGrid";
import type { DisplayRosterEntry } from "./sessionStore";
import { expectNoAxeViolations } from "../../test/axe";

function entry(key: string, callsign: string, overrides: Partial<DisplayRosterEntry> = {}): DisplayRosterEntry {
  return {
    key,
    callsign,
    optimistic: false,
    addedAt: "2026-07-16T00:00:00Z",
    addedBy: null,
    source: "staff",
    signalReport: null,
    staying: "in-and-out",
    name: null,
    location: null,
    grid: null,
    precedence: "routine",
    traffic: null,
    notes: null,
    publicNote: null,
    via: null,
    viaLabel: null,
    relayedBy: null,
    working: false,
    outcome: null,
    version: 1,
    corrections: [],
    lockedBy: null,
    ...overrides,
  };
}

const A = entry("a", "W1AW");
const B = entry("b", "N1CCK");
const C = entry("c", "K2ABC");
const W1 = entry("w1", "VE3MMQ", { outcome: { kind: "worked" } });
const W2 = entry("w2", "KD9XYZ", { outcome: { kind: "worked" } });

type Overrides = Partial<Omit<RosterGridProps, "ref">>;

function props(overrides: Overrides = {}): Omit<RosterGridProps, "ref"> {
  const waiting = overrides.waiting ?? [A, B, C];
  const worked = overrides.worked ?? [];
  return {
    waiting,
    worked,
    placeOrder: [...waiting, ...worked].map((row) => row.key),
    echoed: new Map(),
    nextKey: null,
    stationCount: waiting.length + worked.length,
    workedCount: worked.length,
    noAnswerCount: 0,
    elapsed: "00:41:12",
    canOpen: true,
    canSetWorking: true,
    onOpen: vi.fn(),
    onSetWorking: vi.fn(),
    onRefused: vi.fn(),
    onEmpty: vi.fn(),
    now: new Date("2026-07-16T00:10:00Z"),
    canArrange: false,
    arrangeRefusal: null,
    arranged: false,
    viewerArranges: false,
    onStep: vi.fn(),
    onDrop: vi.fn(),
    onOpenMove: vi.fn(),
    ...overrides,
  };
}

function renderGrid(overrides: Overrides = {}) {
  const handle = createRef<RosterGridHandle>();
  const initial = props(overrides);
  const view = render(
    <>
      <button type="button">before</button>
      <RosterGrid {...initial} ref={handle} />
    </>,
  );
  const rerender = (next: Overrides): void =>
    view.rerender(
      <>
        <button type="button">before</button>
        <RosterGrid {...props({ ...initial, ...next, placeOrder: next.placeOrder ?? props(next).placeOrder })} ref={handle} />
      </>,
    );
  return { handle, rerender, props: initial };
}

const grid = (): HTMLElement => screen.getByRole("grid");
function cell(key: string, column: number = STATION_COLUMN): HTMLElement {
  const found = grid().querySelector<HTMLElement>(`[data-grid-row="${key}"][data-grid-column="${column}"]`);
  if (found === null) {
    throw new Error(`no cell ${key}/${column}`);
  }
  return found;
}
const rowOf = (key: string): HTMLElement => cell(key).closest("[role='row']") as HTMLElement;
const disclosure = (): HTMLElement => within(grid()).getByRole("button", { expanded: false });

describe("RosterGrid structure", () => {
  it("is a grid named by the roster heading, with eight column heads and eight cells per row", () => {
    renderGrid();
    const heading = screen.getByRole("heading", { level: 2 });
    expect(grid()).toHaveAttribute("aria-labelledby", heading.id);
    expect(within(grid()).getAllByRole("columnheader")).toHaveLength(GRID_COLUMNS.length);
    for (const key of ["a", "b", "c"]) {
      expect(within(rowOf(key)).getAllByRole("gridcell")).toHaveLength(GRID_COLUMNS.length);
    }
  });

  it("counts every row it can show in aria-rowcount, collapsed worked rows included", () => {
    renderGrid({ worked: [W1, W2] });
    expect(grid()).toHaveAttribute("aria-rowcount", String(1 + 3 + 1 + 2));
    const indices = within(grid())
      .getAllByRole("row")
      .map((row) => Number(row.getAttribute("aria-rowindex")));
    expect(indices).toEqual([1, 2, 3, 4, 5]);
  });

  it("draws a who-line whose name and location read the same without keying them as one", () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      renderGrid({ waiting: [entry("a", "W1AW", { name: "Boston", location: "Boston" })] });
      const parts = cell("a").querySelectorAll(".roster-grid-who > span");
      expect([...parts].filter((part) => part.textContent?.includes("Boston"))).toHaveLength(2);
      expect(errors.mock.calls.some((call) => String(call[0]).includes("same key"))).toBe(false);
    } finally {
      errors.mockRestore();
    }
  });

  it("has exactly one tab stop, and Tab lands on the first row's Station cell", async () => {
    const user = userEvent.setup();
    renderGrid();
    expect(grid().querySelectorAll("[tabindex='0']")).toHaveLength(1);
    screen.getByRole("button", { name: "before" }).focus();
    await user.tab();
    expect(document.activeElement).toBe(cell("a"));
  });

  it("puts the heading's counts and clock in the heading", () => {
    renderGrid({ stationCount: 20, workedCount: 6, noAnswerCount: 1 });
    const heading = screen.getByRole("heading", { level: 2 });
    expect(heading.textContent).toMatch(/\b20\b/);
    expect(heading.textContent).toMatch(/\b6\b/);
    expect(heading.textContent).toMatch(/\b1\b/);
    expect(heading.textContent).toContain("00:41:12");
  });

  it("exposes each row's state on the row, and no row is dimmed by opacity", () => {
    renderGrid({
      waiting: [
        entry("p1", "KA1PND", { optimistic: true }),
        entry("l1", "KB1LCK", { lockedBy: "KC1ABC" }),
        entry("n1", "KC1NOA", { outcome: { kind: "no-answer", attempts: 1 } }),
        A,
      ],
      worked: [W1],
    });
    expect(rowOf("p1")).toHaveAttribute("data-state", "pending");
    expect(rowOf("l1")).toHaveAttribute("data-state", "editing");
    expect(rowOf("n1")).toHaveAttribute("data-state", "no-answer");
    expect(rowOf("a")).toHaveAttribute("data-state", "none");
    for (const key of ["p1", "l1", "n1", "a"]) {
      expect(rowOf(key).style.opacity).toBe("");
    }
  });

  it("names the way in, or says none was recorded", () => {
    renderGrid({ waiting: [entry("v1", "W1AW", { viaLabel: "20m SSB" }), B] });
    expect(cell("v1", 3)).toHaveTextContent("20m SSB");
    expect(cell("b", 3)).not.toHaveTextContent("20m SSB");
    expect(cell("b", 3).textContent?.trim()).not.toBe("");
  });

  it("passes axe with a pending, a locked and an expanded worked row", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <RosterGrid
        {...props({
          waiting: [entry("p1", "KA1PND", { optimistic: true }), entry("l1", "KB1LCK", { lockedBy: "KC1ABC" }), A],
          worked: [W1],
        })}
      />,
    );
    await user.click(disclosure());
    await expectNoAxeViolations(container);
  });
});

describe("RosterGrid keys", () => {
  it("moves between rows keeping the column, and between cells in a row", async () => {
    const user = userEvent.setup();
    renderGrid();
    cell("a", 4).focus();
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(cell("b", 4));
    await user.keyboard("{ArrowRight}");
    expect(document.activeElement).toBe(cell("b", 5));
    await user.keyboard("{Home}");
    expect(document.activeElement).toBe(cell("b", 0));
    await user.keyboard("{End}");
    expect(document.activeElement).toBe(cell("b", GRID_COLUMNS.length - 1));
    await user.keyboard("{ArrowUp}{ArrowLeft}");
    expect(document.activeElement).toBe(cell("a", GRID_COLUMNS.length - 2));
    expect(grid().querySelectorAll("[tabindex='0']")).toHaveLength(1);
    expect(cell("a", GRID_COLUMNS.length - 2)).toHaveAttribute("tabindex", "0");
  });

  it("jumps to the first and last row's same column on Ctrl+Home and Ctrl+End", async () => {
    const user = userEvent.setup();
    renderGrid();
    cell("b", 3).focus();
    await user.keyboard("{Control>}{End}{/Control}");
    expect(document.activeElement).toBe(cell("c", 3));
    await user.keyboard("{Control>}{Home}{/Control}");
    expect(document.activeElement).toBe(cell("a", 3));
  });

  it("does nothing and prevents nothing at an edge", () => {
    renderGrid();
    cell("a").focus();
    expect(fireEvent.keyDown(cell("a"), { key: "ArrowUp" })).toBe(true);
    expect(document.activeElement).toBe(cell("a"));
  });

  it("leaves Alt+↑ and Alt+↓ unhandled and unprevented for a viewer who cannot arrange", () => {
    renderGrid();
    cell("b").focus();
    expect(fireEvent.keyDown(cell("b"), { key: "ArrowDown", altKey: true })).toBe(true);
    expect(fireEvent.keyDown(cell("b"), { key: "ArrowUp", altKey: true })).toBe(true);
    expect(document.activeElement).toBe(cell("b"));
  });

  it("binds no j, k or f: no move, no request, nothing prevented", () => {
    const { props: given } = renderGrid();
    cell("b").focus();
    for (const key of ["j", "k", "f"]) {
      expect(fireEvent.keyDown(cell("b"), { key })).toBe(true);
    }
    expect(document.activeElement).toBe(cell("b"));
    expect(given.onOpen).not.toHaveBeenCalled();
    expect(given.onSetWorking).not.toHaveBeenCalled();
  });

  it("opens the detail modal on Enter from any cell of a row, once for a held key", () => {
    const { props: given } = renderGrid();
    cell("b", 5).focus();
    expect(fireEvent.keyDown(cell("b", 5), { key: "Enter" })).toBe(false);
    fireEvent.keyDown(cell("b", 5), { key: "Enter", repeat: true });
    expect(given.onOpen).toHaveBeenCalledTimes(1);
    expect(given.onOpen).toHaveBeenCalledWith("b");
  });

  it("opens the modal from the callsign by click, the same action as Enter", async () => {
    const user = userEvent.setup();
    const { props: given } = renderGrid();
    await user.click(within(cell("c")).getByRole("button"));
    expect(given.onOpen).toHaveBeenCalledWith("c");
    expect(given.onOpen).toHaveBeenCalledTimes(1);
    await user.keyboard("{Enter}");
    expect(given.onOpen).toHaveBeenCalledTimes(2);
  });

  it("gives a Relay no modal: no callsign button, and Enter does nothing", () => {
    const { props: given } = renderGrid({ canOpen: false, canSetWorking: false });
    expect(within(cell("b")).queryByRole("button")).toBeNull();
    cell("b").focus();
    expect(fireEvent.keyDown(cell("b"), { key: "Enter" })).toBe(true);
    expect(given.onOpen).not.toHaveBeenCalled();
  });

  it("sets the current row's station working on w, W included, once for a held key", () => {
    const { props: given } = renderGrid();
    cell("b", 2).focus();
    fireEvent.keyDown(cell("b", 2), { key: "w" });
    fireEvent.keyDown(cell("b", 2), { key: "w", repeat: true });
    expect(given.onSetWorking).toHaveBeenCalledTimes(1);
    expect(given.onSetWorking).toHaveBeenCalledWith("b");
    fireEvent.keyDown(cell("b", 2), { key: "W" });
    expect(given.onSetWorking).toHaveBeenCalledTimes(2);
  });

  it("ignores w with Ctrl, Alt or Meta, on a pending row, and for a viewer who cannot set working", () => {
    const { props: given, rerender } = renderGrid({ waiting: [A, entry("p1", "KA1PND", { optimistic: true })] });
    cell("a").focus();
    for (const modifier of ["ctrlKey", "altKey", "metaKey"] as const) {
      expect(fireEvent.keyDown(cell("a"), { key: "w", [modifier]: true })).toBe(true);
    }
    cell("p1").focus();
    fireEvent.keyDown(cell("p1"), { key: "w" });
    fireEvent.keyDown(cell("p1"), { key: "Enter" });
    expect(given.onSetWorking).not.toHaveBeenCalled();
    expect(given.onOpen).not.toHaveBeenCalled();

    rerender({ canSetWorking: false });
    cell("a").focus();
    expect(fireEvent.keyDown(cell("a"), { key: "w" })).toBe(true);
    expect(given.onSetWorking).not.toHaveBeenCalled();
  });

  it("says who holds a soft-locked row and does nothing else on w, Enter or a click", async () => {
    const user = userEvent.setup();
    const { props: given } = renderGrid({ waiting: [A, entry("l1", "KB1LCK", { lockedBy: "KC1ABC" })] });
    cell("l1").focus();
    fireEvent.keyDown(cell("l1"), { key: "w" });
    fireEvent.keyDown(cell("l1"), { key: "Enter" });
    await user.click(within(cell("l1")).getByRole("button"));
    expect(given.onSetWorking).not.toHaveBeenCalled();
    expect(given.onOpen).not.toHaveBeenCalled();
    expect(given.onRefused).toHaveBeenCalledTimes(3);
    const said = vi.mocked(given.onRefused).mock.calls[0]?.[0] ?? "";
    expect(said).toContain("KC1ABC");
    expect(said).toContain("KB1LCK");
  });
});

describe("RosterGrid worked group", () => {
  it("holds a disclosure row of one spanning cell, with the worked rows unmounted while collapsed", () => {
    renderGrid({ worked: [W1, W2] });
    const row = disclosure().closest("[role='row']") as HTMLElement;
    const cells = within(row).getAllByRole("gridcell");
    expect(cells).toHaveLength(1);
    expect(cells[0]).toHaveAttribute("colspan", String(GRID_COLUMNS.length));
    expect(grid().querySelector("[data-grid-row='w1']")).toBeNull();
  });

  it("toggles with Enter and Space on the disclosure, issuing nothing", async () => {
    const user = userEvent.setup();
    const { props: given } = renderGrid({ worked: [W1] });
    disclosure().focus();
    await user.keyboard("{Enter}");
    expect(cell("w1")).toBeInTheDocument();
    await user.keyboard(" ");
    expect(grid().querySelector("[data-grid-row='w1']")).toBeNull();
    expect(given.onOpen).not.toHaveBeenCalled();
  });

  it("crosses the disclosure row with ↑ ↓, and Ctrl+End reaches it collapsed or the last worked row expanded", async () => {
    const user = userEvent.setup();
    renderGrid({ worked: [W1, W2] });
    cell("c", 4).focus();
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(disclosure());
    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(cell("c", 4));
    await user.keyboard("{Control>}{End}{/Control}");
    expect(document.activeElement).toBe(disclosure());

    await user.keyboard("{Enter}");
    cell("a", 4).focus();
    await user.keyboard("{Control>}{End}{/Control}");
    expect(document.activeElement).toBe(cell("w2", 4));
    await user.keyboard("{ArrowUp}{ArrowUp}");
    expect(document.activeElement?.getAttribute("aria-expanded")).toBe("true");
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(cell("w1", 4));
    await user.keyboard("{Control>}{Home}{/Control}");
    expect(document.activeElement).toBe(cell("a", 4));
  });

  it("Go to a worked station in the collapsed group expands it and focuses that row's Station cell", () => {
    const { handle } = renderGrid({ worked: [W1, W2] });
    act(() => handle.current?.focusRow("w2"));
    expect(document.activeElement).toBe(cell("w2", STATION_COLUMN));
    expect(within(grid()).getByRole("button", { expanded: true })).toBeInTheDocument();
  });
});

describe("RosterGrid focus rules", () => {
  it("keeps focus on the current row when a row is inserted above it, and ↓ goes on from there", async () => {
    const user = userEvent.setup();
    const { rerender } = renderGrid();
    cell("b", 2).focus();
    rerender({ waiting: [entry("x", "AA1NEW"), A, B, C] });
    expect(document.activeElement).toBe(cell("b", 2));
    expect(cell("b", 2)).toHaveAttribute("tabindex", "0");
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(cell("c", 2));
  });

  it("moves focus to the next row when the focused current row leaves", () => {
    const { rerender } = renderGrid();
    cell("b", 3).focus();
    rerender({ waiting: [A, C] });
    expect(document.activeElement).toBe(cell("c", 3));
  });

  it("moves focus to the previous row when the focused row was the last", () => {
    const { rerender } = renderGrid();
    cell("c").focus();
    rerender({ waiting: [A, B] });
    expect(document.activeElement).toBe(cell("b"));
  });

  it("hands focus on when the focused row was the only row", () => {
    const { rerender, props: given } = renderGrid({ waiting: [A] });
    cell("a").focus();
    rerender({ waiting: [] });
    expect(given.onEmpty).toHaveBeenCalledTimes(1);
  });

  it("does not pull focus back when the operator had already left the grid", () => {
    const { rerender, props: given } = renderGrid();
    cell("b").focus();
    screen.getByRole("button", { name: "before" }).focus();
    rerender({ waiting: [A, C] });
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "before" }));
    expect(given.onEmpty).not.toHaveBeenCalled();
  });

  it("keeps a pending current row current and focused when its key flips to the real id on echo", () => {
    const { rerender } = renderGrid({ waiting: [A, entry("client-1", "KA1PND", { optimistic: true })] });
    cell("client-1", 4).focus();
    rerender({ waiting: [A, entry("real-1", "KA1PND")], echoed: new Map([["client-1", "real-1"]]) });
    expect(document.activeElement).toBe(cell("real-1", 4));
  });

  it("keeps focus on a row that moves from the worked group back to the waiting rows", () => {
    const { rerender } = renderGrid({ worked: [W1] });
    act(() => disclosure().click());
    cell("w1", 2).focus();
    rerender({ waiting: [A, B, C, { ...W1, outcome: null }], worked: [] });
    expect(document.activeElement).toBe(cell("w1", 2));
  });

  it("keeps focus on a row that becomes soft-locked, which then refuses w and Enter", () => {
    const { rerender, props: given } = renderGrid();
    cell("b").focus();
    rerender({ waiting: [A, entry("b", "N1CCK", { lockedBy: "KC1ABC" }), C] });
    expect(document.activeElement).toBe(cell("b"));
    fireEvent.keyDown(cell("b"), { key: "w" });
    fireEvent.keyDown(cell("b"), { key: "Enter" });
    expect(given.onSetWorking).not.toHaveBeenCalled();
    expect(given.onOpen).not.toHaveBeenCalled();
    expect(given.onRefused).toHaveBeenCalledTimes(2);
  });

  it("focusCurrent returns focus to the cell it left, or beside it once that row has gone", () => {
    const { handle, rerender } = renderGrid();
    act(() => cell("b", 5).focus());
    act(() => screen.getByRole("button", { name: "before" }).focus());
    act(() => handle.current?.focusCurrent());
    expect(document.activeElement).toBe(cell("b", 5));

    screen.getByRole("button", { name: "before" }).focus();
    rerender({ waiting: [A, C] });
    act(() => handle.current?.focusCurrent());
    expect(document.activeElement).toBe(cell("c", 5));
  });

  it("focusRow does nothing for a key with no row, even one with a place in the order", () => {
    const { handle } = renderGrid({ waiting: [A, C], placeOrder: ["a", "b", "c"] });
    const before = screen.getByRole("button", { name: "before" });
    act(() => before.focus());
    act(() => handle.current?.focusRow("b"));
    expect(document.activeElement).toBe(before);
  });

  it("uses the disclosure row's key for its button so ↓ from it keeps the column", () => {
    renderGrid({ worked: [W1] });
    expect(disclosure()).toHaveAttribute("data-grid-row", DISCLOSURE_ROW);
  });
});

describe("RosterGrid arranging", () => {
  const handleOf = (key: string): HTMLElement => {
    const found = rowOf(key).querySelector<HTMLElement>("[data-move-handle]");
    if (found === null) {
      throw new Error(`no handle on ${key}`);
    }
    return found;
  };
  const handles = (): Element[] => [...grid().querySelectorAll("[data-move-handle]")];
  const lifted = (): Element | null => grid().querySelector("[data-lifted]");
  const dropLine = (): HTMLElement | null => document.querySelector<HTMLElement>("[data-drop-line]");

  /** Lays the drawn rows out 40px tall from y=100, in DOM order, as a browser would. */
  function layRowsOut(): void {
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const rows = [...document.querySelectorAll<HTMLElement>("tr[data-row-key]")];
      const index = rows.indexOf(this);
      const top = index < 0 ? 0 : 100 + index * 40;
      return { top, bottom: top + 40, left: 0, right: 800, width: 800, height: 40, x: 0, y: top } as DOMRect;
    });
  }

  afterEach(() => {
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it("puts a named handle in the # cell of every settled row, as that cell's focus target", () => {
    renderGrid({ canArrange: true, waiting: [A, entry("p1", "KA1PND", { optimistic: true }), B] });

    expect(handles()).toHaveLength(2);
    const handle = handleOf("a");
    expect(handle.tagName).toBe("BUTTON");
    expect(handle).toHaveAccessibleName("Move W1AW");
    expect(handle).toHaveAttribute("aria-keyshortcuts", "Alt+ArrowUp Alt+ArrowDown");
    const description = document.getElementById(handle.getAttribute("aria-describedby") ?? "");
    expect(description).not.toBeNull();
    expect(cell("a", 0)).toBe(handle);
    expect(cell("p1", 0).tagName).toBe("TD");
    expect(grid().querySelectorAll("[tabindex='0']")).toHaveLength(1);
  });

  it("draws no handle for a viewer who cannot arrange now", () => {
    renderGrid({ canArrange: false, arrangeRefusal: "paused" });
    expect(handles()).toHaveLength(0);
    expect(cell("a", 0).tagName).toBe("TD");
  });

  it("still enters on the Station cell, and ← from it lands on the handle", async () => {
    const user = userEvent.setup();
    renderGrid({ canArrange: true });
    screen.getByRole("button", { name: "before" }).focus();
    await user.tab();
    expect(document.activeElement).toBe(cell("a"));
    await user.keyboard("{ArrowLeft}");
    expect(document.activeElement).toBe(handleOf("a"));
  });

  it("steps the current row with Alt+↓ and Alt+↑, prevented, once for a held chord", () => {
    const onStep = vi.fn();
    renderGrid({ canArrange: true, onStep });
    cell("b", 3).focus();

    expect(fireEvent.keyDown(cell("b", 3), { key: "ArrowDown", altKey: true })).toBe(false);
    expect(fireEvent.keyDown(cell("b", 3), { key: "ArrowDown", altKey: true, repeat: true })).toBe(false);
    expect(fireEvent.keyDown(handleOf("b"), { key: "ArrowUp", altKey: true })).toBe(false);

    expect(onStep.mock.calls).toEqual([
      ["b", "down"],
      ["b", "up"],
    ]);
    expect(document.activeElement).toBe(cell("b", 3));
  });

  it("does nothing with Ctrl or Meta held as well, and prevents nothing", () => {
    const onStep = vi.fn();
    renderGrid({ canArrange: true, onStep });
    cell("b").focus();
    expect(fireEvent.keyDown(cell("b"), { key: "ArrowDown", altKey: true, ctrlKey: true })).toBe(true);
    expect(fireEvent.keyDown(cell("b"), { key: "ArrowDown", altKey: true, metaKey: true })).toBe(true);
    expect(fireEvent.keyDown(cell("b"), { key: "ArrowUp", altKey: true, shiftKey: true })).toBe(true);
    expect(onStep).not.toHaveBeenCalled();
  });

  it("refuses a chord on a pending row, saying so, and passes over the disclosure row", () => {
    const onStep = vi.fn();
    const onRefused = vi.fn();
    renderGrid({
      canArrange: true,
      onStep,
      onRefused,
      waiting: [A, entry("p1", "KA1PND", { optimistic: true })],
      worked: [W1],
    });
    cell("p1").focus();
    expect(fireEvent.keyDown(cell("p1"), { key: "ArrowUp", altKey: true })).toBe(false);
    expect(onRefused).toHaveBeenCalledTimes(1);
    expect(onRefused.mock.calls[0]?.[0]).toContain("KA1PND");

    disclosure().focus();
    expect(fireEvent.keyDown(disclosure(), { key: "ArrowUp", altKey: true })).toBe(true);
    expect(onStep).not.toHaveBeenCalled();
  });

  it("says why a chord does nothing while the net is paused, and prevents it", () => {
    const onStep = vi.fn();
    const onRefused = vi.fn();
    renderGrid({ canArrange: false, arrangeRefusal: "paused line", onStep, onRefused });
    cell("b").focus();
    expect(fireEvent.keyDown(cell("b"), { key: "ArrowDown", altKey: true })).toBe(false);
    expect(onRefused).toHaveBeenCalledWith("paused line");
    expect(onStep).not.toHaveBeenCalled();
  });

  it("opens Move station… on Enter, Space or a click on the handle, never the modal; w still sets working", async () => {
    const user = userEvent.setup();
    const onOpenMove = vi.fn();
    const onOpen = vi.fn();
    const onSetWorking = vi.fn();
    renderGrid({ canArrange: true, onOpenMove, onOpen, onSetWorking });
    handleOf("b").focus();

    await user.keyboard("{Enter}");
    await user.keyboard(" ");
    await user.click(handleOf("b"));
    await user.keyboard("w");

    expect(onOpenMove).toHaveBeenCalledTimes(3);
    expect(onOpenMove.mock.calls.map(([moved]) => (moved as DisplayRosterEntry).key)).toEqual(["b", "b", "b"]);
    expect(onOpen).not.toHaveBeenCalled();
    expect(onSetWorking).toHaveBeenCalledWith("b");
  });

  it("hands Move station… a way back to the handle, or to the row's Station cell once the handle is gone", () => {
    const onOpenMove = vi.fn();
    const { rerender } = renderGrid({ canArrange: true, onOpenMove });
    fireEvent.click(handleOf("b"));
    const returnFocus = onOpenMove.mock.calls[0]?.[1] as () => void;

    screen.getByRole("button", { name: "before" }).focus();
    returnFocus();
    expect(document.activeElement).toBe(handleOf("b"));

    rerender({ canArrange: false });
    screen.getByRole("button", { name: "before" }).focus();
    returnFocus();
    expect(document.activeElement).toBe(cell("b"));
  });

  it("lifts a row after 4px of mouse movement, draws the drop line within its group and drops there", () => {
    layRowsOut();
    const onDrop = vi.fn();
    const onOpenMove = vi.fn();
    renderGrid({ canArrange: true, onDrop, onOpenMove });
    const handle = handleOf("a");

    fireEvent.pointerDown(handle, { pointerId: 1, pointerType: "mouse", button: 0, clientX: 10, clientY: 120 });
    fireEvent.pointerMove(handle, { pointerId: 1, pointerType: "mouse", clientX: 10, clientY: 123 });
    expect(lifted()).toBeNull();
    fireEvent.pointerMove(handle, { pointerId: 1, pointerType: "mouse", clientX: 10, clientY: 190 });
    expect(lifted()).toBe(rowOf("a"));
    expect(rowOf("a")).toHaveAttribute("aria-rowindex", "2");
    expect(dropLine()).not.toBeNull();
    expect(dropLine()).toHaveAttribute("aria-hidden", "true");

    fireEvent.pointerUp(handle, { pointerId: 1, pointerType: "mouse", clientX: 10, clientY: 190 });
    fireEvent.click(handle);

    expect(onDrop).toHaveBeenCalledWith({ key: "a", anchor: { kind: "before", key: "c" } });
    expect(onOpenMove).not.toHaveBeenCalled();
    expect(lifted()).toBeNull();
    expect(dropLine()).toBeNull();
  });

  it("snaps back with no line and no drop over the other group", async () => {
    layRowsOut();
    const user = userEvent.setup();
    const onDrop = vi.fn();
    renderGrid({ canArrange: true, onDrop, worked: [W1, W2] });
    await user.click(disclosure());
    const handle = handleOf("a");

    fireEvent.pointerDown(handle, { pointerId: 1, pointerType: "mouse", button: 0, clientY: 120 });
    // Laid out rows: a b c at 100–220, then w1 at 220–260, the worked group.
    fireEvent.pointerMove(handle, { pointerId: 1, pointerType: "mouse", clientY: 280 });
    expect(lifted()).not.toBeNull();
    expect(dropLine()).toBeNull();
    fireEvent.pointerUp(handle, { pointerId: 1, pointerType: "mouse", clientY: 280 });

    expect(onDrop).not.toHaveBeenCalled();
  });

  it("moves a worked row within the worked group", async () => {
    layRowsOut();
    const user = userEvent.setup();
    const onDrop = vi.fn();
    renderGrid({ canArrange: true, onDrop, worked: [W1, W2] });
    await user.click(disclosure());
    const handle = handleOf("w2");
    // Laid out rows only (the disclosure row is not one): w1 220–260, w2 260–300.
    fireEvent.pointerDown(handle, { pointerId: 1, pointerType: "mouse", button: 0, clientY: 280 });
    fireEvent.pointerMove(handle, { pointerId: 1, pointerType: "mouse", clientY: 225 });
    fireEvent.pointerUp(handle, { pointerId: 1, pointerType: "mouse", clientY: 225 });

    expect(onDrop).toHaveBeenCalledWith({ key: "w2", anchor: { kind: "before", key: "w1" } });
  });

  it("cancels a lift on Esc or pointercancel, sending nothing, focus on the handle", () => {
    layRowsOut();
    const onDrop = vi.fn();
    const onOpenMove = vi.fn();
    renderGrid({ canArrange: true, onDrop, onOpenMove });
    const handle = handleOf("a");
    handle.focus();

    fireEvent.pointerDown(handle, { pointerId: 1, pointerType: "mouse", button: 0, clientY: 120 });
    fireEvent.pointerMove(handle, { pointerId: 1, pointerType: "mouse", clientY: 190 });
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(lifted()).toBeNull();
    // The release after an Esc still clicks the handle, which must not open Move station….
    fireEvent.pointerUp(handle, { pointerId: 1, pointerType: "mouse", clientY: 190 });
    fireEvent.click(handle);
    expect(onOpenMove).not.toHaveBeenCalled();

    fireEvent.pointerDown(handle, { pointerId: 2, pointerType: "mouse", button: 0, clientY: 120 });
    fireEvent.pointerMove(handle, { pointerId: 2, pointerType: "mouse", clientY: 190 });
    fireEvent.pointerCancel(handle, { pointerId: 2, pointerType: "mouse" });
    expect(lifted()).toBeNull();

    expect(onDrop).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(handle);
  });

  it("activates on the next Enter after a drop whose click never came", () => {
    vi.useFakeTimers();
    layRowsOut();
    const onDrop = vi.fn();
    const onOpenMove = vi.fn();
    renderGrid({ canArrange: true, onDrop, onOpenMove });
    const handle = handleOf("a");

    fireEvent.pointerDown(handle, { pointerId: 1, pointerType: "touch", clientY: 120 });
    act(() => vi.advanceTimersByTime(500));
    fireEvent.pointerMove(handle, { pointerId: 1, pointerType: "touch", clientY: 190 });
    fireEvent.pointerUp(handle, { pointerId: 1, pointerType: "touch", clientY: 190 });
    expect(onDrop).toHaveBeenCalledTimes(1);
    // A touch drop sends no click; the keyboard's click is the next thing the handle hears.
    act(() => vi.advanceTimersByTime(1));
    fireEvent.click(handleOf("b"));

    expect(onOpenMove).toHaveBeenCalledTimes(1);
  });

  it("ends a lift when the handles go, the lifted row leaves, or the pointer's capture is lost", () => {
    layRowsOut();
    const { rerender } = renderGrid({ canArrange: true });
    const liftA = (): void => {
      const handle = handleOf("a");
      fireEvent.pointerDown(handle, { pointerId: 1, pointerType: "mouse", button: 0, clientY: 120 });
      fireEvent.pointerMove(handle, { pointerId: 1, pointerType: "mouse", clientY: 190 });
      expect(lifted()).toBe(rowOf("a"));
      expect(dropLine()).not.toBeNull();
    };

    liftA();
    rerender({ canArrange: false, arrangeRefusal: "paused" });
    expect(lifted()).toBeNull();
    expect(dropLine()).toBeNull();

    rerender({ canArrange: true });
    liftA();
    rerender({ canArrange: true, waiting: [B, C] });
    expect(dropLine()).toBeNull();

    rerender({ canArrange: true });
    liftA();
    fireEvent.lostPointerCapture(handleOf("a"), { pointerId: 1 });
    expect(lifted()).toBeNull();
    expect(dropLine()).toBeNull();
  });

  it("keeps the lifted row's own slot under the scroll: a pointer over the other group draws no line and drops nothing", async () => {
    const user = userEvent.setup();
    const onDrop = vi.fn();
    // Rows 40px tall from y=100 in the page, drawn where the page's scroll puts them.
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const rows = [...document.querySelectorAll<HTMLElement>("tr[data-row-key]")];
      const index = rows.indexOf(this);
      const top = index < 0 ? 0 : 100 + index * 40 - window.scrollY;
      return { top, bottom: top + 40, left: 0, right: 800, width: 800, height: 40, x: 0, y: top } as DOMRect;
    });
    const scrollY = vi.spyOn(window, "scrollY", "get").mockReturnValue(0);
    renderGrid({ canArrange: true, onDrop, worked: [W1, W2] });
    await user.click(disclosure());
    const handle = handleOf("c");

    fireEvent.pointerDown(handle, { pointerId: 1, pointerType: "mouse", button: 0, clientY: 200 });
    fireEvent.pointerMove(handle, { pointerId: 1, pointerType: "mouse", clientY: 206 });
    expect(lifted()).toBe(rowOf("c"));
    // Scrolled 100px: c's slot is now 80–120 and the worked group starts at 120.
    scrollY.mockReturnValue(100);
    fireEvent.pointerMove(handle, { pointerId: 1, pointerType: "mouse", clientY: 150 });
    expect(dropLine()).toBeNull();
    fireEvent.pointerUp(handle, { pointerId: 1, pointerType: "mouse", clientY: 150 });

    expect(onDrop).not.toHaveBeenCalled();
  });

  it("leaves focus on the handle of a row a drop moved", () => {
    layRowsOut();
    const onDrop = vi.fn();
    const { rerender } = renderGrid({ canArrange: true, onDrop });
    const handle = handleOf("a");
    handle.focus();

    fireEvent.pointerDown(handle, { pointerId: 1, pointerType: "mouse", button: 0, clientY: 120 });
    fireEvent.pointerMove(handle, { pointerId: 1, pointerType: "mouse", clientY: 190 });
    fireEvent.pointerUp(handle, { pointerId: 1, pointerType: "mouse", clientY: 190 });
    rerender({ canArrange: true, waiting: [B, A, C] });

    expect(onDrop).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(handleOf("a"));
  });

  it("moves focus from the # cell to the handle that takes its place when the handles return", () => {
    const { rerender } = renderGrid({ canArrange: false, arrangeRefusal: "paused" });
    cell("b", 0).focus();
    expect(document.activeElement).toBe(cell("b", 0));

    rerender({ canArrange: true });

    expect(document.activeElement).toBe(handleOf("b"));
    expect(fireEvent.keyDown(handleOf("b"), { key: "ArrowRight" })).toBe(false);
    expect(document.activeElement).toBe(cell("b"));
  });

  it("explains the arranged order to a viewer who cannot arrange", () => {
    renderGrid({ arranged: true, canArrange: false });
    expect(screen.getByRole("button", { name: "About the arranged order" })).toBeInTheDocument();
  });

  it("lifts on a touch only after a 500ms still press; a press that moves first, or a tap, does not", () => {
    vi.useFakeTimers();
    layRowsOut();
    const onOpenMove = vi.fn();
    renderGrid({ canArrange: true, onOpenMove });
    const handle = handleOf("b");

    fireEvent.pointerDown(handle, { pointerId: 1, pointerType: "touch", clientY: 160 });
    act(() => vi.advanceTimersByTime(499));
    expect(lifted()).toBeNull();
    act(() => vi.advanceTimersByTime(1));
    expect(lifted()).toBe(rowOf("b"));
    fireEvent.pointerCancel(handle, { pointerId: 1, pointerType: "touch" });

    fireEvent.pointerDown(handle, { pointerId: 2, pointerType: "touch", clientY: 160 });
    fireEvent.pointerMove(handle, { pointerId: 2, pointerType: "touch", clientY: 175 });
    act(() => vi.advanceTimersByTime(600));
    expect(lifted()).toBeNull();
    fireEvent.pointerUp(handle, { pointerId: 2, pointerType: "touch", clientY: 175 });

    fireEvent.pointerDown(handle, { pointerId: 3, pointerType: "touch", clientY: 160 });
    fireEvent.pointerUp(handle, { pointerId: 3, pointerType: "touch", clientY: 160 });
    fireEvent.click(handle);
    act(() => vi.advanceTimersByTime(600));
    expect(lifted()).toBeNull();
    expect(onOpenMove).toHaveBeenCalledTimes(1);
  });

  it("hands a focused handle's focus to its row's Station cell when the handles go", () => {
    const { rerender } = renderGrid({ canArrange: true });
    handleOf("b").focus();
    rerender({ canArrange: false, arrangeRefusal: "paused" });
    expect(document.activeElement).toBe(cell("b"));
  });

  it("keeps focus on the moved row's cell when the row moves", () => {
    const { rerender } = renderGrid({ canArrange: true });
    cell("a", 4).focus();
    rerender({ canArrange: true, waiting: [B, A, C] });
    expect(document.activeElement).toBe(cell("a", 4));
  });

  it("puts 'arranged' and its i button in the heading only while the roster is arranged", async () => {
    const user = userEvent.setup();
    const { rerender } = renderGrid({ arranged: true, canArrange: true });
    const heading = screen.getByRole("heading", { level: 2 });
    expect(heading).toHaveAttribute("data-arranged", "true");
    const info = screen.getByRole("button", { name: "About the arranged order" });
    screen.getByRole("button", { name: "before" }).focus();
    await user.tab();
    expect(document.activeElement).toBe(info);
    expect(screen.getByRole("tooltip")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("tooltip")).toBeNull();

    rerender({ arranged: false, canArrange: true });
    expect(heading).toHaveAttribute("data-arranged", "false");
    expect(screen.queryByRole("button", { name: "About the arranged order" })).toBeNull();
  });

  it("hands focus to the grid's current cell when the arrangement clears under a focused i", () => {
    const { rerender } = renderGrid({ arranged: true, canArrange: true });
    screen.getByRole("button", { name: "About the arranged order" }).focus();
    rerender({ arranged: false, canArrange: true });
    expect(document.activeElement).toBe(cell("a"));
  });

  describe("the arranged note follows the reader's role", () => {
    const note = (): HTMLElement => {
      const info = screen.getByRole("button", { name: "About the arranged order" });
      act(() => info.focus());
      return info;
    };

    it("tells a viewer who arranges that they set the order", () => {
      renderGrid({ arranged: true, canArrange: true, viewerArranges: true });

      expect(note()).toHaveAccessibleDescription(ARRANGED_NOTE_ARRANGER);
    });

    it("tells a viewer who does not arrange that the NCS set it", () => {
      renderGrid({ arranged: true, canArrange: false, viewerArranges: false });

      expect(note()).toHaveAccessibleDescription(ARRANGED_NOTE_OBSERVER);
    });

    it("keeps the arranger's text while the net is paused and the handles are gone", () => {
      renderGrid({ arranged: true, canArrange: false, arrangeRefusal: "paused", viewerArranges: true });

      expect(note()).toHaveAccessibleDescription(ARRANGED_NOTE_ARRANGER);
    });

    it("has two different texts to choose between", () => {
      expect(ARRANGED_NOTE_ARRANGER).not.toBe(ARRANGED_NOTE_OBSERVER);
      expect(ARRANGED_NOTE_ARRANGER.trim()).not.toBe("");
      expect(ARRANGED_NOTE_OBSERVER.trim()).not.toBe("");
    });
  });

  it("passes axe with handles drawn, the heading arranged and a row lifted", async () => {
    layRowsOut();
    const { container } = render(
      <RosterGrid {...props({ canArrange: true, arranged: true, worked: [W1] })} />,
    );
    const handle = container.querySelector<HTMLElement>("[data-move-handle]")!;
    fireEvent.pointerDown(handle, { pointerId: 1, pointerType: "mouse", button: 0, clientY: 120 });
    fireEvent.pointerMove(handle, { pointerId: 1, pointerType: "mouse", clientY: 190 });
    await expectNoAxeViolations(container);
  });
});
