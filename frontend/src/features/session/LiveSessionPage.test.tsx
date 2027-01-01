// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RouterProvider, createMemoryRouter } from "react-router";

import { LiveSessionPage } from "./LiveSessionPage";
import { ROLE_NAMES } from "./capabilities";
import { goToMissLine } from "./magicBarActions";
import { PAUSED_LINE } from "./useArrangement";
import { ARRANGED_NOTE_ARRANGER, ARRANGED_NOTE_OBSERVER } from "./RosterGrid";
import { connectionPresentation } from "./ConnectionStatus";
import { messageForProblemType } from "../../errors/problemMessages";
import { expectNoAxeViolations } from "../../test/axe";
import { ALERT_HOLD_MS, ALERT_WINDOW_MS, CLEAR_THEN_WRITE_MS, alertText, connectionText } from "./alertQueue";
import { jsonResponse } from "../../test/fetchStubs";

// A session carries its ways IN, not one frequency. The fixtures
// below reach the net on one HF connection unless a test says otherwise.
function hfWay(plannedFrequencyHz = 14_230_000) {
  return {
    id: "00000000-0000-0000-0000-000000001604",
    position: 0,
    kind: "hf",
    plannedFrequencyHz,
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
  };
}


/** A no-op WebSocket so the stream never opens a real connection in jsdom. */
class NoopWebSocket {
  onopen: (() => void) | null = null;
  onmessage: (() => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  readonly url: string;
  constructor(url: string) {
    this.url = url;
  }
  close(): void {}
}

/**
 * A WebSocket stand-in whose `onopen`/`onmessage` the test can invoke directly,
 * driving a live delta through the shipped stream wiring (the `defaultSocketFactory`
 * assigns these handlers and forwards `event.data`).
 */
class DrivableWebSocket {
  onopen: (() => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;
  onclose: ((event: { code: number }) => void) | null = null;
  onerror: (() => void) | null = null;
  readonly url: string;
  constructor(url: string) {
    this.url = url;
  }
  close(): void {}
}

const uuid = (n: number): string =>
  `00000000-0000-0000-0000-${n.toString(16).padStart(12, "0")}`;

function summary(overrides: Record<string, unknown> = {}) {
  return {
    id: uuid(1),
    definitionId: uuid(7),
    definitionVersion: 3,
    lifecycle: "live",
    connections: [hfWay(14_250_000)],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: 3,
    participantCount: 2,
    // Default to an Owner viewer so the existing owner-context assertions (close/
    // frequency/reorder/net-note controls and the magic bar) keep holding;
    // the relay-gate tests below override this to "relay".
    viewerRole: "owner",
    roster: [
      { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200) },
      { checkInId: uuid(43), callsign: "N1CCK", addedAt: "t", addedBy: uuid(200) },
    ],
    definition: {
      title: "Sunday Traffic Net",
      connections: [hfWay()],
      netCategory: "traffic",
      netType: "open",
    },
    ...overrides,
  };
}

function renderPage(
  fetchMock: ReturnType<typeof vi.fn>,
  options: {
    // `undefined` (the default) leaves `/api/accounts/me` to fall through to
    // `fetchMock` as before (harmless — most tests never inspect it); the
    // hand-off tests pass an explicit account to drive `isActiveNcs`.
    readonly account?: Record<string, unknown> | null;
    // The `GET …/roles` grants list — the hand-off targets and Revoke role…'s
    // stage both read it. Empty by default; a function answers each read afresh.
    readonly roles?: readonly Record<string, unknown>[] | (() => readonly Record<string, unknown>[]);
    // Answers each GET …/roles itself, for a test that holds or fails a read.
    readonly rolesResponse?: () => Promise<Response>;
  } = {},
) {
  const { account, roles = [], rolesResponse } = options;
  // The active NCS's page loads its hand-off targets from GET …/roles. Default
  // that read to an empty list so the blanket summary mocks don't feed it a
  // non-array.
  const callMock = fetchMock as unknown as (
    input: RequestInfo | URL,
    init?: RequestInit,
  ) => Promise<Response>;
  const wrapped = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input.toString();
    const method = (init?.method ?? "GET").toUpperCase();
    if (method === "GET" && url.endsWith("/roles")) {
      if (rolesResponse !== undefined) {
        return rolesResponse();
      }
      return Promise.resolve(jsonResponse(200, typeof roles === "function" ? roles() : roles));
    }
    if (account !== undefined && url.endsWith("/api/accounts/me")) {
      return Promise.resolve(
        account === null
          ? jsonResponse(401, { type: "/errors/unauthenticated", status: 401 })
          : jsonResponse(200, account),
      );
    }
    return callMock(input, init);
  });
  vi.stubGlobal("fetch", wrapped);
  const router = createMemoryRouter(
    [
      { path: "/net-sessions/:id", element: <LiveSessionPage /> },
      { path: "/sign-in", element: <div data-testid="sign-in" /> },
    ],
    { initialEntries: [`/net-sessions/${uuid(1)}`] },
  );
  render(<RouterProvider router={router} />);
  return router;
}

beforeEach(() => {
  vi.stubGlobal("WebSocket", NoopWebSocket as unknown as typeof WebSocket);
});

/** The magic bar's combobox. */
function barInput(): HTMLElement {
  return within(magicBarForm()).getByRole("combobox");
}

/** The live console's roster grid. */
function rosterGrid(): HTMLElement {
  return screen.getByRole("grid");
}

/** The callsigns of the drawn roster rows, in order. */
function rosterCallsigns(): (string | null)[] {
  return [...rosterGrid().querySelectorAll("[data-callsign]")].map((el) => el.textContent);
}

/** A drawn row's Station cell, found by its callsign. */
function stationCell(callsign: string): HTMLElement {
  return within(rosterGrid()).getByText(callsign).closest("td") as HTMLElement;
}

/** Puts focus on a row's Station cell, as a Tab or a click on the row does. */
function focusRow(callsign: string): void {
  act(() => stationCell(callsign).focus());
}

/** The magic bar, found by its form name. */
function magicBarForm(): HTMLElement {
  return screen.getByRole("form", { name: /check in or run an action/i });
}

/** The Session menu's trigger. */
function sessionTrigger(): HTMLElement {
  return screen.getByRole("button", { name: "Session" });
}

/** The ids of the Session menu's action items, opening it first. */
async function menuActionIds(user: ReturnType<typeof userEvent.setup>): Promise<(string | null)[]> {
  await user.click(sessionTrigger());
  const menu = screen.getByRole("menu");
  const separator = menu.querySelector("[role='separator']") as Element;
  return [...menu.querySelectorAll("[data-menu-item]")]
    .filter((item) => item.compareDocumentPosition(separator) & Node.DOCUMENT_POSITION_FOLLOWING)
    .map((item) => item.getAttribute("data-menu-item"));
}

/** One Session menu item by its action id. */
function menuItem(id: string): HTMLElement {
  return screen.getByRole("menu").querySelector(`[data-menu-item="${id}"]`) as HTMLElement;
}

/** A connection's frequency pill. */
function freqPill(connectionId = "00000000-0000-0000-0000-000000001604"): HTMLElement {
  return document.querySelector(`[data-freq-pill="${connectionId}"]`) as HTMLElement;
}

afterEach(() => {
  vi.unstubAllGlobals();
});

/** The load-failure alert: the page's alert that is not its empty channel-4 region. */
async function loadFailureAlert(): Promise<HTMLElement> {
  return waitFor(() => {
    const alert = screen.getAllByRole("alert").find((el) => !el.hasAttribute("data-channel"));
    expect(alert).toBeDefined();
    return alert as HTMLElement;
  });
}

/** A WebSocket stand-in list the test can drive. */
function stubDrivableSockets(): DrivableWebSocket[] {
  const sockets: DrivableWebSocket[] = [];
  vi.stubGlobal(
    "WebSocket",
    class extends DrivableWebSocket {
      constructor(url: string) {
        super(url);
        sockets.push(this);
      }
    } as unknown as typeof WebSocket,
  );
  return sockets;
}

/**
 * Any frame proves the stream current, so the transport goes live: roll-call
 * actions (`w` included) wait for it, as they need the fold to be current.
 */
async function streamGoesLive(sockets: DrivableWebSocket[]): Promise<void> {
  await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
  const socket = sockets[sockets.length - 1] as DrivableWebSocket;
  act(() => {
    socket.onopen?.();
    socket.onmessage?.({
      data: JSON.stringify({ type: "next", seq: 3, next: null, roundComplete: false }),
    } as MessageEvent);
  });
}

