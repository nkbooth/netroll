// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { Tooltip } from "./Tooltip";

describe("Tooltip", () => {
  it("reveals on hover and associates via aria-describedby", async () => {
    const user = userEvent.setup();
    render(
      <Tooltip content="How check-ins work">
        <button type="button">i</button>
      </Tooltip>,
    );

    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();

    await user.hover(screen.getByRole("button"));

    const tip = screen.getByRole("tooltip");
    expect(tip).toBeInTheDocument();
    expect(screen.getByRole("button")).toHaveAttribute(
      "aria-describedby",
      tip.id,
    );
  });

  it("reveals on keyboard focus of the trigger", async () => {
    const user = userEvent.setup();
    render(
      <Tooltip content="How check-ins work">
        <button type="button">i</button>
      </Tooltip>,
    );

    await user.tab();
    expect(screen.getByRole("button")).toHaveFocus();
    expect(screen.getByRole("tooltip")).toBeInTheDocument();
  });

  it("reveals on focus-within when a nested control is focused", async () => {
    const user = userEvent.setup();
    render(
      <Tooltip content="How check-ins work">
        <span>
          help <button type="button">?</button>
        </span>
      </Tooltip>,
    );

    // Focus lands on the nested button — a descendant, not the wrapper —
    // exercising focus-within reach (keyboard help must be reachable).
    await user.tab();
    expect(screen.getByRole("button")).toHaveFocus();
    expect(screen.getByRole("tooltip")).toBeInTheDocument();
  });

  it("hides on Esc while shown by focus, and shows again on the next focus", async () => {
    const user = userEvent.setup();
    render(
      <>
        <Tooltip content="How check-ins work">
          <button type="button">i</button>
        </Tooltip>
        <button type="button">elsewhere</button>
      </>,
    );

    await user.tab();
    expect(screen.getByRole("tooltip")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "i" })).not.toHaveAttribute("aria-describedby");

    await user.tab();
    await user.tab({ shift: true });
    expect(screen.getByRole("tooltip")).toBeInTheDocument();
  });

  it("hides on Esc while shown by hover, and shows again on the next hover", async () => {
    const user = userEvent.setup();
    render(
      <Tooltip content="How check-ins work">
        <button type="button">i</button>
      </Tooltip>,
    );

    await user.hover(screen.getByRole("button"));
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    await user.unhover(screen.getByRole("button"));
    await user.hover(screen.getByRole("button"));
    expect(screen.getByRole("tooltip")).toBeInTheDocument();
  });

  it("leaves Esc unprevented when no bubble is shown, so a modal's Esc still reaches it", () => {
    render(
      <Tooltip content="How check-ins work">
        <button type="button">i</button>
      </Tooltip>,
    );

    const notPrevented = fireEvent.keyDown(document.body, { key: "Escape" });
    expect(notPrevented).toBe(true);
  });
});
