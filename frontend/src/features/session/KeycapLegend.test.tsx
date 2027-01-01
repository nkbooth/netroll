// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";

import { KeycapLegend } from "./KeycapLegend";
import { expectNoAxeViolations } from "../../test/axe";

/**
 * The console legend states the keys this viewer has right now: by role, by
 * whether decisions are open (live, not paused), and by the Keyboard
 * shortcuts setting, which hides only `/` and `n`.
 */

const legend = (): HTMLElement => screen.getByRole("group", { name: "Keyboard shortcuts" });
const keys = (): (string | null)[] =>
  [...legend().querySelectorAll("kbd")].map((kbd) => kbd.getAttribute("aria-keyshortcuts"));

const FIND = ["/", "n"];
const BACK = ["Escape"];
const ARROWS = ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"];
const MOVE = ["Alt+ArrowUp Alt+ArrowDown", "Alt+ArrowUp", "Alt+ArrowDown"];

afterEach(() => {
  window.localStorage.removeItem("netroll.keyboardShortcuts");
});

describe("KeycapLegend", () => {
  it("gives net control every key: find, the five strip keys, back, the roster's arrows, Enter and w, and move", () => {
    render(<KeycapLegend role="net-control" decisionsOpen />);
    expect(keys()).toEqual([...FIND, "Enter", "x", "t", "p", "Backspace", ...BACK, ...ARROWS, "Enter", "w", ...MOVE]);
  });

  it("gives a Logger the strip's t and p and the roster's Enter, and no w", () => {
    render(<KeycapLegend role="logger" decisionsOpen />);
    expect(keys()).toEqual([...FIND, "t", "p", ...BACK, ...ARROWS, "Enter"]);
  });

  it("gives a Relay no strip keys, no Enter and no w", () => {
    render(<KeycapLegend role="relay" decisionsOpen />);
    expect(keys()).toEqual([...FIND, ...BACK, ...ARROWS]);
  });

  it("drops the strip keys, Enter and w while decisions are closed (paused or not live)", () => {
    render(<KeycapLegend role="net-control" decisionsOpen={false} />);
    expect(keys()).toEqual([...FIND, ...BACK, ...ARROWS]);
  });

  it("lists the Alt move only to a viewer who can arrange now", () => {
    const { unmount } = render(<KeycapLegend role="owner" decisionsOpen />);
    expect(keys().slice(-MOVE.length)).toEqual(MOVE);
    unmount();
    for (const role of ["logger", "relay"] as const) {
      const view = render(<KeycapLegend role={role} decisionsOpen />);
      expect(keys().some((key) => key?.includes("Alt"))).toBe(false);
      view.unmount();
    }
    render(<KeycapLegend role="net-control" decisionsOpen={false} />);
    expect(keys().some((key) => key?.includes("Alt"))).toBe(false);
  });

  it("hides only / and n with shortcuts off, the checkbox still there to turn them back on", async () => {
    const user = userEvent.setup();
    render(<KeycapLegend role="net-control" decisionsOpen />);
    await user.click(within(legend()).getByRole("checkbox", { name: "Keyboard shortcuts" }));
    expect(keys()).toEqual(["Enter", "x", "t", "p", "Backspace", ...BACK, ...ARROWS, "Enter", "w", ...MOVE]);
    expect(within(legend()).getByRole("checkbox", { name: "Keyboard shortcuts" })).not.toBeChecked();
  });

  it("starts with / and n hidden when the setting was already off", () => {
    window.localStorage.setItem("netroll.keyboardShortcuts", "off");
    render(<KeycapLegend role="relay" decisionsOpen />);
    expect(keys()).toEqual([...BACK, ...ARROWS]);
  });

  it("has no WCAG 2.1 AA violations", async () => {
    const { container } = render(<KeycapLegend role="net-control" decisionsOpen />);
    await expectNoAxeViolations(container);
  });
});