describe("LiveSessionPage", () => {
  it("renders the folded roster in seq order once the snapshot loads", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    expect(await screen.findByText("W1AW")).toBeInTheDocument();
    expect(rosterCallsigns()).toEqual(["W1AW", "N1CCK"]);
  });

  it("renders the connection status and the read-only operating frequency", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    // Initial connection is catching-up until the live stream confirms.
    expect(
      screen.getByText(connectionPresentation("catching-up").label),
    ).toBeInTheDocument();
    // The header's pill for the HF connection carries the folded frequency.
    expect(freqPill()).toHaveAttribute("data-frequency-hz", "14250000");
  });

  it("offers Close net… in a live session's menu, which asks first and gives focus back to the trigger on Cancel", async () => {
    const user = userEvent.setup();
    const sockets = stubDrivableSockets();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    await user.click(sessionTrigger());
    await user.click(menuItem("close-net"));
    const question = screen.getByRole("alertdialog");
    await user.click(within(question).getByRole("button", { name: /cancel/i }));

    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(sessionTrigger()).toHaveFocus();
    expect(fetchMock.mock.calls.some(([url]) => String(url).endsWith("/close"))).toBe(false);
    expect(screen.queryByRole("button", { name: /start net/i })).not.toBeInTheDocument();
  });

  it("offers a Start Net control for a closed session instead of Close", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, summary({ lifecycle: "closed" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(screen.getByRole("button", { name: /start net/i })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /close net/i })).not.toBeInTheDocument();
  });

  it("makes a live session's tunable pill open Change frequency… in the bar with its connection chosen", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(freqPill().tagName).toBe("BUTTON");
    await user.click(freqPill());

    expect(barInput()).toHaveFocus();
    expect(magicBarForm().querySelectorAll("[data-chain-chip]")).toHaveLength(2);
  });

  it("puts the magic bar on the console of a live session", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(within(magicBarForm()).getByRole("combobox")).toBeEnabled();
  });

  it("has no magic bar once the session is closed", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, summary({ lifecycle: "closed" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(
      screen.queryByRole("form", { name: /check in or run an action/i }),
    ).not.toBeInTheDocument();
  });

  it("Go to moves focus to the station's roster row, even for a Relay", async () => {
    const user = userEvent.setup();
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, summary({ viewerRole: "relay" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await user.type(barInput(), "W1AW{Enter}");

    expect(document.activeElement).toBe(stationCell("W1AW"));
  });

  it("Correct a field… opens the detail modal at that field", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockImplementation((url: string) =>
      Promise.resolve(
        String(url).endsWith("/lock")
          ? jsonResponse(200, { holderCallsign: "N1CCK", expiresAt: "2099-01-01T00:00:00Z" })
          : jsonResponse(200, summary()),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await user.type(barInput(), "correct{Enter}w1aw{Enter}grid{Enter}");

    const dialog = await screen.findByRole("dialog");
    expect(document.activeElement).toBe(within(dialog).getByLabelText(/^grid$/i));
  });

  it("returns focus to the bar, not the grid, when the modal Correct a field… opened closes", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockImplementation((url: string) =>
      Promise.resolve(
        String(url).endsWith("/lock")
          ? jsonResponse(200, { holderCallsign: "N1CCK", expiresAt: "2099-01-01T00:00:00Z" })
          : jsonResponse(200, summary()),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await user.type(barInput(), "correct{Enter}w1aw{Enter}grid{Enter}");
    await screen.findByRole("dialog");
    await user.keyboard("{Escape}");

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(document.activeElement).toBe(barInput());
  });

  it("appends a roster row when a checkin.added delta folds in over the WS", async () => {
    // The roster binds to the folded state, so an authoritative
    // checkin.added delta over the WS appends the row through the shipped
    // WS→reducer→roster path — no manual store poke from the control.
    const sockets: DrivableWebSocket[] = [];
    vi.stubGlobal(
      "WebSocket",
      class extends DrivableWebSocket {
        constructor(url: string) {
          super(url);
          sockets.push(this);
        }
      } as unknown as typeof WebSocket,
    );
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(screen.queryByText("K2ABC")).not.toBeInTheDocument();

    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1];
    act(() => {
      socket.onopen?.();
      socket.onmessage?.({
        data: JSON.stringify({
          type: "event",
          seq: 4,
          at: "2026-07-16T00:01:00Z",
          kind: "checkin.added",
          payload: { checkInId: uuid(99), callsign: "K2ABC" },
        }),
      } as MessageEvent);
    });

    expect(await screen.findByText("K2ABC")).toBeInTheDocument();
  });

  it("reorders every open console when the precedence delta folds in over the WS", async () => {
    // The precedence button's delta is a roster.arranged now, so the console
    // reorders only if the reducer folds that kind.
    const sockets: DrivableWebSocket[] = [];
    vi.stubGlobal(
      "WebSocket",
      class extends DrivableWebSocket {
        constructor(url: string) {
          super(url);
          sockets.push(this);
        }
      } as unknown as typeof WebSocket,
    );
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1];
    act(() => {
      socket.onopen?.();
      socket.onmessage?.({
        data: JSON.stringify({
          type: "event",
          seq: 4,
          at: "2026-07-16T00:01:00Z",
          kind: "roster.arranged",
          payload: { order: [uuid(43), uuid(42)], arranged: false },
        }),
      } as MessageEvent);
    });

    await waitFor(() => expect(rosterCallsigns()).toEqual(["N1CCK", "W1AW"]));
  });

  it("draws no Session menu and no pill button on a closed session, its title still the page's h1", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, summary({ lifecycle: "closed" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(screen.queryByRole("button", { name: "Session" })).not.toBeInTheDocument();
    expect(document.querySelector("button[data-freq-pill]")).toBeNull();
    expect(screen.getByRole("heading", { level: 1 })).toBeInTheDocument();
  });

  it("updates the frequency pill live when a frequency.changed delta folds in", async () => {
    // The pill binds to the folded CONNECTION
    // the delta names, so an authoritative frequency.changed over the WS
    // re-renders it without a manual store poke — proving the shipped
    // WS→reducer→pill path.
    const sockets: DrivableWebSocket[] = [];
    vi.stubGlobal(
      "WebSocket",
      class extends DrivableWebSocket {
        constructor(url: string) {
          super(url);
          sockets.push(this);
        }
      } as unknown as typeof WebSocket,
    );
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(freqPill()).toHaveAttribute("data-frequency-hz", "14250000");

    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1];
    act(() => {
      socket.onopen?.();
      socket.onmessage?.({
        data: JSON.stringify({
          type: "event",
          seq: 4,
          at: "2026-07-16T00:01:00Z",
          kind: "frequency.changed",
          payload: {
            connectionId: "00000000-0000-0000-0000-000000001604",
            operatingFrequencyHz: 7_200_000,
          },
        }),
      } as MessageEvent);
    });

    await waitFor(() => expect(freqPill()).toHaveAttribute("data-frequency-hz", "7200000"));
  });

  it("redirects a signed-out visitor to /sign-in (self-gating on 401)", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(401, {}));
    renderPage(fetchMock);

    expect(await screen.findByTestId("sign-in")).toBeInTheDocument();
  });

  it("shows the mapped problem message in an alert on a non-owner 403", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(403, { type: "/errors/forbidden", status: 403 }));
    renderPage(fetchMock);

    const alert = await loadFailureAlert();
    expect(alert).toHaveTextContent(messageForProblemType("/errors/forbidden"));
  });

  it("fully resets when navigating to a different session id on the same route", async () => {
    // Mirrors Start Net's re-run flow: the SAME `/net-sessions/:id` route
    // renders a new id after navigation, reusing the route's element — the
    // previous session's store/roster must not bleed through.
    const fetchMock = vi.fn((input: RequestInfo | URL) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url.includes(uuid(2))) {
        return Promise.resolve(
          jsonResponse(
            200,
            summary({
              id: uuid(2),
              roster: [
                { checkInId: uuid(99), callsign: "K2ABC", addedAt: "t", addedBy: uuid(200) },
              ],
              participantCount: 1,
            }),
          ),
        );
      }
      return Promise.resolve(jsonResponse(200, summary()));
    });
    const router = renderPage(fetchMock);
    await screen.findByText("W1AW");

    await router.navigate(`/net-sessions/${uuid(2)}`);

    await screen.findByText("K2ABC");
    expect(screen.queryByText("W1AW")).not.toBeInTheDocument();
    expect(screen.queryByText("N1CCK")).not.toBeInTheDocument();
  });

  it("renders an optimistic pending row on submit and reconciles it on the matching echo (no duplicate)", async () => {
    // The magic bar is the live caller of the optimistic map. A
    // submit renders a dimmed pending row immediately; the authoritative
    // checkin.added echoing the SAME clientEventId folds it into a single
    // authoritative row via the shipped WS→reducer→reconcilePending path.
    const user = userEvent.setup();
    const sockets: DrivableWebSocket[] = [];
    vi.stubGlobal(
      "WebSocket",
      class extends DrivableWebSocket {
        constructor(url: string) {
          super(url);
          sockets.push(this);
        }
      } as unknown as typeof WebSocket,
    );
    // A fresh Response per call: the snapshot GET and the check-ins POST each
    // read a body, and a Response body can only be consumed once.
    const fetchMock = vi
      .fn()
      .mockImplementation(() => Promise.resolve(jsonResponse(200, summary({ roster: [] }))));
    renderPage(fetchMock);

    await screen.findByRole("form", { name: /check in or run an action/i });
    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1];
    // Any frame proves the stream current; until then a commit is held.
    act(() => {
      socket.onopen?.();
      socket.onmessage?.({
        data: JSON.stringify({ type: "snapshot", session: summary({ roster: [] }) }),
      } as MessageEvent);
    });
    await user.type(barInput(), "K2ABC{Enter}");

    // The dimmed optimistic row appears before any echo.
    const optimistic = await screen.findByText("K2ABC");
    expect(optimistic.closest("[role='row']")?.getAttribute("data-state")).toBe("pending");

    // The clientEventId the row was minted with is the one the POST carried.
    await waitFor(() =>
      expect(fetchMock.mock.calls.some(([url]) => String(url).endsWith("/check-ins"))).toBe(true),
    );
    const postCall = fetchMock.mock.calls.find(([url]) =>
      String(url).endsWith("/check-ins"),
    ) as [string, RequestInit];
    const clientEventId = (JSON.parse(postCall[1].body as string) as { clientEventId: string })
      .clientEventId;
    expect(clientEventId).toBeTruthy();

    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({
          type: "event",
          seq: 4,
          at: "2026-07-16T00:01:00Z",
          kind: "checkin.added",
          payload: { checkInId: uuid(99), callsign: "K2ABC", clientEventId },
        }),
      } as MessageEvent);
    });

    // Reconciled to exactly one authoritative row: the account-less callsign
    // stands in the roster.
    await waitFor(() => {
      expect(screen.getByText("K2ABC").closest("[role='row']")?.getAttribute("data-state")).toBe("none");
    });
    expect(screen.getAllByText("K2ABC")).toHaveLength(1);
  });

  it("shows a Staff-entered source badge on every operator roster row", async () => {
    // Each staff-entered check-in carries the amber
    // Staff badge on the operator console.
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const badges = document.querySelectorAll('[data-source="staff"]');
    expect(badges.length).toBe(2); // W1AW + N1CCK
  });

  it("puts the keys legend on the breadcrumb line, and the roster is no live region", async () => {
    // The roster never announces: every row change, a late callbook name
    // included, would be read out. The operator's own check-ins are confirmed
    // on the decision status (channel 1) instead.
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const legend = screen.getByRole("group", { name: /keyboard shortcuts/i });
    expect(legend.closest("[data-breadcrumb-line]")).not.toBeNull();
    expect(rosterGrid().closest("[aria-live]")).toBeNull();
    expect(rosterGrid().querySelector("[aria-live]")).toBeNull();
  });

  it("the n hotkey focuses the magic bar from elsewhere on the console", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const legend = screen.getByRole("group", { name: /keyboard shortcuts/i });
    within(legend).getByText("w").focus(); // a focusable, non-input element
    await user.keyboard("n");

    expect(document.activeElement).toBe(barInput());
  });

  it("w on a roster grid cell sets that row's station working, with the folded roll seq", async () => {
    // Focus a row's cell, press `w`, and the console POSTs the cursor move to
    // the worked-station endpoint with that row's checkInId and the roll seq it
    // has folded (a fixture without one folds 0).
    const user = userEvent.setup();
    const sockets = stubDrivableSockets();
    const fetchMock = vi
      .fn()
      .mockImplementation(() => Promise.resolve(jsonResponse(200, summary())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    focusRow("W1AW");
    await user.keyboard("w");

    await waitFor(() => {
      const call = fetchMock.mock.calls.find(([url]) =>
        String(url).endsWith("/worked-station"),
      ) as [string, RequestInit] | undefined;
      expect(call).toBeTruthy();
      expect(JSON.parse(call![1].body as string)).toEqual({ checkInId: uuid(42), expectedRollSeq: 0 });
    });
  });

  it("ignores OS auto-repeat keydown events on w in the grid", async () => {
    // Holding `w` down fires a stream of keydown events with `repeat: true`
    // after the first. Unlike the `n` hotkey (which just moves focus and is
    // harmless to re-fire), `w` triggers a network mutation each time — a
    // held key must not flood `/worked-station` with overlapping requests.
    const sockets = stubDrivableSockets();
    const fetchMock = vi
      .fn()
      .mockImplementation(() => Promise.resolve(jsonResponse(200, summary())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    focusRow("W1AW");

    fireEvent.keyDown(stationCell("W1AW"), { key: "w", repeat: false });
    fireEvent.keyDown(stationCell("W1AW"), { key: "w", repeat: true });
    fireEvent.keyDown(stationCell("W1AW"), { key: "w", repeat: true });

    await waitFor(() => {
      const calls = fetchMock.mock.calls.filter(([url]) => String(url).endsWith("/worked-station"));
      expect(calls).toHaveLength(1);
    });
  });

  it("ignores a second w press in the grid while the first is still in flight", async () => {
    // A fast double real (non-repeat) press before the first request settles
    // must not fire a second overlapping POST — the second press races the
    // first's still-stale `session.workingCheckInId` closure value and could
    // flip-flop the cursor.
    const sockets = stubDrivableSockets();
    let resolveFirst: ((value: Response) => void) | undefined;
    const fetchMock = vi.fn().mockImplementation((url: unknown) => {
      if (String(url).endsWith("/worked-station")) {
        return new Promise<Response>((resolve) => {
          resolveFirst = resolve;
        });
      }
      return Promise.resolve(jsonResponse(200, summary()));
    });
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    focusRow("W1AW");

    fireEvent.keyDown(stationCell("W1AW"), { key: "w", repeat: false });
    fireEvent.keyDown(stationCell("W1AW"), { key: "w", repeat: false });

    const calls = fetchMock.mock.calls.filter(([url]) => String(url).endsWith("/worked-station"));
    expect(calls).toHaveLength(1);

    resolveFirst?.(jsonResponse(200, summary()));
    await waitFor(() => expect(resolveFirst).toBeDefined());
  });

  it("w in the grid posts nothing while the stream is still catching up, and channel 1 says why", async () => {
    const user = userEvent.setup();
    stubDrivableSockets();
    const fetchMock = vi
      .fn()
      .mockImplementation(() => Promise.resolve(jsonResponse(200, summary())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    focusRow("W1AW");
    await user.keyboard("w");

    const calls = fetchMock.mock.calls.filter(([url]) => String(url).endsWith("/worked-station"));
    expect(calls).toHaveLength(0);
    const status = document.querySelector("[data-now-working-strip] [data-decision-status]");
    expect(status?.textContent).not.toBe("");
  });

  it("w is inert outside the grid, in a field or on the page", async () => {
    const user = userEvent.setup();
    const fetchMock = vi
      .fn()
      .mockImplementation(() => Promise.resolve(jsonResponse(200, summary())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    // A row was current, then focus left the grid: `w` belongs to the grid only.
    focusRow("W1AW");
    await user.click(barInput());
    await user.keyboard("w");
    fireEvent.keyDown(document.body, { key: "w" });

    const workedCall = fetchMock.mock.calls.find(([url]) =>
      String(url).endsWith("/worked-station"),
    );
    expect(workedCall).toBeUndefined();
  });

  it("w after the focused row was removed acts on the row focus moved to, never the removed one", async () => {
    // A `w` against a check-in that no longer exists would 404. Removing the
    // focused row moves focus (and the current row) to the next one.
    const user = userEvent.setup();
    const sockets: DrivableWebSocket[] = [];
    vi.stubGlobal(
      "WebSocket",
      class extends DrivableWebSocket {
        constructor(url: string) {
          super(url);
          sockets.push(this);
        }
      } as unknown as typeof WebSocket,
    );
    const fetchMock = vi
      .fn()
      .mockImplementation(() => Promise.resolve(jsonResponse(200, summary())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    focusRow("W1AW");

    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1];
    act(() => {
      socket.onopen?.();
      socket.onmessage?.({
        data: JSON.stringify({
          type: "event",
          seq: 4,
          at: "2026-07-16T00:01:00Z",
          kind: "checkin.removed",
          payload: { checkInId: uuid(42) },
        }),
      } as MessageEvent);
    });
    await waitFor(() => expect(screen.queryByText("W1AW")).not.toBeInTheDocument());

    expect(document.activeElement).toBe(stationCell("N1CCK"));
    fetchMock.mockClear();
    await user.keyboard("w");

    await waitFor(() => {
      const call = fetchMock.mock.calls.find(([url]) => String(url).endsWith("/worked-station")) as
        | [string, RequestInit]
        | undefined;
      expect(call).toBeTruthy();
      expect(JSON.parse(call![1].body as string)).toMatchObject({ checkInId: uuid(43) });
    });
  });

  it("reports a refused set-working on the decision status instead of failing silently", async () => {
    // Review finding: the toggle once swallowed every fetch failure (403/404/
    // 409) with a bare `catch {}`, so an operator pressing `w` saw nothing at
    // all. The refusal now stands on channel 1, the console's one status.
    const user = userEvent.setup();
    const sockets = stubDrivableSockets();
    const fetchMock = vi.fn().mockImplementation((url: unknown) => {
      if (String(url).endsWith("/worked-station")) {
        return Promise.resolve(
          jsonResponse(403, { type: "/errors/forbidden", status: 403 }),
        );
      }
      return Promise.resolve(jsonResponse(200, summary()));
    });
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    focusRow("W1AW");
    await user.keyboard("w");

    await waitFor(() =>
      expect(document.querySelector("[data-decision-status]")).toHaveTextContent(
        messageForProblemType("/errors/forbidden"),
      ),
    );
  });

  it("opens the net note, seeded from the fold, from Net note… in the menu, and Cancel gives focus back to the trigger", async () => {
    const user = userEvent.setup();
    const sockets = stubDrivableSockets();
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, summary({ netNote: "Weekly traffic net" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    await user.click(sessionTrigger());
    await user.click(menuItem("net-note"));
    const dialog = screen.getByRole("dialog");
    expect((within(dialog).getByRole("textbox") as HTMLTextAreaElement).value).toBe("Weekly traffic net");
    await user.click(within(dialog).getByRole("button", { name: /cancel/i }));

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(sessionTrigger()).toHaveFocus();
  });

  it("opens the net note from the bar, saves it, confirms on channel 1 and gives focus back to the bar", async () => {
    const user = userEvent.setup();
    const sockets = stubDrivableSockets();
    const fetchMock = vi.fn().mockImplementation((url: unknown) =>
      Promise.resolve(
        jsonResponse(200, summary(String(url).endsWith("/net-note") ? { netNote: "Saved" } : {})),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    await user.click(barInput());
    await user.type(barInput(), "net note{Enter}");
    const dialog = screen.getByRole("dialog");
    await user.type(within(dialog).getByRole("textbox"), "Saved");
    await user.click(within(dialog).getByRole("button", { name: /save/i }));

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    const put = fetchMock.mock.calls.find(([url]) => String(url).endsWith("/net-note")) as [string, RequestInit];
    expect(JSON.parse(put[1].body as string)).toEqual({ note: "Saved" });
    expect(barInput()).toHaveFocus();
    const status = document.querySelector("[data-decision-status]");
    expect(status).not.toBeNull();
    expect(status!.textContent).not.toBe("");
  });

  it("has no WCAG 2.1 AA violations on the loaded page", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await expectNoAxeViolations(document.body);
  });

  it("wraps the console body in the shared Card chrome", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const card = document.querySelector('[style*="var(--rounded-xl)"]');
    expect(card).not.toBeNull();
    expect(card?.contains(rosterGrid())).toBe(true);
  });

  it("contains the roster's fixed-width columns inside a scrollable ResponsiveList, not the page body", async () => {
    // Regression: the roster's fixed-width columns were rendered
    // directly in the page body with no horizontal-scroll containment,
    // blowing the whole page out sideways on a normal desktop window
    // instead of scrolling inside their own container.
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const lists = screen.getAllByTestId("responsive-list");
    expect(lists.length).toBeGreaterThan(0);
    expect(
      lists.some((el) => el.contains(rosterGrid())),
    ).toBe(true);
  });

  it("draws the live header as one line: the h1 title first, then status, pills, stamp and the Session trigger last", async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(200, summary({ startedAt: "2026-07-16T00:00:00Z" })),
    );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const header = document.querySelector("[data-session-header]") as HTMLElement;
    const items = [...header.children];
    // No eyebrow before the title and no stat pair after the trigger: the
    // roster heading carries the count and the clock.
    expect(items[0]?.tagName).toBe("H1");
    expect(items.at(-1)?.contains(sessionTrigger())).toBe(true);
    expect(within(header).getByTestId("connection-status")).toBeInTheDocument();
    expect(header.querySelectorAll("[data-freq-pill]")).toHaveLength(1);
    expect(header.querySelector("[data-via-stamp]")).not.toBeNull();
    expect(screen.getAllByRole("heading", { level: 1 })).toHaveLength(1);
  });

  it("heads the live roster grid with its eight column headers, not the hidden strip", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(within(rosterGrid()).getAllByRole("columnheader")).toHaveLength(8);
    expect(screen.queryByTestId("roster-column-heads")).not.toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Roster" })).not.toBeInTheDocument();
  });

  it("keeps the grid, named by its heading, when the roster has no rows", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, summary({ roster: [], participantCount: 0 })));
    renderPage(fetchMock);

    await waitFor(() => expect(rosterGrid()).toBeInTheDocument());
    const heading = document.getElementById(rosterGrid().getAttribute("aria-labelledby") ?? "");
    expect(heading?.tagName).toBe("H2");
    expect(within(rosterGrid()).getAllByRole("row")).toHaveLength(1);
  });

  it("frames the console in an elevated panel on the shared content measure", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const page = screen.getByRole("main");
    expect(page).toHaveStyle({ maxWidth: "1200px" });

    const panel = document.querySelector("[data-session-header]")?.closest("section");
    expect(panel).toHaveStyle({
      background: "var(--surface)",
      boxShadow: "var(--shadow)",
      overflow: "hidden",
    });
  });

  it("bleeds the session header flush to the panel edge on the tonal gradient", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const header = document.querySelector("[data-session-header]") as HTMLElement;

    expect(header).toHaveStyle({ background: "var(--head-grad)" });
    // The old frame padded the whole body and then cancelled it with negative
    // margins on the header; the panel clips instead, so no compensation is
    // needed — and a stray negative margin would now pull the band outside it.
    expect(header.style.margin).toBe("");
  });

  it("has no control row: no v1 toolbar, no switch, and nothing between the strip, the bar and the grid", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary({ viewerRole: "net-control" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(document.querySelector("[data-toolbar]")).toBeNull();
    expect(screen.queryByRole("switch")).not.toBeInTheDocument();
    // Every focusable from the strip on lies in the strip, the bar or the grid.
    const strip = document.querySelector("[data-now-working-strip]") as HTMLElement;
    const focusable = [...document.querySelectorAll<HTMLElement>("button, input, textarea, select, a[href], [tabindex]")];
    const after = focusable.filter(
      (element) => strip.compareDocumentPosition(element) & Node.DOCUMENT_POSITION_FOLLOWING || strip.contains(element),
    );
    expect(
      after.filter(
        (element) => !strip.contains(element) && !magicBarForm().contains(element) && !rosterGrid().contains(element),
      ),
    ).toEqual([]);
  });

  it("states the way-in stamp in the header, following Take check-ins on… run from the menu", async () => {
    // Visibility is what makes an in-memory stamp acceptable
    // at all: after a reload it says, truthfully, that nothing is stamped —
    // so the operator never answers "what is this recording?" from memory.
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const stamp = (): Element => document.querySelector("[data-session-header] [data-via-stamp]") as Element;
    expect(stamp()).toHaveAttribute("data-via-stamp", "none");
    await user.click(sessionTrigger());
    await user.click(menuItem("take-check-ins-on"));
    await user.keyboard("{Enter}");

    expect(stamp()).toHaveAttribute("data-via-stamp", "set");
    expect(sessionTrigger()).toHaveFocus();
  });

  it("renders a wayfinding breadcrumb trail ending at the session title", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const nav = screen.getByRole("navigation", { name: /breadcrumb/i });
    expect(within(nav).getByText("Nets")).toBeInTheDocument();
    expect(within(nav).getByText(/sunday traffic net/i)).toBeInTheDocument();
  });

  // --- Relay add-only console render gate -------------------

  it("gives a granted relay the bar and a Session menu holding only its stamp, and no pill to retune", async () => {
    const user = userEvent.setup();
    const fetchMock = vi
      .fn()
      .mockResolvedValue(
        jsonResponse(200, summary({ viewerRole: "relay", netNote: "Weekly traffic net" })),
      );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    // PRESENT for a relay: the magic bar (LogCheckIn).
    expect(within(magicBarForm()).getByRole("combobox")).toBeEnabled();
    expect(freqPill().tagName).toBe("SPAN");
    expect(await menuActionIds(user)).toEqual(["take-check-ins-on"]);
    await user.keyboard("{Escape}");
    // The grid offers a Relay no pointer path to the modal (EditCheckIn =
    // Logger+): its callsigns are plain text, so the grid holds no button.
    expect(within(rosterGrid()).queryAllByRole("button")).toHaveLength(0);
  });

  it("hides the staff-only Report field in a relay's magic bar (EditStaffFields)", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, summary({ viewerRole: "relay" })));
    renderPage(fetchMock);

    const user = userEvent.setup();
    await screen.findByRole("form", { name: /check in or run an action/i });
    await user.type(barInput(), "KB1VTR");
    // The other Check in fields remain; the Report (mode-shaped, staff-only)
    // is gone for a relay.
    expect(within(magicBarForm()).getByLabelText(/relayed by/i)).toBeInTheDocument();
    expect(within(magicBarForm()).queryByLabelText(/signal report|rst|report/i)).not.toBeInTheDocument();
  });

  it("w in the grid is inert for a relay (SetWorkedStation is NCS-only)", async () => {
    const user = userEvent.setup();
    const fetchMock = vi
      .fn()
      .mockImplementation(() => Promise.resolve(jsonResponse(200, summary({ viewerRole: "relay" }))));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    focusRow("W1AW");
    await user.keyboard("w");

    const workedCall = fetchMock.mock.calls.find(([url]) =>
      String(url).endsWith("/worked-station"),
    );
    expect(workedCall).toBeUndefined();
  });

  it("offers the active NCS Hand off NCS… in the menu and posts the handoff through the bar", async () => {
    // Proves the affordance is offered to the CURRENT active NCS and invokes
    // the endpoint with the picked target.
    const user = userEvent.setup();
    const sockets = stubDrivableSockets();
    const account = {
      id: uuid(200),
      email: "nc@example.com",
      emailVerifiedAt: "2026-07-16T00:00:00Z",
      consentRequired: false,
      requiredTermsVersion: "1",
      callsign: "W1AW",
    };
    const fetchMock = vi.fn().mockImplementation((url: unknown) => {
      if (String(url).endsWith("/handoff")) {
        return Promise.resolve(
          jsonResponse(
            200,
            summary({
              viewerRole: "owner",
              controlState: "active",
              activeNcsAccountId: uuid(300),
            }),
          ),
        );
      }
      return Promise.resolve(
        jsonResponse(
          200,
          summary({
            viewerRole: "owner",
            controlState: "active",
            activeNcsAccountId: uuid(200),
          }),
        ),
      );
    });
    renderPage(fetchMock, {
      account,
      roles: [
        {
          accountId: uuid(300),
          callsign: "N1CCK",
          role: "net-control",
          grantedBy: uuid(200),
          grantedAt: "t",
        },
      ],
    });

    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    await user.click(sessionTrigger());
    // The targets load after the page; the open menu re-filters when they do.
    await waitFor(() => expect(menuItem("hand-off")).not.toBeNull());
    await user.click(menuItem("hand-off"));
    await user.keyboard("{Enter}");
    await user.keyboard("{Enter}");

    await waitFor(() =>
      expect(fetchMock.mock.calls.some(([url]) => String(url).endsWith("/handoff"))).toBe(true),
    );
    const handoffCall = fetchMock.mock.calls.find(([url]) =>
      String(url).endsWith("/handoff"),
    );
    expect(handoffCall).toBeDefined();
    const [, init] = handoffCall as [string, RequestInit];
    expect(JSON.parse(init.body as string)).toEqual({ targetAccountId: uuid(300) });
  });

  it("leaves Hand off NCS… off the menu of a viewer who is NOT the active NCS", async () => {
    const user = userEvent.setup();
    const account = {
      id: uuid(999),
      email: "other@example.com",
      emailVerifiedAt: "2026-07-16T00:00:00Z",
      consentRequired: false,
      requiredTermsVersion: "1",
      callsign: "N1ALE",
    };
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        summary({ viewerRole: "owner", controlState: "active", activeNcsAccountId: uuid(200) }),
      ),
    );
    renderPage(fetchMock, {
      account,
      roles: [
        {
          accountId: uuid(300),
          callsign: "N1CCK",
          role: "net-control",
          grantedBy: uuid(200),
          grantedAt: "t",
        },
      ],
    });

    await screen.findByText("W1AW");
    expect(await menuActionIds(user)).not.toContain("hand-off");
  });

  it("offers an NCS Grant role… and Revoke role… in the menu, and grants to a callsign the roster does not hold", async () => {
    const user = userEvent.setup();
    const sockets = stubDrivableSockets();
    const fetchMock = vi.fn().mockImplementation((url: unknown, init?: RequestInit) =>
      Promise.resolve(
        String(url).endsWith("/roles") && init?.method === "POST"
          ? jsonResponse(201, { accountId: uuid(77), role: "relay" })
          : jsonResponse(200, summary({ viewerRole: "net-control" })),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    expect(await menuActionIds(user)).toEqual(expect.arrayContaining(["grant-role", "revoke-role"]));
    await user.click(menuItem("grant-role"));
    await user.type(barInput(), "kb1vtr{Enter}");
    await user.keyboard("{Enter}");

    await waitFor(() => {
      const grant = fetchMock.mock.calls.find(
        ([url, init]) => String(url).endsWith("/roles") && (init as RequestInit | undefined)?.method === "POST",
      ) as [string, RequestInit] | undefined;
      expect(grant).toBeDefined();
      expect(JSON.parse(grant![1].body as string)).toEqual({ callsign: "KB1VTR", role: "relay" });
    });
    //...and a relay-entered row still shows the Staff-entered badge, NOT a new
    // variant.
    expect(document.querySelectorAll('[data-source="staff"]').length).toBe(2);
  });

  // --- CSV/ADIF export affordance (Task 6) ----------------------

  it("offers CSV and ADIF download links to an owner on a CLOSED session", async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        summary({
          viewerRole: "owner",
          lifecycle: "closed",
          closedAt: "2026-07-16T01:00:00Z",
          durationSeconds: 3600,
        }),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const csv = await screen.findByRole("link", { name: /download csv/i });
    const adif = await screen.findByRole("link", { name: /download adif/i });
    // The links point at the same-origin export endpoint per format; a plain
    // `<a download href>` navigation carries the session cookie automatically.
    expect(csv).toHaveAttribute(
      "href",
      `/api/net-sessions/${uuid(1)}/export?format=csv`,
    );
    expect(adif).toHaveAttribute(
      "href",
      `/api/net-sessions/${uuid(1)}/export?format=adif`,
    );
  });

  it("hides the download links from a Logger even on a closed session", async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        summary({
          viewerRole: "logger",
          lifecycle: "closed",
          closedAt: "2026-07-16T01:00:00Z",
          durationSeconds: 3600,
        }),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(
      screen.queryByRole("link", { name: /download csv/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("link", { name: /download adif/i }),
    ).not.toBeInTheDocument();
  });

  it("does not offer the download links on a LIVE session, even to an owner", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, summary({ viewerRole: "owner", lifecycle: "live" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(
      screen.queryByRole("link", { name: /download csv/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("link", { name: /download adif/i }),
    ).not.toBeInTheDocument();
  });

  // --- Post-net summary (closed lifecycle) distinct visual state ------------

  describe("post-net summary (closed lifecycle)", () => {
    function closedSummary(overrides: Record<string, unknown> = {}) {
      return summary({
        viewerRole: "owner",
        lifecycle: "closed",
        startedAt: "2026-07-16T00:00:00Z",
        closedAt: "2026-07-16T01:31:00Z",
        durationSeconds: 91 * 60,
        activeNcsAccountId: uuid(200),
        roster: [
          {
            checkInId: uuid(42),
            callsign: "W1AW",
            addedAt: "2026-07-16T00:00:00Z",
            addedBy: uuid(200),
            source: "staff",
            signalReport: "599",
            staying: "staying-for-comments",
            precedence: "priority",
            traffic: 2,
            publicNote: "relaying for the county EOC",
            worked: true,
            outcome: "worked",
            attempts: 0,
            version: 1,
            corrections: [],
          },
          {
            checkInId: uuid(43),
            callsign: "N1CCK",
            addedAt: "2026-07-16T00:05:00Z",
            addedBy: uuid(201),
            source: "self",
            signalReport: "579",
            staying: "in-and-out",
            precedence: "routine",
            traffic: 1,
            worked: true,
            outcome: "worked",
            attempts: 0,
            version: 1,
            corrections: [],
          },
        ],
        ...overrides,
      });
    }

    it("shows a distinct 'Net closed · logged' eyebrow with a closed-session meta line", async () => {
      const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, closedSummary({ activeNcsCallsign: "W1AW" })));
      renderPage(fetchMock);

      await screen.findAllByText("W1AW");
      expect(screen.getByText(/net closed · logged/i)).toBeInTheDocument();
      expect(screen.queryByText(/you are ncs/i)).not.toBeInTheDocument();
      // The meta line carries the NCS callsign (derived from the roster entry
      // whose addedBy matches activeNcsAccountId) and the freq/band/mode.
      // The meta line follows the heading's own lines (who closed it, what was lost).
      const meta =
        document.querySelector("[data-session-header] p:not([data-closed-line]):not([data-not-saved])")?.textContent ?? "";
      expect(meta).toContain("W1AW");
      expect(meta).toContain("20m");
    });

    /** The closed meta line: the paragraph after the heading's own lines. */
    const closedMeta = (): string =>
      document.querySelector("[data-session-header] p:not([data-closed-line]):not([data-not-saved])")?.textContent ?? "";

    it("names net control from the summary's NCS callsign, not the first station net control logged", async () => {
      // W1AW is the first row the NCS account logged; the account itself is K0NCS.
      renderPage(vi.fn().mockResolvedValue(jsonResponse(200, closedSummary({ activeNcsCallsign: "K0NCS" }))));
      await screen.findAllByText("W1AW");

      expect(closedMeta()).toContain("K0NCS");
      expect(closedMeta()).not.toContain("W1AW");
    });

    it("names no NCS when the summary's NCS callsign is null, whatever the roster's rows say", async () => {
      renderPage(vi.fn().mockResolvedValue(jsonResponse(200, closedSummary({ activeNcsCallsign: null }))));
      await screen.findAllByText("W1AW");

      expect(closedMeta()).not.toContain("W1AW");
      expect(closedMeta()).not.toContain("N1CCK");
      // Only the way in is drawn as a callsign-styled value.
      expect(document.querySelectorAll("[data-session-header] p:not([data-closed-line]):not([data-not-saved]) .mono")).toHaveLength(1);
    });

    it("names the NCS a hand-off left in control when the summary says so", async () => {
      // Net control handed off to N1CCK's account (uuid 201) before the close.
      renderPage(
        vi
          .fn()
          .mockResolvedValue(
            jsonResponse(200, closedSummary({ activeNcsAccountId: uuid(201), activeNcsCallsign: "K0NEW" })),
          ),
      );
      await screen.findAllByText("W1AW");

      expect(closedMeta()).toContain("K0NEW");
      expect(closedMeta()).not.toContain("N1CCK");
    });

    it("renders a StatTile row: Check-ins, Traffic passed, Duration (mono), States/provinces", async () => {
      const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, closedSummary()));
      renderPage(fetchMock);

      await screen.findAllByText("W1AW");
      const checkIns = screen.getByText("Check-ins");
      expect(checkIns.previousElementSibling?.textContent).toBe("2");
      const traffic = screen.getByText("Traffic passed");
      expect(traffic.previousElementSibling?.textContent).toBe("3"); // 2 + 1
      const duration = screen.getByText("Duration");
      expect(duration.previousElementSibling?.textContent).toBe("01:31");
      expect(screen.getByText("States / provinces")).toBeInTheDocument();
    });

    it("promotes CSV/ADIF export to header buttons with icons", async () => {
      const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, closedSummary()));
      renderPage(fetchMock);

      await screen.findAllByText("W1AW");
      const csv = screen.getByRole("link", { name: /download csv/i });
      const adif = screen.getByRole("link", { name: /download adif/i });
      expect(csv.querySelector("svg")).not.toBeNull();
      expect(adif.querySelector("svg")).not.toBeNull();
    });

    it("shows staying on the CLOSED post-net roster, wherever report and precedence are shown", async () => {
      // "Uniform" has to include the surface nobody demoes. The closed summary
      // already opted into `showReport`/`showPrecedence` but not staying, which
      // would leave it the one roster in the product hiding a field every other
      // roster shows. Staying is passed wherever report and precedence are.
      const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, closedSummary()));
      renderPage(fetchMock);

      await screen.findAllByText("W1AW");
      expect(document.querySelector("[data-staying]")).not.toBeNull();
    });

    it("shows Precedence and an absolute Checked time instead of Heard on the post-net roster", async () => {
      const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, closedSummary()));
      renderPage(fetchMock);

      await screen.findAllByText("W1AW");
      expect(screen.getByText("Priority").closest("[data-precedence]")).not.toBeNull();
      // Absolute local time, not a relative "Xm/h/d ago" phrase.
      expect(screen.queryByText(/ago|in \d/i)).not.toBeInTheDocument();
      expect(
        screen.getByText(new Date("2026-07-16T00:00:00Z").toLocaleString()),
      ).toBeInTheDocument();
    });
  });

  it("prefers the server's problem detail over the slug-map fallback", async () => {
    // One of forty-two surfaces. This page already ordered
    // `detail` ahead of the map on its load-failure alert; the test pins the
    // ORDER now that a shared resolver owns it.
    const detail = "the field-naming answer the server sent";
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(403, { type: "/errors/forbidden", status: 403, detail }),
    );
    renderPage(fetchMock);

    const alert = await loadFailureAlert();
    expect(alert).toHaveTextContent(detail);
    expect(alert).not.toHaveTextContent(
      messageForProblemType("/errors/forbidden"),
    );
  });

});

