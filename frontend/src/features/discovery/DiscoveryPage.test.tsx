// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import {
  act,
  cleanup,
  fireEvent,
  isInaccessible,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { RouterProvider, createMemoryRouter } from "react-router";

import { messageForProblemType } from "../../errors/problemMessages";
import { expectNoAxeViolations } from "../../test/axe";
import { ProblemError } from "../auth/authApi";
import { DiscoveryPage } from "./DiscoveryPage";
import type { NetConnection } from "../nets/netsApi";
import type {
  AppliedDiscoveryQuery,
  DiscoveryFilters,
  DiscoveryNet,
  DiscoveryResponse,
} from "./discoveryApi";
import { discoverySearchParams, getDiscovery } from "./discoveryApi";
import { jsonResponse, noContent } from "../../test/fetchStubs";

// The real module, with ONLY the fetch replaced. A factory that returned just
// `getDiscovery` would make the page's `FILTER_KEYS` / serialiser imports
// `undefined`, and every URL assertion below would be testing a fake instead of
// the shipped function.
vi.mock("./discoveryApi", async () => ({
  ...(await vi.importActual<typeof import("./discoveryApi")>(
    "./discoveryApi",
  )),
  getDiscovery: vi.fn(),
}));
const mockGet = vi.mocked(getDiscovery);

const announced = vi.hoisted(() => vi.fn());
vi.mock("../../ui/a11y/LiveRegion", async () => ({
  ...(await vi.importActual<typeof import("../../ui/a11y/LiveRegion")>("../../ui/a11y/LiveRegion")),
  useLiveAnnouncer: () => announced,
}));

/** One connection, defaulted to nothing set — a caller names only the fields its
 * kind carries, the way the wire does. */
function connection(overrides: Partial<NetConnection>): NetConnection {
  return {
    id: "conn-1",
    position: 0,
    kind: "hf",
    plannedFrequencyHz: null,
    band: null,
    mode: null,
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
  };
}

function net(overrides: Partial<DiscoveryNet>): DiscoveryNet {
  const base = {
    id: "def-1",
    definitionVersion: 1,
    occurrenceId: "occ-1",
    // Inside the Timeline's window: it shows nets up to seven days out.
    scheduledStartAt: new Date(Date.now() + 30 * 60_000).toISOString(),
    title: "Sunday Traffic Net",
    description: null,
    country: null,
    state: null,
    grid: null,
    netCategory: "traffic",
    netType: "open",
    expectedDurationMinutes: null,
    linkToken: "tok-def-1",
    matchedConnectionId: null,
    ...overrides,
  };
  // The default connection set is ONE 20m SSB way. Defaulting to `[]` instead
  // would make every "no frequency is shown" assertion in this file pass for
  // every net in it, including the ones that must show one — the vacuous shape
  // this guards against. A fixture that means "internet-only" passes
  // `connections` explicitly. (This default once mirrored the fixture's flat
  // `band`/`mode`/`plannedFrequencyHz`; those fields left the wire with the
  // columns behind them.)
  return {
    ...base,
    connections:
      overrides.connections ??
      [
        connection({
          id: `${base.id}-c0`,
          kind: "hf",
          plannedFrequencyHz: 14_230_000,
          band: "20m",
          mode: "ssb",
        }),
      ],
  };
}

const resp = (r: Partial<DiscoveryResponse>): DiscoveryResponse => ({
  activeNow: [],
  upcoming: [],
  applied: { sort: "time" },
  ...r,
});

const signedInAccount = {
  id: "acct-1",
  email: "op@example.com",
  emailVerifiedAt: "2026-07-16T00:00:00Z",
  consentRequired: false,
  requiredTermsVersion: "2026-07-15",
  callsign: "W1AW",
  displayName: null,
  location: null,
  grid: null,
  avatarUrl: null,
  gravatarUrl: "https://gravatar.example/x",
};

const MEMBERSHIP_PATH = "/api/favorites/membership";

/** The ids a membership request asked about, parsed off its URL. */
function membershipIds(url: string): string[] {
  const ids = new URL(url, "http://test").searchParams.get("ids");
  return ids === null ? [] : ids.split(",");
}

/** Stubs `/api/accounts/me` and the favorites endpoints (`GET
 * /api/favorites/membership?ids=…`, `PUT|DELETE /api/favorites/:id`) on global
 * `fetch`, following the same routing-by-method+path pattern PublicNetPage's
 * test suite uses. `getDiscovery` itself stays module-mocked (`mockGet`) — this
 * only covers the account/favorites surface the timeline rows use. The membership read answers the asked ids that are in `favoritedIds`
 * unless `membershipResponder` takes it over (to hold it in flight, say). Every
 * request is recorded in the returned list as `METHOD url`. */
function stubAccountFetch({
  account = null,
  favoritedIds = [],
  membershipResponder,
  onFavoriteWrite,
}: {
  account?: typeof signedInAccount | null;
  favoritedIds?: string[];
  membershipResponder?: (askedIds: string[]) => Promise<Response>;
  onFavoriteWrite?: (method: string, url: string) => void;
} = {}): string[] {
  const calls: string[] = [];
  const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
    const method = init?.method ?? "GET";
    calls.push(`${method} ${url}`);
    if (url === "/api/accounts/me") {
      return account === null
        ? jsonResponse(401, { type: "/errors/unauthenticated", status: 401 })
        : jsonResponse(200, account);
    }
    if (url.startsWith(`${MEMBERSHIP_PATH}?`)) {
      const asked = membershipIds(url);
      return membershipResponder
        ? membershipResponder(asked)
        : jsonResponse(200, { favorited: asked.filter((id) => favoritedIds.includes(id)) });
    }
    if (url.startsWith("/api/favorites/")) {
      onFavoriteWrite?.(method, url);
      return noContent();
    }
    throw new Error(`unexpected fetch: ${method} ${url}`);
  });
  vi.stubGlobal("fetch", fetchMock);
  return calls;
}

