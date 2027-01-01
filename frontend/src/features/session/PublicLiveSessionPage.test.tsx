// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RouterProvider, createMemoryRouter, useLocation } from "react-router";
import type { ReactElement } from "react";

import {
  PUBLIC_CLOSED_EYEBROW,
  PUBLIC_CLOSED_HEADING_ID,
  PUBLIC_CLOSED_LINE,
  PublicLiveSessionPage,
} from "./PublicLiveSessionPage";
import { formatDurationHm } from "../../ui/util/humanizeTime";
import { accountRevision } from "../auth/accountStore";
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

/** A WebSocket stand-in whose handlers the test can invoke to drive a delta. */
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

/** A route probe that surfaces the `returnTo` a gate navigation carried in state. */
function SignInProbe(): ReactElement {
  const location = useLocation();
  const returnTo = (location.state as { returnTo?: string } | null)?.returnTo ?? "";
  return <div data-testid="sign-in">{returnTo}</div>;
}

/** The REDACTED public view shape — no definitionId/definitionVersion, no addedBy. */
function publicView(overrides: Record<string, unknown> = {}) {
  return {
    id: uuid(1),
    lifecycle: "live",
    connections: [hfWay(14_250_000)],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: 3,
    participantCount: 2,
    roster: [
      {
        checkInId: uuid(42),
        callsign: "W1AW",
        addedAt: "t",
        source: "staff",
        // The four fields the 2026-08-27 ruling moved onto the
        // account-less wire, seeded NON-DEFAULT so the assertions below can tell
        // a real value from the reducer's absent-key fallback.
        staying: "staying-for-comments",
        precedence: "emergency",
        traffic: 3,
        publicNote: "relaying for the county EOC",
      },
      {
        checkInId: uuid(43),
        callsign: "N1CCK",
        addedAt: "t",
        source: "self",
        staying: "in-and-out",
        precedence: "routine",
      },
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

/**
 * Renders the page with the account-less endpoints wired. `GET /api/accounts/me`
 * is intercepted here: `account === null` (the default) returns 401 so the viewer
 * resolves account-less; passing an `account` returns it 200 so a SIGNED-IN
 * participant's affordances (self-check-in control, YourTurnIndicator) light up.
 * Every OTHER request falls through to the caller's `fetchMock`, so its
 * `mock.calls` see only the `/live` traffic (the /me call never reaches it).
 */
function renderPage(
  fetchMock: ReturnType<typeof vi.fn>,
  account: Record<string, unknown> | null = null,
) {
  const wrapped = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input.toString();
    if (url.endsWith("/api/accounts/me")) {
      return Promise.resolve(
        account === null
          ? jsonResponse(401, { type: "/errors/unauthenticated", status: 401 })
          : jsonResponse(200, account),
      );
    }
    const callThrough = fetchMock as unknown as (
      input: RequestInfo | URL,
      init?: RequestInit,
    ) => Promise<Response>;
    return callThrough(input, init);
  });
  vi.stubGlobal("fetch", wrapped);
  const router = createMemoryRouter(
    [
      { path: "/live/:id", element: <PublicLiveSessionPage /> },
      { path: "/sign-in", element: <SignInProbe /> },
      { path: "/profile", element: <div data-testid="profile" /> },
    ],
    { initialEntries: [`/live/${uuid(1)}`] },
  );
  render(<RouterProvider router={router} />);
  return router;
}

/** A signed-in participant account whose callsign matches a roster row. */
function participantAccount(overrides: Record<string, unknown> = {}) {
  return {
    id: uuid(200),
    email: "maria@example.com",
    emailVerifiedAt: "2026-07-16T00:00:00Z",
    consentRequired: false,
    requiredTermsVersion: "1",
    callsign: "N1CCK",
    displayName: "Maria",
    location: "Hartford, CT",
    grid: null,
    avatarUrl: null,
    gravatarUrl: "https://example.com/g",
    ...overrides,
  };
}

beforeEach(() => {
  vi.stubGlobal("WebSocket", NoopWebSocket as unknown as typeof WebSocket);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("PublicLiveSessionPage", () => {
  it("renders the roster and the operating frequency from the redacted public view", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    expect(await screen.findByText("W1AW")).toBeInTheDocument();
    // Each row now carries a list position + a source badge alongside the
    // callsign, so assert the callsign is present per row and the
    // rows stay in roster order — not an exact textContent match. Scoped to the
    // Roster region — the page also carries a breadcrumb trail (its own
    // `<li>`s) that would otherwise pollute a page-wide listitem query.
    const rows = within(screen.getByRole("list", { name: "Roster" })).getAllByRole("listitem");
    expect(rows[0].textContent).toContain("W1AW");
    expect(rows[1].textContent).toContain("N1CCK");
    expect(screen.getByText(/14\.25/)).toBeInTheDocument();
  });

  it("shows an arranged roster with no arranged word and no note", async () => {
    // The public wire does not carry `arranged`; even a view that did must not
    // grow the console's note here.
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView({ arranged: true })));
    renderPage(fetchMock);

    const roster = await screen.findByRole("list", { name: "Roster" });
    await within(roster).findByText("W1AW");
    expect(screen.queryByRole("button", { name: "About the arranged order" })).toBeNull();
    expect(document.querySelector("[data-arranged]")).toBeNull();
  });

  it("fetches the account-less /live endpoint (not the owner endpoint)", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const url = (fetchMock.mock.calls[0] as [string])[0];
    expect(url).toBe(`/api/net-sessions/${uuid(1)}/live`);
  });

  it("renders READ-ONLY: no Start/Close/Frequency/Add-check-in controls", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(screen.queryByRole("button", { name: /start net/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /close net/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /set frequency/i })).not.toBeInTheDocument();
    // The magic bar is operator-console only — never on the public view.
    expect(
      screen.queryByRole("form", { name: /check in or run an action/i }),
    ).not.toBeInTheDocument();
    expect(screen.queryByLabelText(/callsign/i)).not.toBeInTheDocument();
  });

  it("routes an account-less viewer's Check-in tap to /sign-in with returnTo, never a write", async () => {
    // The self-check-in control renders for EVERY viewer (its own gate handles
    // signed-out routing) — this was previously dead code because the page
    // gated the control's mount behind `account !== null`, making the
    // signed-out routing branch unreachable in production. Confirms: the
    // button IS present, the tap navigates to /sign-in carrying returnTo, and
    // no check-in write is ever attempted, because the gate intercepts the
    // click before any API call.
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const button = await screen.findByRole("button", { name: /check in/i });
    await userEvent.click(button);

    const probe = await screen.findByTestId("sign-in");
    expect(probe.textContent).toBe(`/live/${uuid(1)}`);
    // Only the /live snapshot fetch happened — no POST to /check-ins.
    expect(fetchMock).not.toHaveBeenCalledWith(
      expect.stringContaining("/check-ins"),
      expect.anything(),
    );
  });

  it("renders source badges on the public view", async () => {
    // `source` is now public provenance: the redacted roster advertises the
    // Self/Staff badge on each row. `addedBy` still never crosses, and the
    // operator keycap legend stays operator-only.
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const badges = document.querySelectorAll("[data-source]");
    expect(badges.length).toBe(2);
    // Both provenances render (W1AW staff, N1CCK self).
    const sources = [...badges].map((b) => b.getAttribute("data-source")).sort();
    expect(sources).toEqual(["self", "staff"]);
    // The operator keycap legend is still never on the public view.
    expect(screen.queryByRole("group", { name: /keyboard shortcuts/i })).not.toBeInTheDocument();
  });

  it("renders the worked-station highlight + list position on the public view", async () => {
    // The cursor points at W1AW; the public roster now renders the coral working
    // treatment (completing shown as its own state) and a 1-based list position per row.
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, publicView({ workingCheckInId: uuid(42) })));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const rows = within(screen.getByRole("list", { name: "Roster" })).getAllByRole("listitem");
    expect(rows[0].getAttribute("data-working")).toBe("true");
    expect(rows[0].querySelector("[data-position]")?.textContent).toBe("1");
    expect(rows[1].querySelector("[data-position]")?.textContent).toBe("2");
  });

  it("shows a signed-in participant the self-check-in control (account-less stays read-only)", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    // A different callsign (not on the roster) → not checked in → "Check in".
    renderPage(fetchMock, participantAccount({ callsign: "W9ABC" }));

    await screen.findByText("W1AW");
    expect(await screen.findByRole("button", { name: /check in/i })).toBeInTheDocument();
  });

  it("wraps the self-check-in control in a footer bar naming the viewer's own callsign once checked in", async () => {
    // N1CCK is already on the roster (publicView's fixture) — the viewer is
    // checked in, so the footer names them and offers the staying toggle.
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock, participantAccount({ callsign: "N1CCK" }));

    await screen.findByText("W1AW");
    expect(await screen.findByText(/you.re checked in as/i)).toBeInTheDocument();
    expect(screen.getAllByText("N1CCK").length).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: /check out/i })).toBeInTheDocument();
  });

  it("offers no self toggle/checkout on a row net control entered for the viewer's callsign", async () => {
    // The server scopes a participant's self-edit and self-checkout to a
    // SELF-sourced entry they added (`owns_check_in`), so a staff-entered row
    // for their callsign 403s. Offering the buttons there was a dead end; the
    // footer instead points them at net control. No "Check in" either — they
    // are already on the roster.
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock, participantAccount({ callsign: "W1AW" }));

    expect(await screen.findByText(/net control checked you in/i)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /check out/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /switch to in and out|stay for comments/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /check in/i })).not.toBeInTheDocument();
  });

  it("seeds the participant's OWN staying toggle from the SERVER's value, not the reducer default", async () => {
    // `PublicLiveSessionPage` builds `ownCheckIn` from the folded
    // `ownEntry.staying`. The public snapshot once carried no `staying` key at
    // all, so `seedFromSnapshot`'s `?? "in-and-out"`
    // was ALWAYS the value that reached the toggle — a participant the operator
    // had already set to `staying-for-comments` was shown "Stay for comments"
    // and clicking it PUT the status they were already in: a no-op write that
    // burned their `expectedVersion`. Widening the public projection fixed that
    // as a consequence, so the corrected behaviour is asserted here rather than
    // left to be mistaken for an accident later.
    //
    // Behavioural, not cosmetic: the assertion is on the PUT body the click
    // sends, so it fails if the toggle ever reads a default again.
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        publicView({
          roster: [
            {
              checkInId: uuid(43),
              callsign: "N1CCK",
              addedAt: "t",
              source: "self",
              staying: "staying-for-comments",
              precedence: "routine",
            },
          ],
        }),
      ),
    );
    const user = userEvent.setup();
    renderPage(fetchMock, participantAccount({ callsign: "N1CCK" }));

    // The callsign appears on the row AND in the footer bar naming the viewer,
    // so scope the wait to the button whose LABEL is the thing under test.
    const toggle = await screen.findByRole("button", { name: /switch to in and out/i });
    await user.click(toggle);

    const put = fetchMock.mock.calls.find(
      ([, init]) => (init as RequestInit | undefined)?.method === "PUT",
    );
    expect(put).toBeDefined();
    const [, init] = put as [string, RequestInit];
    expect(JSON.parse(init.body as string)).toMatchObject({ staying: "in-and-out" });
  });

  it("hides the self-check-in control while the net is stalled", async () => {
    // The self-check-in write is a roster mutation and
    // must freeze while stalled exactly like every other write control — it
    // was previously rendered unconditionally regardless of controlState.
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, publicView({ controlState: "stalled" })));
    renderPage(fetchMock, participantAccount({ callsign: "W9ABC" }));

    await screen.findByText("W1AW");
    expect(screen.queryByRole("button", { name: /check in/i })).not.toBeInTheDocument();
  });

  it("lights the YourTurnIndicator from the snapshot's next, before any station is worked", async () => {
    // Nobody is being worked yet and the server names the viewer's row: the
    // page shows what the server said and computes no rule of its own.
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, publicView({ workingCheckInId: null, next: uuid(43) })));
    renderPage(fetchMock, participantAccount({ callsign: "N1CCK" }));

    // Scoped to the Roster region — the self-check-in footer bar also names
    // the viewer's own callsign once they're checked in.
    const rosterList = await screen.findByRole("list", { name: "Roster" });
    await within(rosterList).findByText("N1CCK");
    const status = await screen.findByRole("status", { name: /next up/i });
    expect(status.getAttribute("data-your-turn")).toBe("true");
    const ownRow = within(rosterList).getByText("N1CCK").closest("li");
    expect(ownRow?.getAttribute("data-your-turn")).toBe("true");
  });

  it("does not light the viewer's row when the server names another station", async () => {
    // The cursor is on W1AW and the viewer's row follows it, but the server says
    // nobody is next (the viewer was already called twice, say).
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(200, publicView({ workingCheckInId: uuid(42), next: null })));
    renderPage(fetchMock, participantAccount({ callsign: "N1CCK" }));

    const rosterList = await screen.findByRole("list", { name: "Roster" });
    await within(rosterList).findByText("N1CCK");
    expect(screen.queryByRole("status", { name: /next up/i })).toBeNull();
    const ownRow = within(rosterList).getByText("N1CCK").closest("li");
    expect(ownRow?.getAttribute("data-your-turn")).not.toBe("true");
  });

  it("moves the YourTurnIndicator with each next frame", async () => {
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
      .mockResolvedValue(jsonResponse(200, publicView({ next: uuid(43) })));
    renderPage(fetchMock, participantAccount({ callsign: "N1CCK" }));

    const rosterList = await screen.findByRole("list", { name: "Roster" });
    await within(rosterList).findByText("N1CCK");
    await screen.findByRole("status", { name: /next up/i });
    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1];
    const sendNext = (seq: number, next: string | null): void => {
      act(() => {
        socket.onmessage?.({
          data: JSON.stringify({ type: "next", seq, next, viewOrder: [uuid(42), uuid(43)] }),
        } as MessageEvent);
      });
    };
    act(() => socket.onopen?.());

    sendNext(3, uuid(42));
    expect(screen.queryByRole("status", { name: /next up/i })).toBeNull();
    sendNext(4, null);
    expect(screen.queryByRole("status", { name: /next up/i })).toBeNull();
    sendNext(5, uuid(43));
    expect(await screen.findByRole("status", { name: /next up/i })).toBeInTheDocument();
  });

  it("under worked-sink, places a newcomer above the worked block once its frame arrives", async () => {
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
    // The snapshot is served in view order: W1AW was worked and sits last.
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        publicView({
          rosterOrderMode: "worked-sink",
          roster: [
            {
              checkInId: uuid(43),
              callsign: "N1CCK",
              addedAt: "t",
              source: "self",
              staying: "in-and-out",
              precedence: "routine",
            },
            {
              checkInId: uuid(42),
              callsign: "W1AW",
              addedAt: "t",
              source: "staff",
              staying: "staying-for-comments",
              precedence: "routine",
            },
          ],
        }),
      ),
    );
    renderPage(fetchMock);

    const rosterList = await screen.findByRole("list", { name: "Roster" });
    await within(rosterList).findByText("W1AW");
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
      socket.onmessage?.({
        data: JSON.stringify({
          type: "next",
          seq: 4,
          next: uuid(43),
          viewOrder: [uuid(43), uuid(99), uuid(42)],
        }),
      } as MessageEvent);
    });

    await within(rosterList).findByText("K2ABC");
    const order = within(rosterList)
      .getAllByRole("listitem")
      .map((row) => ["N1CCK", "K2ABC", "W1AW"].find((call) => row.textContent?.includes(call)));
    expect(order.filter((call) => call !== undefined)).toEqual(["N1CCK", "K2ABC", "W1AW"]);
  });

  it("draws no worked treatment after the cursor leaves a station (outcomes are staff data)", async () => {
    // The public reducer still infers `worked` from a station.worked-set delta,
    // but the public stream never carries outcomes or round starts, so a dim
    // drawn from that inference could not be kept true.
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
      .mockResolvedValue(jsonResponse(200, publicView({ workingCheckInId: uuid(42) })));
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
          kind: "station.worked-set",
          payload: { checkInId: uuid(43) },
        }),
      } as MessageEvent);
    });

    const rows = within(screen.getByRole("list", { name: "Roster" })).getAllByRole("listitem");
    await waitFor(() => expect(rows[1].getAttribute("data-working")).toBe("true"));
    for (const row of rows) {
      expect(row.getAttribute("data-worked")).not.toBe("true");
    }
  });

  it("appends a roster row when a redacted checkin.added delta folds in", async () => {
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
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(screen.queryByText("K2ABC")).not.toBeInTheDocument();

    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1];
    act(() => {
      socket.onopen?.();
      // A REDACTED delta: no actorId, no clientEventId.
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

  it("opens the account-less public WebSocket path (/live/ws)", async () => {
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
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    expect(sockets[0].url).toContain(`/api/net-sessions/${uuid(1)}/live/ws`);
  });

  it("renders a not-found state for a 404 and never redirects to /sign-in", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(404, { type: "/errors/net-session-not-found", status: 404 }));
    renderPage(fetchMock);

    // The not-found status, not the empty channel-3 region mounted from loading.
    await waitFor(() =>
      expect(screen.getAllByRole("status").some((el) => !el.hasAttribute("data-channel"))).toBe(true),
    );
    expect(screen.queryByTestId("sign-in")).not.toBeInTheDocument();
  });

  it("has no WCAG 2.1 AA violations on the loaded page", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    await expectNoAxeViolations(document.body);
  });

  it("has no WCAG 2.1 AA violations on the OBSERVER roster carrying the newly-visible cells", async () => {
    // Authored rather than inferred. The page-level axe
    // pass above walks the whole body of the default fixture; this one scopes to
    // the roster list and first PROVES the four newly-visible affordances are in
    // the tree (staying indicator, precedence chip, labelled traffic count,
    // public note), so a future change that quietly stops rendering them cannot
    // keep this gate green by having nothing left to audit.
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const roster = screen.getByRole("list", { name: "Roster" });
    expect(roster.querySelector("[data-staying]")).not.toBeNull();
    expect(roster.querySelector("[data-precedence]")).not.toBeNull();
    expect(roster.querySelector("[data-traffic]")).not.toBeNull();
    expect(roster.querySelector("[data-public-note]")).not.toBeNull();
    await expectNoAxeViolations(roster);
    // The head strip labels those columns, and it is `aria-hidden` — audit it
    // together with the rows it describes rather than in isolation.
    await expectNoAxeViolations(screen.getByTestId("roster-column-heads"));
  });

  it("wraps the roster body in the shared Card chrome", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const card = document.querySelector('[style*="var(--rounded-xl)"]');
    expect(card).not.toBeNull();
    expect(card?.contains(screen.getByRole("list", { name: "Roster" }))).toBe(true);
  });

  it("frames the participant view in the same elevated panel as the console", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(screen.getByRole("main")).toHaveStyle({ maxWidth: "1200px" });

    const header = screen
      .getByText(/you.re watching/i)
      .closest("[data-session-header]") as HTMLElement;
    expect(header).toHaveStyle({ background: "var(--head-grad)" });
    expect(header.style.margin).toBe("");
    expect(header.closest("section")).toHaveStyle({
      boxShadow: "var(--shadow)",
      overflow: "hidden",
    });
  });

  it("heads the participant roster with exactly the columns its rows render", async () => {
    // The strip used to be asserted "explicitly NO precedence column (that is
    // the operator's density)"; precedence now reaches the observer surface, so
    // the head must follow its rows there. `RosterColumnHeads`'s own contract — the strip never labels
    // a column the rows omit and never omits a label for one they show — is what
    // is under test, in the newly-uniform direction. The REPORT column did not
    // move and is still absent.
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const heads = screen.getByTestId("roster-column-heads");

    expect(heads).toHaveTextContent("#");
    expect(heads).toHaveTextContent(/station/i);
    expect(heads).toHaveTextContent(/source/i);
    expect(heads).toHaveTextContent(/precedence/i);
    // Still true: the signal report is not one of the four fields that moved.
    expect(heads).not.toHaveTextContent(/report/i);
  });

  it("shows an ACCOUNT-LESS viewer the staying, precedence, traffic and public note the operator set", async () => {
    // The account-less path is the intended reach, not the edge case. `renderPage`'s default returns 401 from
    // `/api/accounts/me`, so this render resolves `account === null`.
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const rows = within(screen.getByRole("list", { name: "Roster" })).getAllByRole("listitem");
    const w1aw = rows[0];

    expect(w1aw.querySelector("[data-staying]")?.textContent).toContain("Staying");
    expect(w1aw.querySelector("[data-precedence]")?.getAttribute("data-precedence")).toBe(
      "emergency",
    );
    expect(w1aw.querySelector("[data-traffic]")?.textContent).toContain("3");
    expect(w1aw.querySelector("[data-public-note]")?.textContent).toContain(
      "relaying for the county EOC",
    );
    // The second station is genuinely different, so the first row's values are
    // the ones the server sent and not a constant the component renders.
    expect(rows[1].querySelector("[data-precedence]")?.getAttribute("data-precedence")).toBe(
      "routine",
    );
  });

  it("shows a SIGNED-IN participant exactly the same field set as an account-less one", async () => {
    // Uniformity is PROVEN across surfaces, not asserted.
    // A review caught an `account !== null` hedge on this exact
    // file; this reds if one is reintroduced as a "safety improvement".
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock, { id: uuid(9), callsign: "N1CCK" });

    await screen.findByText("W1AW");
    const rows = within(screen.getByRole("list", { name: "Roster" })).getAllByRole("listitem");
    expect(rows[0].querySelector("[data-staying]")).not.toBeNull();
    expect(rows[0].querySelector("[data-precedence]")?.getAttribute("data-precedence")).toBe(
      "emergency",
    );
    expect(rows[0].querySelector("[data-traffic]")?.textContent).toContain("3");
    expect(rows[0].querySelector("[data-public-note]")?.textContent).toContain(
      "relaying for the county EOC",
    );
  });

  it("shows the observer NO staff note and NO write affordance on a roster row", async () => {
    // Visibility widened for the observer; the WRITE clause did not.
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(
        200,
        publicView({
          roster: [
            {
              checkInId: uuid(42),
              callsign: "W1AW",
              addedAt: "t",
              source: "staff",
              staying: "in-and-out",
              precedence: "routine",
              publicNote: "relaying for W1BBB",
              // A STAFF note seeded onto the wire deliberately. The server never
              // sends this key on the public projection (pinned in
              // `api_worked_station.rs`), so the fixture is modelling the shape a
              // LEAK would take — an unexpected `notes` key arriving on the
              // account-less snapshot. The page must render nothing from it,
              // because `buildRoster` maps named keys rather than spreading the
              // wire entry. Without this seed the assertion below ran against a
              // fixture that had no staff note at all and could not fail.
              notes: "STAFF-ONLY: sounded rough, watch for a relay",
            },
          ],
        }),
      ),
    );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const roster = screen.getByRole("list", { name: "Roster" });
    expect(within(roster).queryByRole("button", { name: /edit/i })).toBeNull();
    expect(roster.textContent).not.toContain("STAFF-ONLY");
    expect(roster.textContent).not.toContain("sounded rough");
    // The PUBLIC note on the same entry still renders — so the assertions above
    // cannot pass by the row simply dropping every note.
    expect(roster.textContent).toContain("relaying for W1BBB");
  });

  it("renders a session-header card: eyebrow, freq/band/mode, Live badge, Elapsed + Checked-in stats", async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse(200, publicView({ startedAt: "2026-07-16T00:00:00Z" })),
    );
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    expect(screen.getByText(/you.re watching/i)).toBeInTheDocument();
    // The band/mode text rides alongside "SSB" in the freq pill — scope off
    // that unique node since the breadcrumb's middle crumb also says "20m".
    const freqPill = screen.getByText(/ssb/i);
    expect(freqPill.textContent).toContain("20m");
    expect(screen.getByText("Elapsed")).toBeInTheDocument();
    const checkedInStat = screen.getByText("Checked in");
    expect(checkedInStat.parentElement?.textContent).toContain("2");
  });

  it("renders a wayfinding breadcrumb trail ending at the session title", async () => {
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(200, publicView()));
    renderPage(fetchMock);

    await screen.findByText("W1AW");
    const nav = screen.getByRole("navigation", { name: /breadcrumb/i });
    expect(within(nav).getByText("Nets")).toBeInTheDocument();
    expect(within(nav).getByText(/sunday traffic net/i)).toBeInTheDocument();
  });
});

