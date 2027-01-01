// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { expectNoAxeViolations } from "../../test/axe";
import type { NetConnection } from "../nets/netsApi";
import type { DiscoveryNet } from "./discoveryApi";
import { buildTimeline, describeFilters } from "./timeline";
import { TimelineView } from "./TimelineView";
import type { TimelineViewProps } from "./TimelineView";

const NOW = new Date("2026-10-12T22:00:00Z");
const CLOCK = { timeZone: "America/New_York", locale: "en-US" };

function connection(overrides: Partial<NetConnection>): NetConnection {
  return {
    id: "c1",
    position: 0,
    kind: "repeater",
    plannedFrequencyHz: 146_940_000,
    band: "2m",
    mode: "FM",
    repeaterOffsetHz: null,
    toneMode: null,
    toneValue: null,
    node: null,
    reflector: null,
    network: null,
    talkgroup: null,
    label: null,
    detail: null,
    ...overrides,
  } as NetConnection;
}

function net(id: string, startIso: string, overrides: Partial<DiscoveryNet> = {}): DiscoveryNet {
  return {
    id: `def-${id}`,
    definitionVersion: 1,
    occurrenceId: `occ-${id}`,
    scheduledStartAt: startIso,
    title: `Net ${id}`,
    description: null,
    country: "US",
    state: "CT",
    grid: "FN31",
    netCategory: "traffic",
    netType: "roll-call",
    expectedDurationMinutes: 60,
    linkToken: `tok-${id}`,
    connections: [connection({})],
    matchedConnectionId: null,
    ...overrides,
  };
}

function props(overrides: Partial<TimelineViewProps> = {}): TimelineViewProps {
  return {
    sections: buildTimeline(
      [net("live", "2026-10-12T21:19:00Z")],
      [net("soon", "2026-10-12T22:22:00Z")],
      NOW,
      CLOCK,
    ),
    filters: {},
    now: NOW,
    clock: CLOCK,
    signedIn: false,
    favoritedIds: new Set<string>(),
    onToggleFavorite: vi.fn(async () => {}),
    truncated: { activeNow: false, upcoming: false },
    onAnnounce: vi.fn(),
    sortKey: "time",
    ...overrides,
  };
}