describe("LiveSessionPage — the worked-station sink", () => {
  function sunkSummary(overrides: Record<string, unknown> = {}) {
    // W1AW and N1CCK were worked this round; the page groups them for collapse
    // below the stations still waiting, in the base order it was handed. No
    // station is working: a working station's row is the strip's, not the roster's.
    return summary({
      rosterOrderMode: "worked-sink",
      workingCheckInId: null,
      roster: [
        { checkInId: uuid(44), callsign: "K1XYZ", addedAt: "t", addedBy: uuid(200), worked: false, outcome: "none", attempts: 0 },
        { checkInId: uuid(45), callsign: "W2ABC", addedAt: "t", addedBy: uuid(200), worked: false, outcome: "none", attempts: 0 },
        { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "worked", attempts: 0 },
        { checkInId: uuid(43), callsign: "N1CCK", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "worked", attempts: 0 },
      ],
      ...overrides,
    });
  }

  it("offers the NCS Sink worked stations in the menu, which POSTs the mode and is checked once the summary folds", async () => {
    const user = userEvent.setup();
    // The session starts in the legacy mode; only the mode POST answers with the
    // sink on, so the switch's state is driven by the SERVER's summary.
    const fetchMock = vi.fn().mockImplementation((url: unknown) =>
      Promise.resolve(
        String(url).endsWith("/roster-order-mode")
          ? jsonResponse(200, summary({ rosterOrderMode: "worked-sink" }))
          : jsonResponse(200, summary()),
      ),
    );
    const sockets = stubDrivableSockets();
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    await user.click(sessionTrigger());
    expect(menuItem("sink-worked")).toHaveAttribute("aria-checked", "false");
    await user.click(menuItem("sink-worked"));

    await waitFor(() =>
      expect(fetchMock.mock.calls.some(([url]) => String(url).endsWith("/roster-order-mode"))).toBe(true),
    );
    const call = fetchMock.mock.calls.find(([url]) =>
      String(url).endsWith("/roster-order-mode"),
    );
    expect(call).toBeDefined();
    const [, init] = call as [string, RequestInit];
    expect(init.method).toBe("POST");
    expect(JSON.parse(init.body as string)).toEqual({ mode: "worked-sink" });
    await waitFor(() => expect(sessionTrigger()).toHaveFocus());
    await user.click(sessionTrigger());
    // The POST's summary folds after the menu reopens; the state is the server's.
    await waitFor(() => expect(menuItem("sink-worked")).toHaveAttribute("aria-checked", "true"));
  });

  it("collapses the worked stations behind a count and leaves the unworked rows in the shared order", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, sunkSummary()));
    renderPage(fetchMock);

    await screen.findByText("K1XYZ");
    const list = rosterGrid();
    // `data-callsign` is the row-identity face; a plain `.mono` query would also
    // match inside the collapsed group's container once it is expanded.
    const visible = Array.from(list.querySelectorAll("[data-callsign]")).map(
      (el) => el.textContent,
    );
    expect(visible).toEqual(["K1XYZ", "W2ABC"]);

    const disclosure = within(list).getByRole("button", { expanded: false });
    expect(disclosure.textContent).toMatch(/\b2\b/);
  });

  it("Go to a worked station in the collapsed group expands it and focuses that row", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, sunkSummary()));
    renderPage(fetchMock);

    await screen.findByText("K1XYZ");
    await user.type(barInput(), "N1CCK{Enter}");

    expect(within(rosterGrid()).getByRole("button", { expanded: true })).toBeInTheDocument();
    expect(document.activeElement).toBe(stationCell("N1CCK"));
  });

  it("expanding the worked group reveals the rows and issues NO request", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, sunkSummary()));
    renderPage(fetchMock);

    await screen.findByText("K1XYZ");
    const list = rosterGrid();
    const before = fetchMock.mock.calls.length;
    await user.click(within(list).getByRole("button", { expanded: false }));

    const visible = Array.from(list.querySelectorAll("[data-callsign]")).map(
      (el) => el.textContent,
    );
    expect(visible).toEqual(["K1XYZ", "W2ABC", "W1AW", "N1CCK"]);
    expect(fetchMock.mock.calls.length).toBe(before);
  });

  it("renders a flat roster with the mode off, worked rows in place", async () => {
    // The regression contract: with the mode off nothing groups and nothing
    // moves — the view applies only under worked-sink.
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        summary({
          roster: [
            { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "worked", attempts: 0 },
            { checkInId: uuid(43), callsign: "N1CCK", addedAt: "t", addedBy: uuid(200), worked: false, outcome: "none", attempts: 0 },
          ],
        }),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const list = rosterGrid();
    expect(rosterCallsigns()).toEqual(["W1AW", "N1CCK"]);
    expect(within(list).queryByRole("button", { expanded: false })).not.toBeInTheDocument();
  });

  it("has no WCAG 2.1 AA violations with the worked group collapsed or expanded", async () => {
    // The fixture seeds the newest cells — a
    // labelled traffic count and a per-station public note, on rows in both the
    // unworked and the collapsible worked group — so the axe pass actually runs
    // over the new surface rather than over a roster that happens not to have
    // any. Without the seed this gate was green on rows that carried none of it.
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        sunkSummary({
          roster: [
            {
              checkInId: uuid(44),
              callsign: "K1XYZ",
              addedAt: "t",
              addedBy: uuid(200),
              worked: false,
              outcome: "none",
              attempts: 0,
              staying: "staying-for-comments",
              precedence: "emergency",
              traffic: 3,
              publicNote: "relaying for the county EOC",
            },
            {
              checkInId: uuid(45),
              callsign: "W2ABC",
              addedAt: "t",
              addedBy: uuid(200),
              worked: false,
              outcome: "none",
              attempts: 0,
              precedence: "priority",
              traffic: 1,
            },
            {
              checkInId: uuid(42),
              callsign: "W1AW",
              addedAt: "t",
              addedBy: uuid(200),
              worked: true,
              outcome: "worked",
              attempts: 0,
              precedence: "routine",
              traffic: 2,
              publicNote: "holding one piece for W1BBB",
            },
            {
              checkInId: uuid(43),
              callsign: "N1CCK",
              addedAt: "t",
              addedBy: uuid(200),
              worked: true,
              outcome: "worked",
              attempts: 0,
            },
          ],
        }),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("K1XYZ");
    const list = rosterGrid();
    // The new cells are genuinely in the tree axe is about to walk — otherwise
    // this test would pass by rendering nothing new.
    expect(list.querySelector("[data-traffic]")).not.toBeNull();
    expect(list.querySelector("[data-public-note]")).not.toBeNull();
    await expectNoAxeViolations(list);
    await user.click(within(list).getByRole("button", { expanded: false }));
    // Expanding the worked group brings its own new cells into the tree.
    expect(within(list).getByText("W1AW")).toBeInTheDocument();
    await expectNoAxeViolations(list);
  });

  it("keeps a re-worked station out of the worked group while the strip holds it", async () => {
    // The re-worked shape. A cursor move never clears an outcome, so once the
    // NCS calls a worked station back, the entry holding the cursor is still
    // `worked` this round. The cursor exemption keeps it out of the collapsed
    // disclosure, and the console draws it in the strip instead of the roster.
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        summary({
          rosterOrderMode: "worked-sink",
          workingCheckInId: uuid(42),
          roster: [
            { checkInId: uuid(44), callsign: "K1XYZ", addedAt: "t", addedBy: uuid(200), worked: false, outcome: "none", attempts: 0 },
            { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "worked", attempts: 0 },
            { checkInId: uuid(43), callsign: "N1CCK", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "worked", attempts: 0 },
          ],
        }),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("K1XYZ");
    const list = rosterGrid();
    const visible = Array.from(list.querySelectorAll("[data-callsign]")).map(
      (el) => el.textContent,
    );
    expect(visible).toEqual(["K1XYZ"]);
    expect(document.querySelector("[data-now-working-strip]")?.getAttribute("data-working-key")).toBe(uuid(42));
    // Only the one station actually left behind this round is collapsed.
    expect(within(list).getByRole("button", { expanded: false }).textContent).toMatch(/\b1\b/);
  });

  it("keeps a station worked only in an earlier round in the waiting group", async () => {
    // Round 2: K1XYZ was worked in round 1 and not yet called in this one, so
    // it is still waiting; only W1AW, worked this round, sinks.
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        summary({
          rosterOrderMode: "worked-sink",
          round: 2,
          workingCheckInId: null,
          roster: [
            { checkInId: uuid(44), callsign: "K1XYZ", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "none", attempts: 0, outcomeHistory: [{ round: 1, outcome: "worked", attempts: 0 }] },
            { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "worked", attempts: 0, outcomeHistory: [] },
            { checkInId: uuid(43), callsign: "N1CCK", addedAt: "t", addedBy: uuid(200), worked: false, outcome: "none", attempts: 0, outcomeHistory: [] },
          ],
        }),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("N1CCK");
    const list = rosterGrid();
    const visible = Array.from(list.querySelectorAll("[data-callsign]")).map(
      (el) => el.textContent,
    );
    expect(visible).toEqual(["K1XYZ", "N1CCK"]);
    expect(within(list).getByRole("button", { expanded: false }).textContent).toMatch(/\b1\b/);
  });

  it("keeps a no-answer in the waiting group even after a worked round", async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        summary({
          rosterOrderMode: "worked-sink",
          round: 2,
          workingCheckInId: null,
          roster: [
            { checkInId: uuid(44), callsign: "K1XYZ", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "no-answer", attempts: 1, outcomeHistory: [{ round: 1, outcome: "worked", attempts: 0 }] },
            { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "worked", attempts: 0, outcomeHistory: [] },
            { checkInId: uuid(43), callsign: "N1CCK", addedAt: "t", addedBy: uuid(200), worked: false, outcome: "none", attempts: 0, outcomeHistory: [] },
          ],
        }),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("N1CCK");
    const list = rosterGrid();
    const visible = Array.from(list.querySelectorAll("[data-callsign]")).map(
      (el) => el.textContent,
    );
    expect(visible).toEqual(["K1XYZ", "N1CCK"]);
    expect(within(list).getByRole("button", { expanded: false }).textContent).toMatch(/\b1\b/);
  });

  it("shows a CLOSED session's whole roster, ungrouped, even with the mode on", async () => {
    // The mode is recorded on the closed log (the switch that was in force is
    // part of the record), but the collapse is a LIVE operating affordance: the
    // toggle is gated `isLive`, so a closed session offers no way to expand the
    // group. Splitting here would hide the roster on the page that exists to
    // display it.
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        summary({
          lifecycle: "closed",
          closedAt: "2026-07-16T01:31:00Z",
          durationSeconds: 91 * 60,
          rosterOrderMode: "worked-sink",
          roster: [
            { checkInId: uuid(44), callsign: "K1XYZ", addedAt: "t", addedBy: uuid(200), worked: false, outcome: "none", attempts: 0 },
            { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "worked", attempts: 0 },
            { checkInId: uuid(43), callsign: "N1CCK", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "worked", attempts: 0 },
          ],
        }),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("K1XYZ");
    const list = screen.getByRole("list", { name: "Roster" });
    const visible = Array.from(list.querySelectorAll("[data-callsign]")).map(
      (el) => el.textContent,
    );
    expect(visible).toEqual(["K1XYZ", "W1AW", "N1CCK"]);
    expect(within(list).queryByRole("button", { expanded: false })).not.toBeInTheDocument();
  });

  it("leaves Sink worked stations off a relay's menu (SetRosterOrderMode is NCS-only)", async () => {
    const user = userEvent.setup();
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, summary({ viewerRole: "relay" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(await menuActionIds(user)).not.toContain("sink-worked");
  });
});

describe("LiveSessionPage — the Now-working strip", () => {
  function drivableSockets(): DrivableWebSocket[] {
    const sockets: DrivableWebSocket[] = [];
    vi.stubGlobal(
      "WebSocket",
      class extends DrivableWebSocket {
        constructor(url: string) {
          super(url);
          sockets.push(this);
        }
      } as unknown as typeof WebSocket,
    );
    return sockets;
  }

  /** Any frame proves the stream current: the transport goes live. */
  async function goLive(sockets: DrivableWebSocket[], next: string | null, seq = 3): Promise<DrivableWebSocket> {
    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1] as DrivableWebSocket;
    act(() => {
      socket.onopen?.();
      socket.onmessage?.({
        data: JSON.stringify({ type: "next", seq, next, roundComplete: false }),
      } as MessageEvent);
    });
    return socket;
  }

  function sendEvent(socket: DrivableWebSocket, seq: number, kind: string, payload: Record<string, unknown>): void {
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({ type: "event", seq, at: "2026-07-16T00:01:00Z", kind, payload }),
      } as MessageEvent);
    });
  }

  function threeStations(overrides: Record<string, unknown> = {}) {
    return summary({
      rollSeq: 3,
      next: uuid(43),
      roster: [
        { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200) },
        { checkInId: uuid(43), callsign: "N1CCK", addedAt: "t", addedBy: uuid(200) },
        { checkInId: uuid(44), callsign: "K2ABC", addedAt: "t", addedBy: uuid(200) },
      ],
      ...overrides,
    });
  }

  function rosterRow(key: string): HTMLElement | null {
    return rosterGrid().querySelector(`[data-roster-key="${key}"]`);
  }

  it("renders the strip under the session header and above the magic bar while live", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const strip = document.querySelector("[data-now-working-strip]") as HTMLElement;
    expect(strip).not.toBeNull();
    const header = document.querySelector("[data-session-header]") as HTMLElement;
    expect(header.compareDocumentPosition(strip) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(strip.compareDocumentPosition(magicBarForm()) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("renders the strip for a Relay too, without a toolbar", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations({ viewerRole: "relay" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const strip = document.querySelector("[data-now-working-strip]") as HTMLElement;
    expect(strip).not.toBeNull();
    expect(within(strip).queryByRole("toolbar")).toBeNull();
  });

  it("has no strip once the session is closed", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations({ lifecycle: "closed" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(document.querySelector("[data-now-working-strip]")).toBeNull();
  });

  it("takes the working station's row out of the roster while it is in the strip", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations({ workingCheckInId: uuid(42) })));
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    expect(rosterRow(uuid(42))).toBeNull();
    expect(rosterRow(uuid(43))).not.toBeNull();
    expect(document.querySelector("[data-now-working-strip]")?.getAttribute("data-working-key")).toBe(uuid(42));
  });

  it("has exactly one decision status on the console, inside the strip", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const regions = document.querySelectorAll("[data-decision-status]");
    expect(regions).toHaveLength(1);
    expect(regions[0]?.closest("[data-now-working-strip]")).not.toBeNull();
    expect(magicBarForm().querySelector("[data-decision-status]")).toBeNull();
  });

  it("marks the server's next row with the next tag, and no other", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const tagged = rosterGrid().querySelectorAll("[role='row'][data-next='true']");
    expect([...tagged].map((row) => row.querySelector("[data-roster-key]")?.getAttribute("data-roster-key"))).toEqual([
      uuid(43),
    ]);
  });

  it("w sends only the station id and the folded roll seq", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(200, threeStations())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await goLive(sockets, uuid(43));
    await user.click(rosterRow(uuid(44)) as HTMLElement);
    await user.keyboard("w");

    await waitFor(() => {
      const call = fetchMock.mock.calls.find(([url]) => String(url).endsWith("/worked-station")) as
        | [string, RequestInit]
        | undefined;
      expect(call).toBeTruthy();
      expect(JSON.parse(call![1].body as string)).toEqual({ checkInId: uuid(44), expectedRollSeq: 3 });
    });
  });

  it("hands focus to the next roster row when the focused row's station becomes working", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(200, threeStations())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const socket = await goLive(sockets, uuid(43));
    await user.click(rosterRow(uuid(43)) as HTMLElement);
    expect(document.activeElement).toBe(rosterRow(uuid(43)));
    sendEvent(socket, 4, "station.worked-set", { checkInId: uuid(43) });

    await waitFor(() => expect(rosterRow(uuid(43))).toBeNull());
    expect(document.activeElement).toBe(rosterRow(uuid(44)));
    expect(rosterRow(uuid(44))).toHaveAttribute("tabindex", "0");
  });

  it("hands focus to the previous row when the focused row was the last", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(200, threeStations())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const socket = await goLive(sockets, uuid(43));
    await user.click(rosterRow(uuid(44)) as HTMLElement);
    sendEvent(socket, 4, "station.worked-set", { checkInId: uuid(44) });

    await waitFor(() => expect(rosterRow(uuid(44))).toBeNull());
    expect(document.activeElement).toBe(rosterRow(uuid(43)));
  });

  it("moves no focus when the operator had already left the roster", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(200, threeStations())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const socket = await goLive(sockets, uuid(43));
    await user.click(rosterRow(uuid(43)) as HTMLElement);
    await user.click(document.body);
    expect(document.activeElement).toBe(document.body);
    sendEvent(socket, 4, "station.worked-set", { checkInId: uuid(43) });

    await waitFor(() => expect(rosterRow(uuid(43))).toBeNull());
    expect(document.activeElement).toBe(document.body);
  });

  it("shows this console's own lock on the working station as no lock in the strip", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation((url: string) =>
      Promise.resolve(
        String(url).endsWith("/lock")
          ? jsonResponse(200, { holderCallsign: "N1CCK", expiresAt: "2099-01-01T00:00:00Z" })
          : jsonResponse(200, threeStations({ workingCheckInId: uuid(42) })),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    const socket = await goLive(sockets, uuid(43));
    await user.type(barInput(), "correct{Enter}w1aw{Enter}grid{Enter}");
    await screen.findByRole("dialog");
    // The server echoes the console's own lease back on the lock channel.
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({
          type: "lock",
          checkInId: uuid(42),
          holderCallsign: "N1CCK",
          expiresAt: "2099-01-01T00:00:00Z",
        }),
      } as MessageEvent);
    });

    const strip = document.querySelector("[data-now-working-strip]") as HTMLElement;
    expect(strip.querySelector("[data-strip-editing]")).toBeNull();
    expect(strip.querySelector("[data-strip-item='traffic']")).not.toHaveAttribute("aria-disabled");
  });

  function stripElement(): HTMLElement {
    return document.querySelector("[data-now-working-strip]") as HTMLElement;
  }

  function postsTo(fetchMock: ReturnType<typeof vi.fn>, path: string): RequestInit[] {
    return fetchMock.mock.calls
      .filter(([url, init]) => String(url).endsWith(path) && (init as RequestInit | undefined)?.method === "POST")
      .map(([, init]) => init as RequestInit);
  }

  it("Go to on the working station lands on an NCS's Heard, next, where w sends nothing and Enter marks it heard", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(200, threeStations({ workingCheckInId: uuid(43) }))));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await goLive(sockets, uuid(44));
    act(() => stripElement().querySelector<HTMLElement>("[data-strip-item='heard']")?.focus());
    await user.keyboard("{ArrowRight}");
    expect(document.activeElement).not.toBe(stripElement().querySelector("[data-strip-item='heard']"));
    await user.type(barInput(), "N1CCK{Enter}");

    expect(document.activeElement).toBe(stripElement().querySelector("[data-strip-item='heard']"));
    await user.keyboard("w");
    expect(postsTo(fetchMock, "/worked-station")).toHaveLength(0);
    await user.keyboard("{Enter}");
    await waitFor(() => expect(postsTo(fetchMock, "/advance")).toHaveLength(1));
    expect(JSON.parse(postsTo(fetchMock, "/advance")[0]?.body as string)).toMatchObject({ from: uuid(43) });
  });

  it("Go to on the working station lands on a Logger's first strip item", async () => {
    const user = userEvent.setup();
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, threeStations({ workingCheckInId: uuid(43), viewerRole: "logger" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await user.type(barInput(), "N1CCK{Enter}");

    expect(document.activeElement).toBe(stripElement().querySelector("[data-strip-item='report']"));
  });

  it.each([
    ["a Relay, who has no toolbar", { viewerRole: "relay" }],
    ["a paused net, whose only item is Take control", { controlState: "stalled" }],
  ])("Go to on the working station lands on the strip itself for %s, where Enter and w send nothing", async (_, overrides) => {
    const user = userEvent.setup();
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, threeStations({ workingCheckInId: uuid(43), ...overrides })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await user.type(barInput(), "N1CCK{Enter}");

    expect(document.activeElement).toBe(stripElement());
    expect(rosterGrid().contains(document.activeElement)).toBe(false);
    await user.keyboard("{Enter}w");
    expect(fetchMock.mock.calls.filter(([, init]) => (init as RequestInit | undefined)?.method === "POST")).toHaveLength(0);
    expect(stripElement()).toHaveAttribute("data-working-key", uuid(43));
  });

  it("Go to a station that became working after it was ranked lands on the strip, not a neighbour", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(200, threeStations())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const socket = await goLive(sockets, uuid(43));
    await user.type(barInput(), "N1CCK");
    sendEvent(socket, 4, "station.worked-set", { checkInId: uuid(43) });
    await waitFor(() => expect(rosterRow(uuid(43))).toBeNull());
    await user.keyboard("{Enter}");

    expect(document.activeElement).toBe(stripElement().querySelector("[data-strip-item='heard']"));
  });

  it("Go to a station that left the roster after it was chosen leaves focus in the bar", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(200, threeStations())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const socket = await goLive(sockets, uuid(43));
    // "1" matches two stations and no action; one ↓ takes the selection off the top,
    // which freezes the list, so the removal cannot re-rank the chosen Go to away.
    await user.type(barInput(), "1");
    await user.keyboard("{ArrowDown}");
    const chosen = document.getElementById(barInput().getAttribute("aria-activedescendant") ?? "");
    expect(screen.queryAllByRole("option").indexOf(chosen as HTMLElement)).toBe(1);
    const key = chosen?.getAttribute("data-station-key") as string;
    expect(rosterRow(key)).not.toBeNull();
    sendEvent(socket, 4, "checkin.removed", { checkInId: key });
    await waitFor(() => expect(rosterRow(key)).toBeNull());
    await user.keyboard("{Enter}");

    expect(document.activeElement).toBe(barInput());
    expect(barInput()).toHaveValue("1");
  });

  it("Tab from the paused strip enters its toolbar", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations({ workingCheckInId: uuid(43), controlState: "stalled" })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await user.type(barInput(), "N1CCK{Enter}");
    expect(document.activeElement).toBe(stripElement());
    await user.tab();
    expect(document.activeElement).toBe(stripElement().querySelector("[data-strip-item='take-control']"));
  });

  it("keeps focus on the paused strip itself through a roster change, drawing its focus indicator", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi
      .fn()
      .mockImplementation(() =>
        Promise.resolve(jsonResponse(200, threeStations({ workingCheckInId: uuid(43), controlState: "stalled" }))),
      );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const socket = await goLive(sockets, uuid(42));
    const unfocused = stripElement().getAttribute("style");
    await user.type(barInput(), "N1CCK{Enter}");
    expect(document.activeElement).toBe(stripElement());
    expect(stripElement().getAttribute("style")).not.toBe(unfocused);

    sendEvent(socket, 4, "checkin.removed", { checkInId: uuid(44) });
    await waitFor(() => expect(rosterRow(uuid(44))).toBeNull());

    expect(document.activeElement).toBe(stripElement());
  });

  it("does not pull focus into the paused strip's toolbar once focus has left the strip itself", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi
      .fn()
      .mockImplementation(() =>
        Promise.resolve(jsonResponse(200, threeStations({ workingCheckInId: uuid(43), controlState: "stalled" }))),
      );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const socket = await goLive(sockets, uuid(42));
    await user.type(barInput(), "N1CCK{Enter}");
    expect(document.activeElement).toBe(stripElement());
    act(() => stripElement().blur());
    expect(document.activeElement).toBe(document.body);

    sendEvent(socket, 4, "checkin.removed", { checkInId: uuid(44) });
    await waitFor(() => expect(rosterRow(uuid(44))).toBeNull());

    expect(stripElement().contains(document.activeElement)).toBe(false);
  });

  it("lights the strip's keycaps only while focus is in its toolbar, not on the strip itself", async () => {
    const sockets = drivableSockets();
    const fetchMock = vi
      .fn()
      .mockImplementation(() => Promise.resolve(jsonResponse(200, threeStations({ workingCheckInId: uuid(43) }))));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await goLive(sockets, uuid(44));
    const keycap = (): string | null =>
      (stripElement().querySelector("[data-strip-item='no-answer'] kbd") as HTMLElement).getAttribute("style");
    const dimmed = keycap();
    const unfocused = stripElement().getAttribute("style");

    act(() => stripElement().querySelector<HTMLElement>("[data-strip-item='no-answer']")?.focus());
    expect(keycap()).not.toBe(dimmed);
    expect(stripElement().getAttribute("style")).not.toBe(unfocused);

    act(() => stripElement().focus());
    expect(document.activeElement).toBe(stripElement());
    expect(keycap()).toBe(dimmed);

    act(() => stripElement().querySelector<HTMLElement>("[data-strip-item='no-answer']")?.focus());
    expect(keycap()).not.toBe(dimmed);
    act(() => barInput().focus());
    expect(keycap()).toBe(dimmed);
    expect(stripElement().getAttribute("style")).toBe(unfocused);
  });

  it("Esc at the bar's last step moves focus to the strip toolbar, keeping the typed text", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations({ workingCheckInId: uuid(42) })));
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    await user.type(barInput(), "zzzz");
    await user.keyboard("{Escape}");
    expect(document.activeElement).toBe(barInput());
    await user.keyboard("{Escape}");

    const toolbar = within(document.querySelector("[data-now-working-strip]") as HTMLElement).getByRole("toolbar");
    expect(document.activeElement).toBe(toolbar.querySelector("[data-strip-item='heard']"));
    expect(barInput()).toHaveValue("zzzz");
  });

  it("Esc keeps focus in the bar for a Relay, who has no toolbar", async () => {
    const user = userEvent.setup();
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, threeStations({ workingCheckInId: uuid(42), viewerRole: "relay" })));
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    await user.type(barInput(), "zzzz{Escape}{Escape}");
    expect(document.activeElement).toBe(barInput());
  });

  it("Set working… in the bar posts the station with the folded roll seq", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(200, threeStations())));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await goLive(sockets, uuid(43));
    await user.type(barInput(), "set working{Enter}");
    await user.type(barInput(), "K2ABC{Enter}");

    await waitFor(() => {
      const call = fetchMock.mock.calls.find(([url]) => String(url).endsWith("/worked-station")) as
        | [string, RequestInit]
        | undefined;
      expect(call).toBeTruthy();
      expect(JSON.parse(call![1].body as string)).toEqual({ checkInId: uuid(44), expectedRollSeq: 3 });
    });
  });

  it("renders the live roster as a grid for every staff role", async () => {
    for (const viewerRole of ["owner", "net-control", "logger", "relay"]) {
      const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations({ viewerRole })));
      renderPage(fetchMock);
      await screen.findByText("K2ABC");
      expect(rosterCallsigns()).toEqual(["W1AW", "N1CCK", "K2ABC"]);
      // Logger and above open the modal from the callsign; a Relay's is plain text.
      const button = within(stationCell("W1AW")).queryByRole("button");
      expect(button === null).toBe(viewerRole === "relay");
      cleanup();
    }
  });

  it("Enter on a roster cell opens the detail modal there, and Esc returns focus to that cell", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation((url: string) =>
      Promise.resolve(
        String(url).endsWith("/lock")
          ? jsonResponse(200, { holderCallsign: "N1CCK", expiresAt: "2099-01-01T00:00:00Z" })
          : jsonResponse(200, threeStations()),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    await goLive(sockets, uuid(43));
    const reportCell = rosterGrid().querySelector<HTMLElement>(`[data-grid-row="${uuid(44)}"][data-grid-column="4"]`);
    act(() => reportCell?.focus());
    await user.keyboard("{Enter}");
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByDisplayValue("K2ABC")).toBeInTheDocument();
    await user.keyboard("{Escape}");

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(document.activeElement).toBe(reportCell);
  });

  it("puts focus on the next row when the modal closes after its row was removed", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation((url: string) =>
      Promise.resolve(
        String(url).endsWith("/lock")
          ? jsonResponse(200, { holderCallsign: "N1CCK", expiresAt: "2099-01-01T00:00:00Z" })
          : jsonResponse(200, threeStations()),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    const socket = await goLive(sockets, uuid(43));
    focusRow("N1CCK");
    await user.keyboard("{Enter}");
    await screen.findByRole("dialog");
    sendEvent(socket, 4, "checkin.removed", { checkInId: uuid(43) });

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(document.activeElement).toBe(stationCell("K2ABC"));
  });

  it("moves focus to the next row when another console removes the focused row", async () => {
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations()));
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    const socket = await goLive(sockets, uuid(43));
    focusRow("N1CCK");
    sendEvent(socket, 4, "checkin.removed", { checkInId: uuid(43) });

    await waitFor(() => expect(rosterRow(uuid(43))).toBeNull());
    expect(document.activeElement).toBe(stationCell("K2ABC"));
  });

  it("moves focus to the previous row when the removed focused row was the last", async () => {
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations()));
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    const socket = await goLive(sockets, uuid(43));
    focusRow("K2ABC");
    sendEvent(socket, 4, "checkin.removed", { checkInId: uuid(44) });

    await waitFor(() => expect(rosterRow(uuid(44))).toBeNull());
    expect(document.activeElement).toBe(stationCell("N1CCK"));
  });

  it("moves focus to the magic bar when the removed focused row was the only row", async () => {
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(200, threeStations({ next: null, roster: [{ checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200) }] })),
    );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const socket = await goLive(sockets, null);
    focusRow("W1AW");
    sendEvent(socket, 4, "checkin.removed", { checkInId: uuid(42) });

    await waitFor(() => expect(rosterRow(uuid(42))).toBeNull());
    expect(document.activeElement).toBe(barInput());
  });

  it("moves focus on when the focused row's station is blocked and its check-in removed", async () => {
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations()));
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    const socket = await goLive(sockets, uuid(43));
    focusRow("W1AW");
    sendEvent(socket, 4, "station.blocked", { accountId: uuid(200) });
    sendEvent(socket, 5, "checkin.removed", { checkInId: uuid(42) });

    await waitFor(() => expect(rosterRow(uuid(42))).toBeNull());
    expect(document.activeElement).toBe(stationCell("N1CCK"));
  });

  it("w on a row another console holds says who holds it and posts nothing", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations()));
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    const socket = await goLive(sockets, uuid(43));
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({
          type: "lock",
          checkInId: uuid(44),
          holderCallsign: "KC1ABC",
          expiresAt: "2099-01-01T00:00:00Z",
        }),
      } as MessageEvent);
    });
    focusRow("K2ABC");
    fetchMock.mockClear();
    await user.keyboard("w");
    await user.keyboard("{Enter}");

    expect(fetchMock.mock.calls.filter(([url]) => String(url).endsWith("/worked-station"))).toHaveLength(0);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    const status = document.querySelector("[data-decision-status]");
    expect(status?.textContent).toContain("KC1ABC");
    expect(document.activeElement).toBe(stationCell("K2ABC"));
  });

  it("keeps an NCS's focus in the strip, on Take control, as the net stalls under it", async () => {
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations({ workingCheckInId: uuid(42) })));
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    const socket = await goLive(sockets, uuid(43));
    const strip = document.querySelector("[data-now-working-strip]") as HTMLElement;
    act(() => strip.querySelector<HTMLElement>("[data-strip-item='no-answer']")?.focus());
    sendEvent(socket, 4, "ncs.stalled", {});

    await waitFor(() => expect(strip.querySelector("[data-strip-item='no-answer']")).toBeNull());
    expect(document.activeElement).toBe(strip.querySelector("[data-strip-item='take-control']"));
  });

  it("sends focus to the magic bar when a Logger's working station leaves with focus in the toolbar", async () => {
    const sockets = drivableSockets();
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, threeStations({ workingCheckInId: uuid(42), viewerRole: "logger" })));
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    const socket = await goLive(sockets, uuid(43));
    const strip = document.querySelector("[data-now-working-strip]") as HTMLElement;
    act(() => strip.querySelector<HTMLElement>("[data-strip-toolbar] [tabindex='0']")?.focus());
    expect(strip.contains(document.activeElement)).toBe(true);
    sendEvent(socket, 4, "checkin.removed", { checkInId: uuid(42) });

    await waitFor(() => expect(within(strip).queryByRole("toolbar")).toBeNull());
    expect(document.activeElement).toBe(barInput());
  });

  it("turns / and n off from the console legend, while the grid's keys and w still act", async () => {
    const user = userEvent.setup();
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockImplementation(() => Promise.resolve(jsonResponse(200, threeStations())));
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    await goLive(sockets, uuid(43));
    const legend = screen.getByRole("group", { name: /keyboard shortcuts/i });
    await user.click(within(legend).getByRole("checkbox", { name: "Keyboard shortcuts" }));
    expect(legend.querySelector("kbd[aria-keyshortcuts='/']")).toBeNull();

    focusRow("W1AW");
    expect(fireEvent.keyDown(stationCell("W1AW"), { key: "/" })).toBe(true);
    expect(fireEvent.keyDown(stationCell("W1AW"), { key: "n" })).toBe(true);
    expect(document.activeElement).toBe(stationCell("W1AW"));
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(stationCell("N1CCK"));
    await user.keyboard("w");

    await waitFor(() => {
      const call = fetchMock.mock.calls.find(([url]) => String(url).endsWith("/worked-station")) as
        | [string, RequestInit]
        | undefined;
      expect(call).toBeTruthy();
      expect(JSON.parse(call![1].body as string)).toMatchObject({ checkInId: uuid(43) });
    });
    window.localStorage.removeItem("netroll.keyboardShortcuts");
  });

  it("drops w and the strip keys from the legend once the net pauses", async () => {
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, threeStations()));
    renderPage(fetchMock);

    await screen.findByText("K2ABC");
    const socket = await goLive(sockets, uuid(43));
    const legend = (): HTMLElement => screen.getByRole("group", { name: /keyboard shortcuts/i });
    expect(legend().querySelector("kbd[aria-keyshortcuts='w']")).not.toBeNull();
    sendEvent(socket, 4, "ncs.stalled", {});

    await waitFor(() => expect(legend().querySelector("kbd[aria-keyshortcuts='w']")).toBeNull());
    expect(legend().querySelector("kbd[aria-keyshortcuts='x']")).toBeNull();
  });

  it("clears every row's State cell when a round starts: it shows this round only", async () => {
    const sockets = drivableSockets();
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        threeStations({
          workingCheckInId: null,
          roster: [
            { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), worked: true, outcome: "worked", attempts: 0 },
            { checkInId: uuid(43), callsign: "N1CCK", addedAt: "t", addedBy: uuid(200), worked: false, outcome: "no-answer", attempts: 1 },
          ],
        }),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("N1CCK");
    const socket = await goLive(sockets, null);
    const states = (): (string | null)[] =>
      [...rosterGrid().querySelectorAll("[role='row'][data-state]")].map((row) => row.getAttribute("data-state"));
    expect(states()).toEqual(["worked", "no-answer"]);
    sendEvent(socket, 4, "round.started", { round: 2 });

    await waitFor(() => expect(states()).toEqual(["none", "none"]));
  });
});