// A net that ran 1 h 23 min 45 s; its snapshot still names a working station and a next, so the
// page's own gate is what hides them (the real wire clears both once closed).
const CLOSED_STARTED_AT = "2026-07-16T00:00:00Z";
const CLOSED_AT = "2026-07-16T01:23:45Z";
const CLOSED_SECONDS = 5025;

function closedView(overrides: Record<string, unknown> = {}) {
  return publicView({
    lifecycle: "closed",
    startedAt: CLOSED_STARTED_AT,
    closedAt: CLOSED_AT,
    durationSeconds: CLOSED_SECONDS,
    workingCheckInId: uuid(42),
    next: uuid(43),
    ...overrides,
  });
}

const sessionHeader = (): HTMLElement => {
  const header = document.querySelector<HTMLElement>("[data-session-header]");
  if (header === null) {
    throw new Error("no session header");
  }
  return header;
};

const statText = (stat: "elapsed" | "duration" | "checked-in"): string | null =>
  document.querySelector(`[data-stat="${stat}"]`)?.textContent ?? null;

// No Check in, Staying or Check out control, and no footer bar holding one.
function expectNoSelfCheckIn(): void {
  expect(document.querySelector("[data-self-check-in-bar]")).toBeNull();
  expect(document.querySelector("[data-self-check-in]")).toBeNull();
  for (const action of ["check-in", "toggle-staying", "check-out"]) {
    expect(document.querySelector(`[data-action="${action}"]`)).toBeNull();
  }
}

