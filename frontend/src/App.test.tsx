// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactElement } from "react";
import type { RouteObject } from "react-router";
import { RouterProvider, createMemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "./App";
import { expectNoAxeViolations } from "./test/axe";
import { resetAppConfigForTests } from "./features/appConfig/useAppConfig";
import { publishAccount } from "./features/auth/accountStore";
import type { Account } from "./features/auth/authApi";
import { VerifyPage } from "./features/auth/VerifyPage";
import { DiscoveryPage } from "./features/discovery/DiscoveryPage";
import { callsignSavedMessage } from "./features/profile/callsignSavedMessage";
import { ProfilePage } from "./features/profile/ProfilePage";
import { announce } from "./ui/a11y/LiveRegion";
import { CALLSIGN_BANNER_LABEL, CALLSIGN_BANNER_LONG, CALLSIGN_BANNER_SHORT } from "./ui/components/callsignBannerText";
import type { CallsignBannerForm } from "./ui/components/callsignBannerText";
import { NotFoundPage } from "./ui/NotFoundPage";
import { THEME_STORAGE_KEY } from "./ui/theme";
import { jsonResponse } from "./test/fetchStubs";

// Profile's history section is its own request; an empty page keeps it quiet.
vi.mock("./features/profile/checkInHistoryApi", () => ({
  fetchRecentCheckIns: vi.fn().mockResolvedValue({ items: [], nextCursor: null }),
}));

const ORIGINAL_WIDTH = window.innerWidth;

beforeEach(() => {
  localStorage.clear();
  document.documentElement.dataset.theme = "dark";
  announce("");
});

afterEach(() => {
  vi.unstubAllGlobals();
  window.innerWidth = ORIGINAL_WIDTH;
});

/** The shell as the router mounts it: the layout route with a stand-in page,
 * plus whatever pages a test adds beside it. */
function renderApp(
  path = "/",
  pages: RouteObject[] = [],
  index: ReactElement = <p data-testid="page">Discovery stand-in</p>,
) {
  const router = createMemoryRouter(
    [
      {
        path: "/",
        element: <App />,
        children: [
          { index: true, element: index },
          ...pages,
          { path: "*", element: <NotFoundPage /> },
        ],
      },
    ],
    { initialEntries: [path] },
  );
  return { ...render(<RouterProvider router={router} />), router };
}

describe("App shell", () => {
  it("exposes the theme toggle as the only interactive control", () => {
    renderApp();

    expect(screen.getAllByRole("button")).toHaveLength(1);
  });

  it("exposes the wordmark as the top-level document heading", () => {
    renderApp();

    // Assistive tech needs a real h1, not a styled <p> — assert role/level,
    // not the byline prose.
    const heading = screen.getByRole("heading", { level: 1 });
    expect(heading).toHaveAccessibleName(/netroll/i);
  });

  it("sets the brand logomark beside the wordmark", () => {
    renderApp();

    const heading = screen.getByRole("heading", { level: 1 });
    // The mark lives inside the heading so the two travel together, and stays
    // decorative — the heading text is the accessible name.
    expect(heading).toContainElement(screen.getByTestId("logomark"));
    expect(heading).toHaveAccessibleName(/^netroll/i);
  });

  it("takes the wordmark back to the discovery root", () => {
    renderApp();

    // Discovery is the app root; the wordmark is the way back to it
    // from any surface, since only sessions carry a breadcrumb.
    expect(screen.getByRole("link", { name: /netroll/i })).toHaveAttribute(
      "href",
      "/",
    );
  });

  it("aligns header and footer chrome to the same measure as page content", () => {
    renderApp();

    // Full-bleed bars, content-width interiors: chrome that ran edge-to-edge
    // would leave the wordmark floating away from the content below it.
    for (const landmark of ["banner", "contentinfo"] as const) {
      const inner = screen.getByRole(landmark).firstElementChild;
      expect(inner).toHaveStyle({ maxWidth: "1200px" });
    }
  });

  it("offers no support link when no Ko-fi username is configured", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        new Response(
          JSON.stringify({
            plausibleDomain: null,
            plausibleScriptHost: null,
            kofiUsername: null,
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        ),
      ),
    );
    resetAppConfigForTests();

    renderApp();
    await screen.findByRole("link", { name: /report abuse/i });

    // Default posture: nothing asks a visitor for money.
    expect(
      screen.queryByRole("link", { name: /support/i }),
    ).not.toBeInTheDocument();
  });

  it("links to Ko-fi from the footer once a username is configured", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockImplementation((url: string) =>
        Promise.resolve(
          new Response(
            JSON.stringify(
              url === "/api/app-config"
                ? {
                    plausibleDomain: null,
                    plausibleScriptHost: null,
                    kofiUsername: "n1cck",
                  }
                : { type: "/errors/unauthenticated", status: 401 },
            ),
            {
              status: url === "/api/app-config" ? 200 : 401,
              headers: { "content-type": "application/json" },
            },
          ),
        ),
      ),
    );
    resetAppConfigForTests();

    renderApp();

    const support = await screen.findByRole("link", { name: /support/i });
    // A plain link to the operator's own page: no third-party script, no
    // iframe, nothing that can track the visitor.
    expect(support).toHaveAttribute("href", "https://ko-fi.com/n1cck");
    expect(support).toHaveAttribute("rel", expect.stringContaining("noopener"));
    expect(support.closest("footer")).not.toBeNull();
  });

  it("links to the documentation from the footer", () => {
    renderApp();

    const docs = within(screen.getByRole("contentinfo")).getByRole("link", { name: /docs/i });
    // The docs are served by the backend out of the SPA bundle dir
    // (/app/static/docs), NOT by a client route — so this must stay a plain
    // href that leaves the SPA. A React Router navigation would hit the
    // catch-all and render the app's not-found page instead.
    expect(docs).toHaveAttribute("href", "/docs/");
    expect(docs.closest("footer")).not.toBeNull();
  });

  it("keeps the docs link available without an account", () => {
    // Documentation is auth-independent: a visitor evaluating NetRoll, or an
    // operator locked out mid-net, both need it. It must not sit behind the
    // signed-in chrome the way My Nets and Profile do.
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(new Promise(() => {})));

    renderApp();

    expect(
      within(screen.getByRole("contentinfo")).getByRole("link", { name: /docs/i }),
    ).toBeInTheDocument();
  });

  it("has no WCAG 2.1 AA violations in the app shell", async () => {
    const { container } = renderApp();

    await expectNoAxeViolations(container);
  });

  it("switches and persists the theme from within the shell", async () => {
    const user = userEvent.setup();
    renderApp();

    await user.click(screen.getByRole("button"));

    expect(document.documentElement.dataset.theme).toBe("light");
    expect(localStorage.getItem(THEME_STORAGE_KEY)).toBe("light");
  });

  it("offers neither sign-in nor an account while the session check is pending", () => {
    // A pending /api/accounts/me must not flash "Sign in" at an
    // already-authenticated user.
    vi.stubGlobal(
      "fetch",
      vi.fn().mockReturnValue(new Promise(() => {})),
    );

    renderApp();

    // The persistent public "Report abuse" footer link is auth-independent, so
    // scope this to the auth-area sign-in link that must not flash while pending.
    expect(
      screen.queryByRole("link", { name: /sign in/i }),
    ).not.toBeInTheDocument();
  });

  it("keeps the session visible and reports the failure when sign-out fails", async () => {
    const user = userEvent.setup();
    const account = {
      id: "1",
      email: "op@example.com",
      emailVerifiedAt: "2026-07-15T00:00:00Z",
    };
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(JSON.stringify(account), { status: 200 }),
      )
      .mockRejectedValueOnce(new TypeError("network down"));
    vi.stubGlobal("fetch", fetchMock);

    renderApp();
    expect(await screen.findByText(account.email)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /sign out/i }));

    // The server session was never revoked and the cookie is still live —
    // pretending to be signed out would be a lie the next reload exposes.
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(screen.getByText(account.email)).toBeInTheDocument();
  });

  it("offers sign-in when no session exists", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        new Response(
          JSON.stringify({ type: "/errors/unauthenticated", status: 401 }),
          { status: 401 },
        ),
      ),
    );

    renderApp();

    const signIn = await screen.findByRole("link", { name: /sign in/i });
    expect(signIn).toHaveAttribute("href", "/sign-in");
  });

  it("links the signed-in header to the profile page", async () => {
    const account = {
      id: "1",
      email: "op@example.com",
      emailVerifiedAt: "2026-07-15T00:00:00Z",
    };
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(
          new Response(JSON.stringify(account), { status: 200 }),
        ),
    );

    renderApp();

    const profileLink = await screen.findByRole("link", { name: /profile/i });
    expect(profileLink).toHaveAttribute("href", "/profile");
  });

  it("links the signed-in header to My Nets", async () => {
    const account = {
      id: "1",
      email: "op@example.com",
      emailVerifiedAt: "2026-07-15T00:00:00Z",
    };
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(
          new Response(JSON.stringify(account), { status: 200 }),
        ),
    );

    renderApp();

    const myNetsLink = await screen.findByRole("link", { name: /my nets/i });
    expect(myNetsLink).toHaveAttribute("href", "/my-nets");
  });

  it("offers the admin entry to an admin account", async () => {
    // The dashboard is unreachable without a way in, and `isAdmin` from /me is
    // the only signal the shell has.
    const account = {
      id: "1",
      email: "admin@example.com",
      emailVerifiedAt: "2026-07-15T00:00:00Z",
      isAdmin: true,
    };
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(
          new Response(JSON.stringify(account), { status: 200 }),
        ),
    );

    renderApp();

    const adminLink = await screen.findByRole("link", { name: /^admin$/i });
    expect(adminLink).toHaveAttribute("href", "/admin");
  });

  it("hides the admin entry from a signed-in non-admin", async () => {
    // Advertising a surface the server would 403 is a dead end, not a hint.
    const account = {
      id: "1",
      email: "op@example.com",
      emailVerifiedAt: "2026-07-15T00:00:00Z",
      isAdmin: false,
    };
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(
          new Response(JSON.stringify(account), { status: 200 }),
        ),
    );

    renderApp();

    await screen.findByRole("link", { name: /my nets/i });
    expect(
      screen.queryByRole("link", { name: /^admin$/i }),
    ).not.toBeInTheDocument();
  });

  it("shows no admin entry when signed out", async () => {
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(
          new Response(
            JSON.stringify({ type: "/errors/unauthenticated", status: 401 }),
            { status: 401 },
          ),
        ),
    );

    renderApp();

    await screen.findByRole("link", { name: /sign in/i });
    expect(
      screen.queryByRole("link", { name: /^admin$/i }),
    ).not.toBeInTheDocument();
  });

  it("shows no My Nets link when signed out", async () => {
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(
          new Response(
            JSON.stringify({ type: "/errors/unauthenticated", status: 401 }),
            { status: 401 },
          ),
        ),
    );

    renderApp();

    // Once the session check resolves signed-out, the Sign in link appears and
    // My Nets does not.
    await screen.findByRole("link", { name: /sign in/i });
    expect(screen.queryByRole("link", { name: /my nets/i })).not.toBeInTheDocument();
  });

  it("shows the callsign beside the email once one is set", async () => {
    const account = {
      id: "1",
      email: "op@example.com",
      emailVerifiedAt: "2026-07-15T00:00:00Z",
      callsign: "W1AW",
    };
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValueOnce(
          new Response(JSON.stringify(account), { status: 200 }),
        ),
    );

    renderApp();

    expect(await screen.findByText("W1AW")).toBeInTheDocument();
  });

  it("shows the signed-in account from /api/accounts/me and signs out", async () => {
    const user = userEvent.setup();
    const account = {
      id: "1",
      email: "op@example.com",
      emailVerifiedAt: "2026-07-15T00:00:00Z",
    };
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(JSON.stringify(account), { status: 200 }),
      )
      .mockResolvedValueOnce(new Response(null, { status: 204 }));
    vi.stubGlobal("fetch", fetchMock);

    renderApp();

    expect(await screen.findByText(account.email)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /sign out/i }));

    // Revocation goes to the API and the shell returns to signed-out.
    const [url, init] = fetchMock.mock.calls[1] as [string, RequestInit];
    expect(url).toBe("/api/sessions/current");
    expect(init.method).toBe("DELETE");
    const signIn = await screen.findByRole("link", { name: /sign in/i });
    expect(signIn).toHaveAttribute("href", "/sign-in");
    expect(screen.queryByText(account.email)).not.toBeInTheDocument();
  });
});