describe("LiveSessionPage — the Session menu while frames land", () => {
  const HF_ID = "00000000-0000-0000-0000-000000001604";
  const NCS_ACCOUNT = {
    id: uuid(200),
    email: "nc@example.com",
    emailVerifiedAt: "2026-07-16T00:00:00Z",
    consentRequired: false,
    requiredTermsVersion: "1",
    callsign: "W1AW",
  };
  const NCS_TARGET = { accountId: uuid(300), callsign: "N1CCK", role: "net-control", grantedBy: uuid(200), grantedAt: "t" };

  async function live(): Promise<DrivableWebSocket> {
    const sockets = stubDrivableSockets();
    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    return sockets[sockets.length - 1] as DrivableWebSocket;
  }

  function send(socket: DrivableWebSocket, seq: number, kind: string, payload: Record<string, unknown>): void {
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({ type: "event", seq, at: "2026-07-16T00:01:00Z", kind, payload }),
      } as MessageEvent);
    });
  }

  const openIds = (): (string | null)[] => {
    const menu = screen.getByRole("menu");
    const separator = menu.querySelector("[role='separator']") as Element;
    return [...menu.querySelectorAll("[data-menu-item]")]
      .filter((item) => item.compareDocumentPosition(separator) & Node.DOCUMENT_POSITION_FOLLOWING)
      .map((item) => item.getAttribute("data-menu-item"));
  };

  it("takes the writes off an open menu when the net stalls, brings Take control, and moves focus to the first item", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary({ viewerRole: "net-control" })));
    renderPage(fetchMock);
    const socket = await live();
    await user.click(sessionTrigger());
    act(() => menuItem("reorder-by-precedence").focus());
    send(socket, 4, "ncs.stalled", {});

    expect(openIds()).toEqual(["take-control", "close-net", "grant-role", "revoke-role"]);
    expect(document.activeElement).toBe(menuItem("take-control"));
  });

  it("keeps `n` and `/` inside an open menu: type-ahead moves, the bar does not take focus", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary({ viewerRole: "net-control" })));
    renderPage(fetchMock);
    await live();
    await user.click(sessionTrigger());
    await user.keyboard("n");
    expect(document.activeElement).toBe(menuItem("net-note"));
    await user.keyboard("/");
    expect(screen.getByRole("menu").contains(document.activeElement)).toBe(true);
    expect(barInput()).not.toHaveFocus();
  });

  it("flips Sink worked stations' aria-checked under an open menu when another console sets the mode", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary({ viewerRole: "net-control" })));
    renderPage(fetchMock);
    const socket = await live();
    await user.click(sessionTrigger());
    expect(menuItem("sink-worked")).toHaveAttribute("aria-checked", "false");
    send(socket, 4, "roster.order-mode-set", { mode: "worked-sink" });

    expect(menuItem("sink-worked")).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("menu").contains(document.activeElement)).toBe(true);
  });

  it("takes Hand off NCS… off an open menu when control is handed away", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(200, summary({ viewerRole: "owner", controlState: "active", activeNcsAccountId: uuid(200) })),
    );
    renderPage(fetchMock, { account: NCS_ACCOUNT, roles: [NCS_TARGET] });
    const socket = await live();
    await user.click(sessionTrigger());
    await waitFor(() => expect(openIds()).toContain("hand-off"));
    send(socket, 4, "control.handed-off", { newNcsAccountId: uuid(300) });

    await waitFor(() => expect(openIds()).not.toContain("hand-off"));
    expect(screen.getByRole("menu").contains(document.activeElement)).toBe(true);
  });

  it("leaves the closed summary when another console closes the net under an open menu", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);
    const socket = await live();
    await user.click(sessionTrigger());
    send(socket, 4, "session.closed", {});

    await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());
    expect(screen.queryByRole("button", { name: "Session" })).not.toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 1 })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /start net/i })).toBeInTheDocument();
  });

  it("sends a pill-started frequency for the pill's connection while another console's change lands", async () => {
    const user = userEvent.setup();
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary({ viewerRole: "net-control" })));
    renderPage(fetchMock);
    const socket = await live();
    await user.click(freqPill());
    send(socket, 4, "frequency.changed", { connectionId: HF_ID, operatingFrequencyHz: 7_200_000 });
    expect(freqPill()).toHaveAttribute("data-frequency-hz", "7200000");
    await user.type(barInput(), "14.300{Enter}");

    await waitFor(() => {
      const call = fetchMock.mock.calls.find(([url]) => String(url).endsWith("/frequency")) as
        | [string, RequestInit]
        | undefined;
      expect(call).toBeDefined();
      expect(JSON.parse(call![1].body as string)).toEqual({ connectionId: HF_ID, operatingFrequency: "14.300" });
    });
    await waitFor(() => expect(freqPill()).toHaveFocus());
  });
});

describe("LiveSessionPage — the pressed pill's connection", () => {
  it("retunes the pressed pill's connection, not the first", async () => {
    const user = userEvent.setup();
    const second = { ...hfWay(7_200_000), id: "00000000-0000-0000-0000-000000001605", position: 1, band: "40m" };
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(200, summary({ viewerRole: "net-control", connections: [hfWay(), second] })),
    );
    const sockets = stubDrivableSockets();
    renderPage(fetchMock);
    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    await user.click(freqPill(second.id));
    await user.type(barInput(), "7.250{Enter}");

    await waitFor(() => {
      const call = fetchMock.mock.calls.find(([url]) => String(url).endsWith("/frequency")) as
        | [string, RequestInit]
        | undefined;
      expect(call).toBeDefined();
      expect(JSON.parse(call![1].body as string)).toEqual({ connectionId: second.id, operatingFrequency: "7.250" });
    });
  });
});