afterEach(() => {
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

/** Mounts the page on a memory router so `useSearchParams` has a location to
 * read. Flat rather than nested under the App shell on purpose: these are page
 * tests, `setSearchParams` navigates relatively, and both shapes put the page
 * at pathname `/` — the real nesting stays pinned by `router.test.tsx`.
 *
 * Returns `container` as well as the router because the axe pass needs it. */
function renderDiscovery(initialEntries: string[] = ["/"]): {
  router: ReturnType<typeof createMemoryRouter>;
  container: HTMLElement;
} {
  const router = createMemoryRouter(
    [{ path: "/", element: <DiscoveryPage /> }],
    { initialEntries },
  );
  const { container } = render(<RouterProvider router={router} />);
  return { router, container };
}

/** Scopes a query to the page's net listing. The timeline lists each net
 * exactly once (the old next-up pointer that repeated a title is gone), so the
 * whole document is an unambiguous scope. */
const inUpcoming = (): ReturnType<typeof within> => within(document.body);

/** Unmounts the current tree and mounts a fresh page — for a test that needs
 * both the live and the upcoming fixtures in one pass. */
function cleanupAndRerender(): void {
  cleanup();
  renderDiscovery();
}

/** Reads a stylesheet next to this test file, for the two tests that weld the
 * anchors' class name to the rules that style it.
 *
 * The mechanism is copied from `ui/tokens/tokens-css.test.ts`, which documents
 * why the obvious approaches do not work here: vitest stubs CSS imports to
 * empty modules even with a raw query, and a module URL is not a `file:` URL
 * under the jsdom environment. Anchoring on the test file's own path via
 * `expect.getState()` also survives vitest being launched from a CWD other
 * than `frontend/`, which a bare relative path would not. */
const stylesheet = (relativePath: string): string => {
  const testPath = expect.getState().testPath;
  if (!testPath) {
    throw new Error(`vitest testPath unavailable — cannot locate ${relativePath}`);
  }
  return readFileSync(resolve(dirname(testPath), relativePath), "utf8");
};

describe("DiscoveryPage", () => {
  it("shows a distinct loading placeholder before the fetch resolves, never the confirmed-empty text", () => {
    // The page once defaulted `activeNow` to `[]` while
    // `status === "loading"`, so it rendered the SAME "No nets are live right
    // now." text before the fetch even resolved. A loading skeleton must stay
    // distinct from the confirmed-empty state.
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();

    expect(screen.queryByText(/nothing is live right now/i)).toBeNull();
    expect(screen.getByText(/loading nets/i)).toBeInTheDocument();
  });

  it("shows a loading state, then an empty On the air and the upcoming rows", async () => {
    // Only Date: findByText polls on setTimeout, which a wholesale fake would stall. Local noon
    // keeps net()'s +30 min start today; on the real clock this went red from 23:30.
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(new Date(2026, 9, 12, 12, 0));
    try {
      mockGet.mockResolvedValue(
        resp({ upcoming: [net({ title: "Sunday Traffic Net" })] }),
      );
      renderDiscovery();

      expect(screen.getByRole("status")).toBeInTheDocument();

      expect(
        await screen.findByText(/nothing is live right now/i),
      ).toBeInTheDocument();
      expect(inUpcoming().getByText("Sunday Traffic Net")).toBeInTheDocument();
      expect(inUpcoming().getByText(/^in /)).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keys an empty On the air off activeNow.length, not a hardcoded flag", async () => {
    mockGet.mockResolvedValue(
      resp({ activeNow: [net({ id: "live-1", title: "Live Emergency Net" })] }),
    );
    renderDiscovery();

    expect(await screen.findByText("Live Emergency Net")).toBeInTheDocument();
    expect(screen.queryByText(/nothing is live right now/i)).toBeNull();
  });

  it("hides a live row's favorite star for a signed-out visitor", async () => {
    stubAccountFetch({ account: null });
    mockGet.mockResolvedValue(
      resp({ activeNow: [net({ id: "def-1", title: "Live Emergency Net" })] }),
    );
    renderDiscovery();

    await screen.findByText("Live Emergency Net");
    expect(
      screen.queryByRole("button", { name: /^Favorite / }),
    ).not.toBeInTheDocument();
  });

  it("shows a live row's favorite star pre-seeded true for a signed-in visitor whose favorites already include it", async () => {
    stubAccountFetch({ account: signedInAccount, favoritedIds: ["def-1"] });
    mockGet.mockResolvedValue(
      resp({ activeNow: [net({ id: "def-1", title: "Live Emergency Net" })] }),
    );
    renderDiscovery();

    await screen.findByText("Live Emergency Net");
    // Pre-seeded true from GET /api/favorites, not assumed unfavorited.
    //
    // Queried BY pressed state, so the query itself retries until the favorites
    // response has been folded in. The star renders unpressed as soon as the
    // account and the net resolve, so matching on name alone returns the button
    // before that third request settles and a synchronous read then samples the
    // wrong value — intermittently green locally, red on a loaded CI runner.
    await screen.findByRole("button", {
      name: /^Favorite /,
      pressed: true,
    });
  });

  it("asks the membership read about the starred nets on THIS page, and never reads the favorites list", async () => {
    // The favorites list is paged; walking it to light the stars spent the read
    // budget in proportion to the account's favorite count and could never
    // finish for a large one. The page asks about its own ids instead: every
    // live and upcoming row, deduplicated.
    const calls = stubAccountFetch({
      account: signedInAccount,
      favoritedIds: ["def-2", "unrelated"],
    });
    mockGet.mockResolvedValue(
      resp({
        activeNow: [
          net({ id: "def-1", title: "Live Emergency Net" }),
          net({ id: "def-7", occurrenceId: "occ-7", title: "Second Live Net" }),
        ],
        upcoming: [
          net({ id: "def-2", occurrenceId: "occ-2", title: "Upcoming Net" }),
          net({ id: "def-1", occurrenceId: "occ-1b", title: "Live Emergency Net" }),
        ],
      }),
    );
    renderDiscovery();

    await screen.findByRole("button", { name: /^Favorite /, pressed: true });
    const membershipReads = calls.filter((call) => call.startsWith(`GET ${MEMBERSHIP_PATH}?`));
    expect(membershipReads).toHaveLength(1);
    expect(membershipIds(membershipReads[0].slice("GET ".length)).sort()).toEqual([
      "def-1",
      "def-2",
      "def-7",
    ]);
    expect(calls.some((call) => /^GET \/api\/favorites(\?|$)/.test(call))).toBe(false);
  });

  it("re-asks for the nets on a freshly loaded list, so a filter change lights the new rows' stars", async () => {
    const calls = stubAccountFetch({
      account: signedInAccount,
      favoritedIds: ["def-5"],
    });
    mockGet.mockResolvedValue(
      resp({ upcoming: [net({ id: "def-1", occurrenceId: "occ-1", title: "First List" })] }),
    );
    renderDiscovery();
    await inUpcoming().findByText("First List");
    await waitFor(() =>
      expect(calls.filter((call) => call.startsWith(`GET ${MEMBERSHIP_PATH}?`))).toHaveLength(1),
    );

    mockGet.mockResolvedValue(
      resp({ upcoming: [net({ id: "def-5", occurrenceId: "occ-5", title: "Second List" })] }),
    );
    await userEvent.selectOptions(screen.getByLabelText(/band/i), "40m");

    await inUpcoming().findByText("Second List");
    await screen.findByRole("button", { name: /^Favorite /, pressed: true });
    const membershipReads = calls.filter((call) => call.startsWith(`GET ${MEMBERSHIP_PATH}?`));
    expect(membershipReads).toHaveLength(2);
    expect(membershipIds(membershipReads[1].slice("GET ".length))).toEqual(["def-5"]);
  });

  it("keeps a toggle confirmed while the membership read was in flight, and still applies the read's answer to the other stars", async () => {
    // The read describes the server as it stood when it began. A toggle
    // confirmed after that is the newer fact for ITS net; the answer is still
    // the only fact for every other net on the page.
    let settle: (r: Response) => void = () => {};
    const pending = new Promise<Response>((r) => {
      settle = r;
    });
    stubAccountFetch({
      account: signedInAccount,
      membershipResponder: () => pending,
    });
    mockGet.mockResolvedValue(
      resp({
        upcoming: [
          net({ id: "def-9", occurrenceId: "occ-9", title: "Toggled Net" }),
          net({ id: "def-1", occurrenceId: "occ-1", title: "Already Favorited Net" }),
        ],
      }),
    );
    renderDiscovery();

    expect(await screen.findAllByRole("button", { name: /^Favorite / })).toHaveLength(2);
    const toggledStar = screen.getByRole("button", { name: "Favorite Toggled Net" });
    const otherStar = screen.getByRole("button", { name: "Favorite Already Favorited Net" });
    expect(toggledStar).toHaveAttribute("aria-pressed", "false");
    await userEvent.click(toggledStar);
    await waitFor(() => expect(toggledStar).toHaveAttribute("aria-pressed", "true"));

    // The snapshot the server took before the toggle: def-1 favorited, def-9 not.
    settle(jsonResponse(200, { favorited: ["def-1"] }));

    await waitFor(() => expect(otherStar).toHaveAttribute("aria-pressed", "true"));
    expect(toggledStar).toHaveAttribute("aria-pressed", "true");
  });

  it("favorites a live net by its definition id when the star is toggled", async () => {
    const writes: string[] = [];
    stubAccountFetch({
      account: signedInAccount,
      onFavoriteWrite: (method, url) => writes.push(`${method} ${url}`),
    });
    mockGet.mockResolvedValue(
      resp({ activeNow: [net({ id: "def-9", title: "Live Emergency Net" })] }),
    );
    renderDiscovery();

    await screen.findByText("Live Emergency Net");
    const star = await screen.findByRole("button", {
      name: /^Favorite /,
    });
    expect(star).toHaveAttribute("aria-pressed", "false");

    await userEvent.click(star);

    await waitFor(() => {
      expect(writes).toContain("PUT /api/favorites/def-9");
    });
  });

  it("says nothing is live, then folds the empty upcoming windows into one line, when nothing is scheduled", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();

    expect(await screen.findByText(/nothing is live right now/i)).toBeInTheDocument();
    expect(screen.getByText("Nothing in the next hour, later today, tomorrow or this week.")).toBeInTheDocument();
  });

  it("maps an error to a message via the problem map and retries without auto-refresh", async () => {
    mockGet
      .mockRejectedValueOnce(
        new ProblemError({
          type: "/errors/discovery-query-invalid",
          status: 400,
        }),
      )
      .mockResolvedValueOnce(resp({ upcoming: [net({})] }));
    renderDiscovery();

    const alert = await screen.findByRole("alert");
    // The copy is resolved through the shared problem map, not a hardcoded
    // component string [memory: tdd-test-logic-not-text].
    expect(alert).toHaveTextContent(
      messageForProblemType("/errors/discovery-query-invalid"),
    );
    // Exactly one fetch — no auto-refresh loop.
    expect(mockGet).toHaveBeenCalledTimes(1);

    await userEvent.click(
      screen.getByRole("button", { name: /retry|try again/i }),
    );
    expect(
      await waitFor(() => inUpcoming().getByText("Sunday Traffic Net")),
    ).toBeInTheDocument();
    expect(mockGet).toHaveBeenCalledTimes(2);
  });

  it("surfaces a 429 rate-limited problem as its mapped message and does not auto-retry", async () => {
    // The public discovery read is IP-rate-limited server-side; a
    // 429 must render the shared /errors/rate-limited copy via the problem map
    // (not a hardcoded string) and, crucially, must NOT trigger a retry storm
    // against the throttled endpoint — the page never auto-refreshes.
    mockGet.mockRejectedValue(
      new ProblemError({ type: "/errors/rate-limited", status: 429 }),
    );
    renderDiscovery();

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(
      messageForProblemType("/errors/rate-limited"),
    );
    // Exactly one fetch — a 429 does not spawn further requests on its own.
    expect(mockGet).toHaveBeenCalledTimes(1);
  });

  it("re-fetches with the chosen filter when a filter control changes", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });

    await userEvent.selectOptions(screen.getByLabelText(/band/i), "20m");

    await waitFor(() => {
      const called = mockGet.mock.calls.some(
        ([filters]) =>
          (filters as { band?: string } | undefined)?.band === "20m",
      );
      expect(called).toBe(true);
    });
  });

  it("debounces rapid filter changes into a single re-fetch, so an unindexed free-text scan on a public, unrate-limited endpoint is not hammered on every keystroke", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({}));
      renderDiscovery();

      // The initial mount load fires immediately — never debounced.
      expect(mockGet).toHaveBeenCalledTimes(1);

      const search = screen.getByLabelText(/search/i);
      fireEvent.change(search, { target: { value: "s" } });
      fireEvent.change(search, { target: { value: "su" } });
      fireEvent.change(search, { target: { value: "sun" } });

      // Still debouncing — no fetch yet for the burst of keystrokes.
      expect(mockGet).toHaveBeenCalledTimes(1);

      await vi.advanceTimersByTimeAsync(300);

      // Exactly ONE additional fetch for the whole burst, carrying the LAST
      // value (earlier, superseded changes never fired their own request).
      expect(mockGet).toHaveBeenCalledTimes(2);
      expect(mockGet).toHaveBeenLastCalledWith(
        expect.objectContaining({ q: "sun" }),
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it("hides the upcoming row's favorite star for a signed-out visitor and shows it for a signed-in one", async () => {
    stubAccountFetch({ account: null });
    mockGet.mockResolvedValue(
      resp({ upcoming: [net({ title: "Sierra Emergency Net" })] }),
    );
    renderDiscovery();

    await screen.findByRole("heading", { name: /^On the air/ });
    inUpcoming().getByText("Sierra Emergency Net");
    expect(
      screen.queryByRole("button", { name: /^Favorite / }),
    ).not.toBeInTheDocument();
  });

  it("favorites an upcoming net by its definition id when the row's star is toggled", async () => {
    const writes: string[] = [];
    stubAccountFetch({
      account: signedInAccount,
      onFavoriteWrite: (method, url) => writes.push(`${method} ${url}`),
    });
    mockGet.mockResolvedValue(
      resp({
        upcoming: [net({ id: "def-42", title: "Sierra Emergency Net" })],
      }),
    );
    renderDiscovery();

    await screen.findByRole("heading", { name: /^On the air/ });
    inUpcoming().getByText("Sierra Emergency Net");
    const star = await screen.findByRole("button", {
      name: /^Favorite /,
    });
    expect(star).toHaveAttribute("aria-pressed", "false");

    await userEvent.click(star);

    await waitFor(() => {
      expect(writes).toContain("PUT /api/favorites/def-42");
    });
  });

  it("has no accessibility violations in the loaded state", async () => {
    mockGet.mockResolvedValue(resp({ upcoming: [net({})] }));
    const { container } = renderDiscovery();
    await screen.findByText(/nothing is live right now/i);
    await expectNoAxeViolations(container);
  });

  it("has no accessibility violations while stating the URL keys it ignored", async () => {
    // The pass above mounts at "/", where the ignored-key statement never
    // renders — without this one the accessibility claim covers nothing of the
    // ignored-key statement at all.
    mockGet.mockResolvedValue(resp({ upcoming: [net({})] }));
    const { container } = renderDiscovery(["/?fbclid=abc"]);
    await screen.findByText(/nothing is live right now/i);
    await screen.findByTestId("ignored-params");
    await expectNoAxeViolations(container);
  });

  it("prefers the server's problem detail over the slug-map fallback", async () => {
    // One of forty-two surfaces. This file's only edit in that
    // story is the error alert; the assertion is the preference ORDER.
    const detail = "the field-naming answer the server sent";
    mockGet.mockRejectedValue(
      new ProblemError({
        type: "/errors/discovery-query-invalid",
        status: 400,
        detail,
      }),
    );
    renderDiscovery();

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(detail);
    expect(alert).not.toHaveTextContent(
      messageForProblemType("/errors/discovery-query-invalid"),
    );
  });

  /** Advances the debounce AND lets React commit. React Router lands a
   * navigation inside a transition, which only flushes on `act` exit — without
   * this the router's location can run several steps ahead of the render, and
   * a push followed by a back-navigation would never reach the component at
   * all. */
  const settle = async (ms: number): Promise<void> => {
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ms);
    });
  };

  // ── The filters live in the URL ───────────────────────────────
  //
  // Assertions here are on the router's own location, the object handed to
  // `getDiscovery`, and call counts — never on rendered prose. `window.location`
  // is NOT the memory router's location and is deliberately never read.

  /** The filter object the Nth request actually carried. */
  const filtersOf = (call: number): DiscoveryFilters =>
    mockGet.mock.calls[call][0] ?? {};

  it("writes a chosen filter into the browser URL when the change settles", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({}));
      const { router } = renderDiscovery();
      await settle(0);

      fireEvent.change(screen.getByLabelText(/band/i), {
        target: { value: "20m" },
      });
      await settle(300);

      const params = new URLSearchParams(router.state.location.search);
      expect(params.get("band")).toBe("20m");
    } finally {
      vi.useRealTimers();
    }
  });

  it("walks back through filter states, re-REQUESTING the popped one rather than only re-painting", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({}));
      const { router } = renderDiscovery();
      await settle(0);

      fireEvent.change(screen.getByLabelText(/band/i), {
        target: { value: "20m" },
      });
      await settle(300);
      fireEvent.change(screen.getByLabelText(/^sort$/i), {
        target: { value: "name" },
      });
      await settle(300);
      expect(
        new URLSearchParams(router.state.location.search).get("sort"),
      ).toBe("name");

      // React Router commits a navigation inside a transition, which React
      // only flushes on `act` exit; the popped state then re-seeds `filters`
      // and the debounce it re-arms lands the request 300 ms later, not
      // synchronously with the navigation.
      await act(async () => {
        await router.navigate(-1);
      });
      await settle(300);

      const popped = new URLSearchParams(router.state.location.search);
      expect(popped.get("band")).toBe("20m");
      expect(popped.get("sort")).toBeNull();
      expect(mockGet).toHaveBeenLastCalledWith({ band: "20m" });
    } finally {
      vi.useRealTimers();
    }
  });

  it("leaves ONE history entry for a whole typed search term, not one per keystroke", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({}));
      const { router } = renderDiscovery();
      await settle(0);
      const before = router.state.location.search;
      expect(before).toBe("");
      expect(mockGet).toHaveBeenCalledTimes(1);

      const search = screen.getByLabelText(/search/i);
      fireEvent.change(search, { target: { value: "s" } });
      fireEvent.change(search, { target: { value: "su" } });
      fireEvent.change(search, { target: { value: "sun" } });
      await settle(300);

      expect(new URLSearchParams(router.state.location.search).get("q")).toBe(
        "sun",
      );
      expect(mockGet).toHaveBeenCalledTimes(2);

      // ...and the push the page just made must not itself re-arm the
      // debounce. `setSearchParams` is `useCallback`'d on `searchParams`, so
      // naming either in the effect's deps fires a SECOND request one debounce
      // later for a state already loaded.
      await settle(300);
      expect(mockGet).toHaveBeenCalledTimes(2);

      // One entry means ONE step back returns to the unfiltered state.
      await act(async () => {
        await router.navigate(-1);
      });
      await settle(300);
      expect(router.state.location.search).toBe(before);
    } finally {
      vi.useRealTimers();
    }
  });

  it("carries a cold URL's filters on the VERY FIRST request and shows them selected", async () => {
    mockGet.mockResolvedValue(resp({ upcoming: [net({})] }));
    renderDiscovery(["/?band=20m&sort=name"]);

    await screen.findByRole("heading", { name: /^On the air/ });
    expect(filtersOf(0)).toEqual({ band: "20m", sort: "name" });
    expect((screen.getByLabelText(/band/i) as HTMLSelectElement).value).toBe(
      "20m",
    );
    expect((screen.getByLabelText(/^sort$/i) as HTMLSelectElement).value).toBe(
      "name",
    );
  });

  it("renders the list from a URL carrying unknown keys, requests only the known ones, and names the rest", async () => {
    mockGet.mockResolvedValue(
      resp({
        applied: { band: "20m", sort: "time" },
        upcoming: [net({ title: "Sunday Traffic Net" })],
      }),
    );
    const { router } = renderDiscovery(["/?band=20m&bnad=40m&fbclid=abc"]);

    await screen.findByRole("heading", { name: /^On the air/ });
    expect(inUpcoming().getByText("Sunday Traffic Net")).toBeInTheDocument();

    // Only this page's own vocabulary reaches the request.
    expect(filtersOf(0)).toEqual({ band: "20m" });

    const ignored = screen.getByTestId("ignored-params");
    const keys = within(ignored)
      .getAllByRole("listitem")
      .map((item) => item.dataset.ignoredKey);
    expect(keys).toEqual(["bnad", "fbclid"]);
    // It is a statement about the link, not an error.
    expect(within(ignored).queryByRole("alert")).toBeNull();

    // The page did not author this link and must not rewrite it.
    expect(router.state.location.search).toBe("?band=20m&bnad=40m&fbclid=abc");
  });

  it("makes NO ignored-key statement about a KNOWN key sent blank", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery(["/?band=&q=%20%20"]);

    await screen.findByRole("heading", { name: /^On the air/ });
    // Blank known keys requested nothing: they reach neither the wire...
    expect(discoverySearchParams(filtersOf(0)).toString()).toBe("");
    //...nor the statement, which is computed against the page's key list and
    // never against the server's echo.
    expect(screen.queryByTestId("ignored-params")).toBeNull();
  });

  it("rebuilds the URL from known keys only once the viewer edits a filter", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({ applied: { sort: "time" } }));
      const { router } = renderDiscovery(["/?band=20m&bnad=40m&fbclid=abc"]);
      await settle(0);

      fireEvent.change(screen.getByLabelText(/mode/i), {
        target: { value: "fm" },
      });
      await settle(300);

      const params = new URLSearchParams(router.state.location.search);
      expect(params.get("band")).toBe("20m");
      expect(params.get("mode")).toBe("fm");
      expect(params.has("bnad")).toBe(false);
      expect(params.has("fbclid")).toBe(false);
      // The statement disappears by construction, not by a second code path.
      expect(screen.queryByTestId("ignored-params")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a non-string applied value away from React and still renders the list", async () => {
    mockGet.mockResolvedValue(
      resp({
        applied: {
          sort: "time",
          q: { nope: 1 } as unknown as string,
        },
        upcoming: [net({ title: "Sunday Traffic Net" })],
      }),
    );
    renderDiscovery();

    await screen.findByRole("heading", { name: /^On the air/ });
    expect(inUpcoming().getByText("Sunday Traffic Net")).toBeInTheDocument();
  });

  it("sends a known key's unrecognised VALUE unmodified — sanitising is not the client's call", async () => {
    mockGet.mockResolvedValue(resp({ applied: { sort: "band" } }));
    renderDiscovery(["/?sort=band"]);

    await screen.findByRole("heading", { name: /^On the air/ });
    expect(filtersOf(0)).toEqual({ sort: "band" });
  });

  it("surfaces the server's 400 for a bad filter value and does NOT rewrite the URL", async () => {
    mockGet.mockRejectedValue(
      new ProblemError({
        type: "/errors/discovery-query-invalid",
        status: 400,
        detail: "sort: is not a recognized sort",
      }),
    );
    const { router } = renderDiscovery(["/?sort=zzz"]);

    expect(await screen.findByRole("alert")).toBeInTheDocument();
    // Sent verbatim: `zzz` is not one of this page's own sort options, and
    // scrubbing it here would replace the server's 400 with a silent default.
    expect(filtersOf(0)).toEqual({ sort: "zzz" });
    expect(router.state.location.search).toBe("?sort=zzz");
  });

  it("serialises the same filter set to a byte-identical query string whatever order it was set in", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({}));
      const { router } = renderDiscovery();
      await settle(0);

      fireEvent.change(screen.getByLabelText(/^sort$/i), {
        target: { value: "name" },
      });
      await settle(300);
      fireEvent.change(screen.getByLabelText(/band/i), {
        target: { value: "20m" },
      });
      await settle(300);

      // The one place param ORDER is pinned, for both the URL and the request.
      expect(router.state.location.search).toBe("?band=20m&sort=name");
      expect(discoverySearchParams(filtersOf(2)).toString()).toBe(
        "band=20m&sort=name",
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it("produces that same query string when the two filters are set in the opposite order", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({}));
      const { router } = renderDiscovery();
      await settle(0);

      fireEvent.change(screen.getByLabelText(/band/i), {
        target: { value: "20m" },
      });
      await settle(300);
      fireEvent.change(screen.getByLabelText(/^sort$/i), {
        target: { value: "name" },
      });
      await settle(300);

      expect(router.state.location.search).toBe("?band=20m&sort=name");
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a second edit made while the page's OWN push is still in flight", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({}));
      const { router } = renderDiscovery();
      await settle(0);

      fireEvent.change(screen.getByLabelText(/band/i), {
        target: { value: "20m" },
      });
      // Deliberately NOT wrapped in `act`. React Router commits a navigation
      // inside a transition, so after this the page HAS pushed `?band=20m` but
      // the new `searchParams` has not reached the component yet. That late
      // arrival is indistinguishable from a back-navigation unless the page
      // tracks the query string it believes it already wrote.
      await vi.advanceTimersByTimeAsync(300);

      fireEvent.change(screen.getByLabelText(/^sort$/i), {
        target: { value: "name" },
      });
      await settle(300);

      // Without that tracking the arriving `?band=20m` resets `filters` to the
      // URL, discarding the sort the viewer just chose: the select goes back to
      // unset and the request narrows to `{ band: "20m" }`.
      expect(screen.getByLabelText(/^sort$/i)).toHaveValue("name");
      expect(new URLSearchParams(router.state.location.search).get("sort")).toBe(
        "name",
      );
      expect(mockGet).toHaveBeenLastCalledWith({ band: "20m", sort: "name" });
    } finally {
      vi.useRealTimers();
    }
  });

  it("leaves an arrival link alone when an edit settles back to the same filter set", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({}));
      const { router } = renderDiscovery(["/?band=20m&utm_source=newsletter"]);
      await settle(0);

      // The control moved; the filter set did not. Comparing the page's
      // canonical form against the URL's RAW string would read the untouched
      // `utm_source` as a change and push an entry that strips it.
      const search = screen.getByLabelText(/search/i);
      fireEvent.change(search, { target: { value: "a" } });
      fireEvent.change(search, { target: { value: "" } });
      await settle(300);

      expect(router.state.location.search).toBe(
        "?band=20m&utm_source=newsletter",
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it("makes exactly ONE request from a cold filtered URL and pushes no history entry", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({}));
      const { router } = renderDiscovery(["/?band=20m"]);
      await settle(1000);

      expect(mockGet).toHaveBeenCalledTimes(1);
      expect(router.state.location.search).toBe("?band=20m");
    } finally {
      vi.useRealTimers();
    }
  });

  it("returns the URL to no query string when a filter is cleared, as a state back can walk to", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({}));
      const { router } = renderDiscovery();
      await settle(0);

      const band = screen.getByLabelText(/band/i);
      fireEvent.change(band, { target: { value: "20m" } });
      await settle(300);
      fireEvent.change(band, { target: { value: "" } });
      await settle(300);

      // A trailing "?" is a visible wart in a shared link.
      expect(router.state.location.search).toBe("");

      // Clearing was a PUSH, not a rewrite of the filtered entry.
      await act(async () => {
        await router.navigate(-1);
      });
      await settle(300);
      expect(router.state.location.search).toBe("?band=20m");
    } finally {
      vi.useRealTimers();
    }
  });

  // ── The card describes every connection ───────────────────────

  it("offers only the sort keys that still have a defensible answer", async () => {
    mockGet.mockResolvedValue(resp({ upcoming: [net({})] }));
    renderDiscovery();

    await screen.findByRole("heading", { name: /^On the air/ });
    const sort = screen.getByLabelText(/^sort$/i) as HTMLSelectElement;
    // The placeholder option carries the empty value; the rest are the
    // vocabulary. `band` and `mode` are gone: a net now has a SET of bands and
    // ORDER BY over a set has no answer.
    expect(
      [...sort.options].map((o) => o.value).filter((v) => v !== ""),
    ).toEqual(["time", "name", "category", "type"]);
  });

  it("states the sort the server could not honour, beside the filter controls", async () => {
    mockGet.mockResolvedValue(
      resp({
        applied: { sort: "time", sortUnavailable: "band" },
        upcoming: [net({})],
      }),
    );
    renderDiscovery(["/?sort=band"]);

    const statement = await screen.findByTestId("sort-unavailable");
    expect(statement.dataset.sortUnavailable).toBe("band");
    expect(screen.getByRole("search", { name: "Filter nets" })).toContainElement(statement);
  });

  it("makes no fallback statement when the server honoured the sort", async () => {
    // REGRESSION PIN. Guards the statement rendering unconditionally — a bar
    // that is always there says nothing.
    mockGet.mockResolvedValue(
      resp({ applied: { sort: "name" }, upcoming: [net({})] }),
    );
    renderDiscovery(["/?sort=name"]);

    await screen.findByRole("heading", { name: /^On the air/ });
    expect(screen.queryByTestId("sort-unavailable")).toBeNull();
  });

  // ── Filter by connection kind ────────────────────────────────

  it("sends the chosen connection kind as its wire token and writes it into the URL", async () => {
    vi.useFakeTimers();
    try {
      mockGet.mockResolvedValue(resp({}));
      const { router } = renderDiscovery();
      await settle(0);

      fireEvent.change(screen.getByLabelText(/connection kind/i), {
        target: { value: "ysf" },
      });
      await settle(300);

      expect(mockGet).toHaveBeenLastCalledWith(
        expect.objectContaining({ kind: "ysf" }),
      );
      expect(router.state.location.search).toBe("?kind=ysf");
    } finally {
      vi.useRealTimers();
    }
  });

  it("offers the picker's own kinds, valued by wire token and named in words", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });

    const select = screen.getByLabelText(/connection kind/i) as HTMLSelectElement;
    const options = [...select.options].filter((o) => o.value !== "");
    // The value is what the server reads; the text is what a person reads. A
    // raw-token render puts `ysf` in both and fails here.
    expect(options.map((o) => o.value)).toEqual([
      "hf",
      "repeater",
      "echolink",
      "allstar",
      "dmr",
      "dstar",
      "ysf",
      "urf",
    ]);
    const ysf = options.find((o) => o.value === "ysf");
    expect(ysf?.textContent).toBe("System Fusion");
    expect(options.find((o) => o.value === "dstar")?.textContent).toBe("D-Star");
    expect(options.some((o) => o.value === "other")).toBe(false);
  });

  it("keeps Band and Mode each resolving to exactly one control beside the new chip", async () => {
    // REGRESSION PIN, green on write: `getByLabelText` throws on multiple
    // matches, and a double-digit number of tests in this file address the
    // band and mode chips by /band/i and /mode/i. A label containing either
    // word breaks them all at once with a failure that reads as unrelated.
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });

    expect(screen.getAllByLabelText(/band/i)).toHaveLength(1);
    expect(screen.getAllByLabelText(/mode/i)).toHaveLength(1);
  });

  // ── The landing says what it left out ─────────────────────────
  //
  // `applied.truncated` names the collections the server cut, by wire name, and
  // is ABSENT when nothing was. Every assertion below is on an element's
  // presence, its scope, or a qualified count — never on a sentence.

  // ── The EMPTY-and-cut state ────────────────────────────────────────────────
  //
  // A cut collection can come back short of its bound and, when every row
  // inside the served window is one this version cannot render, empty. The
  // empty-state copy asserts the strongest totality claim on the page ("No
  // upcoming nets."), so leaving it up beside "more matched than are shown"
  // states both halves of a contradiction. So the empty branch and the Next-up
  // card are both suppressed when the collection is cut; the truncation
  // statement stands alone. No new copy — the with-cards placement rule,
  // extended to the zero-card case.

  describe("a net title opens the net", () => {
    // Four render sites, four DISTINCT tokens: a copy-pasted href from one site
    // cannot satisfy another's assertion. `getByRole("link", …)` is the whole
    // assertion — it fails on a `<div onClick>` and passes on `<a href>`.
    const liveFixture = (): DiscoveryResponse =>
      resp({
        activeNow: [
          net({
            id: "live-1",
            occurrenceId: "occ-live-1",
            title: "Live Emergency Net",
            linkToken: "tok-live-featured",
          }),
          net({
            id: "live-2",
            occurrenceId: "occ-live-2",
            title: "Cascade Morning ARES Net",
            linkToken: "tok-live-compact",
          }),
        ],
      });

    const upcomingFixture = (): DiscoveryResponse =>
      resp({
        upcoming: [
          net({
            id: "u1",
            occurrenceId: "o1",
            title: "Alpha Net",
            linkToken: "tok-upcoming-alpha",
          }),
          net({
            id: "u2",
            occurrenceId: "o2",
            title: "Bravo Net",
            linkToken: "tok-upcoming-bravo",
          }),
        ],
      });

    it("links the upcoming row's title to /nets/t/{linkToken}", async () => {
      mockGet.mockResolvedValue(upcomingFixture());
      renderDiscovery();

      // Bravo is the SECOND upcoming net, so it is on no next-up strip: the
      // only element with this name is the Upcoming row's title.
      await screen.findByText("Bravo Net");
      const link = inUpcoming().getByRole("link", { name: /^Bravo Net\b/ });
      expect(link).toHaveAttribute("href", "/nets/t/tok-upcoming-bravo");
    });

    it("is a focusable real link at every site that leaves colour and underline to the stylesheet", async () => {
      // RE-CUT after the shipped version asserted the defect instead of
      // catching it.
      //
      // The bug: the resting look was an INLINE `color`/`textDecoration` on
      // every anchor, and an inline declaration outranks any author stylesheet
      // without `!important` — so `.net-title-link:hover` set exactly the two
      // properties that were already pinned inline, and no title ever changed
      // on hover. The old assertions re-stated that inline object verbatim and
      // were green throughout.
      //
      // jsdom loads no stylesheet, so the `:hover` itself cannot be asserted
      // here and this test does not pretend to. What it asserts is the half
      // the COMPONENT owns and the half that actually broke: the anchor
      // carries the class, and it leaves those two properties alone so the
      // rule can reach them. Re-introducing an inline colour reds this.
      mockGet.mockResolvedValue(liveFixture());
      renderDiscovery();
      const firstLive = await screen.findByRole("link", { name: /^Live Emergency Net\b/ });
      const secondLive = screen.getByRole("link", { name: /^Cascade Morning ARES Net\b/ });

      for (const link of [firstLive, secondLive]) {
        link.focus();
        expect(link).toHaveFocus();
        expect(link).toHaveClass("net-title-link");
        expect(link.style.color).toBe("");
        expect(link.style.textDecoration).toBe("");
      }

      mockGet.mockResolvedValue(upcomingFixture());
      cleanupAndRerender();
      const alpha = await screen.findByRole("link", { name: /^Alpha Net\b/ });
      const bravo = screen.getByRole("link", { name: /^Bravo Net\b/ });
      for (const link of [alpha, bravo]) {
        link.focus();
        expect(link).toHaveFocus();
        expect(link).toHaveClass("net-title-link");
        expect(link.style.color).toBe("");
        expect(link.style.textDecoration).toBe("");
      }
    });

    it("has a stylesheet rule for the exact class its anchors carry, resting and hovered", async () => {
      // A gap no other gate reaches: the component names the class in
      // `TimelineView` and `index.css` names it in an unrelated string
      // literal, with nothing tying the two together. Misspell the selector,
      // delete either rule, or rename `--accent-ink`, and `npm test`, `oxlint`
      // and `npm run build` all stay green while no title changes on hover —
      // which is the same failure mode the hover assertion closes, displaced
      // from the component out to the stylesheet.
      //
      // The class is read off the RENDERED anchor rather than hardcoded here,
      // so this reds from either direction: renaming the constant moves the
      // DOM class and the lookup misses, and renaming the selector misses too.
      // Asserting a CSS selector and a token name is structure, not prose, so
      // the house rule against pinning rendered text does not reach it.
      mockGet.mockResolvedValue(liveFixture());
      renderDiscovery();
      const link = await screen.findByRole("link", { name: /^Live Emergency Net\b/ });

      const className = link.className;
      expect(className).not.toBe("");

      const css = stylesheet("../../index.css");
      const restingRule = new RegExp(`\\.${className}\\s*\\{([^}]*)\\}`);
      const hoverRule = new RegExp(`\\.${className}:hover\\s*\\{([^}]*)\\}`);

      const resting = restingRule.exec(css);
      expect(resting).not.toBeNull();
      // `color: inherit` is what keeps the next-up strip muted and beats the
      // UA's link blue; no underline at rest is the other half.
      expect(resting?.[1]).toContain("color: inherit");
      expect(resting?.[1]).toContain("text-decoration: none");

      const hover = hoverRule.exec(css);
      expect(hover).not.toBeNull();
      expect(hover?.[1]).toContain("var(--accent-ink)");
      expect(hover?.[1]).toContain("text-decoration: underline");
      // Never pure `accent`: DESIGN.md reserves it for live/brand and it fails
      // AA as text on white.
      expect(hover?.[1]).not.toMatch(/var\(--accent\)/);

      // The token the hover resolves has to exist, or the rule is inert.
      // `tokens-css.test.ts` already welds tokens.css to `cssVariables()`; this
      // asserts the ONE token this rule resolves, so renaming it reds here too.
      expect(stylesheet("../../ui/tokens/tokens.css")).toContain("--accent-ink:");
    });

    it("underlines the title at rest where no pointer can hover", async () => {
      // `:hover` never fires on a touch device, so the hover WAS the whole
      // affordance for four links on the busiest public page. jsdom applies no
      // stylesheet and cannot evaluate a media query, so the assertion is that
      // the rule exists and targets the class the anchors actually carry —
      // the same coupling the test above establishes.
      mockGet.mockResolvedValue(liveFixture());
      renderDiscovery();
      const link = await screen.findByRole("link", { name: /^Live Emergency Net\b/ });

      const css = stylesheet("../../index.css");
      const noHoverBlock = /@media\s*\(hover:\s*none\)\s*\{([\s\S]*?)\n\}/.exec(css);
      expect(noHoverBlock).not.toBeNull();
      expect(noHoverBlock?.[1]).toContain(`.${link.className}`);
      expect(noHoverBlock?.[1]).toContain("text-decoration: underline");
    });
  });
});