describe("TimelineView", () => {
  it("heads each of the five sections with its window and count, and labels its grid by that heading", () => {
    render(<TimelineView {...props()} />);

    const headings = screen.getAllByRole("heading", { level: 2 });
    expect(headings.map((h) => h.textContent)).toEqual([
      "On the air · 1 nets",
      "Next hour · 1 nets",
      // Adjacent empty windows merge under one heading.
      "Later today · Tomorrow · This week · 0",
    ]);
    expect(screen.getByRole("grid", { name: "On the air · 1 nets" })).toBeInTheDocument();
  });

  it("carries the active filter summary in every heading, in its own case", () => {
    render(<TimelineView {...props({ filters: { band: "2m", mode: "FM", state: "CT" } })} />);
    expect(screen.getAllByRole("heading", { level: 2 })[0].textContent).toBe("On the air · 1 nets · 2m FM CT");
  });

  it("says an empty On the air in one line, naming the filters when there are any", () => {
    const empty = buildTimeline([], [], NOW, CLOCK);
    const { rerender } = render(<TimelineView {...props({ sections: empty })} />);
    expect(screen.getByText("Nothing is live right now.")).toBeInTheDocument();

    rerender(<TimelineView {...props({ sections: empty, filters: { band: "2m", mode: "FM", state: "CT" } })} />);
    expect(screen.getByText("Nothing live on 2m FM in CT right now.")).toBeInTheDocument();
    // The windows after an empty On the air still render (merged, being empty).
    expect(screen.getAllByRole("heading", { level: 2 })).toHaveLength(2);
  });

  it("opens a live net's session and an upcoming net's permalink from the title", () => {
    render(<TimelineView {...props()} />);
    expect(screen.getByRole("link", { name: /^Net live/ })).toHaveAttribute("href", "/live/occ-live");
    expect(screen.getByRole("link", { name: /^Net soon/ })).toHaveAttribute("href", "/nets/t/tok-soon");
  });

  it("names each title link with its time, spoken as local and UTC, and describes how to tune in", () => {
    render(<TimelineView {...props()} />);
    const link = screen.getByRole("link", { name: /^Net soon/ });
    expect(link).toHaveAccessibleName(/^Net soon,\s6:22 PM local,\s22:22 UTC,\sin 22 min$/);
    expect(link).not.toHaveAccessibleName(/22:22Z/);
    expect(link).toHaveAccessibleDescription(/146\.940.*traffic.*roll-call.*CT/);
  });

  it("names a live row's link with Live and its elapsed time", () => {
    render(<TimelineView {...props()} />);
    expect(screen.getByRole("link", { name: /^Net live/ })).toHaveAccessibleName(/^Net live,\sLive,\s41 min in$/);
  });

  it("leads a row beyond today with its weekday, and drops the relative time", () => {
    const thursday = buildTimeline([], [net("thu", "2026-10-15T23:30:00Z")], NOW, CLOCK);
    render(<TimelineView {...props({ sections: thursday })} />);
    const link = screen.getByRole("link", { name: /^Net thu/ });
    expect(link).toHaveAccessibleName(/^Net thu,\sThu,\s7:30 PM local,\s23:30 UTC,\s?$/);
    expect(link).not.toHaveAccessibleName(/ in \d/);
  });

  it("puts each status in a time element carrying the instant", () => {
    render(<TimelineView {...props()} />);
    const row = screen.getByRole("link", { name: /^Net soon/ }).closest('[role="row"]') as HTMLElement;
    expect(within(row).getByText(/^6:22/).closest("time")).toHaveAttribute("dateTime", "2026-10-12T22:22:00Z");
  });

  it("gives a signed-out visitor no star cell, and a signed-in one a named toggle per row", async () => {
    const { rerender } = render(<TimelineView {...props()} />);
    expect(screen.queryByRole("button", { name: /^Favorite / })).toBeNull();

    const onToggleFavorite = vi.fn(async () => {});
    rerender(
      <TimelineView
        {...props({ signedIn: true, favoritedIds: new Set(["def-live"]), onToggleFavorite })}
      />,
    );
    const live = screen.getByRole("button", { name: "Favorite Net live" });
    expect(live).toHaveAttribute("aria-pressed", "true");
    const soon = screen.getByRole("button", { name: "Favorite Net soon" });
    expect(soon).toHaveAttribute("aria-pressed", "false");

    await userEvent.click(soon);
    expect(onToggleFavorite).toHaveBeenCalledWith("def-soon", true);
  });

  it("lists the connection that matched the filter first, marked for every reader", () => {
    const twoWays = net("two", "2026-10-12T22:30:00Z", {
      title: "Two ways",
      connections: [
        connection({ id: "el", kind: "echolink", band: null, mode: null, plannedFrequencyHz: null, node: "123456" }),
        connection({ id: "rf" }),
      ],
      matchedConnectionId: "rf",
    });
    render(
      <TimelineView
        {...props({ sections: buildTimeline([], [twoWays], NOW, CLOCK), filters: { band: "2m" } })}
      />,
    );
    const lines = screen.getAllByTestId("connection-line");
    expect(lines[0]).toHaveTextContent(/▸.*matches filter.*146\.940/);
    expect(lines[1]).not.toHaveTextContent(/matches filter/);
  });

  it("marks the connection the server matched on a live row too, listing it first", () => {
    const liveTwoWays = net("live2", "2026-10-12T21:30:00Z", {
      title: "Live two ways",
      connections: [
        connection({ id: "el", kind: "echolink", band: null, mode: null, plannedFrequencyHz: null, node: "123456" }),
        connection({ id: "rf" }),
      ],
      matchedConnectionId: "rf",
    });
    render(<TimelineView {...props({ sections: buildTimeline([liveTwoWays], [], NOW, CLOCK), filters: {} })} />);
    const lines = screen.getAllByTestId("connection-line");
    expect(lines.map((line) => line.textContent?.includes("matches filter") ?? false)).toEqual([true, false]);
    expect(lines[0]).toHaveTextContent(/146\.940/);
  });

  it("states the On the air cut without the remedy the This-week cut offers, because no filter reveals a cut live net", () => {
    const { rerender } = render(<TimelineView {...props({ truncated: { activeNow: true, upcoming: true } })} />);
    const noteIn = (heading: RegExp): string | null => {
      const section = screen.getByRole("heading", { name: heading }).closest("section") as HTMLElement;
      return within(section).queryByText(/than shown/)?.textContent ?? null;
    };
    const onAir = noteIn(/^On the air/);
    const week = noteIn(/^This week/);
    expect(onAir).not.toBeNull();
    expect(week).toMatch(/narrow/i);
    expect(onAir).not.toBe(week);
    expect(onAir).not.toMatch(/narrow/i);

    rerender(<TimelineView {...props({ truncated: { activeNow: false, upcoming: true } })} />);
    expect(noteIn(/^On the air/)).toBeNull();
  });

  it("sets the frequency in mono and leaves the band as a word", () => {
    render(<TimelineView {...props()} />);
    const line = screen.getAllByTestId("connection-line")[0];
    expect(within(line).getByText("146.940")).toHaveClass("mono");
    expect(within(line).getByText("2m")).not.toHaveClass("mono");
  });

  it("says a cut collection was cut at the section it affects", () => {
    render(<TimelineView {...props({ truncated: { activeNow: true, upcoming: true } })} />);
    const onAir = screen.getByRole("heading", { name: /^On the air/ }).closest("section") as HTMLElement;
    const week = screen.getByRole("heading", { name: /^This week/ }).closest("section") as HTMLElement;
    expect(within(onAir).getByText(/More nets live than shown/)).toBeInTheDocument();
    expect(within(week).getByText(/More nets this week than shown/)).toBeInTheDocument();
  });

  it("leaves title colour and underline to the stylesheet, so hover and touch styling can reach them", () => {
    render(<TimelineView {...props()} />);
    for (const name of [/^Net live/, /^Net soon/]) {
      const link = screen.getByRole("link", { name });
      expect(link).toHaveClass("net-title-link");
      expect(link.style.color).toBe("");
      expect(link.style.textDecoration).toBe("");
    }
  });

  it("never claims a cut, empty collection is empty: only the 'more than shown' line stands", () => {
    const empty = buildTimeline([], [], NOW, CLOCK);
    render(<TimelineView {...props({ sections: empty, truncated: { activeNow: true, upcoming: true } })} />);
    expect(screen.queryByText("Nothing is live right now.")).toBeNull();
    expect(screen.queryByText(/^Nothing /)).toBeNull();
    expect(screen.getByText(/More nets live than shown/)).toBeInTheDocument();
    expect(screen.getByText(/More nets this week than shown/)).toBeInTheDocument();
  });

  it("has no accessibility violations, signed in, with an empty section", async () => {
    const { container } = render(<TimelineView {...props({ signedIn: true })} />);
    await expectNoAxeViolations(container);
  });
});