describe("LiveSessionPage — the roster digest", () => {
  it("keeps a visually hidden status region for the digest from mount, the roster itself never live", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const region = document.querySelector("[data-roster-digest]") as HTMLElement;
    expect(region).toHaveAttribute("role", "status");
    expect(region.style.position).toBe("absolute");
    expect(region.textContent).toBe("");
    expect(rosterGrid().closest("[aria-live]")).toBeNull();
    expect(rosterGrid().querySelector("[aria-live]")).toBeNull();
  });

  it("announces another console's check-in there, and not this console's own", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const sockets = stubDrivableSockets();
      const account = {
        id: uuid(200),
        email: "nc@example.com",
        emailVerifiedAt: "2026-07-16T00:00:00Z",
        consentRequired: false,
        requiredTermsVersion: "1",
        callsign: "W1AW",
      };
      const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, summary()));
      renderPage(fetchMock, { account });
      await screen.findByText("W1AW");
      await streamGoesLive(sockets);
      const socket = sockets[sockets.length - 1] as DrivableWebSocket;
      const frame = (seq: number, actorId: string, checkInId: string, callsign: string): void =>
        act(() => {
          socket.onmessage?.({
            data: JSON.stringify({
              type: "event",
              seq,
              actorId,
              at: "2026-07-16T00:01:00Z",
              kind: "checkin.added",
              payload: { checkInId, callsign },
            }),
          } as MessageEvent);
        });
      frame(4, uuid(200), uuid(60), "K9OWN");
      frame(5, uuid(300), uuid(61), "K9NEW");
      act(() => vi.advanceTimersByTime(3_000));

      const region = document.querySelector("[data-roster-digest]") as HTMLElement;
      await waitFor(() => expect(region.textContent).toContain("K9NEW"));
      expect(region.textContent).not.toContain("K9OWN");
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("LiveSessionPage — arranging the roster", () => {
  const W1AW = uuid(42);
  const N1CCK = uuid(43);
  const K2ABC = uuid(44);
  const rows = (...ids: string[]) =>
    ids.map((checkInId) => ({
      checkInId,
      callsign: { [W1AW]: "W1AW", [N1CCK]: "N1CCK", [K2ABC]: "K2ABC" }[checkInId],
      addedAt: "t",
      addedBy: uuid(200),
    }));
  const three = (overrides: Record<string, unknown> = {}) =>
    summary({ roster: rows(W1AW, N1CCK, K2ABC), orderSeq: 2, ...overrides });

  /** Serves the snapshot and answers each roster-order PUT with the body's order applied. */
  function serve(snapshot: Record<string, unknown>) {
    const puts: unknown[] = [];
    const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      if (init?.method === "PUT" && url.endsWith("/roster-order")) {
        const body = JSON.parse(init.body as string) as { order: string[] };
        puts.push(body);
        return Promise.resolve(
          jsonResponse(200, three({ roster: rows(...body.order), orderSeq: 9, arranged: true, latestSeq: 9 })),
        );
      }
      return Promise.resolve(jsonResponse(200, snapshot));
    });
    return { fetchMock, puts };
  }

  async function goLive(sockets: DrivableWebSocket[]): Promise<DrivableWebSocket> {
    await streamGoesLive(sockets);
    return sockets[sockets.length - 1] as DrivableWebSocket;
  }

  function frame(socket: DrivableWebSocket, seq: number, kind: string, payload: Record<string, unknown>): void {
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({ type: "event", seq, actorId: uuid(300), at: "2026-07-16T00:01:00Z", kind, payload }),
      } as MessageEvent);
    });
  }

  const handles = (): Element[] => [...rosterGrid().querySelectorAll("[data-move-handle]")];
  const rosterHeading = (): HTMLElement =>
    document.getElementById(rosterGrid().getAttribute("aria-labelledby") ?? "") as HTMLElement;
  const rowOf = (callsign: string): HTMLElement => stationCell(callsign).closest("[role='row']") as HTMLElement;
  const numeral = (callsign: string): string | null =>
    rowOf(callsign).querySelector(".roster-grid-numeral")?.textContent ?? null;

  it("draws an NCS's Alt+↓ at once, numerals included, and sends one PUT of the base once the keys settle", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const sockets = stubDrivableSockets();
      const { fetchMock, puts } = serve(three({ viewerRole: "net-control" }));
      renderPage(fetchMock);
      await screen.findByText("K2ABC");
      await goLive(sockets);
      focusRow("W1AW");

      expect(fireEvent.keyDown(stationCell("W1AW"), { key: "ArrowDown", altKey: true })).toBe(false);

      expect(rosterCallsigns()).toEqual(["N1CCK", "W1AW", "K2ABC"]);
      expect(numeral("W1AW")).toBe("2");
      expect(document.activeElement).toBe(stationCell("W1AW"));
      expect(puts).toEqual([]);

      act(() => vi.advanceTimersByTime(500));
      await waitFor(() => expect(puts).toEqual([{ order: [N1CCK, W1AW, K2ABC], expectedOrderSeq: 2 }]));
      await waitFor(() => expect(rosterHeading()).toHaveAttribute("data-arranged", "true"));
      expect(rosterCallsigns()).toEqual(["N1CCK", "W1AW", "K2ABC"]);
      expect(document.querySelector("[data-decision-status]")?.textContent).toContain("W1AW");
    } finally {
      vi.useRealTimers();
    }
  });

  it("gives handles and the chords to net control and the owner, and neither to a Logger or a Relay", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      for (const viewerRole of ["owner", "net-control", "logger", "relay"] as const) {
        const sockets = stubDrivableSockets();
        const { fetchMock, puts } = serve(three({ viewerRole }));
        renderPage(fetchMock);
        await screen.findByText("K2ABC");
        await goLive(sockets);
        const arranges = viewerRole === "owner" || viewerRole === "net-control";

        expect(handles()).toHaveLength(arranges ? 3 : 0);
        focusRow("W1AW");
        expect(fireEvent.keyDown(stationCell("W1AW"), { key: "ArrowDown", altKey: true })).toBe(!arranges);
        const legendMove = document.querySelector("[aria-keyshortcuts='Alt+ArrowDown']");
        expect(legendMove !== null).toBe(arranges);
        // Past the settle window: an order went out for those who arrange, nothing for the rest.
        act(() => vi.advanceTimersByTime(600));
        if (arranges) {
          await waitFor(() => expect(puts).toHaveLength(1));
        }
        expect(puts).toHaveLength(arranges ? 1 : 0);
        cleanup();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("hides the handles and refuses a chord until the transport is live, sending nothing", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const sockets = stubDrivableSockets();
      const { fetchMock, puts } = serve(three({ viewerRole: "net-control" }));
      renderPage(fetchMock);
      await screen.findByText("K2ABC");

      expect(handles()).toHaveLength(0);
      focusRow("W1AW");
      expect(fireEvent.keyDown(stationCell("W1AW"), { key: "ArrowDown", altKey: true })).toBe(false);
      expect(rosterCallsigns()).toEqual(["W1AW", "N1CCK", "K2ABC"]);
      // The state's own line, not the pause's.
      const said = document.querySelector("[data-decision-status]")?.textContent ?? "";
      expect(said).not.toBe("");
      expect(said).not.toBe(PAUSED_LINE);
      act(() => vi.advanceTimersByTime(600));
      expect(puts).toEqual([]);

      await goLive(sockets);
      expect(handles()).toHaveLength(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it("drops a move still waiting when the net pauses inside the window: nothing is sent and the order goes back", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const sockets = stubDrivableSockets();
      const { fetchMock, puts } = serve(three({ viewerRole: "net-control" }));
      renderPage(fetchMock);
      await screen.findByText("K2ABC");
      const socket = await goLive(sockets);
      focusRow("W1AW");
      fireEvent.keyDown(stationCell("W1AW"), { key: "ArrowDown", altKey: true });
      expect(rosterCallsigns()).toEqual(["N1CCK", "W1AW", "K2ABC"]);

      frame(socket, 4, "ncs.stalled", {});
      act(() => vi.advanceTimersByTime(600));

      await waitFor(() => expect(rosterCallsigns()).toEqual(["W1AW", "N1CCK", "K2ABC"]));
      expect(puts).toEqual([]);
      expect(document.querySelector("[data-decision-status]")?.textContent).toBe(PAUSED_LINE);
    } finally {
      vi.useRealTimers();
    }
  });

  it("explains the arranged order to a Logger, who gets no handle", async () => {
    const sockets = stubDrivableSockets();
    const { fetchMock } = serve(three({ viewerRole: "logger", arranged: true }));
    renderPage(fetchMock);
    await screen.findByText("K2ABC");
    await goLive(sockets);

    expect(handles()).toHaveLength(0);
    expect(screen.getByRole("button", { name: "About the arranged order" })).toBeInTheDocument();
  });

  it.each([
    ["owner", "arranger"],
    ["net-control", "arranger"],
    ["logger", "observer"],
    ["relay", "observer"],
    ["participant", "observer"],
  ] as const)("gives a %s the %s's text in the arranged note", async (viewerRole, reader) => {
    const sockets = stubDrivableSockets();
    const { fetchMock } = serve(three({ viewerRole, arranged: true }));
    renderPage(fetchMock);
    await screen.findByText("K2ABC");
    await goLive(sockets);

    const info = screen.getByRole("button", { name: "About the arranged order" });
    act(() => info.focus());

    expect(info).toHaveAccessibleDescription(reader === "arranger" ? ARRANGED_NOTE_ARRANGER : ARRANGED_NOTE_OBSERVER);
  });

  it("gives net control the arranger's text before the transport is live", async () => {
    stubDrivableSockets();
    const { fetchMock } = serve(three({ viewerRole: "net-control", arranged: true }));
    renderPage(fetchMock);
    await screen.findByText("K2ABC");

    const info = await screen.findByRole("button", { name: "About the arranged order" });
    act(() => info.focus());

    expect(info).toHaveAccessibleDescription(ARRANGED_NOTE_ARRANGER);
  });

  it("keeps net control's arranger text while the net is paused", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const sockets = stubDrivableSockets();
      const { fetchMock } = serve(three({ viewerRole: "net-control", arranged: true }));
      renderPage(fetchMock);
      await screen.findByText("K2ABC");
      const socket = await goLive(sockets);
      // Live and unpaused, net control has the handles; the pause must be seen
      // to take them, or this would only repeat the live case.
      await waitFor(() => expect(handles().length).toBeGreaterThan(0));

      frame(socket, 4, "ncs.stalled", {});
      act(() => vi.advanceTimersByTime(600));
      await waitFor(() => expect(handles()).toHaveLength(0));

      const info = await screen.findByRole("button", { name: "About the arranged order" });
      act(() => info.focus());
      expect(info).toHaveAccessibleDescription(ARRANGED_NOTE_ARRANGER);
    } finally {
      vi.useRealTimers();
    }
  });

  it("gives a viewer whose role is unknown the observer's text", async () => {
    const sockets = stubDrivableSockets();
    const { fetchMock } = serve(three({ viewerRole: null, arranged: true }));
    renderPage(fetchMock);
    await screen.findByText("K2ABC");
    await goLive(sockets);

    const info = screen.getByRole("button", { name: "About the arranged order" });
    act(() => info.focus());

    expect(info).toHaveAccessibleDescription(ARRANGED_NOTE_OBSERVER);
  });

  it("drops 'arranged' from the heading when Reorder by precedence's summary says the arrangement is cleared", async () => {
    const user = userEvent.setup();
    const sockets = stubDrivableSockets();
    const snapshot = three({ viewerRole: "net-control", arranged: true });
    const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      return Promise.resolve(
        init?.method === "POST" && url.endsWith("/reorder")
          ? jsonResponse(200, three({ viewerRole: "net-control", arranged: false, orderSeq: 3, latestSeq: 4 }))
          : jsonResponse(200, snapshot),
      );
    });
    renderPage(fetchMock);
    await screen.findByText("K2ABC");
    await goLive(sockets);
    expect(rosterHeading()).toHaveAttribute("data-arranged", "true");

    await user.type(barInput(), "reorder by{Enter}");

    await waitFor(() => expect(rosterHeading()).toHaveAttribute("data-arranged", "false"));
    expect(screen.queryByRole("button", { name: "About the arranged order" })).toBeNull();
  });

  it("hides the handles while the net is paused, and a chord then says so", async () => {
    const sockets = stubDrivableSockets();
    const { fetchMock } = serve(three({ viewerRole: "net-control", controlState: "stalled" }));
    renderPage(fetchMock);
    await screen.findByText("K2ABC");
    await goLive(sockets);

    expect(handles()).toHaveLength(0);
    focusRow("W1AW");
    expect(fireEvent.keyDown(stationCell("W1AW"), { key: "ArrowDown", altKey: true })).toBe(false);
    expect(rosterCallsigns()).toEqual(["W1AW", "N1CCK", "K2ABC"]);
    expect(document.querySelector("[data-decision-status]")?.textContent).toBe(PAUSED_LINE);
  });

  it("hands a focused handle's focus to its row's Station cell when the net pauses under it", async () => {
    const sockets = stubDrivableSockets();
    const { fetchMock } = serve(three({ viewerRole: "net-control" }));
    renderPage(fetchMock);
    await screen.findByText("K2ABC");
    const socket = await goLive(sockets);
    const handle = rowOf("N1CCK").querySelector<HTMLElement>("[data-move-handle]") as HTMLElement;
    act(() => handle.focus());

    frame(socket, 4, "ncs.stalled", {});

    await waitFor(() => expect(handles()).toHaveLength(0));
    expect(document.activeElement).toBe(stationCell("N1CCK"));
  });

  it("opens Move station… in the bar from a handle, the station chosen and focus in the bar", async () => {
    const sockets = stubDrivableSockets();
    const { fetchMock } = serve(three({ viewerRole: "net-control" }));
    renderPage(fetchMock);
    await screen.findByText("K2ABC");
    await goLive(sockets);

    fireEvent.click(rowOf("N1CCK").querySelector("[data-move-handle]") as HTMLElement);

    expect(document.activeElement).toBe(barInput());
    expect(magicBarForm().querySelectorAll("[data-chain-chip]")).toHaveLength(2);
  });

  it("never moves focus when another console's arrangement moves a row above the focused one", async () => {
    const sockets = stubDrivableSockets();
    const { fetchMock } = serve(three({ viewerRole: "net-control" }));
    renderPage(fetchMock);
    await screen.findByText("K2ABC");
    const socket = await goLive(sockets);
    focusRow("N1CCK");

    frame(socket, 4, "roster.arranged", { order: [K2ABC, W1AW, N1CCK], arranged: true });

    await waitFor(() => expect(rosterCallsigns()).toEqual(["K2ABC", "W1AW", "N1CCK"]));
    expect(document.activeElement).toBe(stationCell("N1CCK"));
  });

  it("says 'arranged' in the heading while the fold says so, and drops it when another console's delta clears it", async () => {
    const sockets = stubDrivableSockets();
    const { fetchMock } = serve(three({ viewerRole: "net-control", arranged: true }));
    renderPage(fetchMock);
    await screen.findByText("K2ABC");
    const socket = await goLive(sockets);
    const heading = rosterHeading();
    expect(heading).toHaveAttribute("data-arranged", "true");

    // The public shape carries no `arranged`: the word stays.
    frame(socket, 4, "roster.arranged", { order: [W1AW, K2ABC, N1CCK] });
    expect(heading).toHaveAttribute("data-arranged", "true");
    frame(socket, 5, "roster.arranged", { order: [W1AW, N1CCK, K2ABC], arranged: false });
    expect(heading).toHaveAttribute("data-arranged", "false");
  });
});

describe("LiveSessionPage — channels 3 and 4", () => {
  const ME = uuid(200);
  const OTHER = uuid(300);
  const account = {
    id: ME,
    email: "nc@example.com",
    emailVerifiedAt: "2026-07-16T00:00:00Z",
    consentRequired: false,
    requiredTermsVersion: "1",
    callsign: "N1CCK",
  };
  const emergencyText = (...names: string[]): string =>
    alertText({ emergencies: { names, more: 0 }, lostServer: false });
  /** Time enough for any pending alert, its hold and its clear gap. */
  const SETTLE_MS = ALERT_WINDOW_MS + ALERT_HOLD_MS + CLEAR_THEN_WRITE_MS;

  /** The page's own copy of a channel's region, outside any dialog. */
  function pageRegion(channel: 3 | 4): HTMLElement | null {
    return (
      [...document.querySelectorAll<HTMLElement>(`[data-channel="${channel}"]`)].find(
        (el) => el.closest("[role='dialog']") === null,
      ) ?? null
    );
  }

  /** The open dialog's copy of the alert region. */
  function dialogRegion(): HTMLElement | null {
    return screen.getByRole("dialog").querySelector<HTMLElement>('[data-channel="4"]');
  }

  /** The session read answers with the summary; a lock is granted; catch-up fails. */
  function routedFetch(): ReturnType<typeof vi.fn> {
    return vi.fn().mockImplementation((url: string) => {
      const path = String(url);
      if (path.endsWith("/lock")) {
        return Promise.resolve(jsonResponse(200, { holderCallsign: "N1CCK", expiresAt: "2099-01-01T00:00:00Z" }));
      }
      if (path.includes("/events")) {
        return Promise.resolve(jsonResponse(500, { type: "/errors/internal", status: 500 }));
      }
      return Promise.resolve(jsonResponse(200, summary()));
    });
  }

  async function liveSocket(sockets: DrivableWebSocket[]): Promise<DrivableWebSocket> {
    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    return sockets[sockets.length - 1] as DrivableWebSocket;
  }

  let frameSeq = 10;
  function precedenceFrame(
    socket: DrivableWebSocket,
    actorId: string,
    checkInId: string,
    callsign: string,
    precedence: string,
  ): void {
    frameSeq += 1;
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({
          type: "event",
          seq: frameSeq,
          actorId,
          at: "2026-07-16T00:01:00Z",
          kind: "checkin.updated",
          payload: { checkInId, callsign, staying: "in-and-out", precedence },
        }),
      } as MessageEvent);
    });
  }

  /** One act per step, so React commits between timers as a browser does between tasks. */
  const advance = (ms: number): void => {
    const step = CLEAR_THEN_WRITE_MS / 4;
    for (let left = ms; left > 0; left -= step) {
      act(() => {
        vi.advanceTimersByTime(Math.min(step, left));
      });
    }
  };

  /** Steps the clock until `reached` holds: the instant a region is emptied for its next write. */
  const advanceUntil = (reached: () => boolean): void => {
    const step = CLEAR_THEN_WRITE_MS / 4;
    for (let elapsed = 0; elapsed < SETTLE_MS * 2; elapsed += step) {
      if (reached()) {
        return;
      }
      advance(step);
    }
    throw new Error("the awaited moment never came");
  };

  /** Whether the roster draws the station as an Emergency: the frame was folded. */
  function drawnAsEmergency(callsign: string): boolean {
    return screen
      .getAllByText(callsign)
      .some((el) => el.closest("tr, li")?.querySelector('[data-precedence="emergency"]') != null);
  }

  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("mounts both regions empty while the snapshot loads, and keeps the same nodes once it lands", async () => {
    let answer: (response: Response) => void = () => {};
    const fetchMock = vi.fn().mockImplementation((url: string) =>
      String(url).endsWith(`/api/net-sessions/${uuid(1)}`)
        ? new Promise<Response>((resolve) => {
            answer = resolve;
          })
        : Promise.resolve(jsonResponse(200, summary())),
    );
    renderPage(fetchMock, { account });
    await waitFor(() => expect(fetchMock).toHaveBeenCalled());

    const alert = pageRegion(4);
    const connection = pageRegion(3);
    expect(alert).not.toBeNull();
    expect(connection).not.toBeNull();
    expect(alert).toHaveAttribute("role", "alert");
    expect(alert?.textContent).toBe("");
    expect(connection?.textContent).toBe("");

    await act(async () => answer(jsonResponse(200, summary())));
    await screen.findByText("W1AW");
    expect(pageRegion(4)).toBe(alert);
    expect(pageRegion(3)).toBe(connection);
  });

  it("keeps the same region nodes from loading into the load-failure state", async () => {
    let answer: (response: Response) => void = () => {};
    const fetchMock = vi.fn().mockImplementation((url: string) =>
      String(url).endsWith(`/api/net-sessions/${uuid(1)}`)
        ? new Promise<Response>((resolve) => {
            answer = resolve;
          })
        : Promise.resolve(jsonResponse(200, summary())),
    );
    renderPage(fetchMock, { account });
    await waitFor(() => expect(fetchMock).toHaveBeenCalled());
    const alert = pageRegion(4);
    const connection = pageRegion(3);
    expect(alert).not.toBeNull();
    expect(connection).not.toBeNull();

    await act(async () => {
      answer(jsonResponse(403, { type: "/errors/forbidden", status: 403, title: "Forbidden" }));
    });
    await loadFailureAlert();
    expect(pageRegion(4)).toBe(alert);
    expect(pageRegion(3)).toBe(connection);
  });

  it("keeps a region in the load-failure state, beside the error alert", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(403, { type: "/errors/forbidden", status: 403, title: "Forbidden" }));
    renderPage(fetchMock, { account });
    await waitFor(() => expect(document.querySelectorAll("[role='alert']").length).toBeGreaterThan(1));
    expect(pageRegion(4)?.textContent).toBe("");
  });

  it("alerts another operator's change to Emergency, and never this console's own", async () => {
    const sockets = stubDrivableSockets();
    renderPage(routedFetch(), { account });
    const socket = await liveSocket(sockets);
    await waitFor(() => expect(screen.getByRole("form", { name: /check in or run an action/i })).toBeInTheDocument());

    precedenceFrame(socket, ME, uuid(43), "N1CCK", "emergency");
    advance(SETTLE_MS);
    expect(drawnAsEmergency("N1CCK")).toBe(true);
    expect(pageRegion(4)?.textContent).toBe("");

    precedenceFrame(socket, OTHER, uuid(42), "W1AW", "emergency");
    advance(ALERT_WINDOW_MS + CLEAR_THEN_WRITE_MS);
    expect(pageRegion(4)?.textContent).toBe(emergencyText("W1AW"));
  });

  it("speaks catching up on the connection region when the socket drops", async () => {
    const sockets = stubDrivableSockets();
    renderPage(routedFetch(), { account });
    const socket = await liveSocket(sockets);
    expect(pageRegion(3)).toHaveAttribute("role", "status");
    act(() => socket.onclose?.({ code: 1006 }));
    advance(CLEAR_THEN_WRITE_MS * 2);
    expect(pageRegion(3)?.textContent).toBe(connectionText("catching-up"));
    expect(pageRegion(4)?.textContent).toBe("");
  });

  it("writes no Emergency alert for a viewer who cannot log a check-in", async () => {
    const sockets = stubDrivableSockets();
    const fetchMock = vi.fn().mockImplementation((url: string) =>
      Promise.resolve(
        String(url).includes("/events")
          ? jsonResponse(500, { type: "/errors/internal", status: 500 })
          : jsonResponse(200, summary({ viewerRole: "participant" })),
      ),
    );
    renderPage(fetchMock, { account });
    const socket = await liveSocket(sockets);
    expect(drawnAsEmergency("W1AW")).toBe(false);
    precedenceFrame(socket, OTHER, uuid(42), "W1AW", "emergency");
    advance(SETTLE_MS);
    expect(drawnAsEmergency("W1AW")).toBe(true);
    expect(pageRegion(4)).not.toBeNull();
    expect(pageRegion(4)?.textContent).toBe("");
  });

  it("alerts while the magic bar holds unsent text", async () => {
    const sockets = stubDrivableSockets();
    renderPage(routedFetch(), { account });
    const socket = await liveSocket(sockets);
    fireEvent.change(barInput(), { target: { value: "K9HOLD" } });
    expect((barInput() as HTMLInputElement).value).toBe("K9HOLD");

    precedenceFrame(socket, OTHER, uuid(42), "W1AW", "emergency");
    advance(SETTLE_MS);
    expect(pageRegion(4)?.textContent).toBe(emergencyText("W1AW"));
  });

  it("writes the detail modal's copy while it is open, then the page's once it closes", async () => {
    const sockets = stubDrivableSockets();
    renderPage(routedFetch(), { account });
    const socket = await liveSocket(sockets);

    precedenceFrame(socket, OTHER, uuid(42), "W1AW", "emergency");
    advance(SETTLE_MS);
    const first = emergencyText("W1AW");
    expect(pageRegion(4)?.textContent).toBe(first);

    focusRow("N1CCK");
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter" });
    await screen.findByRole("dialog");
    expect(dialogRegion()).not.toBeNull();
    expect(dialogRegion()?.textContent).toBe("");
    // The alert the page already spoke is not spoken again by the new copy.
    advance(SETTLE_MS);
    expect(dialogRegion()?.textContent).toBe("");

    precedenceFrame(socket, OTHER, uuid(43), "N1CCK", "emergency");
    advance(SETTLE_MS);
    expect(dialogRegion()?.textContent).toBe(emergencyText("N1CCK"));
    expect(pageRegion(4)?.textContent).toBe(first);

    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    // The alert the dialog spoke is not spoken again by the page.
    advance(SETTLE_MS);
    expect(pageRegion(4)?.textContent).toBe(first);
    // A different station from the page's last message, so a write is visible.
    precedenceFrame(socket, OTHER, uuid(43), "N1CCK", "routine");
    precedenceFrame(socket, OTHER, uuid(43), "N1CCK", "emergency");
    advance(SETTLE_MS);
    expect(pageRegion(4)?.textContent).toBe(emergencyText("N1CCK"));
    expect(document.querySelectorAll('[data-channel="4"]')).toHaveLength(1);
  });

  it("writes the net note dialog's copy while it is open, not the page's", async () => {
    const sockets = stubDrivableSockets();
    renderPage(routedFetch(), { account });
    const socket = await liveSocket(sockets);

    fireEvent.click(sessionTrigger());
    fireEvent.click(menuItem("net-note"));
    await screen.findByRole("dialog");
    expect(dialogRegion()?.textContent).toBe("");

    precedenceFrame(socket, OTHER, uuid(42), "W1AW", "emergency");
    advance(SETTLE_MS);
    expect(dialogRegion()?.textContent).toBe(emergencyText("W1AW"));
    expect(pageRegion(4)?.textContent).toBe("");
  });

  it("says on the page an alert whose dialog closed before the dialog's copy was written", async () => {
    const sockets = stubDrivableSockets();
    renderPage(routedFetch(), { account });
    const socket = await liveSocket(sockets);
    focusRow("N1CCK");
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter" });
    await screen.findByRole("dialog");

    precedenceFrame(socket, OTHER, uuid(42), "W1AW", "emergency");
    advance(SETTLE_MS);
    expect(dialogRegion()?.textContent).toBe(emergencyText("W1AW"));

    precedenceFrame(socket, OTHER, uuid(43), "N1CCK", "emergency");
    // The dialog's copy has just been emptied for the second alert: its write is still to come.
    advanceUntil(() => dialogRegion()?.textContent === "");
    // No await between finding the gap and closing: the clock must not move.
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    advance(SETTLE_MS);
    expect(pageRegion(4)?.textContent).toBe(emergencyText("N1CCK"));
  });

  it("says in the dialog an alert the page had emptied its region for when the dialog opened", async () => {
    const sockets = stubDrivableSockets();
    renderPage(routedFetch(), { account });
    const socket = await liveSocket(sockets);

    precedenceFrame(socket, OTHER, uuid(42), "W1AW", "emergency");
    advance(SETTLE_MS);
    expect(pageRegion(4)?.textContent).toBe(emergencyText("W1AW"));

    precedenceFrame(socket, OTHER, uuid(43), "N1CCK", "emergency");
    // The page's copy has just been emptied for the second alert: its write is still to come.
    advanceUntil(() => pageRegion(4)?.textContent === "");
    // No await between finding the gap and opening: the clock must not move.
    focusRow("N1CCK");
    fireEvent.keyDown(document.activeElement as Element, { key: "Enter" });
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    // Still inside the gap: nothing was written before the dialog hid the page.
    expect(pageRegion(4)?.textContent).toBe("");

    advance(SETTLE_MS);
    expect(dialogRegion()?.textContent).toBe(emergencyText("N1CCK"));
    expect(pageRegion(4)?.textContent).not.toBe(emergencyText("N1CCK"));
  });

  it("writes the page's region again once the net note dialog has closed", async () => {
    const sockets = stubDrivableSockets();
    renderPage(routedFetch(), { account });
    const socket = await liveSocket(sockets);

    fireEvent.click(sessionTrigger());
    fireEvent.click(menuItem("net-note"));
    await screen.findByRole("dialog");
    precedenceFrame(socket, OTHER, uuid(42), "W1AW", "emergency");
    advance(SETTLE_MS);
    expect(dialogRegion()?.textContent).toBe(emergencyText("W1AW"));
    expect(pageRegion(4)?.textContent).toBe("");

    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    // The alert the dialog spoke is not spoken again by the page.
    advance(SETTLE_MS);
    expect(pageRegion(4)?.textContent).toBe("");

    precedenceFrame(socket, OTHER, uuid(43), "N1CCK", "emergency");
    advance(SETTLE_MS);
    expect(pageRegion(4)?.textContent).toBe(emergencyText("N1CCK"));
    expect(document.querySelectorAll('[data-channel="4"]')).toHaveLength(1);
  });

  it("has no axe violations with both regions written", async () => {
    const sockets = stubDrivableSockets();
    renderPage(routedFetch(), { account });
    const socket = await liveSocket(sockets);
    precedenceFrame(socket, OTHER, uuid(42), "W1AW", "emergency");
    advance(SETTLE_MS);
    act(() => {
      socket.onclose?.({ code: 1006 });
    });
    advance(CLEAR_THEN_WRITE_MS * 2);
    expect(pageRegion(4)?.textContent).toBe(emergencyText("W1AW"));
    expect(pageRegion(3)?.textContent).toBe(connectionText("catching-up"));
    vi.useRealTimers();
    await expectNoAxeViolations(document.body);
  });

  it("has no axe violations with an alert written", async () => {
    const sockets = stubDrivableSockets();
    renderPage(routedFetch(), { account });
    const socket = await liveSocket(sockets);
    precedenceFrame(socket, OTHER, uuid(42), "W1AW", "emergency");
    advance(SETTLE_MS);
    expect(pageRegion(4)?.textContent).toBe(emergencyText("W1AW"));
    vi.useRealTimers();
    await expectNoAxeViolations(document.body);
  });
});

/**
 * The console's close: where focus lands, what the closed summary says about
 * who closed it, and what a close this console did not ask for cost it. Every
 * path drives the real store through the page's own stream and fetches.
 */