describe("the Discovery Timeline", () => {
  const soon = (minutes: number): string => new Date(Date.now() + minutes * 60_000).toISOString();
  const twoMetre = connection({ id: "c-2m", kind: "repeater", plannedFrequencyHz: 146_940_000, band: "2m", mode: "fm" });

  it("puts the first net you can open at the top, with no hero, pitch or count strip above it", async () => {
    mockGet.mockResolvedValue(resp({ activeNow: [net({ occurrenceId: "occ-live", title: "Live Net" })] }));
    renderDiscovery();

    const headings = await screen.findAllByRole("heading", { level: 2 });
    expect(headings[0]).toHaveTextContent(/^On the air · 1/);
    expect(screen.queryByText("Run a net, or check in from anywhere.")).toBeNull();
    expect(screen.queryByText(/live now/i)).toBeNull();
    // A Panel is a named region; the timeline's sections are unnamed on purpose.
    expect(screen.queryAllByRole("region")).toEqual([]);
  });

  it("treats a filter set back to blank as no filter: live nets stay and nothing is echoed", async () => {
    document.title = "before";
    mockGet.mockResolvedValue(resp({ activeNow: [net({ occurrenceId: "occ-live", title: "Live Net" })] }));
    renderDiscovery(["/?band=&q="]);

    expect(await screen.findByRole("link", { name: /^Live Net\b/ })).toBeInTheDocument();
    expect(screen.getAllByRole("heading", { level: 2 })[0]).toHaveTextContent(/^On the air · 1 nets$/);
    expect(document.title).toBe("before");
  });

  it("lights the star of every live net the viewer has favorited, not only the first", async () => {
    stubAccountFetch({ account: signedInAccount, favoritedIds: ["def-7"] });
    mockGet.mockResolvedValue(
      resp({
        activeNow: [
          net({ id: "def-1", occurrenceId: "occ-1", title: "First Live Net" }),
          net({ id: "def-7", occurrenceId: "occ-7", title: "Second Live Net" }),
        ],
      }),
    );
    renderDiscovery();

    expect(await screen.findByRole("button", { name: "Favorite Second Live Net", pressed: true })).toBeInTheDocument();
  });

  it("renders every live net the server served, even one the browser would judge outside the filter", async () => {
    // The server filters live nets; its answer is final, so the page never
    // second-guesses it with a predicate of its own.
    mockGet.mockResolvedValue(
      resp({
        activeNow: [
          net({ id: "def-2m", occurrenceId: "occ-2m", title: "Two Metre Net", connections: [twoMetre] }),
          net({ id: "def-20m", occurrenceId: "occ-20m", title: "Twenty Metre Net" }),
        ],
      }),
    );
    renderDiscovery(["/?band=2m"]);

    expect(await screen.findByRole("link", { name: /^Two Metre Net\b/ })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /^Twenty Metre Net\b/ })).toBeInTheDocument();
  });

  it("echoes the active filters in the breadcrumb and the document title", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery(["/?band=2m&mode=fm"]);

    const crumbs = await screen.findByRole("navigation", { name: "Breadcrumb" });
    await waitFor(() => expect(within(crumbs).getByText("2m · fm")).toHaveAttribute("aria-current", "page"));
    expect(document.title).toBe("2m · fm nets — NetRoll");
  });

  it("orders the rows inside a section by the chosen sort", async () => {
    mockGet.mockResolvedValue(
      resp({
        upcoming: [
          net({ id: "def-z", occurrenceId: "occ-z", title: "Zulu Net", scheduledStartAt: soon(20) }),
          net({ id: "def-a", occurrenceId: "occ-a", title: "Alpha Net", scheduledStartAt: soon(40) }),
        ],
      }),
    );
    renderDiscovery(["/?sort=name"]);

    const grid = await screen.findByRole("grid", { name: /^Next hour/ });
    expect(within(grid).getAllByRole("link").map((link) => link.textContent)).toEqual([
      expect.stringMatching(/^Alpha Net\b/),
      expect.stringMatching(/^Zulu Net\b/),
    ]);
  });

  it("opens a live net's session straight from its title", async () => {
    mockGet.mockResolvedValue(resp({ activeNow: [net({ occurrenceId: "occ-live", title: "Live Net" })] }));
    renderDiscovery();

    expect(await screen.findByRole("link", { name: /^Live Net\b/ })).toHaveAttribute("href", "/live/occ-live");
  });
});

