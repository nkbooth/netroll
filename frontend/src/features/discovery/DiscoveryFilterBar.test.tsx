// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { expectNoAxeViolations } from "../../test/axe";
import { DiscoveryFilterBar } from "./DiscoveryFilterBar";
import type { DiscoveryFilterBarProps } from "./DiscoveryFilterBar";

function props(overrides: Partial<DiscoveryFilterBarProps> = {}): DiscoveryFilterBarProps {
  return {
    filters: {},
    onChange: vi.fn(),
    onClear: vi.fn(),
    phone: false,
    column: false,
    onSkipToResults: vi.fn(),
    ...overrides,
  };
}

describe("DiscoveryFilterBar on desktop", () => {
  it("shows every filter at once, in four named groups, each control under a visible label", () => {
    render(<DiscoveryFilterBar {...props()} />);

    const groups = screen.getAllByRole("group").map((group) => group.getAttribute("aria-labelledby"));
    expect(groups).toHaveLength(4);
    expect(within(screen.getByRole("group", { name: "Connection" })).getByLabelText("Band")).toBeInTheDocument();
    expect(within(screen.getByRole("group", { name: "Place" })).getByLabelText("State")).toBeInTheDocument();
    expect(within(screen.getByRole("group", { name: "Kind of net" })).getByLabelText("Net type")).toBeInTheDocument();
    expect(within(screen.getByRole("group", { name: "Text" })).getByLabelText("Search")).toBeInTheDocument();
    expect(screen.getByLabelText("Sort")).toBeInTheDocument();
    for (const label of screen.getAllByText(/^(Band|Mode|State|Grid|Search|Sort)$/)) {
      expect(label.tagName).toBe("LABEL");
    }
    expect(screen.queryByRole("button", { name: /^Filters/ })).toBeNull();
  });

  it("reports each change by filter key", async () => {
    const onChange = vi.fn();
    render(<DiscoveryFilterBar {...props({ onChange })} />);
    await userEvent.selectOptions(screen.getByLabelText("Band"), "2m");
    expect(onChange).toHaveBeenCalledWith("band", "2m");
  });

  it("offers Clear filters only while a filter is set, then returns focus to Search", async () => {
    const onClear = vi.fn();
    const { rerender } = render(<DiscoveryFilterBar {...props({ onClear, filters: { sort: "name" } })} />);
    // Sort orders rows; it narrows nothing, so it is not a filter to clear.
    expect(screen.queryByRole("button", { name: "Clear filters" })).toBeNull();

    rerender(<DiscoveryFilterBar {...props({ onClear, filters: { band: "2m" } })} />);
    await userEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    expect(onClear).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText("Search")).toHaveFocus();
  });

  it("has no accessibility violations with filters set", async () => {
    const { container } = render(<DiscoveryFilterBar {...props({ filters: { band: "2m", state: "CT" } })} />);
    await expectNoAxeViolations(container);
  });
});