function accountBody(overrides: Partial<Account> = {}): Account {
  return {
    id: "1",
    email: "op@example.com",
    emailVerifiedAt: "2026-07-15T00:00:00Z",
    consentRequired: false,
    requiredTermsVersion: "2026-07-15",
    callsign: null,
    displayName: null,
    location: null,
    grid: null,
    avatarUrl: null,
    gravatarUrl: "https://gravatar.com/avatar/abc",
    qrzCredentialsSet: false,
    isAdmin: false,
    ...overrides,
  };
}

type MeAnswer = Account | 401 | "fail" | "pending";
type Extra = Record<string, (init?: RequestInit) => Response | Promise<Response>>;

/** Answers the shell's and the pages' requests by method and path. */
function stubApi(me: MeAnswer, extra: Extra = {}) {
  const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input.toString();
    const key = `${init?.method ?? "GET"} ${url}`;
    const handler = extra[key];
    if (handler !== undefined) {
      return Promise.resolve(handler(init));
    }
    if (key === "GET /api/accounts/me") {
      if (me === "pending") {
        return new Promise<Response>(() => {});
      }
      if (me === 401) {
        return Promise.resolve(jsonResponse(401, { type: "/errors/unauthenticated", status: 401 }));
      }
      if (me === "fail") {
        return Promise.resolve(jsonResponse(500, { type: "/errors/internal", status: 500 }));
      }
      return Promise.resolve(jsonResponse(200, me));
    }
    if (key === "GET /api/app-config") {
      return Promise.resolve(
        jsonResponse(200, { plausibleDomain: null, plausibleScriptHost: null, kofiUsername: null }),
      );
    }
    return Promise.resolve(jsonResponse(404, { type: "/errors/not-found", status: 404 }));
  });
  vi.stubGlobal("fetch", fetchMock);
  resetAppConfigForTests();
  return fetchMock;
}