describe("the Discovery Timeline's cut collections", () => {
  it("says a collection the server cut was cut, at the section it affects", async () => {
    mockGet.mockResolvedValue(
      resp({ applied: { sort: "time", truncated: ["activeNow", "upcoming"] } as AppliedDiscoveryQuery }),
    );
    renderDiscovery();

    const onAir = (await screen.findByRole("heading", { name: /^On the air/ })).closest("section") as HTMLElement;
    const week = screen.getByRole("heading", { name: /^This week/ }).closest("section") as HTMLElement;
    expect(within(onAir).getByText(/More nets live than shown/)).toBeInTheDocument();
    expect(within(week).getByText(/More nets this week than shown/)).toBeInTheDocument();
  });

  it("makes no cut statement for an absent, malformed or unrecognised truncation value", async () => {
    for (const truncated of [undefined, "activeNow", ["somethingElse"]]) {
      mockGet.mockResolvedValue(resp({ applied: { sort: "time", truncated } as unknown as AppliedDiscoveryQuery }));
      cleanupAndRerender();
      await screen.findByRole("heading", { name: /^On the air/ });
      expect(screen.queryByText(/than shown/)).toBeNull();
    }
  });
});

describe("the Discovery filter bar on the page", () => {
  it("clears every filter but keeps the chosen sort, and asks for the cleared list", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery(["/?band=2m&state=CT&sort=name"]);

    await userEvent.click(await screen.findByRole("button", { name: "Clear filters" }));

    await waitFor(() => expect(mockGet).toHaveBeenLastCalledWith({ sort: "name" }));
    expect(screen.queryByRole("button", { name: "Clear filters" })).toBeNull();
  });
});

