// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import type { NetConnection } from "../nets/netsApi";
import { SessionHeader } from "./SessionHeader";
import type { SessionHeaderProps } from "./SessionHeader";

/**
 * The live header line: what it holds, in what order, which pills are
 * buttons, and where a pill hands focus back. Asserted as structure, ARIA and
 * calls, never as wording.
 */

const way = (id: string, extra: Partial<NetConnection>): NetConnection =>
  ({
    id,
    position: 0,
    kind: "hf",
    plannedFrequencyHz: 14_250_000,
    band: "20m",
    mode: "ssb",
    repeaterOffsetHz: null,
    toneMode: null,
    toneValue: null,
    node: null,
    reflector: null,
    network: null,
    talkgroup: null,
    label: null,
    detail: null,
    ...extra,
  }) as NetConnection;

const HF = way("hf", {});
const ECHOLINK = way("el", { kind: "echolink", plannedFrequencyHz: null, band: null, mode: null, node: "123456" });

function renderHeader(props: Partial<SessionHeaderProps> = {}) {
  const onRetune = vi.fn();
  render(
    <SessionHeader
      title="Sunday Traffic Net"
      connectionState="live"
      connections={[HF, ECHOLINK]}
      viaStamp={null}
      canRetune
      onRetune={onRetune}
      menu={<button type="button">Session</button>}
      {...props}
    />,
  );
  return { onRetune };
}

const pills = (): HTMLElement[] => [...document.querySelectorAll<HTMLElement>("[data-freq-pill]")];

describe("SessionHeader", () => {
  it("holds the h1 title, the connection status, a pill per connection, the stamp and the menu, in that order", () => {
    renderHeader();
    const header = document.querySelector("[data-session-header]") as HTMLElement;
    const order = [
      screen.getByRole("heading", { level: 1 }),
      screen.getByTestId("connection-status"),
      ...pills(),
      header.querySelector("[data-via-stamp]") as HTMLElement,
      screen.getByRole("button", { name: "Session" }),
    ];
    expect(order.every((element) => header.contains(element))).toBe(true);
    for (let i = 1; i < order.length; i += 1) {
      expect(order[i - 1]!.compareDocumentPosition(order[i]!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    }
    expect(pills().map((pill) => pill.getAttribute("data-freq-pill"))).toEqual(["hf", "el"]);
  });

  it("makes only a tunable pill a button, and only while Change frequency… is offered", () => {
    renderHeader();
    expect(pills().map((pill) => pill.tagName)).toEqual(["BUTTON", "SPAN"]);
    expect(screen.getByRole("button", { name: /14\.250/ })).toBe(pills()[0]);
  });

  it("draws every pill as text when the viewer cannot change frequency", () => {
    renderHeader({ canRetune: false });
    expect(pills().map((pill) => pill.tagName)).toEqual(["SPAN", "SPAN"]);
  });

  it("carries the folded frequency on its pill", () => {
    renderHeader({ connections: [{ ...HF, plannedFrequencyHz: 14_300_000 }] });
    expect(pills()[0]).toHaveAttribute("data-frequency-hz", "14300000");
  });

  it("starts Change frequency… for its connection, handing back a way to the pill", async () => {
    const user = userEvent.setup();
    const { onRetune } = renderHeader();
    await user.click(pills()[0]!);
    expect(onRetune).toHaveBeenCalledWith(HF, expect.any(Function));
    act(() => (document.activeElement as HTMLElement | null)?.blur());
    act(() => onRetune.mock.calls[0]![1]());
    expect(pills()[0]).toHaveFocus();
  });

  it("states the stamp in force, set or not, and is no live region", () => {
    renderHeader({ viaStamp: { kind: "connection", connectionId: "el" } });
    const stamp = document.querySelector("[data-via-stamp]") as HTMLElement;
    expect(stamp).toHaveAttribute("data-via-stamp", "set");
    expect(stamp.closest("[role='status'], [aria-live]")).toBeNull();
  });

  it("says nothing is stamped when nothing is", () => {
    renderHeader();
    expect(document.querySelector("[data-via-stamp]")).toHaveAttribute("data-via-stamp", "none");
  });
});