describe("LiveSessionPage — after the net closes", () => {
  const HEADING_ID = "closed-summary-heading";
  const SESSION_URL = `/api/net-sessions/${uuid(1)}`;
  const CLOSED_AT = "2026-07-16T21:04:00Z";

  /** The same net, closed: what POST /close, a re-read and a reload answer. */
  function closedSummaryOf(overrides: Record<string, unknown> = {}) {
    return summary({
      lifecycle: "closed",
      startedAt: "2026-07-16T20:00:00Z",
      closedAt: CLOSED_AT,
      durationSeconds: 3840,
      latestSeq: 4,
      closedBy: "W2XYZ",
      ...overrides,
    });
  }

  interface Rig {
    readonly fetch: ReturnType<typeof vi.fn>;
    /** GETs of the summary after the first (the load). */
    readonly rereads: () => number;
  }

  /**
   * Routes the console's fetches: the first summary GET is `live`, every later
   * one answers `reread` (a closed summary by default); POST /close answers
   * the closed summary; the catch-up read answers `events`.
   */
  function rig(
    options: {
      readonly live?: Record<string, unknown>;
      readonly closed?: Record<string, unknown>;
      readonly reread?: "answer" | "fail";
      readonly events?: readonly Record<string, unknown>[];
      readonly checkIn?: (body: Record<string, unknown>) => Response;
    } = {},
  ): Rig {
    let summaryGets = 0;
    const closed = closedSummaryOf(options.closed);
    const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = (init?.method ?? "GET").toUpperCase();
      if (method === "GET" && url.endsWith(SESSION_URL)) {
        summaryGets += 1;
        if (summaryGets === 1) {
          return Promise.resolve(jsonResponse(200, summary(options.live)));
        }
        return Promise.resolve(
          options.reread === "fail"
            ? jsonResponse(500, { type: "/errors/internal", status: 500 })
            : jsonResponse(200, closed),
        );
      }
      if (method === "GET" && url.includes(`${SESSION_URL}/events`)) {
        return Promise.resolve(jsonResponse(200, options.events ?? []));
      }
      if (method === "POST" && url.endsWith("/close")) {
        return Promise.resolve(jsonResponse(200, closed));
      }
      if (method === "POST" && url.endsWith("/check-ins") && options.checkIn !== undefined) {
        return Promise.resolve(options.checkIn(JSON.parse(init?.body as string) as Record<string, unknown>));
      }
      if (url.endsWith("/api/accounts/me")) {
        return Promise.resolve(jsonResponse(401, { type: "/errors/unauthenticated", status: 401 }));
      }
      return Promise.resolve(jsonResponse(200, summary(options.live)));
    });
    return { fetch: fetchMock, rereads: () => Math.max(0, summaryGets - 1) };
  }

  /** The page under a shell that draws its own `<h1>`, as `App` does. */
  function renderInShell(fetchMock: ReturnType<typeof vi.fn>): void {
    vi.stubGlobal("fetch", fetchMock);
    const router = createMemoryRouter(
      [
        {
          path: "/net-sessions/:id",
          element: (
            <>
              <h1 data-wordmark>NetRoll</h1>
              <LiveSessionPage />
            </>
          ),
        },
      ],
      { initialEntries: [`/net-sessions/${uuid(1)}`] },
    );
    render(<RouterProvider router={router} />);
  }

  async function liveConsole(
    options: Parameters<typeof rig>[0] & { readonly roundComplete?: boolean } = {},
  ): Promise<{ readonly socket: DrivableWebSocket; readonly rig: Rig; readonly sockets: DrivableWebSocket[] }> {
    const sockets = stubDrivableSockets();
    const r = rig(options);
    renderInShell(r.fetch);
    await screen.findByText("W1AW");
    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1] as DrivableWebSocket;
    act(() => {
      socket.onopen?.();
      socket.onmessage?.({
        data: JSON.stringify({ type: "next", seq: 3, next: null, roundComplete: options.roundComplete ?? false }),
      } as MessageEvent);
    });
    return { socket, rig: r, sockets };
  }

  function frame(socket: DrivableWebSocket, seq: number, kind: string, payload: Record<string, unknown>): void {
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({ type: "event", seq, at: CLOSED_AT, actorId: uuid(300), kind, payload }),
      } as MessageEvent);
    });
  }

  const closedHeading = (): HTMLElement | null => document.getElementById(HEADING_ID);
  const wordmark = (): HTMLElement => document.querySelector("[data-wordmark]") as HTMLElement;
  const notSaved = (which: "bar" | "note"): HTMLElement | null =>
    document.querySelector(`[data-not-saved="${which}"]`);

  /** Focus is on the closed heading, found by its id: not the body, not the shell's wordmark. */
  async function focusLandsOnTheClosedHeading(): Promise<HTMLElement> {
    await waitFor(() => expect(closedHeading()).not.toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(closedHeading()));
    expect(document.activeElement).not.toBe(document.body);
    expect(document.activeElement).not.toBe(wordmark());
    return closedHeading() as HTMLElement;
  }

  /** The line under the heading that says who closed the net and when. */
  function closerLine(): HTMLElement {
    const line = closedHeading()?.nextElementSibling;
    expect(line).not.toBeNull();
    return line as HTMLElement;
  }

  const LIVE_ROLES = "[role='status'], [role='alert'], [role='log'], [aria-live]";

  /** The alertdialog's first button: the one that closes the net. */
  function confirmCloseIn(scope: HTMLElement): HTMLElement {
    return within(scope).getAllByRole("button")[0] as HTMLElement;
  }

  describe("focus on every close path", () => {
    it("lands on the heading after Close net… from the Session menu", async () => {
      const user = userEvent.setup();
      await liveConsole();
      await user.click(sessionTrigger());
      await user.click(menuItem("close-net"));
      await user.click(confirmCloseIn(screen.getByRole("alertdialog")));

      await focusLandsOnTheClosedHeading();
    });

    it("lands on the heading after Close net… from the bar, by keyboard alone", async () => {
      const user = userEvent.setup();
      await liveConsole();
      await user.keyboard("/");
      expect(barInput()).toHaveFocus();
      await user.keyboard("close net{Enter}");
      // The question opens on Cancel; Close net is the button before it.
      await waitFor(() => expect(screen.getByRole("alertdialog")).toBeInTheDocument());
      await user.keyboard("{Shift>}{Tab}{/Shift}{Enter}");

      await focusLandsOnTheClosedHeading();
    });

    it("lands on the heading after Close net from the strip, by keyboard alone", async () => {
      const user = userEvent.setup();
      await liveConsole({ live: { roundComplete: true, next: null, workingCheckInId: null }, roundComplete: true });
      const strip = document.querySelector("[data-now-working-strip]") as HTMLElement;
      await waitFor(() => expect(strip.querySelector("[data-strip-item='close-net']")).not.toBeNull());
      await user.keyboard("/");
      await user.keyboard("{Escape}");
      expect(strip.contains(document.activeElement)).toBe(true);
      while (document.activeElement?.getAttribute("data-strip-item") !== "close-net") {
        await user.keyboard("{ArrowRight}");
      }
      await user.keyboard("{Enter}");
      await waitFor(() => expect(within(strip).getByRole("alertdialog")).toBeInTheDocument());
      await user.keyboard("{Shift>}{Tab}{/Shift}{Enter}");

      await focusLandsOnTheClosedHeading();
    });

    it("lands on the heading when another console closes the net", async () => {
      const { socket } = await liveConsole();
      act(() => barInput().focus());
      frame(socket, 4, "session.closed", {});

      await focusLandsOnTheClosedHeading();
    });

    it("lands on the heading when the close arrives by catch-up", async () => {
      const { socket } = await liveConsole({
        events: [{ seq: 4, kind: "session.closed", actorId: uuid(300), at: CLOSED_AT, payload: {} }],
      });
      act(() => barInput().focus());
      act(() => socket.onclose?.({ code: 1006 }));

      await waitFor(() => expect(closedHeading()).not.toBeNull(), { timeout: 3000 });
      await focusLandsOnTheClosedHeading();
    });

    it("lands on the heading when the close arrives by a fresh snapshot", async () => {
      const { socket } = await liveConsole();
      act(() => barInput().focus());
      act(() => {
        socket.onmessage?.({
          data: JSON.stringify({ type: "snapshot", session: closedSummaryOf() }),
        } as MessageEvent);
      });

      await focusLandsOnTheClosedHeading();
    });

    it("lands on the heading when the close arrives by a seeded summary", async () => {
      // The detail modal's refused save re-reads the summary and seeds it: a
      // close this console did not ask for, learned from a seed.
      const user = userEvent.setup();
      const { rig: r } = await liveConsole();
      r.fetch.mockImplementationOnce(() => Promise.resolve(jsonResponse(200, { holderCallsign: "W1AW", expiresAt: "t" })));
      focusRow("W1AW");
      await user.keyboard("{Enter}");
      const dialog = await screen.findByRole("dialog");
      r.fetch.mockImplementation((input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.toString();
        const method = (init?.method ?? "GET").toUpperCase();
        if (method === "PUT") {
          return Promise.resolve(jsonResponse(409, { type: "/errors/stale-version", status: 409 }));
        }
        if (method === "GET" && url.endsWith(SESSION_URL)) {
          return Promise.resolve(jsonResponse(200, closedSummaryOf()));
        }
        return Promise.resolve(jsonResponse(200, {}));
      });
      await user.click(within(dialog).getByRole("button", { name: /^save$/i }));

      await focusLandsOnTheClosedHeading();
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    it("lands on the heading with the net note dialog open, and the dialog is gone", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole();
      await user.click(sessionTrigger());
      await user.click(menuItem("net-note"));
      await screen.findByRole("dialog");
      frame(socket, 4, "session.closed", {});

      await focusLandsOnTheClosedHeading();
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    it("lands on the heading with the check-in detail modal open, and the modal is gone", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole();
      focusRow("W1AW");
      await user.keyboard("{Enter}");
      await screen.findByRole("dialog");
      frame(socket, 4, "session.closed", {});

      await focusLandsOnTheClosedHeading();
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    it("lands on the heading with a strip chooser open, and the chooser is gone", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole({ live: { workingCheckInId: uuid(42) } });
      const strip = document.querySelector("[data-now-working-strip]") as HTMLElement;
      await user.click(strip.querySelector("[data-strip-item='precedence']") as HTMLElement);
      await waitFor(() => expect(within(strip).getByRole("menu")).toBeInTheDocument());
      frame(socket, 4, "session.closed", {});

      await focusLandsOnTheClosedHeading();
      expect(document.querySelector("[data-now-working-strip]")).toBeNull();
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    });

    it("lands on the heading with the Session menu open, and the menu is gone", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole();
      await user.click(sessionTrigger());
      expect(screen.getByRole("menu")).toBeInTheDocument();
      frame(socket, 4, "session.closed", {});

      await focusLandsOnTheClosedHeading();
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    });
  });

  describe("only the transition moves focus", () => {
    it("moves no focus when the session loads already closed", async () => {
      const r = rig({ live: closedSummaryOf() });
      renderInShell(r.fetch);
      await waitFor(() => expect(closedHeading()).not.toBeNull());
      await screen.findAllByText("W1AW");

      expect(document.activeElement).toBe(document.body);
    });

    it("leaves focus where the operator moved it when the closed page renders again", async () => {
      const user = userEvent.setup();
      vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
      try {
        const { socket } = await liveConsole();
        frame(socket, 4, "session.closed", {});
        await focusLandsOnTheClosedHeading();
        await user.tab();
        const next = document.activeElement;
        expect(next).not.toBe(closedHeading());
        expect(next).not.toBe(document.body);

        // A store change, then the 5 s tick: neither re-steals focus.
        act(() => {
          socket.onmessage?.({
            data: JSON.stringify({ type: "lock", checkInId: uuid(42), holderCallsign: "K9OTH", expiresAt: CLOSED_AT }),
          } as MessageEvent);
        });
        act(() => {
          vi.advanceTimersByTime(5_000);
        });
        expect(document.activeElement).toBe(next);
      } finally {
        vi.useRealTimers();
      }
    });

    it("never focuses a node that the close then removes", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole();
      focusRow("W1AW");
      await user.keyboard("{Enter}");
      await screen.findByRole("dialog");
      const landed: Element[] = [];
      const log = (event: FocusEvent): void => {
        landed.push(event.target as Element);
      };
      document.addEventListener("focusin", log);
      try {
        frame(socket, 4, "session.closed", {});
        await focusLandsOnTheClosedHeading();
      } finally {
        document.removeEventListener("focusin", log);
      }
      expect(landed.filter((element) => !element.isConnected)).toEqual([]);
    });
  });

  describe("the heading carries the state", () => {
    it("names the net and differs from the heading the same session shows before it starts", async () => {
      const r = rig({ live: { lifecycle: "scheduled", startedAt: null } });
      renderInShell(r.fetch);
      const scheduled = await screen.findByRole("heading", { level: 1, name: /sunday traffic net/i });
      const scheduledName = scheduled.textContent;
      cleanup();

      const { socket } = await liveConsole();
      frame(socket, 4, "session.closed", {});
      const heading = await focusLandsOnTheClosedHeading();

      expect(heading).toHaveAccessibleName(/Sunday Traffic Net/);
      expect(heading).not.toHaveAccessibleName(scheduledName ?? "");
      expect(heading.textContent).toContain("Sunday Traffic Net");
      expect(heading.textContent).not.toBe(scheduledName);
    });

    it("carries the state on a load of a closed session too", async () => {
      const r = rig({ live: { lifecycle: "scheduled", startedAt: null } });
      renderInShell(r.fetch);
      const scheduledName = (await screen.findByRole("heading", { level: 1, name: /sunday traffic net/i })).textContent;
      cleanup();

      renderInShell(rig({ live: closedSummaryOf() }).fetch);
      await waitFor(() => expect(closedHeading()).not.toBeNull());

      expect(closedHeading()).toHaveAccessibleName(/Sunday Traffic Net/);
      expect(closedHeading()).not.toHaveAccessibleName(scheduledName ?? "");
      expect(closedHeading()?.textContent).toContain("Sunday Traffic Net");
      expect(closedHeading()?.textContent).not.toBe(scheduledName);
    });
  });

  describe("who closed it, and when", () => {
    it("names the closer from this console's own close response, without re-reading", async () => {
      const user = userEvent.setup();
      const { rig: r } = await liveConsole({ closed: { closedBy: "W2XYZ" } });
      await user.click(sessionTrigger());
      await user.click(menuItem("close-net"));
      await user.click(confirmCloseIn(screen.getByRole("alertdialog")));
      await focusLandsOnTheClosedHeading();

      await waitFor(() => expect(closerLine().textContent).toContain("W2XYZ"));
      expect(closerLine().textContent).toContain("21:04Z");
      expect(r.rereads()).toBe(0);
    });

    it("re-reads the summary once on another console's close and names that closer", async () => {
      const { socket, rig: r } = await liveConsole({ closed: { closedBy: "K9OTH" } });
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();

      await waitFor(() => expect(closerLine().textContent).toContain("K9OTH"));
      expect(closerLine().textContent).toContain("21:04Z");
      expect(r.rereads()).toBe(1);
    });

    it("does not re-read the summary when the close arrives by a snapshot that names the closer", async () => {
      const { socket, rig: r } = await liveConsole();
      act(() => {
        socket.onmessage?.({
          data: JSON.stringify({ type: "snapshot", session: closedSummaryOf({ closedBy: "W2XYZ" }) }),
        } as MessageEvent);
      });
      await focusLandsOnTheClosedHeading();

      expect(closerLine().textContent).toContain("W2XYZ");
      expect(r.rereads()).toBe(0);
    });

    it("names the closer from a reloaded snapshot", async () => {
      const r = rig({ live: closedSummaryOf({ closedBy: "W2XYZ" }) });
      renderInShell(r.fetch);
      await waitFor(() => expect(closedHeading()).not.toBeNull());

      expect(closerLine().textContent).toContain("W2XYZ");
      expect(closerLine().textContent).toContain("21:04Z");
      expect(r.rereads()).toBe(0);
    });

    it("gives the automatic form for a null closer and the time-only form when the re-read fails, and they differ", async () => {
      const automatic = await liveConsole({ closed: { closedBy: null, closedAutomatically: true } });
      frame(automatic.socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();
      await waitFor(() => expect(automatic.rig.rereads()).toBe(1));
      // The seed lands after the read answers.
      await waitFor(() => expect(closerLine().getAttribute("data-closer")).toBe("automatic"));
      const automaticText = closerLine().textContent;
      expect(automaticText).toContain("21:04Z");
      expect(automaticText).not.toContain("W2XYZ");
      cleanup();

      const failed = await liveConsole({ reread: "fail" });
      frame(failed.socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();
      await waitFor(() => expect(failed.rig.rereads()).toBe(1));
      const failedText = closerLine().textContent;
      expect(failedText).toContain("21:04Z");
      expect(failedText).not.toContain("W2XYZ");
      expect(failedText).not.toBe(automaticText);
    });

    it("names the NCS a hand-off on the stream left in control, even when the re-read after the close fails", async () => {
      const { socket } = await liveConsole({
        live: { activeNcsAccountId: uuid(200), activeNcsCallsign: "K0OLD" },
        reread: "fail",
      });
      // Control moves on the stream, then another console closes the net.
      frame(socket, 4, "control.handed-off", { newNcsAccountId: uuid(201), newNcsCallsign: "K0NEW" });
      frame(socket, 5, "session.closed", {});
      await focusLandsOnTheClosedHeading();

      const meta = (): string =>
        document.querySelector("[data-session-header] p:not([data-closed-line]):not([data-not-saved])")?.textContent ?? "";
      await waitFor(() => expect(meta()).toContain("K0NEW"));
      expect(meta()).not.toContain("K0OLD");
    });

    it("names only the time when an operator closed the net but the summary cannot name them", async () => {
      // The closing account is gone: `closedBy` is null, yet the close was not the automatic one.
      const { socket, rig: r } = await liveConsole({ closed: { closedBy: null, closedAutomatically: false } });
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();
      await waitFor(() => expect(r.rereads()).toBe(1));
      // Let the re-read's seed land.
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 20));
      });

      expect(closerLine().getAttribute("data-closer")).toBe("unknown");
      expect(closerLine().textContent).toContain("21:04Z");
    });

    it("re-reads the summary when its own close is refused after another console's close has landed", async () => {
      const user = userEvent.setup();
      const { socket, rig: r } = await liveConsole({ closed: { closedBy: "K9OTH" } });
      const routed = r.fetch.getMockImplementation() as (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;
      let refuse: (response: Response) => void = () => {};
      r.fetch.mockImplementation((input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.toString();
        if ((init?.method ?? "GET").toUpperCase() === "POST" && url.endsWith("/close")) {
          return new Promise<Response>((resolve) => {
            refuse = resolve;
          });
        }
        return routed(input, init);
      });
      await user.click(sessionTrigger());
      await user.click(menuItem("close-net"));
      await user.click(confirmCloseIn(screen.getByRole("alertdialog")));
      await waitFor(() => expect(r.fetch.mock.calls.some(([url]) => String(url).endsWith("/close"))).toBe(true));

      // The other console's close wins while this one's request is still out.
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();
      expect(r.rereads()).toBe(0);
      await act(async () => {
        refuse(jsonResponse(409, { type: "/errors/session-closed", status: 409 }));
        await new Promise((resolve) => setTimeout(resolve, 20));
      });

      await waitFor(() => expect(r.rereads()).toBe(1));
      await waitFor(() => expect(closerLine().textContent).toContain("K9OTH"));
    });

    it("re-reads the summary when its own close from the strip is refused after another console's close has landed", async () => {
      const user = userEvent.setup();
      const { socket, rig: r } = await liveConsole({
        live: { roundComplete: true, next: null, workingCheckInId: null },
        roundComplete: true,
        closed: { closedBy: "K9OTH" },
      });
      const routed = r.fetch.getMockImplementation() as (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;
      let refuse: (response: Response) => void = () => {};
      r.fetch.mockImplementation((input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.toString();
        if ((init?.method ?? "GET").toUpperCase() === "POST" && url.endsWith("/close")) {
          return new Promise<Response>((resolve) => {
            refuse = resolve;
          });
        }
        return routed(input, init);
      });
      const strip = document.querySelector("[data-now-working-strip]") as HTMLElement;
      await user.click(strip.querySelector("[data-strip-item='close-net']") as HTMLElement);
      await user.click(confirmCloseIn(within(strip).getByRole("alertdialog")));
      await waitFor(() => expect(r.fetch.mock.calls.some(([url]) => String(url).endsWith("/close"))).toBe(true));

      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();
      expect(r.rereads()).toBe(0);
      await act(async () => {
        refuse(jsonResponse(409, { type: "/errors/session-closed", status: 409 }));
        await new Promise((resolve) => setTimeout(resolve, 20));
      });

      await waitFor(() => expect(r.rereads()).toBe(1));
      await waitFor(() => expect(closerLine().textContent).toContain("K9OTH"));
    });

    it("does not re-read after a refused own close when a snapshot had already named the closer", async () => {
      const user = userEvent.setup();
      const { socket, rig: r } = await liveConsole();
      const routed = r.fetch.getMockImplementation() as (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;
      let refuse: (response: Response) => void = () => {};
      r.fetch.mockImplementation((input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.toString();
        if ((init?.method ?? "GET").toUpperCase() === "POST" && url.endsWith("/close")) {
          return new Promise<Response>((resolve) => {
            refuse = resolve;
          });
        }
        return routed(input, init);
      });
      await user.click(sessionTrigger());
      await user.click(menuItem("close-net"));
      await user.click(confirmCloseIn(screen.getByRole("alertdialog")));
      await waitFor(() => expect(r.fetch.mock.calls.some(([url]) => String(url).endsWith("/close"))).toBe(true));

      act(() => {
        socket.onmessage?.({
          data: JSON.stringify({ type: "snapshot", session: closedSummaryOf({ closedBy: "W2XYZ" }) }),
        } as MessageEvent);
      });
      await focusLandsOnTheClosedHeading();
      await act(async () => {
        refuse(jsonResponse(409, { type: "/errors/session-closed", status: 409 }));
        await new Promise((resolve) => setTimeout(resolve, 20));
      });

      expect(closerLine().textContent).toContain("W2XYZ");
      expect(r.rereads()).toBe(0);
    });
  });

  describe("what a close this console did not ask for cost it", () => {
    it("shows the bar's unsent text, its fields joined, after the who-and-when line", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole();
      await user.type(barInput(), "K1ABC");
      // The desktop bar's own fields, after its input: Report, then Relayed by.
      const [, report, relayedBy] = [...magicBarForm().querySelectorAll<HTMLElement>("input[type='text']")];
      await user.type(report as HTMLElement, "59");
      await user.type(relayedBy as HTMLElement, "W9RLY");
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();

      const line = notSaved("bar");
      expect(line).not.toBeNull();
      expect(line?.textContent).toContain("K1ABC 59 W9RLY");
      expect(closerLine().compareDocumentPosition(line as Node) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      expect(line?.closest(LIVE_ROLES)).toBeNull();
      expect(notSaved("note")).toBeNull();
    });

    it("says the net note draft was not saved", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole();
      await user.click(sessionTrigger());
      await user.click(menuItem("net-note"));
      const dialog = await screen.findByRole("dialog");
      await user.type(within(dialog).getByRole("textbox"), "Band is long tonight");
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();

      const line = notSaved("note");
      expect(line).not.toBeNull();
      expect(line?.closest(LIVE_ROLES)).toBeNull();
      expect(notSaved("bar")).toBeNull();
    });

    it("says nothing for a note dialog whose text is back to the saved note", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole({ live: { netNote: "Saved" } });
      await user.click(sessionTrigger());
      await user.click(menuItem("net-note"));
      const dialog = await screen.findByRole("dialog");
      const field = within(dialog).getByRole("textbox");
      await user.type(field, "x");
      await user.type(field, "{Backspace}");
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();

      expect(notSaved("note")).toBeNull();
    });

    it("shows neither on a close this console asked for from the strip, with text in the bar", async () => {
      const user = userEvent.setup();
      await liveConsole({ live: { roundComplete: true, next: null, workingCheckInId: null }, roundComplete: true });
      await user.type(barInput(), "K1ABC");
      const strip = document.querySelector("[data-now-working-strip]") as HTMLElement;
      await user.click(strip.querySelector("[data-strip-item='close-net']") as HTMLElement);
      await user.click(confirmCloseIn(within(strip).getByRole("alertdialog")));
      await focusLandsOnTheClosedHeading();

      expect(notSaved("bar")).toBeNull();
      expect(notSaved("note")).toBeNull();
    });

    it("shows neither on a close from the Session menu", async () => {
      const user = userEvent.setup();
      await liveConsole();
      await user.type(barInput(), "K1ABC");
      await user.click(sessionTrigger());
      await user.click(menuItem("close-net"));
      await user.click(confirmCloseIn(screen.getByRole("alertdialog")));
      await focusLandsOnTheClosedHeading();

      expect(notSaved("bar")).toBeNull();
      expect(notSaved("note")).toBeNull();
    });

    it("shows neither on a reload of the closed page", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole();
      await user.type(barInput(), "K1ABC");
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();
      expect(notSaved("bar")).not.toBeNull();
      cleanup();

      renderInShell(rig({ live: closedSummaryOf() }).fetch);
      await waitFor(() => expect(closedHeading()).not.toBeNull());
      expect(notSaved("bar")).toBeNull();
      expect(notSaved("note")).toBeNull();
    });

    it("passes axe on the closed summary with the bar's Not saved line", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole();
      await user.type(barInput(), "K1ABC");
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();
      expect(notSaved("bar")).not.toBeNull();

      await expectNoAxeViolations(document.body);
    });

    it("passes axe on the closed summary with the net note's Not saved line", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole();
      await user.click(sessionTrigger());
      await user.click(menuItem("net-note"));
      const dialog = await screen.findByRole("dialog");
      await user.type(within(dialog).getByRole("textbox"), "Band is long tonight");
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();
      expect(notSaved("note")).not.toBeNull();

      await expectNoAxeViolations(document.body);
    });

    it("treats a later close as not its own once its own close was refused", async () => {
      const user = userEvent.setup();
      const { socket, rig: r } = await liveConsole({
        live: { roundComplete: true, next: null, workingCheckInId: null },
        roundComplete: true,
      });
      const routed = r.fetch.getMockImplementation() as (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;
      r.fetch.mockImplementation((input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.toString();
        if ((init?.method ?? "GET").toUpperCase() === "POST" && url.endsWith("/close")) {
          return Promise.resolve(jsonResponse(409, { type: "/errors/session-paused", status: 409 }));
        }
        return routed(input, init);
      });
      await user.type(barInput(), "K1ABC");
      const strip = document.querySelector("[data-now-working-strip]") as HTMLElement;
      const said = (): string => strip.querySelector("[data-decision-status]")?.textContent ?? "";
      const before = said();
      await user.click(strip.querySelector("[data-strip-item='close-net']") as HTMLElement);
      await user.click(confirmCloseIn(within(strip).getByRole("alertdialog")));
      // The refusal is reported on channel 1: the request has answered.
      await waitFor(() => expect(said()).not.toBe(before));
      expect(closedHeading()).toBeNull();

      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();

      expect(notSaved("bar")?.textContent ?? "").toContain("K1ABC");
      await waitFor(() => expect(r.rereads()).toBe(1));
    });

    it("treats a later close as not its own once its own close from the bar was refused", async () => {
      const user = userEvent.setup();
      const { socket, rig: r } = await liveConsole();
      const routed = r.fetch.getMockImplementation() as (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;
      r.fetch.mockImplementation((input: RequestInfo | URL, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.toString();
        if ((init?.method ?? "GET").toUpperCase() === "POST" && url.endsWith("/close")) {
          return Promise.resolve(jsonResponse(409, { type: "/errors/session-paused", status: 409 }));
        }
        return routed(input, init);
      });
      await user.click(sessionTrigger());
      await user.click(menuItem("close-net"));
      await user.click(confirmCloseIn(screen.getByRole("alertdialog")));
      await waitFor(() =>
        expect(r.fetch.mock.calls.some(([url]) => String(url).endsWith("/close"))).toBe(true),
      );
      await user.type(barInput(), "K1ABC");

      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();

      expect(notSaved("bar")?.textContent ?? "").toContain("K1ABC");
      await waitFor(() => expect(r.rereads()).toBe(1));
    });

    it("says nothing for a note draft the operator cancelled before the close", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole();
      await user.click(sessionTrigger());
      await user.click(menuItem("net-note"));
      const dialog = await screen.findByRole("dialog");
      await user.type(within(dialog).getByRole("textbox"), "Band is long tonight");
      await user.keyboard("{Escape}");
      await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();

      expect(notSaved("note")).toBeNull();
    });
  });

  describe("the tab stops after the heading", () => {
    it("reach Download CSV, Download ADIF, then Start Net for an Owner", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole();
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();

      const downloads = [...document.querySelectorAll<HTMLAnchorElement>("a[download]")];
      expect(downloads.map((link) => link.getAttribute("href")?.split("format=")[1] ?? link.getAttribute("href"))).toEqual([
        "csv",
        "adif",
      ]);
      await user.tab();
      expect(document.activeElement).toBe(downloads[0]);
      await user.tab();
      expect(document.activeElement).toBe(downloads[1]);
      await user.tab();
      expect(document.activeElement).toBe(screen.getByRole("button", { name: /start net/i }));
    });

    it("leave the heading the Logger's last stop", async () => {
      const user = userEvent.setup();
      const { socket } = await liveConsole({ live: { viewerRole: "logger" }, closed: { viewerRole: "logger" } });
      frame(socket, 4, "session.closed", {});
      await focusLandsOnTheClosedHeading();

      expect(document.querySelector("a[download]")).toBeNull();
      expect(screen.queryByRole("button", { name: /start net/i })).not.toBeInTheDocument();
      await user.tab();
      expect(document.activeElement).toBe(document.body);
    });
  });
});