describe("Discovery's slash shortcut and keycap legend", () => {
  afterEach(() => window.localStorage.clear());

  it("focuses Search on / from anywhere outside a field, Shift included, and keeps the key from the browser", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });

    const unshifted = new KeyboardEvent("keydown", { key: "/", bubbles: true, cancelable: true });
    document.body.dispatchEvent(unshifted);
    expect(screen.getByLabelText("Search")).toHaveFocus();
    expect(unshifted.defaultPrevented).toBe(true);

    (document.activeElement as HTMLElement).blur();
    fireEvent.keyDown(document.body, { key: "/", shiftKey: true });
    expect(screen.getByLabelText("Search")).toHaveFocus();
  });

  it("leaves / alone with Ctrl held or while typing in a field", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });

    fireEvent.keyDown(document.body, { key: "/", ctrlKey: true });
    expect(screen.getByLabelText("Search")).not.toHaveFocus();

    const state = screen.getByLabelText("State");
    state.focus();
    fireEvent.keyDown(state, { key: "/" });
    expect(state).toHaveFocus();
  });

  it("turns / off from the legend's Keyboard shortcuts box, hiding only the / keycap", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });

    const legend = screen.getByRole("group", { name: "Keys" });
    expect(within(legend).getByText("/")).toBeInTheDocument();
    await userEvent.click(within(legend).getByRole("checkbox", { name: "Keyboard shortcuts" }));

    expect(within(legend).queryByText("/")).toBeNull();
    expect(within(legend).getByRole("checkbox", { name: "Keyboard shortcuts" })).not.toBeChecked();
    fireEvent.keyDown(document.body, { key: "/" });
    expect(screen.getByLabelText("Search")).not.toHaveFocus();
  });

  it("leaves / to the browser while text is selected", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    const heading = await screen.findByRole("heading", { name: /^On the air/ });

    window.getSelection()?.selectAllChildren(heading);
    const slash = new KeyboardEvent("keydown", { key: "/", bubbles: true, cancelable: true });
    document.body.dispatchEvent(slash);
    window.getSelection()?.removeAllRanges();

    expect(screen.getByLabelText("Search")).not.toHaveFocus();
    expect(slash.defaultPrevented).toBe(false);
  });

  it("keeps the Keyboard shortcuts box reachable on a phone, where the keycaps are hidden", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 375 });
    try {
      mockGet.mockResolvedValue(resp({}));
      renderDiscovery();
      await screen.findByRole("heading", { name: /^On the air/ });

      const legend = screen.getByRole("group", { name: "Keys" });
      expect(within(legend).queryByText("/")).toBeNull();
      await userEvent.click(within(legend).getByRole("checkbox", { name: "Keyboard shortcuts" }));
      fireEvent.keyDown(document.body, { key: "/" });
      expect(screen.getByLabelText("Search")).not.toHaveFocus();
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1024 });
    }
  });

  it("lists f only for a signed-in viewer, whose star it toggles", async () => {
    stubAccountFetch({ account: null });
    mockGet.mockResolvedValue(resp({}));
    const signedOut = renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });
    expect(within(screen.getByRole("group", { name: "Keys" })).queryByText("f")).toBeNull();
    signedOut.router.dispose();
    cleanup();

    stubAccountFetch({ account: signedInAccount });
    renderDiscovery();
    await waitFor(() => expect(within(screen.getByRole("group", { name: "Keys" })).getByText("f")).toBeInTheDocument());
  });

  it("exposes the legend's keys to assistive technology, not only its words", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });

    const slashCap = within(screen.getByRole("group", { name: "Keys" })).getByText("/");
    expect(isInaccessible(slashCap)).toBe(false);
  });
});