describe("TimelineView keyboard (APG layout grid, one tab stop)", () => {
  const three = (): TimelineViewProps["sections"] =>
    buildTimeline(
      [net("live", "2026-10-12T21:19:00Z")],
      [net("soon", "2026-10-12T22:22:00Z"), net("later", "2026-10-13T01:30:00Z")],
      NOW,
      CLOCK,
    );

  const tabbable = (): HTMLElement[] =>
    Array.from(document.querySelectorAll<HTMLElement>('[role="grid"] a, [role="grid"] button')).filter(
      (element) => element.tabIndex === 0,
    );

  it("puts exactly one cell of all the grids in the tab order", () => {
    render(<TimelineView {...props({ sections: three(), signedIn: true })} />);
    expect(tabbable()).toEqual([screen.getByRole("link", { name: /^Net live/ })]);
  });

  it("moves between rows with the arrows and j/k, crossing section boundaries", async () => {
    render(<TimelineView {...props({ sections: three() })} />);
    screen.getByRole("link", { name: /^Net live/ }).focus();

    await userEvent.keyboard("{ArrowDown}");
    expect(screen.getByRole("link", { name: /^Net soon/ })).toHaveFocus();
    await userEvent.keyboard("j");
    expect(screen.getByRole("link", { name: /^Net later/ })).toHaveFocus();
    await userEvent.keyboard("k");
    expect(screen.getByRole("link", { name: /^Net soon/ })).toHaveFocus();
    await userEvent.keyboard("{ArrowUp}");
    expect(screen.getByRole("link", { name: /^Net live/ })).toHaveFocus();
    expect(tabbable()).toEqual([screen.getByRole("link", { name: /^Net live/ })]);
  });

  it("moves between the title and the star with Left/Right and Home/End", async () => {
    render(<TimelineView {...props({ sections: three(), signedIn: true })} />);
    screen.getByRole("link", { name: /^Net soon/ }).focus();

    await userEvent.keyboard("{ArrowRight}");
    expect(screen.getByRole("button", { name: "Favorite Net soon" })).toHaveFocus();
    await userEvent.keyboard("{Home}");
    expect(screen.getByRole("link", { name: /^Net soon/ })).toHaveFocus();
    await userEvent.keyboard("{End}");
    expect(screen.getByRole("button", { name: "Favorite Net soon" })).toHaveFocus();
    await userEvent.keyboard("{ArrowLeft}");
    expect(screen.getByRole("link", { name: /^Net soon/ })).toHaveFocus();
  });

  it("jumps to the first and last row of the whole results with Ctrl+Home/End", async () => {
    render(<TimelineView {...props({ sections: three() })} />);
    screen.getByRole("link", { name: /^Net soon/ }).focus();

    await userEvent.keyboard("{Control>}{End}{/Control}");
    expect(screen.getByRole("link", { name: /^Net later/ })).toHaveFocus();
    await userEvent.keyboard("{Control>}{Home}{/Control}");
    expect(screen.getByRole("link", { name: /^Net live/ })).toHaveFocus();
  });

  it("binds none of the console's keys: w, x, t, p, Backspace and Alt+↑↓ do nothing and prevent nothing", () => {
    const onToggleFavorite = vi.fn(async () => {});
    const onAnnounce = vi.fn();
    render(<TimelineView {...props({ sections: three(), signedIn: true, onToggleFavorite, onAnnounce })} />);
    const link = screen.getByRole("link", { name: /^Net soon/ });
    link.focus();
    for (const key of ["w", "x", "t", "p", "Backspace"]) {
      expect(fireEvent.keyDown(link, { key })).toBe(true);
    }
    expect(fireEvent.keyDown(link, { key: "ArrowDown", altKey: true })).toBe(true);
    expect(fireEvent.keyDown(link, { key: "ArrowUp", altKey: true })).toBe(true);
    expect(document.activeElement).toBe(link);
    expect(onToggleFavorite).not.toHaveBeenCalled();
    expect(onAnnounce).not.toHaveBeenCalled();
  });

  it("toggles the focused row's favorite with f and says so", async () => {
    const onToggleFavorite = vi.fn(async () => {});
    const onAnnounce = vi.fn();
    render(<TimelineView {...props({ sections: three(), signedIn: true, onToggleFavorite, onAnnounce })} />);
    screen.getByRole("link", { name: /^Net soon/ }).focus();

    await userEvent.keyboard("f");
    expect(onToggleFavorite).toHaveBeenCalledWith("def-soon", true);
    // Announced only once the write has succeeded.
    await waitFor(() => expect(onAnnounce).toHaveBeenCalledWith("Added to favorites"));
  });

  it("tells a signed-out visitor f needs a sign-in, and changes nothing", async () => {
    const onToggleFavorite = vi.fn(async () => {});
    const onAnnounce = vi.fn();
    render(<TimelineView {...props({ sections: three(), onToggleFavorite, onAnnounce })} />);
    screen.getByRole("link", { name: /^Net soon/ }).focus();

    await userEvent.keyboard("f");
    expect(onToggleFavorite).not.toHaveBeenCalled();
    expect(onAnnounce).toHaveBeenCalledWith("Sign in to save favorites");
  });

  it("keeps the current row by net, not position, when the rows re-render", async () => {
    const { rerender } = render(<TimelineView {...props({ sections: three() })} />);
    screen.getByRole("link", { name: /^Net soon/ }).focus();
    await userEvent.keyboard("{ArrowDown}");
    expect(screen.getByRole("link", { name: /^Net later/ })).toHaveFocus();

    // A new net lands ahead of it; the current row must stay "Net later".
    rerender(
      <TimelineView
        {...props({
          sections: buildTimeline(
            [net("live", "2026-10-12T21:19:00Z")],
            [net("new", "2026-10-12T22:10:00Z"), net("soon", "2026-10-12T22:22:00Z"), net("later", "2026-10-13T01:30:00Z")],
            NOW,
            CLOCK,
          ),
        })}
      />,
    );
    expect(tabbable()).toEqual([screen.getByRole("link", { name: /^Net later/ })]);
  });

  it("makes the nearest following row current when the current one disappears", async () => {
    const { rerender } = render(<TimelineView {...props({ sections: three() })} />);
    screen.getByRole("link", { name: /^Net soon/ }).focus();
    await userEvent.keyboard("{ArrowDown}{ArrowUp}");

    rerender(
      <TimelineView
        {...props({
          sections: buildTimeline([net("live", "2026-10-12T21:19:00Z")], [net("later", "2026-10-13T01:30:00Z")], NOW, CLOCK),
        })}
      />,
    );
    expect(tabbable()).toEqual([screen.getByRole("link", { name: /^Net later/ })]);
  });

  it("keeps DOM focus on the current net when a re-render moves it to another section", async () => {
    const { rerender } = render(<TimelineView {...props({ sections: three() })} />);
    screen.getByRole("link", { name: /^Net soon/ }).focus();

    rerender(
      <TimelineView
        {...props({
          sections: buildTimeline(
            [net("live", "2026-10-12T21:19:00Z"), net("soon", "2026-10-12T21:55:00Z")],
            [net("later", "2026-10-13T01:30:00Z")],
            NOW,
            CLOCK,
          ),
        })}
      />,
    );
    expect(screen.getByRole("link", { name: /^Net soon/ })).toHaveFocus();
  });

  it("moves DOM focus to the nearest following row when the focused one disappears", () => {
    const { rerender } = render(<TimelineView {...props({ sections: three() })} />);
    screen.getByRole("link", { name: /^Net soon/ }).focus();

    rerender(
      <TimelineView
        {...props({
          sections: buildTimeline([net("live", "2026-10-12T21:19:00Z")], [net("later", "2026-10-13T01:30:00Z")], NOW, CLOCK),
        })}
      />,
    );
    expect(screen.getByRole("link", { name: /^Net later/ })).toHaveFocus();
  });

  it("leaves DOM focus alone when it was outside the results during a re-render", () => {
    const { rerender } = render(
      <>
        <input aria-label="Outside" />
        <TimelineView {...props({ sections: three() })} />
      </>,
    );
    screen.getByLabelText("Outside").focus();

    rerender(
      <>
        <input aria-label="Outside" />
        <TimelineView
          {...props({
            sections: buildTimeline([net("live", "2026-10-12T21:19:00Z")], [net("later", "2026-10-13T01:30:00Z")], NOW, CLOCK),
          })}
        />
      </>,
    );
    expect(screen.getByLabelText("Outside")).toHaveFocus();
  });

  it("reaches the last cell of the last row with Ctrl+End", async () => {
    render(<TimelineView {...props({ sections: three(), signedIn: true })} />);
    screen.getByRole("link", { name: /^Net soon/ }).focus();

    await userEvent.keyboard("{Control>}{End}{/Control}");
    expect(screen.getByRole("button", { name: "Favorite Net later" })).toHaveFocus();
  });

  it("unfavorites an already favorited row with f, and leaves Ctrl+F to the browser", async () => {
    const onToggleFavorite = vi.fn(async () => {});
    const onAnnounce = vi.fn();
    render(
      <TimelineView
        {...props({ sections: three(), signedIn: true, favoritedIds: new Set(["def-soon"]), onToggleFavorite, onAnnounce })}
      />,
    );
    screen.getByRole("link", { name: /^Net soon/ }).focus();

    await userEvent.keyboard("{Control>}f{/Control}");
    expect(onToggleFavorite).not.toHaveBeenCalled();

    await userEvent.keyboard("f");
    expect(onToggleFavorite).toHaveBeenCalledWith("def-soon", false);
    await waitFor(() => expect(onAnnounce).toHaveBeenCalledWith("Removed from favorites"));
  });

  it("sends one write per row while its f toggle is still in flight", async () => {
    let settle: () => void = () => {};
    const onToggleFavorite = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          settle = resolve;
        }),
    );
    render(<TimelineView {...props({ sections: three(), signedIn: true, onToggleFavorite })} />);
    screen.getByRole("link", { name: /^Net soon/ }).focus();

    await userEvent.keyboard("ff");
    expect(onToggleFavorite).toHaveBeenCalledTimes(1);
    settle();
    await waitFor(() => expect(onToggleFavorite).toHaveBeenCalledTimes(1));
  });
});