/**
 * The phone's Details path through the real console: the bar's own check-in,
 * its echo over the socket, the button, the detail modal it opens and where
 * focus goes when that closes.
 */
describe("LiveSessionPage — the phone's Details", () => {
  const HF_ID = "00000000-0000-0000-0000-000000001604";

  const setWidth = (width: number): void => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
  };

  afterEach(() => {
    setWidth(1024);
  });

  interface Phone {
    readonly fetch: ReturnType<typeof vi.fn>;
    readonly socket: DrivableWebSocket;
  }

  async function phoneConsole(width: number, viewerRole = "owner"): Promise<Phone> {
    setWidth(width);
    const sockets = stubDrivableSockets();
    const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = (init?.method ?? "GET").toUpperCase();
      if (method === "POST" && url.endsWith("/check-ins")) {
        return Promise.resolve(jsonResponse(201, summary({ viewerRole })));
      }
      if (url.endsWith("/lock")) {
        return Promise.resolve(
          method === "POST" ? jsonResponse(200, { holderCallsign: "W1AW", expiresAt: "t" }) : new Response(null, { status: 204 }),
        );
      }
      if (url.endsWith("/api/accounts/me")) {
        return Promise.resolve(jsonResponse(401, { type: "/errors/unauthenticated", status: 401 }));
      }
      return Promise.resolve(jsonResponse(200, summary({ viewerRole })));
    });
    renderPage(fetchMock);
    await screen.findAllByText("W1AW");
    await streamGoesLive(sockets);
    return { fetch: fetchMock, socket: sockets[sockets.length - 1] as DrivableWebSocket };
  }

  function frame(socket: DrivableWebSocket, seq: number, kind: string, payload: Record<string, unknown>): void {
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({ type: "event", seq, at: "2026-07-16T00:01:00Z", actorId: uuid(200), kind, payload }),
      } as MessageEvent);
    });
  }

  /** Checks a callsign in from the bar, by keyboard, and echoes it as `checkInId`. */
  async function checkInAndEcho(
    user: ReturnType<typeof userEvent.setup>,
    phone: Phone,
    callsign: string,
    checkInId: string,
    seq = 4,
  ): Promise<void> {
    await user.click(barInput());
    await user.keyboard(`${callsign}{Enter}`);
    const post = await waitFor(() => {
      const call = phone.fetch.mock.calls.find(
        ([url, init]) =>
          String(url).endsWith("/check-ins") &&
          (init as RequestInit | undefined)?.method === "POST" &&
          (JSON.parse((init as RequestInit).body as string) as { callsign: string }).callsign === callsign,
      );
      expect(call).toBeDefined();
      return call as [string, RequestInit];
    });
    const { clientEventId } = JSON.parse(post[1].body as string) as { clientEventId: string };
    frame(phone.socket, seq, "checkin.added", { checkInId, callsign, clientEventId });
  }

  const details = (): HTMLElement | null => document.querySelector("[data-details-button]");
  const channelOne = (): string =>
    document.querySelector("[data-now-working-strip] [data-decision-status]")?.textContent ?? "";
  const fieldsIn = (dialog: HTMLElement): (string | null)[] =>
    [...dialog.querySelectorAll("[data-field]")].map((el) => el.getAttribute("data-field"));

  it("opens the detail modal for the echoed check-in, where Report, Staying, Way in and Relayed by save", async () => {
    const user = userEvent.setup();
    const phone = await phoneConsole(375);
    await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
    await waitFor(() => expect(details()).not.toBeNull());

    act(() => details()?.focus());
    await user.keyboard("{Enter}");
    const dialog = await screen.findByRole("dialog");

    expect(
      phone.fetch.mock.calls.some(
        ([url, init]) => String(url).endsWith(`/check-ins/${uuid(0x99)}/lock`) && (init as RequestInit).method === "POST",
      ),
    ).toBe(true);
    expect((dialog.querySelector("[data-field='callsign']") as HTMLInputElement).value).toBe("K2ABC");
    await user.type(dialog.querySelector("[data-field='report']") as HTMLElement, "59");
    await user.click(within(dialog.querySelector("[data-field='staying']") as HTMLElement).getAllByRole("radio")[0] as HTMLElement);
    const viaChips = within(dialog.querySelector("[data-field='via']") as HTMLElement).getAllByRole("radio");
    await user.click(viaChips[1] as HTMLElement);
    await user.type(dialog.querySelector("[data-field='relayed-by']") as HTMLElement, "W9RLY");
    phone.fetch.mockClear();
    await user.click(within(dialog).getByRole("button", { name: /^save$/i }));

    const put = await waitFor(() => {
      const call = phone.fetch.mock.calls.find(([, init]) => (init as RequestInit | undefined)?.method === "PUT");
      expect(call).toBeDefined();
      return call as [string, RequestInit];
    });
    expect(String(put[0])).toContain(`/check-ins/${uuid(0x99)}`);
    expect(JSON.parse(put[1].body as string)).toMatchObject({
      signalReport: "59",
      staying: "staying-for-comments",
      via: { kind: "connection", connectionId: HF_ID },
      relayedBy: "W9RLY",
    });
  });

  it("returns focus to the button when the modal from Details closes by Esc", async () => {
    const user = userEvent.setup();
    const phone = await phoneConsole(375);
    await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
    await waitFor(() => expect(details()).not.toBeNull());
    await user.click(details() as HTMLElement);
    await screen.findByRole("dialog");

    await user.keyboard("{Escape}");

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(document.activeElement).toBe(details());
  });

  it("returns focus to the bar input when the station vanishes under the modal and the button with it", async () => {
    const user = userEvent.setup();
    const phone = await phoneConsole(375);
    await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
    await waitFor(() => expect(details()).not.toBeNull());
    await user.click(details() as HTMLElement);
    await screen.findByRole("dialog");

    frame(phone.socket, 5, "checkin.removed", { checkInId: uuid(0x99) });

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(details()).toBeNull();
    expect(document.activeElement).toBe(barInput());
  });

  it("keeps the grid's own return: Enter on a row, then Esc, lands back on the row", async () => {
    const user = userEvent.setup();
    await phoneConsole(1024);
    focusRow("W1AW");
    const cell = document.activeElement;
    await user.keyboard("{Enter}");
    await screen.findByRole("dialog");
    await user.keyboard("{Escape}");

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(document.activeElement).toBe(cell);
  });

  it("returns focus to the button when the modal from Details closes by Cancel", async () => {
    const user = userEvent.setup();
    const phone = await phoneConsole(375);
    await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
    await waitFor(() => expect(details()).not.toBeNull());
    await user.click(details() as HTMLElement);
    const dialog = await screen.findByRole("dialog");

    await user.click(within(dialog).getByRole("button", { name: /^cancel$/i }));

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(details()).not.toBeNull();
    expect(document.activeElement).toBe(details());
  });

  it("returns focus to the button when the modal from Details closes by a save", async () => {
    const user = userEvent.setup();
    const phone = await phoneConsole(375);
    await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
    await waitFor(() => expect(details()).not.toBeNull());
    await user.click(details() as HTMLElement);
    const dialog = await screen.findByRole("dialog");
    await user.type(dialog.querySelector("[data-field='report']") as HTMLElement, "59");

    await user.click(within(dialog).getByRole("button", { name: /^save$/i }));

    await waitFor(() =>
      expect(phone.fetch.mock.calls.some(([, init]) => (init as RequestInit | undefined)?.method === "PUT")).toBe(true),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(details()).not.toBeNull();
    expect(document.activeElement).toBe(details());
  });

  it("keeps the bar's own return: Correct a field… with the button standing lands back on the bar input", async () => {
    // Correct a field…'s own channel-1 line ends an earlier offer, so the button
    // can only stand under that modal when a check-in's echo lands after it opened.
    const user = userEvent.setup();
    const phone = await phoneConsole(375);
    await user.click(barInput());
    await user.keyboard("K2ABC{Enter}");
    const post = await waitFor(() => {
      const call = phone.fetch.mock.calls.find(
        ([url, init]) => String(url).endsWith("/check-ins") && (init as RequestInit | undefined)?.method === "POST",
      );
      expect(call).toBeDefined();
      return call as [string, RequestInit];
    });
    const { clientEventId } = JSON.parse(post[1].body as string) as { clientEventId: string };
    await user.type(barInput(), "correct{Enter}w1aw{Enter}grid{Enter}");
    await screen.findByRole("dialog");
    frame(phone.socket, 4, "checkin.added", { checkInId: uuid(0x99), callsign: "K2ABC", clientEventId });
    await waitFor(() => expect(details()).not.toBeNull());

    await user.keyboard("{Escape}");

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(details()).not.toBeNull();
    expect(document.activeElement).toBe(barInput());
  });

  it("takes the button away when the net pauses, as the grid's Enter is", async () => {
    const user = userEvent.setup();
    const phone = await phoneConsole(375);
    await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
    await waitFor(() => expect(details()).not.toBeNull());

    frame(phone.socket, 5, "ncs.stalled", {});

    // The frame is folded inside its own act: the page has rendered the paused net.
    expect(details()).toBeNull();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("gives a 320 px window the button, the hint and the modal, and a 640 px one none of them", async () => {
    const at = async (width: number): Promise<{ readonly said: string; readonly button: boolean; readonly modal: boolean }> => {
      const user = userEvent.setup();
      const phone = await phoneConsole(width);
      await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
      await waitFor(() => expect(channelOne()).toContain("K2ABC"));
      const said = channelOne();
      const button = details() !== null;
      let modal = false;
      if (button) {
        await user.click(details() as HTMLElement);
        modal = (await screen.findAllByRole("dialog")).length > 0;
      }
      cleanup();
      return { said, button, modal };
    };
    const zoomed = await at(320);
    const tablet = await at(640);

    expect(zoomed.button).toBe(true);
    expect(zoomed.modal).toBe(true);
    expect(tablet.button).toBe(false);
    expect(tablet.modal).toBe(false);
    expect(zoomed.said).not.toBe(tablet.said);
  });

  it("passes axe on the phone console with the button shown, and with the modal open from it", async () => {
    const user = userEvent.setup();
    const phone = await phoneConsole(375);
    await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
    await waitFor(() => expect(details()).not.toBeNull());
    await expectNoAxeViolations(document.body);

    await user.click(details() as HTMLElement);
    await screen.findByRole("dialog");
    await expectNoAxeViolations(document.body);
  });

  describe("beside the strip's Close net question", () => {
    /** The round completes with nothing working, so the strip offers Close net. */
    function roundCompletes(socket: DrivableWebSocket): void {
      act(() => {
        socket.onmessage?.({
          data: JSON.stringify({ type: "next", seq: 4, next: null, roundComplete: true }),
        } as MessageEvent);
      });
    }
    const strip = (): HTMLElement => document.querySelector("[data-now-working-strip]") as HTMLElement;
    const stripClose = (): HTMLElement | null => strip().querySelector("[data-strip-item='close-net']");

    it("stands aside while the strip asks Close the net?, and stands again after Cancel", async () => {
      const user = userEvent.setup();
      const phone = await phoneConsole(375);
      await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
      await waitFor(() => expect(details()).not.toBeNull());
      roundCompletes(phone.socket);
      await waitFor(() => expect(stripClose()).not.toBeNull());

      await user.click(stripClose() as HTMLElement);
      await waitFor(() => expect(within(strip()).getByRole("alertdialog")).toBeInTheDocument());

      expect(details()).toBeNull();

      await user.keyboard("{Escape}");
      await waitFor(() => expect(within(strip()).queryByRole("alertdialog")).not.toBeInTheDocument());
      // Channel 1 still shows the check-in's line, so the offer stands again.
      await waitFor(() => expect(details()).not.toBeNull());
    });

    it("leaves focus where Cancel put it when the offer stands again", async () => {
      const user = userEvent.setup();
      const phone = await phoneConsole(375);
      await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
      await waitFor(() => expect(details()).not.toBeNull());
      roundCompletes(phone.socket);
      await waitFor(() => expect(stripClose()).not.toBeNull());
      await user.click(stripClose() as HTMLElement);
      await waitFor(() => expect(within(strip()).getByRole("alertdialog")).toBeInTheDocument());
      expect(details()).toBeNull();

      await user.keyboard("{Escape}");
      await waitFor(() => expect(details()).not.toBeNull());
      const afterCancel = document.activeElement;
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 50));
      });

      expect(afterCancel).not.toBe(document.body);
      expect(document.activeElement).toBe(afterCancel);
      expect(document.activeElement).not.toBe(details());
    });
  });

  describe("for a Relay", () => {
    it("opens the Details sheet with Staying, Way in and Relayed by alone", async () => {
      const user = userEvent.setup();
      const phone = await phoneConsole(375, "relay");
      await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
      await waitFor(() => expect(details()).not.toBeNull());
      await user.click(details() as HTMLElement);
      const dialog = await screen.findByRole("dialog");

      expect(new Set(fieldsIn(dialog))).toEqual(new Set(["staying", "via", "relayed-by"]));
      await expectNoAxeViolations(document.body);
    });

    it("hints at what a Relay can set, which differs from the Logger's hint", async () => {
      const hintFor = async (role: string): Promise<string> => {
        const user = userEvent.setup();
        const phone = await phoneConsole(375, role);
        await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
        await waitFor(() => expect(channelOne()).toContain("K2ABC"));
        const said = channelOne();
        cleanup();
        return said;
      };
      const relay = await hintFor("relay");
      const logger = await hintFor("logger");
      const desktopLogger = await (async () => {
        setWidth(1024);
        const user = userEvent.setup();
        const phone = await phoneConsole(1024, "logger");
        await checkInAndEcho(user, phone, "K2ABC", uuid(0x99));
        await waitFor(() => expect(channelOne()).toContain("K2ABC"));
        const said = channelOne();
        cleanup();
        return said;
      })();

      expect(relay).not.toBe(logger);
      expect(relay).not.toBe(desktopLogger);
    });

    it("still opens nothing from the grid", async () => {
      const user = userEvent.setup();
      const phone = await phoneConsole(1024, "relay");
      focusRow("W1AW");
      expect(document.activeElement).toBe(stationCell("W1AW"));
      await user.keyboard("{Enter}");
      // The modal's first act is its lock request: give it time to have been made.
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 20));
      });

      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      expect(phone.fetch.mock.calls.some(([url]) => String(url).endsWith("/lock"))).toBe(false);
    });
  });
});