// Steps fake time a second per act, so the Elapsed tick commits as it would in a browser.
function stepSeconds(seconds: number): void {
  for (let left = seconds; left > 0; left -= 1) {
    act(() => {
      vi.advanceTimersByTime(1000);
    });
  }
}

describe("PublicLiveSessionPage — closed net", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("marks the header closed, with the closed eyebrow and no live or status dot", async () => {
    renderPage(vi.fn().mockResolvedValue(jsonResponse(200, closedView())));
    await screen.findByRole("list", { name: "Roster" });

    const header = sessionHeader();
    expect(header).toHaveAttribute("data-lifecycle", "closed");
    expect(within(header).getByText(PUBLIC_CLOSED_EYEBROW)).toBeInTheDocument();
    const tag = header.querySelector("[data-closed-tag]");
    expect(tag).not.toBeNull();
    expect(tag?.hasAttribute("role")).toBe(false);
    expect(tag?.hasAttribute("aria-live")).toBe(false);
    expect(header.querySelector('[data-pulsing="true"]')).toBeNull();
    expect(statText("checked-in")).toBe("2");
    expect(document.querySelector('[data-testid="live-dot"]')).toBeNull();
    expect(document.querySelector('[data-testid="status-dot"]')).toBeNull();
    expect(document.querySelector('[data-testid="connection-status"]')).toBeNull();
  });

  it("keeps the session title as the page's heading, focusable by its id", async () => {
    renderPage(vi.fn().mockResolvedValue(jsonResponse(200, closedView())));
    await screen.findByRole("list", { name: "Roster" });

    const heading = document.getElementById(PUBLIC_CLOSED_HEADING_ID);
    expect(heading).not.toBeNull();
    expect(heading?.tagName).toBe("H2");
    expect(heading).toHaveAttribute("tabindex", "-1");
    expect(within(sessionHeader()).getByRole("heading", { level: 2 })).toBe(heading);
    expect(heading?.textContent).toBe(closedView().definition.title);
  });

  it("shows Duration from close minus start, unchanged as time passes, and no Elapsed", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    renderPage(vi.fn().mockResolvedValue(jsonResponse(200, closedView())));
    await screen.findByRole("list", { name: "Roster" });

    const before = statText("duration");
    expect(before).toBe(formatDurationHm(CLOSED_SECONDS));
    stepSeconds(61);
    expect(statText("duration")).toBe(before);
    expect(statText("elapsed")).toBeNull();
  });

  it("offers an account-less viewer no check-in and draws no working station, roster in order", async () => {
    renderPage(vi.fn().mockResolvedValue(jsonResponse(200, closedView())));
    const list = await screen.findByRole("list", { name: "Roster" });

    expectNoSelfCheckIn();
    expect(document.querySelector('[data-working="true"]')).toBeNull();
    const items = within(list).getAllByRole("listitem");
    expect(items).toHaveLength(2);
    expect(items[0]?.textContent).toContain("W1AW");
    expect(items[1]?.textContent).toContain("N1CCK");
  });

  it("offers a participant on the roster no Staying or Check out, and no You're-next", async () => {
    renderPage(vi.fn().mockResolvedValue(jsonResponse(200, closedView())), participantAccount({ callsign: "N1CCK" }));
    const list = await screen.findByRole("list", { name: "Roster" });
    // Absence proves nothing until the account is known: only then could Staying or You're-next draw.
    await waitFor(() => expect(accountRevision()).toBeGreaterThan(0));
    await act(async () => {});

    expectNoSelfCheckIn();
    // Both the row and its indicator carry it; every other row says "false".
    expect(document.querySelector('[data-your-turn="true"]')).toBeNull();
    expect(document.querySelector('[data-working="true"]')).toBeNull();
    expect(within(list).getAllByRole("listitem")).toHaveLength(2);
  });

  it("still draws a live net live: header marked live, a live dot, a ticking Elapsed and the footer", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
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
    renderPage(vi.fn().mockResolvedValue(jsonResponse(200, publicView())));
    await screen.findByRole("list", { name: "Roster" });
    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    act(() => {
      const socket = sockets[sockets.length - 1];
      socket?.onopen?.();
      // A fresh socket goes live on its first frame, not on open.
      socket?.onmessage?.({ data: JSON.stringify({ type: "next", seq: 3, next: null }) } as MessageEvent);
    });

    expect(sessionHeader()).toHaveAttribute("data-lifecycle", "live");
    expect(document.querySelector("[data-closed-tag]")).toBeNull();
    expect(document.querySelector('[data-testid="live-dot"]')).not.toBeNull();
    expect(document.querySelector("[data-self-check-in-bar]")).not.toBeNull();
    expect(document.getElementById(PUBLIC_CLOSED_HEADING_ID)).toBeNull();
    expect(statText("duration")).toBeNull();
    const before = statText("elapsed");
    expect(before).not.toBeNull();
    stepSeconds(2);
    expect(statText("elapsed")).not.toBe(before);
  });

  it("has no WCAG 2.1 AA violations on the closed page, account-less", async () => {
    renderPage(vi.fn().mockResolvedValue(jsonResponse(200, closedView())));
    await screen.findByRole("list", { name: "Roster" });
    await expectNoAxeViolations(document.body);
  });

  it("has no WCAG 2.1 AA violations on the closed page, signed in", async () => {
    renderPage(vi.fn().mockResolvedValue(jsonResponse(200, closedView())), participantAccount({ callsign: "N1CCK" }));
    await screen.findByRole("list", { name: "Roster" });
    await waitFor(() => expect(accountRevision()).toBeGreaterThan(0));
    await act(async () => {});
    await expectNoAxeViolations(document.body);
  });
});