describe("Discovery freshness and announcements", () => {
  afterEach(() => vi.useRealTimers());

  const totals = (): unknown[] =>
    announced.mock.calls.map((call) => call[0]).filter((text) => /nets:|^No nets match/.test(String(text)));

  it("announces the new totals once a filter change settles, and never on the first load", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });
    expect(totals()).toEqual([]);

    await userEvent.selectOptions(screen.getByLabelText("Band"), "2m");
    await waitFor(() => expect(totals()).toEqual(["No nets match 2m"]));
  });

  it("refreshes when the tab regains focus, keeping the rows on screen and announcing nothing", async () => {
    mockGet.mockResolvedValue(resp({ activeNow: [net({ occurrenceId: "occ-a", title: "First Net" })] }));
    renderDiscovery();
    await screen.findByRole("link", { name: /^First Net\b/ });

    let finish: (r: DiscoveryResponse) => void = () => {};
    mockGet.mockReturnValueOnce(new Promise((resolve) => (finish = resolve)));
    fireEvent.focus(window);
    expect(mockGet).toHaveBeenCalledTimes(2);
    // The stale rows stay up while the refetch is in flight.
    expect(screen.getByRole("link", { name: /^First Net\b/ })).toBeInTheDocument();

    // Two nets where there was one, so the totals sentence changes and an
    // announcement would have something new to say.
    await act(async () =>
      finish(
        resp({
          activeNow: [
            net({ occurrenceId: "occ-b", title: "Second Net" }),
            net({ id: "def-2", occurrenceId: "occ-c", title: "Third Net" }),
          ],
        }),
      ),
    );
    expect(await screen.findByRole("link", { name: /^Second Net\b/ })).toBeInTheDocument();
    expect(totals()).toEqual([]);
  });

  it("moves a net into Next hour as the clock passes, but never while the reader's focus is in the results", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    vi.setSystemTime(new Date(2026, 9, 12, 12, 0)); // local noon: +70 min stays today
    const start = new Date(2026, 9, 12, 13, 10).toISOString();
    mockGet.mockResolvedValue(resp({ upcoming: [net({ occurrenceId: "occ-t", title: "Ticking Net", scheduledStartAt: start })] }));
    renderDiscovery();

    const link = await screen.findByRole("link", { name: /^Ticking Net\b/ });
    expect(screen.getByRole("grid", { name: /^Later today/ })).toContainElement(link);

    link.focus();
    act(() => vi.advanceTimersByTime(11 * 60_000));
    expect(screen.getByRole("grid", { name: /^Later today/ })).toContainElement(screen.getByRole("link", { name: /^Ticking Net\b/ }));

    act(() => (document.activeElement as HTMLElement).blur());
    await waitFor(() =>
      expect(screen.getByRole("grid", { name: /^Next hour/ })).toContainElement(
        screen.getByRole("link", { name: /^Ticking Net\b/ }),
      ),
    );
  });
});