describe("DiscoveryFilterBar on a phone", () => {
  it("keeps Search, Band and Mode out and folds the rest behind an inline Filters disclosure", async () => {
    render(<DiscoveryFilterBar {...props({ phone: true })} />);

    expect(screen.getByLabelText("Search")).toBeVisible();
    expect(screen.getByLabelText("Band")).toBeVisible();
    expect(screen.getByLabelText("Mode")).toBeVisible();
    const toggle = screen.getByRole("button", { name: "Filters" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByLabelText("State")).not.toBeVisible();
    expect(screen.getByLabelText("Sort")).not.toBeVisible();

    await userEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByLabelText("State")).toBeVisible();
    expect(screen.getByLabelText("Sort")).toBeVisible();
    expect(document.getElementById(toggle.getAttribute("aria-controls") ?? "")).not.toBeNull();
  });

  it("counts only the active filters inside the disclosure, and shows no count at zero", () => {
    const { rerender } = render(
      <DiscoveryFilterBar {...props({ phone: true, filters: { band: "2m", state: "CT", category: "ares" } })} />,
    );
    expect(screen.getByRole("button", { name: "Filters, 2 active" })).toHaveTextContent("Filters (2)");

    rerender(<DiscoveryFilterBar {...props({ phone: true, filters: { band: "2m" } })} />);
    expect(screen.getByRole("button", { name: "Filters" })).toHaveTextContent(/^Filters$/);
  });

  it("counts each filter kept behind the disclosure", () => {
    const disclosed = { kind: "dmr", country: "US", state: "CT", grid: "FN31", category: "ares", type: "open" };
    for (const [key, value] of Object.entries(disclosed)) {
      const view = render(<DiscoveryFilterBar {...props({ phone: true, filters: { [key]: value } })} />);
      expect(screen.getByRole("button", { name: "Filters, 1 active" }), key).toBeInTheDocument();
      view.unmount();
    }
  });

  it("counts a blank-but-spaced filter as unset, as the request does", () => {
    render(<DiscoveryFilterBar {...props({ phone: true, filters: { state: "  " } })} />);
    expect(screen.getByRole("button", { name: "Filters" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Clear filters", hidden: true })).toBeNull();
  });

  it("keeps the notices about the link in view while the disclosure is closed", () => {
    render(<DiscoveryFilterBar {...props({ phone: true, notices: <p data-testid="notice" /> })} />);
    expect(screen.getByRole("button", { name: "Filters" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByTestId("notice")).toBeVisible();
    expect(within(screen.getByRole("search", { name: "Filter nets" })).getByTestId("notice")).toBeInTheDocument();
  });
});

describe("DiscoveryFilterBar as a landmark and a column", () => {
  it("is a search landmark named Filter nets, in every layout", () => {
    for (const layout of [{}, { phone: true }, { column: true }]) {
      const view = render(<DiscoveryFilterBar {...props(layout)} />);
      expect(screen.getByRole("search", { name: "Filter nets" })).toBeInTheDocument();
      view.unmount();
    }
  });

  it("opens with a Skip to results link that hands focus to the results, in every layout", async () => {
    for (const layout of [{ column: true }, {}, { phone: true }]) {
      const onSkipToResults = vi.fn();
      const view = render(
        <DiscoveryFilterBar {...props({ ...layout, onSkipToResults, footer: <input type="checkbox" aria-label="legend box" /> })} />,
      );
      await userEvent.tab();
      const skip = screen.getByRole("link", { name: "Skip to results" });
      expect(skip, JSON.stringify(layout)).toHaveFocus();
      await userEvent.keyboard("{Enter}");
      expect(onSkipToResults).toHaveBeenCalledTimes(1);
      view.unmount();
    }
  });

  it("shows the group names in the column, and keeps them for screen readers only in the bar", () => {
    const names = ["Connection", "Place", "Kind of net"];
    const view = render(<DiscoveryFilterBar {...props({ column: true })} />);
    for (const name of names) {
      expect(screen.getByText(name)).not.toHaveStyle({ position: "absolute" });
      expect(screen.getByRole("group", { name })).toBeInTheDocument();
    }
    view.unmount();

    render(<DiscoveryFilterBar {...props()} />);
    for (const name of names) {
      expect(screen.getByText(name)).toHaveStyle({ position: "absolute" });
      expect(screen.getByRole("group", { name })).toBeInTheDocument();
    }
  });

  it("carries the page's notices and legend at the foot of the column", () => {
    render(
      <DiscoveryFilterBar
        {...props({ column: true, footer: <p>legend here</p>, notices: <p>notice here</p> })}
      />,
    );
    const landmark = screen.getByRole("search", { name: "Filter nets" });
    const legend = within(landmark).getByText("legend here");
    const notice = within(landmark).getByText("notice here");
    // Notices under Sort and Clear filters, then the legend as the column's last item.
    const follows = (a: Node, b: Node): boolean => (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
    expect(follows(screen.getByLabelText("Sort"), notice)).toBe(true);
    expect(follows(notice, legend)).toBe(true);
    expect(landmark.lastElementChild).toBe(legend);
  });
});
