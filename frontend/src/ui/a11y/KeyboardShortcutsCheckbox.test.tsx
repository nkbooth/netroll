// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { render, renderHook, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";

import { KeyboardShortcutsCheckbox } from "./KeyboardShortcutsCheckbox";
import { useKeyboardShortcuts } from "./keyboardShortcuts";
import { expectNoAxeViolations } from "../../test/axe";

afterEach(() => {
  window.localStorage.clear();
});

describe("KeyboardShortcutsCheckbox", () => {
  it("shows the setting, on by default", () => {
    render(<KeyboardShortcutsCheckbox />);
    expect(screen.getByRole("checkbox", { name: "Keyboard shortcuts" })).toBeChecked();
  });

  it("turns the one setting off and on for everything that reads it", async () => {
    const user = userEvent.setup();
    const reader = renderHook(() => useKeyboardShortcuts());
    render(<KeyboardShortcutsCheckbox />);

    await user.click(screen.getByRole("checkbox", { name: "Keyboard shortcuts" }));
    expect(reader.result.current[0]).toBe(false);
    expect(screen.getByRole("checkbox", { name: "Keyboard shortcuts" })).not.toBeChecked();
    await user.click(screen.getByRole("checkbox", { name: "Keyboard shortcuts" }));
    expect(reader.result.current[0]).toBe(true);
  });

  it("has no WCAG 2.1 AA violations", async () => {
    const { container } = render(<KeyboardShortcutsCheckbox />);
    await expectNoAxeViolations(container);
  });
});