describe("TimelineView texture, merged windows and live accent", () => {
  const thisWeekOnly = (): TimelineViewProps["sections"] =>
    buildTimeline([], [net("thu", "2026-10-15T23:30:00Z")], NOW, CLOCK);

  it("merges adjacent empty upcoming windows into one heading and one line, and never merges On the air", () => {
    render(<TimelineView {...props({ sections: thisWeekOnly() })} />);
    const headings = screen.getAllByRole("heading", { level: 2 });
    expect(headings).toHaveLength(3);
    expect(headings[0]).toHaveAccessibleName(/^On the air/);
    expect(headings[1]).toHaveAccessibleName(/^Next hour,? later today and tomorrow,? 0 nets$/);
    expect(headings[1]).toHaveTextContent(/Next hour · Later today · Tomorrow · 0/);
    expect(screen.getByText("Nothing in the next hour, later today or tomorrow.")).toBeInTheDocument();
    expect(screen.getByText("Nothing is live right now.")).toBeInTheDocument();
  });

  it("keeps a lone empty window under its own heading", () => {
    // Next hour holds a net, so Later today and Tomorrow merge; nothing else does.
    const sections = buildTimeline([], [net("soon", "2026-10-12T22:22:00Z"), net("thu", "2026-10-15T23:30:00Z")], NOW, CLOCK);
    const first = render(<TimelineView {...props({ sections })} />);
    expect(screen.getByRole("heading", { name: /^Later today,? and tomorrow/ })).toBeInTheDocument();
    first.unmount();

    const lone = buildTimeline([], [net("soon", "2026-10-12T22:22:00Z"), net("tom", "2026-10-13T23:30:00Z")], NOW, CLOCK);
    render(<TimelineView {...props({ sections: lone })} />);
    expect(screen.getByRole("heading", { name: /^Later today · 0\s+nets$/ })).toBeInTheDocument();
  });

  it("phrases the merged line with the filters when they are on", () => {
    render(<TimelineView {...props({ sections: thisWeekOnly(), filters: { band: "2m", mode: "FM", state: "CT" } })} />);
    expect(screen.getByText("Nothing on 2m FM in CT in the next hour, later today or tomorrow.")).toBeInTheDocument();
  });

  it("carries the active filter summary in a merged heading, as in every other heading", () => {
    const filters = { band: "2m", mode: "FM", state: "CT" };
    render(<TimelineView {...props({ sections: thisWeekOnly(), filters })} />);
    const summary = describeFilters(filters)?.summary ?? "";
    expect(summary).not.toBe("");
    const single = screen.getByRole("heading", { name: /^On the air/ });
    const merged = screen.getAllByRole("heading", { level: 2 })[1];
    expect(single.textContent).toContain(summary);
    expect(merged.textContent).toContain(summary);
    expect(merged).toHaveAccessibleName(new RegExp(`0 nets\\W+${summary}$`));
  });

  it("sets a live row's elapsed time in the sans face, unlike the clocks", () => {
    const { container } = render(<TimelineView {...props()} />);
    const elapsed = within(container.querySelector("#discovery-occ-live-rail") as HTMLElement).getByText("41 min in");
    expect(elapsed.closest(".mono")).toBeNull();
    const clock = within(container.querySelector("#discovery-occ-soon-rail") as HTMLElement).getByText(/^6:22/);
    expect(clock.closest(".mono")).not.toBeNull();
  });

  it("never merges windows from a cut collection, and never calls them empty", () => {
    render(<TimelineView {...props({ sections: thisWeekOnly(), truncated: { activeNow: false, upcoming: true } })} />);
    expect(screen.queryByText(/^Nothing in the next hour/)).toBeNull();
    expect(screen.queryByRole("heading", { name: /later today and tomorrow/ })).toBeNull();
  });

  it("marks On the air as live only while something is live", () => {
    const { rerender } = render(<TimelineView {...props()} />);
    expect(screen.getByRole("heading", { name: /^On the air/ })).toHaveAttribute("data-live", "true");
    expect(screen.getByRole("heading", { name: /^On the air/ }).querySelector('[aria-hidden="true"]')).not.toBeNull();

    rerender(<TimelineView {...props({ sections: thisWeekOnly() })} />);
    expect(screen.getByRole("heading", { name: /^On the air/ })).toHaveAttribute("data-live", "false");
    expect(screen.getByRole("heading", { name: /^On the air/ }).querySelector('[aria-hidden="true"]')).toBeNull();
  });

  it("puts a symbol before a live row's word on a phone, where no node draws", () => {
    const { container } = render(<TimelineView {...props()} />);
    const liveRail = container.querySelector("#discovery-occ-live-rail") as HTMLElement;
    const upcomingRail = container.querySelector("#discovery-occ-soon-rail") as HTMLElement;
    const dot = liveRail.querySelector(".discovery-rail-live-dot");
    expect(dot).toHaveAttribute("aria-hidden", "true");
    expect(within(liveRail).getByText("Live").firstChild).toBe(dot);
    expect(upcomingRail.querySelector(".discovery-rail-live-dot")).toBeNull();

    // jsdom applies no stylesheet, so the breakpoint is read from the source:
    // hidden where the filled node marks the row, shown where nodes do not draw.
    const css = readFileSync(resolve(dirname(expect.getState().testPath ?? ""), "timeline.css"), "utf8");
    const phone = css.slice(css.indexOf("@media (max-width: 639px)"));
    const rule = (source: string): string | undefined =>
      /\.discovery-rail-live-dot\s*\{([^}]*)\}/.exec(source)?.[1];
    expect(rule(css.slice(0, css.indexOf("@media (max-width: 639px)")))).toMatch(/display:\s*none/);
    expect(rule(phone)).toMatch(/display:\s*inline-block/);
  });

  it("draws the spine only under the time sort, and marks live rows for a filled node", () => {
    const { container, rerender } = render(<TimelineView {...props()} />);
    const list = container.querySelector(".discovery-list") as HTMLElement;
    expect(list).toHaveAttribute("data-spine", "true");
    const liveRow = screen.getByRole("link", { name: /^Net live/ }).closest('[role="row"]');
    const upcomingRow = screen.getByRole("link", { name: /^Net soon/ }).closest('[role="row"]');
    expect(liveRow).toHaveAttribute("data-live", "true");
    expect(upcomingRow).toHaveAttribute("data-live", "false");

    rerender(<TimelineView {...props({ sortKey: "name" })} />);
    expect(container.querySelector(".discovery-list")).toHaveAttribute("data-spine", "false");
  });
});
