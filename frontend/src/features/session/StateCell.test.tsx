// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { StateCell } from "./StateCell";
import type { RowState } from "./rosterGrid";

function renderCell(state: RowState, lockedBy: string | null = null) {
  const view = render(
    <table role="grid">
      <tbody>
        <tr role="row">
          <StateCell
            state={state}
            lockedBy={lockedBy}
            cell={{ ref: () => {}, tabIndex: 0, "data-grid-row": "k", "data-grid-column": 6 }}
          />
        </tr>
      </tbody>
    </table>,
  );
  return { cell: screen.getByRole("gridcell"), unmount: view.unmount };
}

describe("StateCell", () => {
  it("exposes its one state", () => {
    for (const state of ["pending", "editing", "no-answer", "worked", "none"] as const) {
      const { cell, unmount } = renderCell(state, state === "editing" ? "KC1ABC" : null);
      expect(cell).toHaveAttribute("data-state", state);
      unmount();
    }
  });

  it("is empty for a confirmed row with no outcome", () => {
    const { cell } = renderCell("none");
    expect(cell.childElementCount).toBe(0);
    expect(cell).toHaveAccessibleName("");
  });

  it("pairs a hidden glyph with a word for worked, no answer and editing", () => {
    for (const state of ["worked", "no-answer", "editing"] as const) {
      const { cell, unmount } = renderCell(state, "KC1ABC");
      const glyph = cell.querySelector("svg");
      expect(glyph).not.toBeNull();
      expect(glyph?.closest("[aria-hidden='true']")).not.toBeNull();
      expect(cell).not.toHaveAccessibleName("");
      unmount();
    }
  });

  it("names the editor in the editing cell and in a tooltip that Esc dismisses", async () => {
    const user = userEvent.setup();
    const { cell } = renderCell("editing", "KC1ABC");
    expect(cell).toHaveAccessibleName(/KC1ABC/);

    cell.focus();
    expect(await screen.findByRole("tooltip")).toHaveTextContent(/KC1ABC/);
    expect(cell).toHaveAttribute("aria-describedby", screen.getByRole("tooltip").id);
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
  });

  it("forgets a shown tooltip when the lock releases, so a later lock shows none unasked", () => {
    const cellProps = { ref: () => {}, tabIndex: 0, "data-grid-row": "k", "data-grid-column": 6 } as const;
    const at = (state: RowState, lockedBy: string | null) => (
      <table role="grid">
        <tbody>
          <tr role="row">
            <StateCell state={state} lockedBy={lockedBy} cell={cellProps} />
          </tr>
        </tbody>
      </table>
    );
    const view = render(at("editing", "KC1ABC"));
    act(() => screen.getByRole("gridcell").focus());
    expect(screen.getByRole("tooltip")).toBeInTheDocument();

    view.rerender(at("none", null));
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    view.rerender(at("editing", "KC1ABC"));

    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    expect(screen.getByRole("gridcell")).not.toHaveAttribute("aria-describedby");
  });

  it("offers no tooltip on any other state", () => {
    for (const state of ["worked", "no-answer", "pending"] as const) {
      const { cell, unmount } = renderCell(state);
      cell.focus();
      expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
      unmount();
    }
  });
});