describe("PublicLiveSessionPage — channels 3 and 4", () => {
  /** Time enough for any pending alert, its hold and its clear gap. */
  const SETTLE_MS = ALERT_WINDOW_MS + ALERT_HOLD_MS + CLEAR_THEN_WRITE_MS;
  const region = (channel: 3 | 4): HTMLElement | null =>
    document.querySelector<HTMLElement>(`[data-channel="${channel}"]`);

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

  /** The public read answers with the view; its catch-up always fails. */
  function routedFetch(view: unknown = publicView()): ReturnType<typeof vi.fn> {
    return vi.fn().mockImplementation((url: string) =>
      Promise.resolve(
        String(url).includes("/events")
          ? jsonResponse(500, { type: "/errors/internal", status: 500 })
          : jsonResponse(200, view),
      ),
    );
  }

  // The net closes: the frame the public stream carries for `session.closed`.
  function closeTheNet(socket: DrivableWebSocket): void {
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({
          type: "event",
          seq: 4,
          actorId: uuid(300),
          at: CLOSED_AT,
          kind: "session.closed",
          payload: {},
        }),
      } as MessageEvent);
    });
  }

  // One entry per mutation from now on, each the text that mutation left; a clear is an empty entry.
  function recordWrites(node: HTMLElement): { readonly writes: () => string[]; readonly stop: () => void } {
    const seen: string[] = [];
    // Values are read when the records are, not when they were made: what a record left on a text
    // node is the old value of the next change to that node in the batch, else its value now.
    const note = (records: MutationRecord[]): void => {
      records.forEach((record, index) => {
        const leftOn = (target: Node): string =>
          records
            .slice(index + 1)
            .find((later) => later.type === "characterData" && later.target === target)?.oldValue ??
          target.textContent ??
          "";
        seen.push(
          record.type === "characterData" ? leftOn(record.target) : Array.from(record.addedNodes, leftOn).join(""),
        );
      });
    };
    const observer = new MutationObserver(note);
    observer.observe(node, { childList: true, characterData: true, characterDataOldValue: true, subtree: true });
    return {
      writes: () => {
        note(observer.takeRecords());
        return [...seen];
      },
      stop: () => observer.disconnect(),
    };
  }

  const mustRegion = (channel: 3 | 4): HTMLElement => {
    const node = region(channel);
    if (node === null) {
      throw new Error(`no channel ${channel} region`);
    }
    return node;
  };

  async function liveSocket(sockets: DrivableWebSocket[]): Promise<DrivableWebSocket> {
    await screen.findByRole("list", { name: "Roster" });
    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1] as DrivableWebSocket;
    act(() => {
      socket.onopen?.();
      socket.onmessage?.({ data: JSON.stringify({ type: "next", seq: 3, next: null }) } as MessageEvent);
    });
    return socket;
  }

  /** Drops the socket and lets every reconnect fail until the stream gives up. */
  async function loseTheServer(socket: DrivableWebSocket): Promise<void> {
    act(() => socket.onclose?.({ code: 1006 }));
    for (let attempt = 0; attempt < 8; attempt += 1) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(16_000);
      });
    }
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

  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("mounts both regions empty while the view loads, and keeps the same nodes once it lands", async () => {
    let answer: (response: Response) => void = () => {};
    const fetchMock = vi.fn().mockImplementation(
      () =>
        new Promise<Response>((resolve) => {
          answer = resolve;
        }),
    );
    renderPage(fetchMock);
    await waitFor(() => expect(fetchMock).toHaveBeenCalled());

    const alert = region(4);
    const connection = region(3);
    expect(alert).not.toBeNull();
    expect(connection).not.toBeNull();
    expect(alert?.textContent).toBe("");
    expect(connection?.textContent).toBe("");

    await act(async () => answer(jsonResponse(200, publicView())));
    await screen.findByRole("list", { name: "Roster" });
    expect(region(4)).toBe(alert);
    expect(region(3)).toBe(connection);
  });

  it("writes nothing for a change to Emergency on the public stream, even for a signed-in participant", async () => {
    const sockets = drivableSockets();
    renderPage(routedFetch(), participantAccount({ callsign: "N1CCK" }));
    const socket = await liveSocket(sockets);
    const emergenciesDrawn = (): number => document.querySelectorAll('[data-precedence="emergency"]').length;
    const before = emergenciesDrawn();
    act(() => {
      socket.onmessage?.({
        data: JSON.stringify({
          type: "event",
          seq: 4,
          actorId: uuid(300),
          at: "2026-07-16T00:01:00Z",
          kind: "checkin.updated",
          payload: { checkInId: uuid(43), callsign: "N1CCK", staying: "in-and-out", precedence: "emergency" },
        }),
      } as MessageEvent);
    });
    advance(SETTLE_MS);
    // The frame was folded: the roster draws a second Emergency beside the seeded one.
    expect(emergenciesDrawn()).toBe(before + 1);
    expect(region(4)?.textContent).toBe("");
  });

  it("speaks catching up on the connection region when the socket drops", async () => {
    const sockets = drivableSockets();
    renderPage(routedFetch());
    const socket = await liveSocket(sockets);
    expect(region(3)).toHaveAttribute("role", "status");
    act(() => {
      socket.onclose?.({ code: 1006 });
    });
    advance(CLEAR_THEN_WRITE_MS * 2);
    expect(region(3)?.textContent).toBe(connectionText("catching-up"));
    expect(region(4)?.textContent).toBe("");
    // The silent banner still draws on a live net; only a closed one drops it.
    expect(document.querySelector('[data-replaying="catching-up"]')).not.toBeNull();
  });

  it("keeps both regions, empty, when the session is not available", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(jsonResponse(404, { type: "/errors/net-session-not-found", status: 404 }));
    renderPage(fetchMock);
    await waitFor(() => expect(document.querySelectorAll("[role='status']").length).toBeGreaterThan(1));
    expect(region(4)?.textContent).toBe("");
    expect(region(3)?.textContent).toBe("");
  });

  it("keeps the same region nodes from loading into the not-available state", async () => {
    let answer: (response: Response) => void = () => {};
    const fetchMock = vi.fn().mockImplementation(
      () =>
        new Promise<Response>((resolve) => {
          answer = resolve;
        }),
    );
    renderPage(fetchMock);
    await waitFor(() => expect(fetchMock).toHaveBeenCalled());
    const alert = region(4);
    const connection = region(3);
    expect(alert).not.toBeNull();
    expect(connection).not.toBeNull();

    await act(async () => {
      answer(jsonResponse(404, { type: "/errors/net-session-not-found", status: 404 }));
    });
    // The not-available paragraph itself: the branch has switched.
    await waitFor(() =>
      expect(screen.getAllByRole("status").some((el) => !el.hasAttribute("data-channel"))).toBe(true),
    );
    expect(region(4)).toBe(alert);
    expect(region(3)).toBe(connection);
  });

  it("keeps the same region nodes through catching up, lost and live again", async () => {
    const sockets = drivableSockets();
    renderPage(routedFetch());
    const socket = await liveSocket(sockets);
    const alert = region(4);
    const connection = region(3);

    act(() => socket.onclose?.({ code: 1006 }));
    advance(CLEAR_THEN_WRITE_MS * 2);
    expect(region(3)?.textContent).toBe(connectionText("catching-up"));
    expect(region(4)).toBe(alert);
    expect(region(3)).toBe(connection);

    await loseTheServer(socket);
    advance(SETTLE_MS);
    expect(region(4)?.textContent).toBe(alertText({ emergencies: null, lostServer: true }));
    expect(region(4)).toBe(alert);
    expect(region(3)).toBe(connection);

    // Any good frame on the newest socket proves the stream current again.
    const latest = sockets[sockets.length - 1] as DrivableWebSocket;
    act(() => {
      latest.onopen?.();
      latest.onmessage?.({ data: JSON.stringify({ type: "next", seq: 3, next: null }) } as MessageEvent);
    });
    advance(CLEAR_THEN_WRITE_MS * 2);
    expect(region(3)?.textContent).toBe(connectionText("live-again"));
    expect(region(4)).toBe(alert);
    expect(region(3)).toBe(connection);
  });

  it("turns closed in place on a live close, keeping the roster node, and says the close once", async () => {
    const sockets = drivableSockets();
    renderPage(routedFetch());
    const socket = await liveSocket(sockets);
    const list = screen.getByRole("list", { name: "Roster" });
    const connection = recordWrites(mustRegion(3));

    closeTheNet(socket);
    advance(SETTLE_MS);

    expect(sessionHeader()).toHaveAttribute("data-lifecycle", "closed");
    expect(document.querySelector('[data-testid="live-dot"]')).toBeNull();
    expect(document.querySelector('[data-testid="connection-status"]')).toBeNull();
    expectNoSelfCheckIn();
    expect(statText("duration")).toBe(formatDurationHm(CLOSED_SECONDS));
    expect(statText("elapsed")).toBeNull();
    expect(statText("checked-in")).toBe("2");
    expect(screen.getByRole("list", { name: "Roster" })).toBe(list);
    expect(region(3)?.textContent).toBe(PUBLIC_CLOSED_LINE);
    expect(connection.writes()).toEqual([PUBLIC_CLOSED_LINE]);
    expect(region(4)?.textContent).toBe("");
    connection.stop();
  });

  it("says nothing on either channel for a net that loads closed", async () => {
    const sockets = drivableSockets();
    renderPage(routedFetch(closedView()));
    // From the loading render on: a line said and then cleared ends empty too.
    const alert = recordWrites(mustRegion(4));
    const connection = recordWrites(mustRegion(3));
    await liveSocket(sockets);
    // An open socket on a closed net is the state that drew the pulsing Live pill.
    expect(document.querySelector('[data-testid="live-dot"]')).toBeNull();
    expect(document.querySelector('[data-testid="status-dot"]')).toBeNull();
    expect(document.querySelector('[data-testid="connection-status"]')).toBeNull();
    advance(SETTLE_MS);

    expect(sessionHeader()).toHaveAttribute("data-lifecycle", "closed");
    expect(alert.writes()).toEqual([]);
    expect(connection.writes()).toEqual([]);
    expect(region(3)?.textContent).toBe("");
    expect(region(4)?.textContent).toBe("");
    alert.stop();
    connection.stop();
  });

  it("draws no banner or pill and says nothing when a closed net's socket drops and the stream gives up", async () => {
    const sockets = drivableSockets();
    renderPage(routedFetch(closedView()));
    const socket = await liveSocket(sockets);
    const alert = region(4);
    const connection = region(3);

    act(() => socket.onclose?.({ code: 1006 }));
    advance(CLEAR_THEN_WRITE_MS * 2);
    expect(document.querySelector("[data-replaying]")).toBeNull();
    expect(document.querySelector('[data-testid="connection-status"]')).toBeNull();
    expect(region(3)?.textContent).toBe("");

    await loseTheServer(socket);
    advance(SETTLE_MS);
    expect(document.querySelector("[data-replaying]")).toBeNull();
    expect(document.querySelector('[data-testid="connection-status"]')).toBeNull();
    expect(region(3)?.textContent).toBe("");
    expect(region(4)?.textContent).toBe("");
    expect(region(4)).toBe(alert);
    expect(region(3)).toBe(connection);
  });

  it("says nothing more after the closed line when the socket drops after a live close", async () => {
    const sockets = drivableSockets();
    renderPage(routedFetch());
    const socket = await liveSocket(sockets);
    const alert = region(4);
    const connection = region(3);

    closeTheNet(socket);
    advance(SETTLE_MS);
    expect(region(3)?.textContent).toBe(PUBLIC_CLOSED_LINE);
    expect(region(4)).toBe(alert);
    expect(region(3)).toBe(connection);
    const after = recordWrites(mustRegion(3));

    act(() => socket.onclose?.({ code: 1006 }));
    advance(CLEAR_THEN_WRITE_MS * 2);
    expect(document.querySelector("[data-replaying]")).toBeNull();
    await loseTheServer(socket);
    advance(SETTLE_MS);

    expect(document.querySelector("[data-replaying]")).toBeNull();
    expect(after.writes()).toEqual([]);
    expect(region(3)?.textContent).toBe(PUBLIC_CLOSED_LINE);
    expect(region(4)?.textContent).toBe("");
    expect(region(4)).toBe(alert);
    expect(region(3)).toBe(connection);
    after.stop();
  });

  it("empties the alert region when a net is found closed after the stream gave up", async () => {
    // A page mounted earlier has already closed and cleared its alert region: the clearing line
    // must belong to each page, or this second page's clear would count as already written.
    const earlier = drivableSockets();
    renderPage(routedFetch());
    closeTheNet(await liveSocket(earlier));
    advance(SETTLE_MS);
    expect(sessionHeader()).toHaveAttribute("data-lifecycle", "closed");
    cleanup();

    const sockets = drivableSockets();
    // The catch-up fails until the viewer asks again, then brings the close the outage hid.
    let serverBack = false;
    const closing = {
      seq: 4,
      actorId: uuid(300),
      at: CLOSED_AT,
      kind: "session.closed",
      payload: {},
    };
    renderPage(
      vi.fn().mockImplementation((url: string) =>
        Promise.resolve(
          !String(url).includes("/events")
            ? jsonResponse(200, publicView())
            : serverBack
              ? jsonResponse(200, [closing])
              : jsonResponse(500, { type: "/errors/internal", status: 500 }),
        ),
      ),
    );
    const socket = await liveSocket(sockets);
    const alert = region(4);
    const connection = region(3);
    await loseTheServer(socket);
    advance(SETTLE_MS);
    // Both channels have spoken before the close: the state no other close test starts from.
    expect(region(4)?.textContent).toBe(alertText({ emergencies: null, lostServer: true }));
    expect(region(3)?.textContent).toBe(connectionText("catching-up"));
    expect(sessionHeader()).toHaveAttribute("data-lifecycle", "live");

    serverBack = true;
    const resync = document.querySelector<HTMLElement>('[data-replaying="out-of-sync"] button');
    expect(resync).not.toBeNull();
    act(() => resync?.click());
    await act(async () => {
      await vi.advanceTimersByTimeAsync(16_000);
    });
    advance(SETTLE_MS);

    expect(sessionHeader()).toHaveAttribute("data-lifecycle", "closed");
    expect(region(3)?.textContent).toBe(PUBLIC_CLOSED_LINE);
    expect(region(4)?.textContent).toBe("");
    expect(region(4)).toBe(alert);
    expect(region(3)).toBe(connection);
  });

  it("stops the one-second clock once the net is closed", async () => {
    // Which one-second intervals are still running: started and not yet cleared.
    const started = new Set<unknown>();
    const setSpy = vi.spyOn(window, "setInterval");
    const clearSpy = vi.spyOn(window, "clearInterval");
    const running = (): number => {
      setSpy.mock.calls.forEach((call, index) => {
        if (call[1] === 1000) {
          started.add(setSpy.mock.results[index]?.value);
        }
      });
      const cleared = new Set<unknown>(clearSpy.mock.calls.map((call) => call[0]));
      return [...started].filter((id) => !cleared.has(id)).length;
    };
    try {
      const sockets = drivableSockets();
      renderPage(routedFetch());
      const socket = await liveSocket(sockets);
      expect(running()).toBe(1);

      closeTheNet(socket);
      advance(SETTLE_MS);
      expect(sessionHeader()).toHaveAttribute("data-lifecycle", "closed");
      expect(running()).toBe(0);
    } finally {
      setSpy.mockRestore();
      clearSpy.mockRestore();
    }
  });

  it("leaves focus where it is on a net that loads closed", async () => {
    const sockets = drivableSockets();
    renderPage(routedFetch(closedView()));
    await screen.findByRole("list", { name: "Roster" });
    expect(document.activeElement).toBe(document.body);
    await liveSocket(sockets);
    expect(document.activeElement).toBe(document.body);
    advance(SETTLE_MS);
    expect(document.getElementById(PUBLIC_CLOSED_HEADING_ID)).not.toBeNull();
    expect(document.activeElement).toBe(document.body);
  });

  describe("focus when the net closes under the viewer", () => {
    const heading = (): HTMLElement | null => document.getElementById(PUBLIC_CLOSED_HEADING_ID);

    async function closeWithFocusOn(focus: () => HTMLElement | null): Promise<void> {
      const socket = await liveSocket(sockets);
      act(() => {
        const target = focus();
        if (target === null) {
          (document.activeElement as HTMLElement | null)?.blur();
        } else {
          target.focus();
        }
      });
      if (focus() !== null) {
        expect(document.activeElement).toBe(focus());
      } else {
        expect(document.activeElement).toBe(document.body);
      }
      closeTheNet(socket);
      advance(CLEAR_THEN_WRITE_MS);
    }

    let sockets: DrivableWebSocket[] = [];
    beforeEach(() => {
      sockets = drivableSockets();
    });

    // Where focus is after the close and again once everything pending has run.
    function expectFocusSettledOn(expected: () => Element | null): void {
      expect(document.activeElement).toBe(expected());
      advance(SETTLE_MS);
      expect(document.activeElement).toBe(expected());
    }

    it("moves focus from an account-less viewer's Check in to the title heading", async () => {
      renderPage(routedFetch());
      await screen.findByRole("list", { name: "Roster" });
      await waitFor(() => expect(document.querySelector('[data-action="check-in"]')).not.toBeNull());
      await closeWithFocusOn(() => document.querySelector<HTMLElement>('[data-action="check-in"]'));
      expect(heading()).not.toBeNull();
      expectFocusSettledOn(heading);
    });

    it("moves focus from a participant's Staying control to the title heading", async () => {
      renderPage(routedFetch(), participantAccount({ callsign: "N1CCK" }));
      await waitFor(() => expect(document.querySelector('[data-action="toggle-staying"]')).not.toBeNull());
      await closeWithFocusOn(() => document.querySelector<HTMLElement>('[data-action="toggle-staying"]'));
      expect(heading()).not.toBeNull();
      expectFocusSettledOn(heading);
    });

    it("moves focus from a participant's Check out control to the title heading", async () => {
      renderPage(routedFetch(), participantAccount({ callsign: "N1CCK" }));
      await waitFor(() => expect(document.querySelector('[data-action="check-out"]')).not.toBeNull());
      await closeWithFocusOn(() => document.querySelector<HTMLElement>('[data-action="check-out"]'));
      expect(heading()).not.toBeNull();
      expectFocusSettledOn(heading);
    });

    it("moves focus left on the body to the title heading", async () => {
      renderPage(routedFetch());
      await screen.findByRole("list", { name: "Roster" });
      await closeWithFocusOn(() => null);
      expect(heading()).not.toBeNull();
      expectFocusSettledOn(heading);
    });

    it("leaves focus on the breadcrumb's link when a paused net closes, its footer already gone", async () => {
      renderPage(routedFetch(publicView({ controlState: "stalled" })));
      await screen.findByRole("list", { name: "Roster" });
      expect(document.querySelector("[data-self-check-in-bar]")).toBeNull();
      const link = (): HTMLElement | null =>
        within(screen.getByRole("navigation", { name: /breadcrumb/i })).getByRole("link");
      await closeWithFocusOn(link);
      expect(sessionHeader()).toHaveAttribute("data-lifecycle", "closed");
      expectFocusSettledOn(link);
    });

    it("leaves focus on the breadcrumb's link", async () => {
      renderPage(routedFetch());
      await screen.findByRole("list", { name: "Roster" });
      const link = (): HTMLElement | null =>
        within(screen.getByRole("navigation", { name: /breadcrumb/i })).getByRole("link");
      await closeWithFocusOn(link);
      expect(sessionHeader()).toHaveAttribute("data-lifecycle", "closed");
      expectFocusSettledOn(link);
    });
  });

  it("alerts Lost the server once the stream gives up", async () => {
    const sockets = drivableSockets();
    renderPage(routedFetch());
    const socket = await liveSocket(sockets);
    await loseTheServer(socket);
    advance(SETTLE_MS);
    expect(region(4)?.textContent).toBe(alertText({ emergencies: null, lostServer: true }));
    vi.useRealTimers();
    await expectNoAxeViolations(document.body);
  });
});

