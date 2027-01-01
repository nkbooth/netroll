// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { alertText } from "./alertQueue";
import { ReplayingState } from "./ReplayingState";
import { expectNoAxeViolations } from "../../test/axe";

describe("ReplayingState", () => {
  it("renders nothing when live", () => {
    const { container } = render(
      <ReplayingState connection="live" onResync={vi.fn()} />,
    );
    expect(container).toBeEmptyDOMElement();
  });

  it("renders nothing for net-paused", () => {
    const { container } = render(
      <ReplayingState connection="net-paused" onResync={vi.fn()} />,
    );
    expect(container).toBeEmptyDOMElement();
  });

  // Visual only: channel 3 speaks catching up and channel 4 Lost the server,
  // so a live role here would say each twice.
  const LIVE = '[role="status"], [role="alert"], [aria-live]';

  it("shows a banner with no live role and no resync button while catching-up", () => {
    const { container } = render(<ReplayingState connection="catching-up" onResync={vi.fn()} />);
    expect(container).not.toBeEmptyDOMElement();
    expect(container.querySelector(LIVE)).toBeNull();
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("shows a banner with no live role when out-of-sync, its resync button outside every live region", async () => {
    const onResync = vi.fn();
    const user = userEvent.setup();
    const { container } = render(<ReplayingState connection="out-of-sync" onResync={onResync} />);

    expect(container.querySelector(LIVE)).toBeNull();
    const button = screen.getByRole("button");
    expect(button.closest(LIVE)).toBeNull();
    await user.click(button);
    expect(onResync).toHaveBeenCalledTimes(1);
  });

  it("says out-of-sync in the alert channel's own words", () => {
    const { container } = render(<ReplayingState connection="out-of-sync" onResync={vi.fn()} />);
    const text = alertText({ emergencies: null, lostServer: true });
    expect(container.textContent).toContain(text);
  });

  it("never prompts a manual page refresh", () => {
    render(<ReplayingState connection="out-of-sync" onResync={vi.fn()} />);
    expect(screen.queryByText(/refresh/i)).not.toBeInTheDocument();
  });

  it("has no WCAG 2.1 AA violations in either non-live state", async () => {
    const { container: a } = render(
      <ReplayingState connection="catching-up" onResync={vi.fn()} />,
    );
    await expectNoAxeViolations(a);
    const { container: b } = render(
      <ReplayingState connection="out-of-sync" onResync={vi.fn()} />,
    );
    await expectNoAxeViolations(b);
  });
});