describe("Discovery freshness: refetches, ordering and focus", () => {
  afterEach(() => {
    vi.useRealTimers();
    Reflect.deleteProperty(document, "visibilityState");
  });

  const totals = (): unknown[] =>
    announced.mock.calls.map((call) => call[0]).filter((text) => /nets:|^No nets match/.test(String(text)));
  const results = (): HTMLElement => document.getElementById("discovery-results") as HTMLElement;
  const railText = (link: HTMLElement): string | null => {
    const railId = (link.getAttribute("aria-labelledby") ?? "").split(" ")[1];
    return document.getElementById(railId)?.textContent ?? null;
  };
  const setVisibility = (value: DocumentVisibilityState): void => {
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => value });
  };
  const deferred = (): { promise: Promise<DiscoveryResponse>; finish: (r: DiscoveryResponse) => void; fail: (e: unknown) => void } => {
    let finish: (r: DiscoveryResponse) => void = () => {};
    let fail: (e: unknown) => void = () => {};
    const promise = new Promise<DiscoveryResponse>((resolve, reject) => {
      finish = resolve;
      fail = reject;
    });
    return { promise, finish, fail };
  };
  const tickingNet = (): DiscoveryResponse => {
    const start = new Date(2026, 9, 12, 13, 10).toISOString();
    return resp({ upcoming: [net({ occurrenceId: "occ-t", title: "Ticking Net", scheduledStartAt: start })] });
  };

  it("refreshes when the tab becomes visible again, and never while it is hidden", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });
    expect(mockGet).toHaveBeenCalledTimes(1);

    setVisibility("hidden");
    fireEvent(document, new Event("visibilitychange"));
    expect(mockGet).toHaveBeenCalledTimes(1);

    setVisibility("visible");
    fireEvent(document, new Event("visibilitychange"));
    expect(mockGet).toHaveBeenCalledTimes(2);
  });

  it("marks the results busy while a refresh is in flight, and not once it settles", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });
    expect(results()).not.toHaveAttribute("aria-busy", "true");

    const refresh = deferred();
    mockGet.mockReturnValueOnce(refresh.promise);
    fireEvent.focus(window);
    expect(results()).toHaveAttribute("aria-busy", "true");

    await act(async () => refresh.finish(resp({})));
    expect(results()).not.toHaveAttribute("aria-busy", "true");
  });

  it("keeps the newest answer when a slower focus refresh lands after a filter change", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });

    const refresh = deferred();
    mockGet.mockReturnValueOnce(refresh.promise);
    fireEvent.focus(window);
    mockGet.mockResolvedValueOnce(resp({ upcoming: [net({ occurrenceId: "occ-f", title: "Filtered Net" })] }));
    await userEvent.selectOptions(screen.getByLabelText("Band"), "2m");
    await screen.findByRole("link", { name: /^Filtered Net\b/ });

    await act(async () => refresh.finish(resp({ upcoming: [net({ occurrenceId: "occ-s", title: "Stale Net" })] })));
    expect(screen.queryByRole("link", { name: /^Stale Net\b/ })).toBeNull();
    expect(screen.getByRole("link", { name: /^Filtered Net\b/ })).toBeInTheDocument();
  });

  it("announces once, for the newest filter, when an older filter's answer lands first", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });

    const older = deferred();
    mockGet.mockReturnValueOnce(older.promise);
    await userEvent.selectOptions(screen.getByLabelText("Band"), "2m");
    await waitFor(() => expect(mockGet).toHaveBeenCalledTimes(2));
    const newer = deferred();
    mockGet.mockReturnValueOnce(newer.promise);
    await userEvent.selectOptions(screen.getByLabelText("Band"), "6m");
    await waitFor(() => expect(mockGet).toHaveBeenCalledTimes(3));

    await act(async () => older.finish(resp({ upcoming: [net({ occurrenceId: "occ-o", title: "Older Net" })] })));
    expect(totals()).toHaveLength(0);
    expect(screen.queryByRole("link", { name: /^Older Net\b/ })).toBeNull();

    await act(async () => newer.finish(resp({})));
    expect(totals()).toHaveLength(1);
  });

  it("does not announce a focus refresh that follows a failed filter change", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });

    mockGet.mockRejectedValueOnce(new Error("offline"));
    await userEvent.selectOptions(screen.getByLabelText("Band"), "2m");
    await screen.findByRole("alert");

    mockGet.mockResolvedValueOnce(resp({ upcoming: [net({ occurrenceId: "occ-r", title: "Recovered Net" })] }));
    fireEvent.focus(window);
    await screen.findByRole("link", { name: /^Recovered Net\b/ });
    expect(totals()).toEqual([]);
  });

  it("keeps relative times ticking while focus holds a row in its window", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    vi.setSystemTime(new Date(2026, 9, 12, 12, 0));
    mockGet.mockResolvedValue(tickingNet());
    renderDiscovery();

    const link = await screen.findByRole("link", { name: /^Ticking Net\b/ });
    const before = railText(link);
    link.focus();
    act(() => vi.advanceTimersByTime(60_000));
    expect(railText(screen.getByRole("link", { name: /^Ticking Net\b/ }))).not.toBe(before);
  });

  it("reads the clock afresh when a refresh lands, so a woken tab is not a minute behind", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    vi.setSystemTime(new Date(2026, 9, 12, 12, 0));
    mockGet.mockResolvedValue(tickingNet());
    renderDiscovery();
    const before = railText(await screen.findByRole("link", { name: /^Ticking Net\b/ }));

    // A suspended tab: the wall clock moved, the interval never fired.
    vi.setSystemTime(new Date(2026, 9, 12, 12, 5));
    await act(async () => {
      fireEvent.focus(window);
    });
    await waitFor(() => expect(railText(screen.getByRole("link", { name: /^Ticking Net\b/ }))).not.toBe(before));
  });

  it("does not re-bucket while the tab is away with focus still on a row", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    vi.setSystemTime(new Date(2026, 9, 12, 12, 0));
    mockGet.mockResolvedValue(tickingNet());
    renderDiscovery();

    const link = await screen.findByRole("link", { name: /^Ticking Net\b/ });
    link.focus();
    // Switching windows blurs the row with no related target, yet it stays the
    // document's active element.
    fireEvent.blur(link, { relatedTarget: null });
    expect(document.activeElement).toBe(link);
    act(() => vi.advanceTimersByTime(11 * 60_000));
    expect(screen.getByRole("grid", { name: /^Later today/ })).toContainElement(screen.getByRole("link", { name: /^Ticking Net\b/ }));
  });

  it("goes on re-bucketing after a failed refresh removes the focused row", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    vi.setSystemTime(new Date(2026, 9, 12, 12, 0));
    mockGet.mockResolvedValue(tickingNet());
    renderDiscovery();

    (await screen.findByRole("link", { name: /^Ticking Net\b/ })).focus();
    mockGet.mockRejectedValueOnce(new Error("offline"));
    await act(async () => {
      fireEvent.focus(window);
    });
    await screen.findByRole("alert");

    await act(async () => {
      fireEvent.focus(window);
    });
    await screen.findByRole("link", { name: /^Ticking Net\b/ });
    act(() => vi.advanceTimersByTime(11 * 60_000));
    expect(screen.getByRole("grid", { name: /^Next hour/ })).toContainElement(screen.getByRole("link", { name: /^Ticking Net\b/ }));
  });
});