describe("PublicLiveSessionPage — the participant's own check-in", () => {
  // Not on publicView's roster, so the viewer starts with Check in.
  const OWN = "W0ABC";
  const OWN_ROW_ID = uuid(77);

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

  /** The public read, the check-in writes, and a catch-up that answers with `gap`. */
  function participantFetch(gap: () => unknown[] = () => []): ReturnType<typeof vi.fn> {
    return vi.fn().mockImplementation((url: string, init?: RequestInit) => {
      const method = init?.method ?? "GET";
      if (String(url).includes("/live/events")) {
        return Promise.resolve(jsonResponse(200, gap()));
      }
      if (method === "POST" || method === "DELETE") {
        return Promise.resolve(jsonResponse(200, publicView()));
      }
      return Promise.resolve(jsonResponse(200, publicView()));
    });
  }

  const rosterRows = (): HTMLElement[] =>
    within(screen.getByRole("list", { name: "Roster" })).queryAllByRole("listitem");

  /** The roster rows that carry `callsign`, compared without case as the server's callsigns are. */
  const rowsFor = (callsign: string): HTMLElement[] =>
    rosterRows().filter((row) => (row.textContent ?? "").toUpperCase().includes(callsign.toUpperCase()));

  const frame = (socket: DrivableWebSocket, body: Record<string, unknown>): void => {
    act(() => {
      socket.onmessage?.({ data: JSON.stringify(body) } as MessageEvent);
    });
  };

  /** The redacted echo of a check-in: the public projection strips `clientEventId` and `actorId`. */
  const redactedAdd = (
    seq: number,
    callsign: string,
    source: "self" | "staff",
    checkInId: string = OWN_ROW_ID,
  ) => ({
    type: "event",
    seq,
    at: "2026-07-16T00:01:00Z",
    kind: "checkin.added",
    payload: { checkInId, callsign, source, staying: "in-and-out" },
  });

  async function liveSocket(sockets: DrivableWebSocket[]): Promise<DrivableWebSocket> {
    await screen.findByRole("list", { name: "Roster" });
    await waitFor(() => expect(sockets.length).toBeGreaterThan(0));
    const socket = sockets[sockets.length - 1] as DrivableWebSocket;
    act(() => {
      socket.onopen?.();
      socket.onmessage?.({ data: JSON.stringify({ type: "next", seq: 3, next: null }) } as MessageEvent);
    });
    return socket;
  }

  /** Presses Check in and waits for the optimistic row and the POST. */
  async function checkIn(fetchMock: ReturnType<typeof vi.fn>): Promise<void> {
    const posts = (): number =>
      fetchMock.mock.calls.filter(([, init]) => (init as RequestInit | undefined)?.method === "POST").length;
    const before = posts();
    await userEvent.click(await screen.findByRole("button", { name: /check in/i }));
    await waitFor(() => expect(posts()).toBe(before + 1));
    expect(rowsFor(OWN)).toHaveLength(1);
    expect(rowsFor(OWN)[0]).toHaveAttribute("data-optimistic", "true");
  }

  it("shows one row, the folded one, as soon as the redacted echo of the viewer's check-in folds", async () => {
    const sockets = drivableSockets();
    const fetchMock = participantFetch();
    renderPage(fetchMock, participantAccount({ callsign: OWN }));
    const socket = await liveSocket(sockets);
    await checkIn(fetchMock);

    frame(socket, redactedAdd(4, OWN, "self"));

    // No wait for the rollback timer: the echo alone settles it.
    expect(rowsFor(OWN)).toHaveLength(1);
    expect(rowsFor(OWN)[0]).toHaveAttribute("data-optimistic", "false");
    expect(rosterRows().filter((row) => row.getAttribute("data-optimistic") === "true")).toHaveLength(0);
  });

  it("matches the echo to the pending row without regard to case", async () => {
    const sockets = drivableSockets();
    const fetchMock = participantFetch();
    renderPage(fetchMock, participantAccount({ callsign: OWN }));
    const socket = await liveSocket(sockets);
    await checkIn(fetchMock);

    frame(socket, redactedAdd(4, OWN.toLowerCase(), "self"));

    expect(rosterRows().filter((row) => row.getAttribute("data-optimistic") === "true")).toHaveLength(0);
    expect(rowsFor(OWN)).toHaveLength(1);
  });

  it("shows one row when the viewer's check-in arrives by the catch-up after a dropped socket", async () => {
    const sockets = drivableSockets();
    let gap: unknown[] = [];
    const fetchMock = participantFetch(() => gap);
    renderPage(fetchMock, participantAccount({ callsign: OWN }));
    const socket = await liveSocket(sockets);
    await checkIn(fetchMock);

    // The echo is missed on the dropped socket; the HTTP catch-up carries it, as redacted.
    const { type: _frameType, ...event } = redactedAdd(4, OWN, "self");
    gap = [event];
    act(() => socket.onclose?.({ code: 1006 }));
    await waitFor(
      () => expect(fetchMock.mock.calls.some(([url]) => String(url).includes("/live/events"))).toBe(true),
      { timeout: 3000 },
    );

    await waitFor(() => expect(rowsFor(OWN)[0]).toHaveAttribute("data-optimistic", "false"));
    expect(rowsFor(OWN)).toHaveLength(1);
  });

  it("shows the pending row again, then one row, when the viewer checks out and checks in again", async () => {
    const sockets = drivableSockets();
    const fetchMock = participantFetch();
    renderPage(fetchMock, participantAccount({ callsign: OWN }));
    const socket = await liveSocket(sockets);
    await checkIn(fetchMock);
    frame(socket, redactedAdd(4, OWN, "self"));
    expect(rowsFor(OWN)).toHaveLength(1);

    await userEvent.click(await screen.findByRole("button", { name: /check out/i }));
    frame(socket, {
      type: "event",
      seq: 5,
      at: "2026-07-16T00:02:00Z",
      kind: "checkin.removed",
      payload: { checkInId: OWN_ROW_ID },
    });
    expect(rowsFor(OWN)).toHaveLength(0);

    // A second check-in is a new pending row, not one the first echo already settled.
    await checkIn(fetchMock);
    frame(socket, redactedAdd(6, OWN, "self", uuid(78)));

    expect(rowsFor(OWN)).toHaveLength(1);
    expect(rowsFor(OWN)[0]).toHaveAttribute("data-optimistic", "false");
  });

  it("keeps the pending self row when another participant's own check-in folds meanwhile", async () => {
    const sockets = drivableSockets();
    const fetchMock = participantFetch();
    renderPage(fetchMock, participantAccount({ callsign: OWN }));
    const socket = await liveSocket(sockets);
    await checkIn(fetchMock);

    // Someone else's self row is not this viewer's echo.
    frame(socket, redactedAdd(4, "K9OTH", "self", uuid(80)));

    expect(rowsFor(OWN)).toHaveLength(1);
    expect(rowsFor(OWN)[0]).toHaveAttribute("data-optimistic", "true");
  });

  it("keeps the pending self row when net control logs the same callsign as staff meanwhile", async () => {
    const sockets = drivableSockets();
    const fetchMock = participantFetch();
    renderPage(fetchMock, participantAccount({ callsign: OWN }));
    const socket = await liveSocket(sockets);
    await checkIn(fetchMock);

    // A staff row is not the viewer's own echo: the self row is still owed.
    frame(socket, redactedAdd(4, OWN, "staff", uuid(79)));

    expect(rowsFor(OWN)).toHaveLength(2);
    expect(rowsFor(OWN).filter((row) => row.getAttribute("data-optimistic") === "true")).toHaveLength(1);
  });
});