describe("LiveSessionPage — granting and handing off net control", () => {
  const NCS_ACCOUNT = {
    id: uuid(200),
    email: "nc@example.com",
    emailVerifiedAt: "2026-07-16T00:00:00Z",
    consentRequired: false,
    requiredTermsVersion: "1",
    callsign: "W1AW",
  };
  const grant = (n: number, callsign: string, role: string) => ({
    accountId: uuid(n),
    callsign,
    role,
    grantedBy: uuid(200),
    grantedAt: "t",
  });

  /** A console whose viewer is `viewerRole` and, by default, the active NCS; every write answers 2xx. */
  function consoleFetch(viewerRole: string): ReturnType<typeof vi.fn> {
    return vi.fn().mockImplementation((url: unknown, init?: RequestInit) => {
      const method = init?.method ?? "GET";
      if (String(url).endsWith("/roles") && method === "POST") {
        return Promise.resolve(jsonResponse(201, { accountId: uuid(77), role: "relay" }));
      }
      if (String(url).includes("/roles/") && method === "DELETE") {
        return Promise.resolve(new Response(null, { status: 204 }));
      }
      return Promise.resolve(
        jsonResponse(200, summary({ viewerRole, controlState: "active", activeNcsAccountId: uuid(200) })),
      );
    });
  }

  const grantPosts = (fetchMock: ReturnType<typeof vi.fn>): RequestInit[] =>
    fetchMock.mock.calls
      .filter(([url, init]) => String(url).endsWith("/roles") && (init as RequestInit | undefined)?.method === "POST")
      .map(([, init]) => init as RequestInit);

  /** The open stage's options, by accessible name. */
  const stageNames = (): (string | null)[] =>
    within(screen.getByRole("listbox")).queryAllByRole("option").map((option) => option.getAttribute("aria-label"));

  /** The open Session menu's action ids, read without toggling it. */
  const openIds = (): (string | null)[] => {
    const menu = screen.getByRole("menu");
    const separator = menu.querySelector("[role='separator']") as Element;
    return [...menu.querySelectorAll("[data-menu-item]")]
      .filter((item) => item.compareDocumentPosition(separator) & Node.DOCUMENT_POSITION_FOLLOWING)
      .map((item) => item.getAttribute("data-menu-item"));
  };

  async function liveConsole(): Promise<void> {
    const sockets = stubDrivableSockets();
    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
  }

  /** Runs Grant role… to an off-roster callsign up to its role stage. */
  async function openRoleStage(user: ReturnType<typeof userEvent.setup>): Promise<void> {
    await user.click(sessionTrigger());
    await user.click(menuItem("grant-role"));
    await user.type(barInput(), "kb1vtr{Enter}");
    await waitFor(() => expect(stageNames().length).toBeGreaterThan(0));
  }

  it("offers an Owner Net control in Grant role…, and posts it as net-control", async () => {
    const user = userEvent.setup();
    const fetchMock = consoleFetch("owner");
    renderPage(fetchMock, { account: NCS_ACCOUNT });
    await liveConsole();
    await openRoleStage(user);

    const roleOptions = within(screen.getByRole("listbox")).getAllByRole("option");
    expect(roleOptions).toHaveLength(3);
    const netControl = roleOptions.find(
      (option) => ![ROLE_NAMES.relay, ROLE_NAMES.logger].includes(option.getAttribute("aria-label") ?? ""),
    );
    expect(netControl).toBeDefined();
    await user.click(netControl!);

    await waitFor(() => expect(grantPosts(fetchMock)).toHaveLength(1));
    expect(JSON.parse(grantPosts(fetchMock)[0]!.body as string)).toEqual({ callsign: "KB1VTR", role: "net-control" });
  });

  it("offers an NCS viewer only Relay and Logger in Grant role…", async () => {
    const user = userEvent.setup();
    renderPage(consoleFetch("net-control"), { account: NCS_ACCOUNT });
    await liveConsole();
    await openRoleStage(user);

    expect(stageNames()).toEqual([ROLE_NAMES.relay, ROLE_NAMES.logger]);
  });

  it("lists a net-control grant in Revoke role… as it lists the others", async () => {
    const user = userEvent.setup();
    renderPage(consoleFetch("owner"), {
      account: NCS_ACCOUNT,
      roles: [grant(300, "N1CCK", "net-control"), grant(301, "KC1LOG", "logger")],
    });
    await liveConsole();
    await user.click(sessionTrigger());
    await user.click(menuItem("revoke-role"));

    await waitFor(() => expect(stageNames()).toHaveLength(2));
    expect(stageNames().some((name) => name?.includes("N1CCK"))).toBe(true);
  });

  it("re-reads the hand-off targets after its own grant, and offers Hand off NCS… without a remount", async () => {
    const user = userEvent.setup();
    const fetchMock = consoleFetch("owner");
    let reads = 0;
    renderPage(fetchMock, {
      account: NCS_ACCOUNT,
      roles: () => {
        reads += 1;
        // The server's grants once this console's grant has landed.
        return grantPosts(fetchMock).length > 0 ? [grant(300, "N1CCK", "net-control")] : [];
      },
    });
    await liveConsole();
    await waitFor(() => expect(reads).toBeGreaterThan(0));
    expect(await menuActionIds(user)).not.toContain("hand-off");
    await user.keyboard("{Escape}");

    await openRoleStage(user);
    // Taken once the stage is up, so a read the menu's opening made cannot stand in for one after the grant.
    const readsBeforeGrant = reads;
    await user.keyboard("{Enter}");
    await waitFor(() => expect(grantPosts(fetchMock)).toHaveLength(1));

    await waitFor(() => expect(reads).toBeGreaterThan(readsBeforeGrant));
    await user.click(sessionTrigger());
    await waitFor(() => expect(openIds()).toContain("hand-off"));
  });

  it("reads Hand off NCS…'s targets again when it is chosen, so a grant made since counts", async () => {
    const user = userEvent.setup();
    let since = false;
    renderPage(consoleFetch("owner"), {
      account: NCS_ACCOUNT,
      roles: () =>
        since
          ? [grant(300, "N1CCK", "net-control"), grant(301, "K0NCS", "net-control")]
          : [grant(300, "N1CCK", "net-control")],
    });
    await liveConsole();
    await user.click(sessionTrigger());
    await waitFor(() => expect(menuItem("hand-off")).not.toBeNull());
    // Another console grants a second NCS after this one read its targets.
    since = true;

    await user.click(menuItem("hand-off"));

    await waitFor(() => expect(stageNames()).toHaveLength(2));
    expect(stageNames()).toEqual(expect.arrayContaining(["N1CCK", "K0NCS"]));
  });

  it("keeps the latest hand-off read when an older one answers after it", async () => {
    const user = userEvent.setup();
    const held: ((response: Response) => void)[] = [];
    renderPage(consoleFetch("owner"), {
      account: NCS_ACCOUNT,
      rolesResponse: () => new Promise<Response>((resolve) => held.push(resolve)),
    });
    await liveConsole();
    await waitFor(() => expect(held.length).toBeGreaterThan(0));
    const mountRead = held.length - 1;
    await user.click(sessionTrigger());
    await waitFor(() => expect(held.length).toBeGreaterThan(mountRead + 1));

    // The newer read says nobody holds the role; the older one, answering late, says N1CCK did.
    await act(async () => {
      held[held.length - 1]?.(jsonResponse(200, []));
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    await act(async () => {
      held[mountRead]?.(jsonResponse(200, [grant(300, "N1CCK", "net-control")]));
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(openIds()).not.toContain("hand-off");
  });

  it("says why when the hand-off targets cannot be read", async () => {
    renderPage(consoleFetch("owner"), {
      account: NCS_ACCOUNT,
      rolesResponse: () => Promise.resolve(jsonResponse(500, { type: "/errors/internal", status: 500 })),
    });
    await liveConsole();

    await waitFor(() =>
      expect(screen.getAllByRole("alert").filter((el) => !el.hasAttribute("data-channel")).length).toBeGreaterThan(0),
    );
  });

  it("takes the read's alert down once a later read of the targets succeeds", async () => {
    const user = userEvent.setup();
    let reads = 0;
    renderPage(consoleFetch("owner"), {
      account: NCS_ACCOUNT,
      rolesResponse: () => {
        reads += 1;
        // One transient failure, then the server answers again.
        return Promise.resolve(
          reads === 1
            ? jsonResponse(500, { type: "/errors/internal", status: 500 })
            : jsonResponse(200, [grant(300, "N1CCK", "net-control")]),
        );
      },
    });
    await liveConsole();
    const pageAlerts = (): HTMLElement[] =>
      screen.queryAllByRole("alert").filter((el) => !el.hasAttribute("data-channel"));
    await waitFor(() => expect(pageAlerts().length).toBeGreaterThan(0));

    await user.click(sessionTrigger());
    await waitFor(() => expect(openIds()).toContain("hand-off"));

    expect(pageAlerts()).toHaveLength(0);
  });

  it("takes the read's alert down once control moves to another console, with no read needed", async () => {
    let reads = 0;
    const sockets = stubDrivableSockets();
    renderPage(consoleFetch("owner"), {
      account: NCS_ACCOUNT,
      rolesResponse: () => {
        reads += 1;
        return Promise.resolve(
          reads === 1
            ? jsonResponse(500, { type: "/errors/internal", status: 500 })
            : jsonResponse(200, [grant(300, "N1CCK", "net-control")]),
        );
      },
    });
    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    const pageAlerts = (): HTMLElement[] =>
      screen.queryAllByRole("alert").filter((el) => !el.hasAttribute("data-channel"));
    await waitFor(() => expect(pageAlerts().length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1] as DrivableWebSocket;

    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({
          type: "event", seq: 4, at: "2026-07-16T00:01:00Z", actorId: uuid(300),
          kind: "control.handed-off", payload: { newNcsAccountId: uuid(300) },
        }),
      } as MessageEvent);
    });

    await waitFor(() => expect(pageAlerts()).toHaveLength(0));
    expect(reads).toBe(1);
  });

  it("does not list a net-control grant in an NCS viewer's Revoke role…, which the server would refuse", async () => {
    const user = userEvent.setup();
    renderPage(consoleFetch("net-control"), {
      account: NCS_ACCOUNT,
      roles: [grant(300, "N1CCK", "net-control"), grant(301, "KC1LOG", "logger")],
    });
    await liveConsole();
    await user.click(sessionTrigger());
    await user.click(menuItem("revoke-role"));

    await waitFor(() => expect(stageNames().length).toBeGreaterThan(0));
    expect(stageNames().some((name) => name?.includes("KC1LOG"))).toBe(true);
    expect(stageNames().some((name) => name?.includes("N1CCK"))).toBe(false);
  });

  it("re-reads the hand-off targets when the bar lists its actions, so another console's grant counts", async () => {
    const user = userEvent.setup();
    let since = false;
    let reads = 0;
    renderPage(consoleFetch("owner"), {
      account: NCS_ACCOUNT,
      roles: () => {
        reads += 1;
        return since ? [grant(300, "N1CCK", "net-control")] : [];
      },
    });
    await liveConsole();
    await waitFor(() => expect(reads).toBeGreaterThan(0));
    // Another console grants net control after this one read its targets.
    since = true;

    await user.click(barInput());
    await user.keyboard("hand");

    await waitFor(() =>
      expect(
        screen.queryAllByRole("option").some((option) => option.getAttribute("data-action-id") === "hand-off"),
      ).toBe(true),
    );
  });

  it("re-reads the hand-off targets when the Session menu opens, so another console's grant counts", async () => {
    const user = userEvent.setup();
    let since = false;
    let reads = 0;
    renderPage(consoleFetch("owner"), {
      account: NCS_ACCOUNT,
      roles: () => {
        reads += 1;
        return since ? [grant(300, "N1CCK", "net-control")] : [];
      },
    });
    await liveConsole();
    await waitFor(() => expect(reads).toBeGreaterThan(0));
    // Another console grants net control after this one read its targets.
    since = true;

    await user.click(sessionTrigger());

    await waitFor(() => expect(openIds()).toContain("hand-off"));
  });

  it("re-reads the hand-off targets after its own revoke, and takes Hand off NCS… away", async () => {
    const user = userEvent.setup();
    const fetchMock = consoleFetch("owner");
    const revoked = (): boolean =>
      fetchMock.mock.calls.some(([url, init]) => String(url).includes("/roles/") && (init as RequestInit | undefined)?.method === "DELETE");
    let reads = 0;
    renderPage(fetchMock, {
      account: NCS_ACCOUNT,
      roles: () => {
        reads += 1;
        return revoked() ? [] : [grant(300, "N1CCK", "net-control")];
      },
    });
    await liveConsole();
    await user.click(sessionTrigger());
    await waitFor(() => expect(menuItem("hand-off")).not.toBeNull());
    await user.click(menuItem("revoke-role"));
    await waitFor(() => expect(stageNames()).toHaveLength(1));
    // Taken before the revoke is sent: a prompt re-read lands before any poll sees the DELETE.
    const readsBeforeRevoke = reads;
    await user.keyboard("{Enter}");
    await waitFor(() => expect(revoked()).toBe(true));

    await waitFor(() => expect(reads).toBeGreaterThan(readsBeforeRevoke));
    await user.click(sessionTrigger());
    await waitFor(() => expect(openIds()).not.toContain("hand-off"));
  });
});

describe("LiveSessionPage — a Relay opens its own check-ins from the grid", () => {
  const RELAY_ACCOUNT = {
    id: uuid(200),
    email: "relay@example.com",
    emailVerifiedAt: "2026-07-16T00:00:00Z",
    consentRequired: false,
    requiredTermsVersion: "1",
    callsign: "K0REL",
  };

  const setWidth = (width: number): void => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
  };

  afterEach(() => {
    setWidth(1024);
  });

  const fieldsIn = (dialog: HTMLElement): (string | null)[] =>
    [...dialog.querySelectorAll("[data-field]")].map((el) => el.getAttribute("data-field"));

  /** A Relay's console: W1AW logged by the Relay (uuid 200), N1CCK by someone else. */
  async function relayConsole(width = 1024, viewerRole = "relay"): Promise<ReturnType<typeof vi.fn>> {
    setWidth(width);
    const sockets = stubDrivableSockets();
    const body = summary({
      viewerRole,
      roster: [
        { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), source: "staff" },
        { checkInId: uuid(43), callsign: "N1CCK", addedAt: "t", addedBy: uuid(201), source: "staff" },
      ],
    });
    const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = (init?.method ?? "GET").toUpperCase();
      if (url.endsWith("/lock")) {
        return Promise.resolve(
          method === "POST" ? jsonResponse(200, { holderCallsign: "K0REL", expiresAt: "t" }) : new Response(null, { status: 204 }),
        );
      }
      return Promise.resolve(jsonResponse(200, body));
    });
    renderPage(fetchMock, { account: RELAY_ACCOUNT });
    await screen.findAllByText("W1AW");
    await streamGoesLive(sockets);
    // The account resolves after the page: a row is the Relay's only once it is known.
    await waitFor(() => expect(fetchMock.mock.calls.length).toBeGreaterThan(0));
    return fetchMock;
  }

  const locked = (fetchMock: ReturnType<typeof vi.fn>): boolean =>
    fetchMock.mock.calls.some(([url]) => String(url).endsWith("/lock"));

  async function settle(): Promise<void> {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
  }

  it("opens the limited sheet on Enter on a row the Relay logged", async () => {
    const user = userEvent.setup();
    await relayConsole();
    focusRow("W1AW");
    await user.keyboard("{Enter}");

    const dialog = await screen.findByRole("dialog");
    expect(new Set(fieldsIn(dialog))).toEqual(new Set(["staying", "via", "relayed-by"]));
  });

  it("opens the limited sheet on a click on a row the Relay logged", async () => {
    const user = userEvent.setup();
    await relayConsole();
    await waitFor(() => expect(within(stationCell("W1AW")).queryByRole("button")).not.toBeNull());
    await user.click(within(stationCell("W1AW")).getByRole("button"));

    const dialog = await screen.findByRole("dialog");
    expect(new Set(fieldsIn(dialog))).toEqual(new Set(["staying", "via", "relayed-by"]));
  });

  it("opens the limited sheet from a phone's grid as well", async () => {
    const user = userEvent.setup();
    await relayConsole(375);
    focusRow("W1AW");
    await user.keyboard("{Enter}");

    const dialog = await screen.findByRole("dialog");
    expect(new Set(fieldsIn(dialog))).toEqual(new Set(["staying", "via", "relayed-by"]));
  });

  it("opens nothing on a row someone else logged, by key or by click", async () => {
    const user = userEvent.setup();
    const fetchMock = await relayConsole();
    // The Relay's own row opens, so the account is known by now.
    focusRow("W1AW");
    await user.keyboard("{Enter}");
    await screen.findByRole("dialog");
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    const locksBefore = fetchMock.mock.calls.filter(([url]) => String(url).endsWith("/lock")).length;

    focusRow("N1CCK");
    await user.keyboard("{Enter}");
    await settle();
    expect(within(stationCell("N1CCK")).queryByRole("button")).toBeNull();

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(fetchMock.mock.calls.filter(([url]) => String(url).endsWith("/lock")).length).toBe(locksBefore);
  });

  it("opens nothing on a row with no logger while the Relay's account is not known", async () => {
    const user = userEvent.setup();
    setWidth(1024);
    const sockets = stubDrivableSockets();
    const body = summary({
      viewerRole: "relay",
      roster: [{ checkInId: uuid(44), callsign: "W1AW", addedAt: "t", addedBy: null, source: "staff" }],
    });
    const fetchMock = vi.fn(() => Promise.resolve(jsonResponse(200, body)));
    renderPage(fetchMock, { account: null });
    await screen.findAllByText("W1AW");
    await streamGoesLive(sockets);
    await settle();

    focusRow("W1AW");
    await user.keyboard("{Enter}");
    await settle();

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(within(stationCell("W1AW")).queryByRole("button")).toBeNull();
    expect(locked(fetchMock)).toBe(false);
  });

  it("opens nothing on the Relay's own row while the net is paused, as a Logger's grid does", async () => {
    const user = userEvent.setup();
    setWidth(1024);
    const sockets = stubDrivableSockets();
    const body = summary({
      viewerRole: "relay",
      controlState: "stalled",
      roster: [{ checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), source: "staff" }],
    });
    const fetchMock = vi.fn((input: RequestInfo | URL) =>
      Promise.resolve(
        String(input).endsWith("/lock")
          ? jsonResponse(200, { holderCallsign: "K0REL", expiresAt: "t" })
          : jsonResponse(200, body),
      ),
    );
    renderPage(fetchMock, { account: RELAY_ACCOUNT });
    await screen.findAllByText("W1AW");
    await streamGoesLive(sockets);
    await settle();

    focusRow("W1AW");
    await user.keyboard("{Enter}");
    await settle();

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(within(stationCell("W1AW")).queryByRole("button")).toBeNull();
    expect(locked(fetchMock)).toBe(false);
  });

  it("opens nothing on the Relay's own SELF check-in, which the server does not count as logged", async () => {
    const user = userEvent.setup();
    setWidth(1024);
    const sockets = stubDrivableSockets();
    // A self check-in's adder is the station's own account: the Relay checked
    // itself in from the participant page, so its row carries its own id.
    const body = summary({
      viewerRole: "relay",
      roster: [
        { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), source: "staff" },
        { checkInId: uuid(45), callsign: "K0REL", addedAt: "t", addedBy: uuid(200), source: "self" },
      ],
    });
    const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = (init?.method ?? "GET").toUpperCase();
      if (url.endsWith("/lock")) {
        return Promise.resolve(
          method === "POST" ? jsonResponse(200, { holderCallsign: "K0REL", expiresAt: "t" }) : new Response(null, { status: 204 }),
        );
      }
      return Promise.resolve(jsonResponse(200, body));
    });
    renderPage(fetchMock, { account: RELAY_ACCOUNT });
    await screen.findAllByText("W1AW");
    await streamGoesLive(sockets);
    // The staff row the Relay logged opens, so the account is known by now.
    await waitFor(() => expect(within(stationCell("W1AW")).queryByRole("button")).not.toBeNull());
    const locksBefore = fetchMock.mock.calls.filter(([url]) => String(url).endsWith("/lock")).length;

    focusRow("K0REL");
    await user.keyboard("{Enter}");
    await settle();

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(within(stationCell("K0REL")).queryByRole("button")).toBeNull();
    expect(fetchMock.mock.calls.filter(([url]) => String(url).endsWith("/lock")).length).toBe(locksBefore);
  });

  it("still opens a SELF check-in for a Logger, whose edit right does not hang on who logged the row", async () => {
    const user = userEvent.setup();
    setWidth(1024);
    const sockets = stubDrivableSockets();
    // A participant's own check-in: its adder is the station's account, not the Logger.
    const body = summary({
      viewerRole: "logger",
      roster: [
        { checkInId: uuid(42), callsign: "W1AW", addedAt: "t", addedBy: uuid(200), source: "staff" },
        { checkInId: uuid(46), callsign: "K0SLF", addedAt: "t", addedBy: uuid(206), source: "self" },
      ],
    });
    const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = (init?.method ?? "GET").toUpperCase();
      if (url.endsWith("/lock")) {
        return Promise.resolve(
          method === "POST" ? jsonResponse(200, { holderCallsign: "K0REL", expiresAt: "t" }) : new Response(null, { status: 204 }),
        );
      }
      return Promise.resolve(jsonResponse(200, body));
    });
    renderPage(fetchMock, { account: RELAY_ACCOUNT });
    await screen.findAllByText("W1AW");
    await streamGoesLive(sockets);

    focusRow("K0SLF");
    await user.keyboard("{Enter}");

    const dialog = await screen.findByRole("dialog");
    expect(fieldsIn(dialog)).toContain("callsign");
    expect(locked(fetchMock)).toBe(true);
  });

  it("leaves a Logger's grid as it was: every row opens the full dialog", async () => {
    const user = userEvent.setup();
    const fetchMock = await relayConsole(1024, "logger");
    focusRow("N1CCK");
    await user.keyboard("{Enter}");

    const dialog = await screen.findByRole("dialog");
    expect(fieldsIn(dialog)).toContain("callsign");
    expect(locked(fetchMock)).toBe(true);
  });
});

describe("LiveSessionPage — Go to a station that has just left", () => {
  const channelOne = (): string =>
    document.querySelector("[data-now-working-strip] [data-decision-status]")?.textContent ?? "";

  async function liveConsole(): Promise<DrivableWebSocket> {
    const sockets = stubDrivableSockets();
    renderPage(vi.fn().mockResolvedValue(jsonResponse(200, summary({ viewerRole: "owner" }))));
    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    return sockets[sockets.length - 1] as DrivableWebSocket;
  }

  /** The station leaves on the stream in the same task as the Enter that runs Go to on it. */
  function leavesAsEnterLands(socket: DrivableWebSocket, checkInId: string): void {
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({
          type: "event",
          seq: 4,
          at: "2026-07-16T00:01:00Z",
          actorId: uuid(300),
          kind: "checkin.removed",
          payload: { checkInId },
        }),
      } as MessageEvent);
      fireEvent.keyDown(barInput(), { key: "Enter" });
    });
  }

  async function goToRanked(user: ReturnType<typeof userEvent.setup>, callsign: string): Promise<void> {
    await user.click(barInput());
    await user.keyboard(callsign);
    await waitFor(() =>
      expect(screen.getAllByRole("option")[0]).toHaveAttribute("data-result-kind", "go-to"),
    );
  }

  it("keeps the typed callsign in the bar, offers Check in and says the station left, once", async () => {
    const user = userEvent.setup();
    const socket = await liveConsole();
    await goToRanked(user, "N1CCK");

    leavesAsEnterLands(socket, uuid(43));

    expect(barInput()).toHaveValue("N1CCK");
    await waitFor(() => expect(channelOne()).toBe(goToMissLine("N1CCK")));
    const kinds = screen.queryAllByRole("option").map((option) => option.getAttribute("data-result-kind"));
    expect(kinds).toContain("check-in");
    expect(kinds).not.toContain("go-to");
    // Re-ranked from the top: Enter now checks the station in.
    const active = document.getElementById(barInput().getAttribute("aria-activedescendant") ?? "");
    expect(active?.getAttribute("data-result-kind")).toBe("check-in");
  });

  it("keeps focus in the bar after the miss, and after a settle", async () => {
    const user = userEvent.setup();
    const socket = await liveConsole();
    await goToRanked(user, "N1CCK");

    leavesAsEnterLands(socket, uuid(43));
    await waitFor(() => expect(channelOne()).toBe(goToMissLine("N1CCK")));
    expect(document.activeElement).toBe(barInput());
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });

    expect(document.activeElement).toBe(barInput());
  });

  it("goes to a station whose check-in is still waiting for its echo, as before", async () => {
    const user = userEvent.setup();
    const sockets = stubDrivableSockets();
    const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = (init?.method ?? "GET").toUpperCase();
      if (method === "POST" && url.endsWith("/check-ins")) {
        // The server has not answered and no echo has come: the row stays pending.
        return new Promise<Response>(() => undefined);
      }
      return Promise.resolve(jsonResponse(200, summary({ viewerRole: "owner" })));
    });
    renderPage(fetchMock);
    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    // The operator checks K1ABC in from the bar, as the real console does.
    await user.click(barInput());
    await user.keyboard("K1ABC");
    await waitFor(() =>
      expect(screen.getAllByRole("option")[0]).toHaveAttribute("data-result-kind", "check-in"),
    );
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(fetchMock.mock.calls.some(([url]) => String(url).endsWith("/check-ins"))).toBe(true),
    );
    await waitFor(() => expect(within(rosterGrid()).getByText("K1ABC")).toBeInTheDocument());

    await goToRanked(user, "K1ABC");
    await user.keyboard("{Enter}");

    expect(barInput()).toHaveValue("");
    expect(channelOne()).not.toBe(goToMissLine("K1ABC"));
    await waitFor(() => expect(document.activeElement).toBe(stationCell("K1ABC")));
  });

  it("says nothing of a miss when the station's echo lands in the same tick as Go to's Enter", async () => {
    const user = userEvent.setup();
    const sockets = stubDrivableSockets();
    const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = (init?.method ?? "GET").toUpperCase();
      if (method === "POST" && url.endsWith("/check-ins")) {
        return new Promise<Response>(() => undefined);
      }
      return Promise.resolve(jsonResponse(200, summary({ viewerRole: "owner" })));
    });
    renderPage(fetchMock);
    await screen.findByText("W1AW");
    await streamGoesLive(sockets);
    const socket = sockets[sockets.length - 1] as DrivableWebSocket;
    await user.click(barInput());
    await user.keyboard("K1ABC");
    await waitFor(() =>
      expect(screen.getAllByRole("option")[0]).toHaveAttribute("data-result-kind", "check-in"),
    );
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(fetchMock.mock.calls.some(([url]) => String(url).endsWith("/check-ins"))).toBe(true),
    );
    const [, postInit] = fetchMock.mock.calls.find(([url]) => String(url).endsWith("/check-ins")) as [
      unknown,
      RequestInit,
    ];
    const { clientEventId } = JSON.parse(postInit.body as string) as { clientEventId: string };
    await goToRanked(user, "K1ABC");

    // The echo replaces the pending row with the real one in the same task as the Enter.
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({
          type: "event",
          seq: 4,
          at: "2026-07-16T00:01:00Z",
          actorId: uuid(200),
          kind: "checkin.added",
          payload: { checkInId: uuid(0x77), callsign: "K1ABC", clientEventId, source: "staff" },
        }),
      } as MessageEvent);
      fireEvent.keyDown(barInput(), { key: "Enter" });
    });

    expect(barInput()).toHaveValue("");
    expect(channelOne()).not.toBe(goToMissLine("K1ABC"));
  });

  it("still goes to a station that is there, emptying the bar and saying nothing of a miss", async () => {
    const user = userEvent.setup();
    await liveConsole();
    await goToRanked(user, "N1CCK");

    await user.keyboard("{Enter}");

    expect(barInput()).toHaveValue("");
    expect(channelOne()).not.toBe(goToMissLine("N1CCK"));
    await waitFor(() => expect(document.activeElement).toBe(stationCell("N1CCK")));
  });
});