const meReads = (fetchMock: ReturnType<typeof stubApi>): number =>
  fetchMock.mock.calls.filter(
    ([input, init]) => String(input) === "/api/accounts/me" && (init?.method ?? "GET") === "GET",
  ).length;

const banner = (): HTMLElement | null => screen.queryByRole("region", { name: CALLSIGN_BANNER_LABEL });

/** Waits for the banner, failing on an assertion when it never comes. */
async function bannerShown(): Promise<HTMLElement> {
  await waitFor(() => expect(banner()).not.toBeNull());
  return banner() as HTMLElement;
}

const header = (): HTMLElement => screen.getByRole("banner");
const shellMain = (): HTMLElement => document.querySelector("main") as HTMLElement;
const sentence = (form: CallsignBannerForm): string => form.lead + form.link + form.tail;
const pageStandIn = (id: string): RouteObject["element"] => <p data-testid="page">{id}</p>;

const profileRoute: RouteObject = { path: "profile", element: <ProfilePage /> };
const signInStandIn: RouteObject = { path: "sign-in", element: <p data-testid="sign-in-page">sign in</p> };

describe("App shell · callsign banner", () => {
  it.each([
    ["Discovery", "/", "page"],
    ["Profile", "/profile", "page"],
    ["a live session", "/net-sessions/abc", "page"],
    ["the not-found page", "/no-such-page", "not-found"],
  ])("puts the banner first in the shell's main, before the page, on %s", async (_name, path, kind) => {
    stubApi(accountBody());
    renderApp(path, [
      { path: "profile", element: pageStandIn("profile") },
      { path: "net-sessions/:id", element: pageStandIn("session") },
    ]);

    const region = await bannerShown();
    const main = shellMain();
    expect(main.firstElementChild).toBe(region);
    // The not-found page is found by its place (the one top-level heading the
    // routed page puts in the shell's main), never by its wording.
    const page = kind === "page" ? screen.getByTestId("page") : within(main).getByRole("heading", { level: 1 });
    expect(main).toContainElement(page);
    expect(region.compareDocumentPosition(page) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("shows no banner while the session check is pending", async () => {
    stubApi("pending");
    renderApp();

    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(banner()).toBeNull();
  });

  it("shows no banner when signed out", async () => {
    stubApi(401);
    renderApp();

    await within(header()).findByRole("link", { name: /sign in/i });
    expect(banner()).toBeNull();
  });

  it("shows no banner when the session check fails", async () => {
    stubApi("fail");
    renderApp();

    await within(header()).findByRole("link", { name: /sign in/i });
    expect(banner()).toBeNull();
  });

  it("shows no banner for an account with a callsign", async () => {
    stubApi(accountBody({ callsign: "W1AW" }));
    renderApp();

    await within(header()).findByText("W1AW");
    expect(banner()).toBeNull();
  });

  it.each([
    ["/", "/profile"],
    ["/net-sessions/abc", "/profile"],
  ])("links the banner to Profile from %s", async (path, href) => {
    stubApi(accountBody());
    renderApp(path, [{ path: "net-sessions/:id", element: pageStandIn("session") }]);

    expect(within(await bannerShown()).getByRole("link")).toHaveAttribute("href", href);
  });

  it("on Profile, links to the callsign field and focuses it on every activation", async () => {
    const user = userEvent.setup();
    stubApi(accountBody());
    renderApp("/profile", [profileRoute]);
    const field = await screen.findByRole("textbox", { name: "Callsign" });
    const link = within(await bannerShown()).getByRole("link");

    expect(link).toHaveAttribute("href", "/profile#callsign");
    expect(field).toHaveAttribute("id", "callsign");

    await user.click(link);
    expect(document.activeElement).toBe(field);

    within(header()).getByRole("button", { name: /sign out/i }).focus();
    expect(document.activeElement).not.toBe(field);

    await user.click(link);
    expect(document.activeElement).toBe(field);
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(document.activeElement).toBe(field);
  });

  it.each([
    ["long", 1280, CALLSIGN_BANNER_LONG],
    ["short", 375, CALLSIGN_BANNER_SHORT],
  ])("passes axe with the banner shown in its %s form", async (_form, width, form) => {
    window.innerWidth = width;
    stubApi(accountBody());
    const { container } = renderApp();

    expect((await bannerShown()).textContent).toContain(sentence(form));
    await expectNoAxeViolations(container);
  });

  it("passes axe on Profile with the banner shown", async () => {
    stubApi(accountBody());
    const { container } = renderApp("/profile", [profileRoute]);
    await screen.findByRole("textbox", { name: "Callsign" });
    await bannerShown();

    await expectNoAxeViolations(container);
  });
});

/** The header's links and buttons in DOM (and so tab) order. */
function headerControls(): HTMLElement[] {
  return [...header().querySelectorAll<HTMLElement>("a, button")];
}

/** The header's Docs link, a plain same-tab href in whatever state it is read. */
function docsInHeader(): HTMLElement {
  const docs = within(header()).getByRole("link", { name: /^docs$/i });
  expect(docs).toHaveAttribute("href", "/docs/");
  expect(docs).not.toHaveAttribute("target");
  return docs;
}

const before = (first: HTMLElement, second: HTMLElement): boolean =>
  headerControls().indexOf(first) < headerControls().indexOf(second);

describe("App shell · Docs in the header", () => {
  it("is a plain same-tab link to the docs", async () => {
    stubApi(401);
    renderApp();

    const docs = await within(header()).findByRole("link", { name: /^docs$/i });
    expect(docs).toHaveAttribute("href", "/docs/");
    expect(docs).not.toHaveAttribute("target");
  });

  it("sits after Profile and before Sign out when signed in", async () => {
    stubApi(accountBody({ callsign: "W1AW" }));
    renderApp();
    const profile = await within(header()).findByRole("link", { name: /^profile$/i });

    const docs = docsInHeader();
    expect(docs.getAttribute("style")).toBe(profile.getAttribute("style"));
    expect(before(profile, docs)).toBe(true);
    expect(before(docs, within(header()).getByRole("button", { name: /sign out/i }))).toBe(true);
  });

  it("sits after Admin and before Sign out for an admin", async () => {
    stubApi(accountBody({ callsign: "W1AW", isAdmin: true }));
    renderApp();
    const admin = await within(header()).findByRole("link", { name: /^admin$/i });

    const docs = docsInHeader();
    expect(before(admin, docs)).toBe(true);
    expect(before(docs, within(header()).getByRole("button", { name: /sign out/i }))).toBe(true);
  });

  it("sits before Sign in when signed out", async () => {
    stubApi(401);
    renderApp();
    const signIn = await within(header()).findByRole("link", { name: /sign in/i });

    expect(before(docsInHeader(), signIn)).toBe(true);
  });

  it("is shown while the session check is pending", () => {
    stubApi("pending");
    renderApp();

    expect(docsInHeader()).toHaveAttribute("href", "/docs/");
  });

  it.each([
    ["signed in", accountBody({ callsign: "W1AW" })],
    ["signed out", 401],
  ] as const)("leaves the SPA rather than routing, %s", async (_state, me) => {
    const user = userEvent.setup();
    stubApi(me as MeAnswer);
    const { router } = renderApp();
    await within(header()).findByRole(me === 401 ? "link" : "button", { name: /sign (in|out)/i });
    const locationBefore = router.state.location;

    await user.click(docsInHeader());

    expect(router.state.location).toBe(locationBefore);
    expect(screen.getByTestId("page")).toBeInTheDocument();
  });

  it("leaves the footer its own Docs link", async () => {
    stubApi(accountBody({ callsign: "W1AW" }));
    renderApp();
    await within(header()).findByRole("link", { name: /^profile$/i });

    const footerDocs = within(screen.getByRole("contentinfo")).getByRole("link", { name: /^docs$/i });
    expect(footerDocs).toHaveAttribute("href", "/docs/");
    expect(footerDocs).not.toBe(docsInHeader());
  });
});

describe("App shell · one account across the shell and its pages", () => {
  it("drops the banner and shows the header's callsign when Profile saves one, with no reload", async () => {
    const user = userEvent.setup();
    const fetchMock = stubApi(accountBody(), {
      "PUT /api/accounts/me/callsign": () => jsonResponse(200, accountBody({ callsign: "W1AW" })),
    });
    const { router } = renderApp("/profile", [profileRoute]);
    const field = await screen.findByRole("textbox", { name: "Callsign" });
    await bannerShown();
    const readsBeforeSave = meReads(fetchMock);
    const headerNode = header();
    const locationBeforeSave = router.state.location;

    // Every DOM state after the save must agree: the banner and the saved
    // callsign never show together, and the callsign never shows in one place
    // without the other.
    const disagreements: string[] = [];
    const observer = new MutationObserver(() => {
      const bannerUp = banner() !== null;
      const headerCallsign = within(header()).queryByText("W1AW") !== null;
      const profileCallsign =
        within(shellMain()).queryByRole("button", { name: /change callsign/i }) !== null;
      if (bannerUp && (headerCallsign || profileCallsign)) {
        disagreements.push("banner beside a saved callsign");
      }
      if (headerCallsign !== profileCallsign) {
        disagreements.push("the callsign in one place without the other");
      }
    });
    observer.observe(document.body, { subtree: true, childList: true, characterData: true });

    await user.type(field, "w1aw");
    await user.click(screen.getByRole("button", { name: /save callsign/i }));

    await within(header()).findByText("W1AW");
    observer.disconnect();
    expect(banner()).toBeNull();
    expect(disagreements).toEqual([]);
    expect(meReads(fetchMock)).toBe(readsBeforeSave);
    expect(router.state.location).toBe(locationBeforeSave);
    expect(header()).toBe(headerNode);
    // The only thing said is Profile's confirmation; the banner leaves silently.
    const spoken = [...document.querySelectorAll("[aria-live], [role=status], [role=alert]")]
      .map((region) => region.textContent ?? "")
      .filter((text) => text !== "");
    expect(spoken).toEqual([callsignSavedMessage("W1AW")]);
  });

  it("shows the signed-in header and the banner after sign-in, without remounting the shell", async () => {
    const user = userEvent.setup();
    const fetchMock = stubApi(401, {
      "POST /api/sessions": () => jsonResponse(201, accountBody()),
    });
    renderApp("/auth/verify?token=raw-token", [{ path: "auth/verify", element: <VerifyPage /> }]);
    await within(header()).findByRole("link", { name: /sign in/i });
    const headerNode = header();

    await user.click(within(shellMain()).getByRole("button", { name: /sign in/i }));

    await screen.findByTestId("page");
    expect(header()).toBe(headerNode);
    expect(within(header()).getByText("op@example.com")).toBeInTheDocument();
    expect(within(header()).getByRole("link", { name: /my nets/i })).toBeInTheDocument();
    expect(within(header()).getByRole("link", { name: /^profile$/i })).toBeInTheDocument();
    expect(within(header()).getByRole("button", { name: /sign out/i })).toBeInTheDocument();
    expect(within(header()).queryByRole("link", { name: /sign in/i })).toBeNull();
    await bannerShown();
    expect(meReads(fetchMock)).toBe(1);
  });

  it("shows the signed-in header after a sign-in that goes through the consent gate", async () => {
    const user = userEvent.setup();
    stubApi(401, {
      "POST /api/sessions": () => jsonResponse(201, accountBody({ consentRequired: true })),
    });
    renderApp("/auth/verify?token=raw-token", [
      { path: "auth/verify", element: <VerifyPage /> },
      { path: "consent", element: <p data-testid="consent-page">consent</p> },
    ]);
    await within(header()).findByRole("link", { name: /sign in/i });

    await user.click(within(shellMain()).getByRole("button", { name: /sign in/i }));

    await screen.findByTestId("consent-page");
    expect(within(header()).getByText("op@example.com")).toBeInTheDocument();
    expect(within(header()).queryByRole("link", { name: /sign in/i })).toBeNull();
  });

  it("reads signed out with no banner once Profile deletes the account", async () => {
    const user = userEvent.setup();
    stubApi(accountBody(), {
      "DELETE /api/accounts/me": () => new Response(null, { status: 204 }),
    });
    renderApp("/profile", [profileRoute, signInStandIn]);
    await bannerShown();
    const headerNode = header();

    await user.click(await screen.findByRole("button", { name: "Delete account" }));
    await user.click(screen.getByRole("button", { name: "Confirm deletion" }));

    await screen.findByTestId("sign-in-page");
    expect(header()).toBe(headerNode);
    expect(within(header()).getByRole("link", { name: /sign in/i })).toBeInTheDocument();
    expect(within(header()).queryByText("op@example.com")).toBeNull();
    expect(banner()).toBeNull();
  });

  it("moves from Profile to sign-in when the header signs out, leaving Profile nothing to edit", async () => {
    const user = userEvent.setup();
    stubApi(accountBody(), {
      "DELETE /api/sessions/current": () => new Response(null, { status: 204 }),
    });
    const { router } = renderApp("/profile", [profileRoute, signInStandIn]);
    await screen.findByRole("button", { name: "Delete account" });

    await user.click(within(header()).getByRole("button", { name: /sign out/i }));

    await screen.findByTestId("sign-in-page");
    expect(router.state.location.pathname).not.toBe("/profile");
    expect(screen.queryByRole("button", { name: "Delete account" })).toBeNull();
    expect(within(header()).getByRole("link", { name: /sign in/i })).toBeInTheDocument();
  });

  it("drops the banner on sign-out", async () => {
    const user = userEvent.setup();
    stubApi(accountBody(), {
      "DELETE /api/sessions/current": () => new Response(null, { status: 204 }),
    });
    renderApp();
    await bannerShown();

    await user.click(within(header()).getByRole("button", { name: /sign out/i }));

    await within(header()).findByRole("link", { name: /sign in/i });
    expect(banner()).toBeNull();
  });

  it("keeps an account published while the session check is pending when the check answers later", async () => {
    let answerMe: (response: Response) => void = () => {};
    stubApi(accountBody(), {
      "GET /api/accounts/me": () => new Promise<Response>((resolve) => (answerMe = resolve)),
    });
    renderApp();

    act(() => publishAccount(accountBody({ callsign: "W1AW" })));
    await within(header()).findByText("W1AW");

    await act(async () => answerMe(jsonResponse(401, { type: "/errors/unauthenticated", status: 401 })));
    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(within(header()).getByText("W1AW")).toBeInTheDocument();
  });
});

describe("App shell · the consent gate comes before the banner", () => {
  it("shows no banner on the consent gate, then shows it once consent clears with no callsign", async () => {
    const user = userEvent.setup();
    stubApi(401, {
      "POST /api/sessions": () => jsonResponse(201, accountBody({ consentRequired: true })),
    });
    renderApp("/auth/verify?token=raw-token", [
      { path: "auth/verify", element: <VerifyPage /> },
      { path: "consent", element: <p data-testid="consent-page">consent</p> },
    ]);
    await within(header()).findByRole("link", { name: /sign in/i });

    await user.click(within(shellMain()).getByRole("button", { name: /sign in/i }));

    await screen.findByTestId("consent-page");
    // Signed in, with no callsign, and still no banner: Profile would only
    // send this account back to the gate.
    expect(within(header()).getByText("op@example.com")).toBeInTheDocument();
    expect(banner()).toBeNull();
    expect(shellMain().firstElementChild).toBe(screen.getByTestId("consent-page"));

    act(() => publishAccount(accountBody({ consentRequired: false })));

    const region = await bannerShown();
    expect(shellMain().firstElementChild).toBe(region);
  });

  it("shows no banner once consent clears for an account that has a callsign", async () => {
    stubApi(accountBody({ consentRequired: true, callsign: "W1AW" }));
    renderApp();
    await within(header()).findByText("W1AW");
    expect(banner()).toBeNull();

    act(() => publishAccount(accountBody({ consentRequired: false, callsign: "W1AW" })));

    expect(banner()).toBeNull();
  });
});

describe("App shell · with a page that asks who is signed in", () => {
  type Answer = (response: Response) => void;

  /** Discovery's own requests answered empty; each `/me` read handled by `me`. */
  function stubWithDiscovery(me: (nth: number) => Response | Promise<Response>, activeNow: unknown[] = []) {
    let reads = 0;
    const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (method === "GET" && url === "/api/accounts/me") {
        reads += 1;
        return Promise.resolve(me(reads));
      }
      if (method === "POST" && url === "/api/sessions") {
        return Promise.resolve(jsonResponse(201, accountBody()));
      }
      if (method === "GET" && url.startsWith("/api/discovery")) {
        return Promise.resolve(jsonResponse(200, { activeNow, upcoming: [], applied: { sort: "time" } }));
      }
      if (method === "GET" && url.startsWith("/api/favorites/membership?")) {
        return Promise.resolve(jsonResponse(200, { favorited: [] }));
      }
      if (method === "DELETE" && url === "/api/sessions/current") {
        return Promise.resolve(new Response(null, { status: 204 }));
      }
      if (method === "GET" && url === "/api/app-config") {
        return Promise.resolve(jsonResponse(200, { plausibleDomain: null, plausibleScriptHost: null, kofiUsername: null }));
      }
      return Promise.resolve(jsonResponse(404, { type: "/errors/not-found", status: 404 }));
    });
    vi.stubGlobal("fetch", fetchMock);
    resetAppConfigForTests();
    return fetchMock;
  }

  const serverError = (): Response => jsonResponse(500, { type: "/errors/internal", status: 500 });

  /** One net on the air, so Discovery draws a row with its signed-in favorite control. */
  const liveNet = {
    id: "def-1",
    definitionVersion: 1,
    occurrenceId: "occ-1",
    scheduledStartAt: "2026-07-16T00:00:00Z",
    title: "Live net",
    description: null,
    country: null,
    state: null,
    grid: null,
    netCategory: "traffic",
    netType: "open",
    expectedDurationMinutes: null,
    linkToken: "tok-def-1",
    matchedConnectionId: null,
    connections: [],
  };
  const favoriteControl = (): HTMLElement | null => within(shellMain()).queryByRole("button", { name: /^Favorite / });
  const membershipReads = (fetchMock: ReturnType<typeof stubWithDiscovery>): number =>
    fetchMock.mock.calls.filter(([input]) => String(input).startsWith("/api/favorites/membership?")).length;

  const settle = (): Promise<void> => act(() => new Promise<void>((resolve) => setTimeout(resolve, 20)));

  it.each([
    ["first", [serverError, () => jsonResponse(200, accountBody())]],
    ["last", [() => jsonResponse(200, accountBody()), serverError]],
  ] as const)(
    "reads signed in on a full load when one of the two session checks fails %s",
    async (_order, [firstAnswer, secondAnswer]) => {
      const held: Answer[] = [];
      const fetchMock = stubWithDiscovery(() => new Promise<Response>((resolve) => held.push(resolve)));
      renderApp("/", [], <DiscoveryPage />);
      await waitFor(() => expect(held).toHaveLength(2));
      // One read for the shell and one for the page: no third.
      expect(meReads(fetchMock as ReturnType<typeof stubApi>)).toBe(2);

      await act(async () => (held[0] as Answer)(firstAnswer()));
      await settle();
      await act(async () => (held[1] as Answer)(secondAnswer()));
      await settle();

      expect(within(header()).getByText("op@example.com")).toBeInTheDocument();
      expect(within(header()).queryByRole("link", { name: /sign in/i })).toBeNull();
      expect(banner()).not.toBeNull();
      expect(meReads(fetchMock as ReturnType<typeof stubApi>)).toBe(2);
    },
  );

  it("stays signed in when the page reached after sign-in fails its own session check", async () => {
    const user = userEvent.setup();
    // The shell's read on the verify page answers signed out; Discovery's, after the sign-in, fails.
    const fetchMock = stubWithDiscovery((nth) =>
      nth === 1 ? jsonResponse(401, { type: "/errors/unauthenticated", status: 401 }) : serverError(),
    );
    const { router } = renderApp("/auth/verify?token=raw-token", [{ path: "auth/verify", element: <VerifyPage /> }], <DiscoveryPage />);
    await within(header()).findByRole("link", { name: /sign in/i });
    const headerNode = header();

    await user.click(within(shellMain()).getByRole("button", { name: /sign in/i }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/"));
    await waitFor(() => expect(meReads(fetchMock as ReturnType<typeof stubApi>)).toBe(2));
    await settle();

    expect(header()).toBe(headerNode);
    expect(within(header()).getByText("op@example.com")).toBeInTheDocument();
    expect(within(header()).getByRole("button", { name: /sign out/i })).toBeInTheDocument();
    expect(within(header()).queryByRole("link", { name: /sign in/i })).toBeNull();
    expect(banner()).not.toBeNull();
    expect(meReads(fetchMock as ReturnType<typeof stubApi>)).toBe(2);
  });

  it("signs out when the page reached after sign-in learns the session is gone", async () => {
    const user = userEvent.setup();
    const fetchMock = stubWithDiscovery(() => jsonResponse(401, { type: "/errors/unauthenticated", status: 401 }));
    const { router } = renderApp("/auth/verify?token=raw-token", [{ path: "auth/verify", element: <VerifyPage /> }], <DiscoveryPage />);
    await within(header()).findByRole("link", { name: /sign in/i });

    await user.click(within(shellMain()).getByRole("button", { name: /sign in/i }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/"));
    await waitFor(() => expect(meReads(fetchMock as ReturnType<typeof stubApi>)).toBe(2));

    await within(header()).findByRole("link", { name: /sign in/i });
    expect(banner()).toBeNull();
  });

  it("takes the signed-in controls off a mounted page when the header signs out", async () => {
    const user = userEvent.setup();
    stubWithDiscovery(() => jsonResponse(200, accountBody({ callsign: "W1AW" })), [liveNet]);
    renderApp("/", [], <DiscoveryPage />);
    await waitFor(() => expect(favoriteControl()).not.toBeNull());
    const row = (favoriteControl() as HTMLElement).closest("li, tr, [role=row], article") ?? shellMain();

    await user.click(within(header()).getByRole("button", { name: /sign out/i }));

    await within(header()).findByRole("link", { name: /sign in/i });
    await waitFor(() => expect(favoriteControl()).toBeNull());
    // The page itself stays: only what the account unlocked is gone.
    expect(shellMain()).toContainElement(row as HTMLElement);
  });

  it("asks once for the page's favorites when the page's own session check repeats what sign-in said", async () => {
    const user = userEvent.setup();
    // The page's own check is held until its row is drawn, so its answer lands
    // on a page that has already asked for its favorites once.
    let answerPageCheck: Answer = () => {};
    const fetchMock = stubWithDiscovery(
      (nth) =>
        nth === 1
          ? jsonResponse(401, { type: "/errors/unauthenticated", status: 401 })
          : new Promise<Response>((resolve) => (answerPageCheck = resolve)),
      [liveNet],
    );
    const { router } = renderApp("/auth/verify?token=raw-token", [{ path: "auth/verify", element: <VerifyPage /> }], <DiscoveryPage />);
    await within(header()).findByRole("link", { name: /sign in/i });

    await user.click(within(shellMain()).getByRole("button", { name: /sign in/i }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/"));
    await waitFor(() => expect(favoriteControl()).not.toBeNull());
    await waitFor(() => expect(membershipReads(fetchMock)).toBe(1));
    expect(meReads(fetchMock as ReturnType<typeof stubApi>)).toBe(2);

    await act(async () => answerPageCheck(jsonResponse(200, accountBody())));
    await settle();

    expect(membershipReads(fetchMock)).toBe(1);
    expect(favoriteControl()).not.toBeNull();
  });
});