describe("Discovery's filter column", () => {
  const setWidth = (width: number): void => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
  };
  afterEach(() => setWidth(1024));

  it("draws no Showing line, even when the server applied filters", async () => {
    mockGet.mockResolvedValue(resp({ applied: { band: "2m", sort: "time" } }));
    renderDiscovery(["/?band=2m"]);
    await screen.findByRole("heading", { name: /^On the air/ });
    expect(screen.queryByText("Showing")).toBeNull();
    expect(screen.queryByRole("list", { name: /server applied/i })).toBeNull();
  });

  it("puts the legend at the foot of the filter column on a wide screen, and beside the breadcrumb below that", async () => {
    mockGet.mockResolvedValue(resp({}));
    setWidth(1280);
    const wide = renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });
    expect(within(screen.getByRole("search", { name: "Filter nets" })).getByRole("group", { name: "Keys" })).toBeInTheDocument();
    expect(screen.getAllByRole("group", { name: "Keys" })).toHaveLength(1);
    wide.router.dispose();
    cleanup();

    setWidth(800);
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });
    expect(within(screen.getByRole("search", { name: "Filter nets" })).queryByRole("group", { name: "Keys" })).toBeNull();
    expect(screen.getByRole("group", { name: "Keys" })).toBeInTheDocument();
  });

  it("skips from the filters straight to the results' current cell", async () => {
    mockGet.mockResolvedValue(resp({ activeNow: [net({ occurrenceId: "occ-live", title: "Live Net" })] }));
    renderDiscovery();
    await screen.findByRole("link", { name: /^Live Net\b/ });

    await userEvent.click(screen.getByRole("link", { name: "Skip to results" }));
    expect(screen.getByRole("link", { name: /^Live Net\b/ })).toHaveFocus();
  });

  it("skips into the results even when there is no grid cell to land on", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery();
    await screen.findByRole("heading", { name: /^On the air/ });
    expect(screen.queryByRole("grid")).toBeNull();

    const skip = screen.getByRole("link", { name: "Skip to results" });
    await userEvent.click(skip);
    expect(skip).not.toHaveFocus();
    expect(document.getElementById("discovery-results")?.contains(document.activeElement)).toBe(true);
  });

  it("keeps the notices about the link inside the filter landmark", async () => {
    mockGet.mockResolvedValue(resp({}));
    renderDiscovery(["/?bnad=40m"]);
    await screen.findByRole("heading", { name: /^On the air/ });
    expect(within(screen.getByRole("search", { name: "Filter nets" })).getByTestId("ignored-params")).toBeInTheDocument();
  });
});
