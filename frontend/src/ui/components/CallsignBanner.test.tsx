// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactElement } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router";

import type { Account } from "../../features/auth/authApi";
import { expectNoAxeViolations } from "../../test/axe";
import { CallsignBanner } from "./CallsignBanner";
import {
  CALLSIGN_BANNER_LABEL,
  CALLSIGN_BANNER_LONG,
  CALLSIGN_BANNER_SHORT,
} from "./callsignBannerText";
import type { CallsignBannerForm } from "./callsignBannerText";

const ORIGINAL_WIDTH = window.innerWidth;

function account(callsign: string | null, overrides: Partial<Account> = {}): Account {
  return {
    id: "1",
    email: "op@example.com",
    emailVerifiedAt: "2026-07-15T00:00:00Z",
    consentRequired: false,
    requiredTermsVersion: "2026-07-15",
    callsign,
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

const sentence = (form: CallsignBannerForm): string => form.lead + form.link + form.tail;

function renderAt(path: string, ui: ReactElement) {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path="*" element={ui} />
      </Routes>
    </MemoryRouter>,
  );
}

const banner = (): HTMLElement | null => screen.queryByRole("region", { name: CALLSIGN_BANNER_LABEL });

/** The banner, failing on an assertion (never a TypeError) when it is absent. */
function shownBanner(): HTMLElement {
  const region = banner();
  expect(region).not.toBeNull();
  return region as HTMLElement;
}

function resizeTo(width: number): void {
  act(() => {
    window.innerWidth = width;
    window.dispatchEvent(new Event("resize"));
  });
}

afterEach(() => {
  window.innerWidth = ORIGINAL_WIDTH;
});

describe("CallsignBanner", () => {
  describe("when it shows", () => {
    it("shows for a signed-in account whose callsign is null", () => {
      renderAt("/", <CallsignBanner account={account(null)} />);

      expect(banner()).not.toBeNull();
    });

    it("shows nothing for an account with a callsign", () => {
      const { container } = renderAt("/", <CallsignBanner account={account("W1AW")} />);

      expect(container).toBeEmptyDOMElement();
    });

    it("shows nothing while the account still has to pass the consent gate", () => {
      const { container } = renderAt("/consent", <CallsignBanner account={account(null, { consentRequired: true })} />);

      expect(container).toBeEmptyDOMElement();
    });

    it("comes up once consent clears, if there is still no callsign", () => {
      const tree = (required: boolean): ReactElement => (
        <MemoryRouter initialEntries={["/"]}>
          <CallsignBanner account={account(null, { consentRequired: required })} />
        </MemoryRouter>
      );
      const { rerender } = render(tree(true));
      expect(banner()).toBeNull();

      rerender(tree(false));

      expect(banner()).not.toBeNull();
    });

    it("stays away once consent clears for an account that has a callsign", () => {
      const tree = (required: boolean): ReactElement => (
        <MemoryRouter initialEntries={["/"]}>
          <CallsignBanner account={account("W1AW", { consentRequired: required })} />
        </MemoryRouter>
      );
      const { rerender, container } = render(tree(true));

      rerender(tree(false));

      expect(container).toBeEmptyDOMElement();
    });

    it("shows nothing when there is no account", () => {
      const { container } = renderAt("/", <CallsignBanner account={null} />);

      expect(container).toBeEmptyDOMElement();
    });
  });

  describe("semantics", () => {
    it("is a section named by its visible Warning word", () => {
      renderAt("/", <CallsignBanner account={account(null)} />);

      const region = shownBanner();
      expect(region.tagName).toBe("SECTION");
      const label = document.getElementById(region.getAttribute("aria-labelledby") ?? "");
      expect(label).not.toBeNull();
      expect(region).toContainElement(label);
      expect(label?.textContent).toBe(CALLSIGN_BANNER_LABEL);
      // A region whose label is empty has no name and is no landmark at all.
      expect(CALLSIGN_BANNER_LABEL.trim()).not.toBe("");
    });

    it("carries no live role and nothing that announces it", () => {
      renderAt("/", <CallsignBanner account={account(null)} />);

      const region = shownBanner();
      expect(region).not.toHaveAttribute("role");
      expect(region).not.toHaveAttribute("aria-live");
      expect(region.querySelector("[role], [aria-live]")).toBeNull();
    });

    it("cannot be dismissed", () => {
      renderAt("/", <CallsignBanner account={account(null)} />);

      expect(shownBanner().querySelector("button")).toBeNull();
      expect(screen.queryByRole("button")).toBeNull();
    });

    it("hides its glyph from assistive tech", () => {
      renderAt("/", <CallsignBanner account={account(null)} />);

      const region = shownBanner();
      const hidden = region.querySelectorAll('[aria-hidden="true"]');
      expect(hidden).toHaveLength(1);
      const glyph = hidden[0] as Element;
      // The glyph is neither part of the link nor of the region's name.
      expect(within(region).getByRole("link").contains(glyph)).toBe(false);
      const label = document.getElementById(region.getAttribute("aria-labelledby") ?? "");
      expect(label?.contains(glyph)).toBe(false);
    });

    it("sets the colon after the label at the label's weight, without adding it to the region's name", () => {
      renderAt("/", <CallsignBanner account={account(null)} />);

      const region = shownBanner();
      const label = document.getElementById(region.getAttribute("aria-labelledby") ?? "") as HTMLElement;
      const walker = document.createTreeWalker(region, NodeFilter.SHOW_TEXT);
      let colon: Node | null = null;
      for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
        if ((node.textContent ?? "").includes(":")) {
          colon = node;
          break;
        }
      }
      expect(colon).not.toBeNull();
      // The colon is the first thing after the label's own text.
      expect(label.compareDocumentPosition(colon as Node) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      expect((colon as Node).textContent?.trimStart().startsWith(":")).toBe(true);

      const weightOf = (el: Element | null): string => (el === null ? "stub" : getComputedStyle(el).fontWeight);
      expect(weightOf(label)).toBe("700");
      expect(weightOf((colon as Node).parentElement)).toBe(weightOf(label));
      // The name stays the bare word: the colon is punctuation, not part of it.
      expect(label.textContent).toBe(CALLSIGN_BANNER_LABEL);
      expect(region).toHaveAccessibleName(CALLSIGN_BANNER_LABEL);
      // One space parts the colon from the sentence, which reads on unbroken.
      expect(label.closest("p")?.textContent).toBe(`${CALLSIGN_BANNER_LABEL}: ${sentence(CALLSIGN_BANNER_LONG)}`);
      // Only the label and its colon are heavy; the sentence is not.
      expect(getComputedStyle(within(region).getByRole("link")).fontWeight).not.toBe("700");
    });

    it("scrolls with the page rather than pinning itself", () => {
      renderAt("/", <CallsignBanner account={account(null)} />);

      const position = getComputedStyle(shownBanner()).position;
      expect(["fixed", "sticky"]).not.toContain(position);
    });
  });

  describe("the link", () => {
    it("links to Profile from any other page", () => {
      renderAt("/net-sessions/abc", <CallsignBanner account={account(null)} />);

      const link = within(shownBanner()).getByRole("link");
      expect(link).toHaveAttribute("href", "/profile");
    });

    it("links to the callsign field on Profile itself", () => {
      renderAt("/profile", <CallsignBanner account={account(null)} />);

      expect(within(shownBanner()).getByRole("link")).toHaveAttribute("href", "/profile#callsign");
    });

    it("moves focus to the callsign field on Profile, and again on a repeat activation", async () => {
      const user = userEvent.setup();
      renderAt(
        "/profile",
        <>
          <CallsignBanner account={account(null)} />
          <button type="button">elsewhere</button>
          <input id="callsign" aria-label="Callsign" />
        </>,
      );
      const field = screen.getByRole("textbox", { name: "Callsign" });
      const link = within(shownBanner()).getByRole("link");

      await user.click(link);
      expect(document.activeElement).toBe(field);

      await user.click(screen.getByRole("button", { name: "elsewhere" }));
      expect(document.activeElement).not.toBe(field);

      await user.click(link);
      expect(document.activeElement).toBe(field);
      // Nothing takes it back after the activation settles.
      await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
      expect(document.activeElement).toBe(field);
    });
  });

  describe("the link, however Profile's address is written", () => {
    function renderOnProfile(path: string) {
      renderAt(
        path,
        <>
          <CallsignBanner account={account(null)} />
          <button type="button">elsewhere</button>
          <input id="callsign" aria-label="Callsign" />
        </>,
      );
      return {
        field: screen.getByRole("textbox", { name: "Callsign" }),
        link: within(shownBanner()).getByRole("link"),
      };
    }

    it.each([["/profile/"], ["/Profile"], ["/PROFILE/"]])(
      "treats %s as Profile: the link targets the field and the first activation focuses it",
      async (path) => {
        const user = userEvent.setup();
        const { field, link } = renderOnProfile(path);

        expect(new URL(link.getAttribute("href") ?? "", "http://x").hash).toBe("#callsign");

        await user.click(link);
        expect(document.activeElement).toBe(field);
      },
    );

    it.each([["/profile/edit"], ["/profiles"], ["/my-profile"]])(
      "does not take %s for Profile",
      async (path) => {
        const user = userEvent.setup();
        const { field, link } = renderOnProfile(path);

        expect(link).toHaveAttribute("href", "/profile");

        await user.click(link);
        expect(document.activeElement).not.toBe(field);
      },
    );

    it.each([
      ["Ctrl", { ctrlKey: true }],
      ["Cmd", { metaKey: true }],
      ["Shift", { shiftKey: true }],
      ["Alt", { altKey: true }],
    ])("leaves focus where it is on a click with %s, which opens the link elsewhere", (_name, init) => {
      const { field, link } = renderOnProfile("/profile");
      const elsewhere = screen.getByRole("button", { name: "elsewhere" });
      elsewhere.focus();

      fireEvent.click(link, init);

      expect(document.activeElement).toBe(elsewhere);
      expect(document.activeElement).not.toBe(field);
    });

    it("does nothing worse than follow the link when Profile has not drawn the field yet", async () => {
      const user = userEvent.setup();
      const thrown: unknown[] = [];
      const onError = (event: ErrorEvent): void => {
        thrown.push(event.error);
        event.preventDefault();
      };
      window.addEventListener("error", onError);
      try {
        renderAt(
          "/profile",
          <>
            <CallsignBanner account={account(null)} />
            <button type="button">elsewhere</button>
          </>,
        );
        const elsewhere = screen.getByRole("button", { name: "elsewhere" });
        elsewhere.focus();

        await user.click(within(shownBanner()).getByRole("link"));

        expect(thrown).toEqual([]);
        expect(document.getElementById("callsign")).toBeNull();
      } finally {
        window.removeEventListener("error", onError);
      }
    });

    it("still focuses the field on a plain click and on Enter", async () => {
      const user = userEvent.setup();
      const { field, link } = renderOnProfile("/profile");

      fireEvent.click(link, { button: 0 });
      expect(document.activeElement).toBe(field);

      screen.getByRole("button", { name: "elsewhere" }).focus();
      link.focus();
      await user.keyboard("{Enter}");
      expect(document.activeElement).toBe(field);
    });
  });

  describe("the form by width", () => {
    it("shows the short form below 640 px", () => {
      window.innerWidth = 639;
      renderAt("/", <CallsignBanner account={account(null)} />);

      const text = shownBanner().textContent ?? "";
      expect(text).toContain(sentence(CALLSIGN_BANNER_SHORT));
      expect(text).not.toContain(sentence(CALLSIGN_BANNER_LONG));
    });

    it("shows the long form at 640 px", () => {
      window.innerWidth = 640;
      renderAt("/", <CallsignBanner account={account(null)} />);

      const text = shownBanner().textContent ?? "";
      expect(text).toContain(sentence(CALLSIGN_BANNER_LONG));
      expect(text).not.toContain(sentence(CALLSIGN_BANNER_SHORT));
    });

    it("switches form across 640 on a resize without a remount", () => {
      window.innerWidth = 1280;
      renderAt("/", <CallsignBanner account={account(null)} />);
      const region = shownBanner();
      expect(region.textContent).toContain(sentence(CALLSIGN_BANNER_LONG));

      resizeTo(639);
      expect(banner()).toBe(region);
      expect(region.textContent).toContain(sentence(CALLSIGN_BANNER_SHORT));
      expect(region.textContent).not.toContain(sentence(CALLSIGN_BANNER_LONG));

      resizeTo(640);
      expect(banner()).toBe(region);
      expect(region.textContent).toContain(sentence(CALLSIGN_BANNER_LONG));
      expect(region.textContent).not.toContain(sentence(CALLSIGN_BANNER_SHORT));
    });

    it("keeps one link, whose name is the form's link text, in either form", () => {
      for (const [width, form] of [
        [639, CALLSIGN_BANNER_SHORT],
        [640, CALLSIGN_BANNER_LONG],
      ] as const) {
        window.innerWidth = width;
        const { unmount } = renderAt("/", <CallsignBanner account={account(null)} />);

        const links = within(shownBanner()).getAllByRole("link");
        expect(links).toHaveLength(1);
        expect(links[0]).toHaveAccessibleName(form.link);
        unmount();
      }
    });
  });

  it.each([
    ["long", 1280],
    ["short", 375],
  ])("passes axe in the %s form", async (_form, width) => {
    window.innerWidth = width;
    const { container } = renderAt("/", <CallsignBanner account={account(null)} />);
    shownBanner();

    await expectNoAxeViolations(container);
  });
});
