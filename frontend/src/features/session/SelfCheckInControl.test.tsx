// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { RouterProvider, createMemoryRouter, useLocation } from "react-router";
import type { ReactElement } from "react";

import { messageForProblemType } from "../../errors/problemMessages";
import { SelfCheckInControl } from "./SelfCheckInControl";
import type { OwnCheckIn } from "./SelfCheckInControl";
import { createSessionStore } from "./sessionStore";
import { ProblemError } from "../auth/authApi";
import type { Account } from "../auth/authApi";
import type { PublicSessionSummary, SessionSummaryBody } from "./sessionWire";

/** A route probe that surfaces the `returnTo` the gate navigation carried. */
function Probe({ label }: { readonly label: string }): ReactElement {
  const location = useLocation();
  const returnTo = (location.state as { returnTo?: string } | null)?.returnTo ?? "";
  return <div data-testid={label}>{returnTo}</div>;
}

const account = (overrides: Partial<Account> = {}): Account => ({
  id: "a",
  email: "maria@example.com",
  emailVerifiedAt: "2026-07-16T00:00:00Z",
  consentRequired: false,
  requiredTermsVersion: "1",
  callsign: "W2BCD",
  displayName: "Maria",
  location: "Hartford, CT",
  grid: null,
  avatarUrl: null,
  gravatarUrl: "https://example.com/g",
  qrzCredentialsSet: false,
  isAdmin: false,
  ...overrides,
});

/** Renders the control at /live/abc plus location probes at the gate routes. */
function mountControl(props: Partial<Parameters<typeof SelfCheckInControl>[0]>): {
  addCheckInFn: ReturnType<typeof vi.fn>;
  updateCheckInFn: ReturnType<typeof vi.fn>;
  removeCheckInFn: ReturnType<typeof vi.fn>;
  getPublicSessionFn: ReturnType<typeof vi.fn>;
  store: ReturnType<typeof createSessionStore>;
} {
  const store = props.store ?? createSessionStore();
  const summary = {} as SessionSummaryBody;
  const addCheckInFn = vi.fn().mockResolvedValue(summary);
  const updateCheckInFn = vi.fn().mockResolvedValue(summary);
  const removeCheckInFn = vi.fn().mockResolvedValue(summary);
  const getPublicSessionFn = vi.fn().mockResolvedValue(null);

  const router = createMemoryRouter(
    [
      {
        path: "/live/:id",
        element: (
          <SelfCheckInControl
            sessionId="abc"
            store={store}
            account={props.account ?? null}
            ownCheckIn={props.ownCheckIn ?? null}
            mintClientEventId={props.mintClientEventId ?? (() => "cid-1")}
            scheduleTimeout={props.scheduleTimeout ?? (() => () => undefined)}
            addCheckInFn={props.addCheckInFn ?? addCheckInFn}
            updateCheckInFn={props.updateCheckInFn ?? updateCheckInFn}
            removeCheckInFn={props.removeCheckInFn ?? removeCheckInFn}
            getPublicSessionFn={props.getPublicSessionFn ?? getPublicSessionFn}
          />
        ),
      },
      { path: "/sign-in", element: <Probe label="sign-in" /> },
      { path: "/profile", element: <Probe label="profile" /> },
      { path: "/consent", element: <Probe label="consent" /> },
    ],
    { initialEntries: ["/live/abc"] },
  );
  render(<RouterProvider router={router} />);
  return { addCheckInFn, updateCheckInFn, removeCheckInFn, getPublicSessionFn, store };
}

/** The public snapshot after a change to the viewer's own entry. */
function publicSnapshot(roster: readonly Record<string, unknown>[]): PublicSessionSummary {
  return {
    id: "abc",
    lifecycle: "live",
    connections: [],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: 7,
    participantCount: roster.length,
    workingCheckInId: null,
    controlState: "active",
    roster,
    definition: { title: "T", connections: [], netCategory: "traffic", netType: "open" },
  } as unknown as PublicSessionSummary;
}

const ownRow = (version: number) => ({
  checkInId: "ci-9",
  callsign: "W2BCD",
  addedAt: "2026-07-16T00:00:00Z",
  source: "self",
  staying: "in-and-out",
  precedence: "routine",
  version,
});

const stale = () => new ProblemError({ type: "/errors/stale-version", status: 409 });

describe("SelfCheckInControl", () => {
  it("routes a signed-out viewer to /sign-in carrying returnTo (the /live path)", async () => {
    mountControl({ account: null });
    await userEvent.click(screen.getByRole("button", { name: /check in/i }));
    const probe = await screen.findByTestId("sign-in");
    expect(probe.textContent).toBe("/live/abc");
  });

  it("routes a callsign-less viewer to /profile carrying returnTo", async () => {
    mountControl({ account: account({ callsign: null }) });
    await userEvent.click(screen.getByRole("button", { name: /check in/i }));
    const probe = await screen.findByTestId("profile");
    expect(probe.textContent).toBe("/live/abc");
  });

  it("optimistically self-checks-in: a source=self pending row + the forced-callsign POST", async () => {
    const store = createSessionStore();
    const addCheckInFn = vi.fn().mockResolvedValue({} as SessionSummaryBody);
    mountControl({ account: account(), store, addCheckInFn });

    await userEvent.click(screen.getByRole("button", { name: /check in/i }));

    await waitFor(() => expect(addCheckInFn).toHaveBeenCalledTimes(1));
    // The POST carries the account callsign + the minted clientEventId; the server
    // forces the callsign regardless, so no other field is sent.
    expect(addCheckInFn).toHaveBeenCalledWith("abc", {
      callsign: "W2BCD",
      clientEventId: "cid-1",
    });
    // The optimistic pending row is tagged source=self (the cyan Self badge).
    const pending = store.getState().pending.get("cid-1");
    expect(pending?.source).toBe("self");
    expect(pending?.callsign).toBe("W2BCD");
  });

  it("rolls the pending row back at the echo timeout when a sent check-in's echo never arrives", async () => {
    const store = createSessionStore();
    const armed: { fn: () => void; ms: number }[] = [];
    mountControl({
      account: account(),
      store,
      scheduleTimeout: (fn, ms) => {
        armed.push({ fn, ms });
        return () => undefined;
      },
    });

    await userEvent.click(screen.getByRole("button", { name: /check in/i }));
    await waitFor(() => expect(armed).toHaveLength(1));
    // The send succeeded, so only the timer can clear a row whose echo was lost.
    expect(store.getState().pending.has("cid-1")).toBe(true);
    expect(armed[0].ms).toBe(8000);

    act(() => armed[0].fn());

    expect(store.getState().pending.has("cid-1")).toBe(false);
  });

  it("rolls back the optimistic row and surfaces an alert when the add fails", async () => {
    const store = createSessionStore();
    const addCheckInFn = vi
      .fn()
      .mockRejectedValue(new ProblemError({ type: "/errors/forbidden", status: 403 }));
    const cancel = vi.fn();
    mountControl({
      account: account(),
      store,
      addCheckInFn,
      scheduleTimeout: () => cancel,
    });

    await userEvent.click(screen.getByRole("button", { name: /check in/i }));

    await waitFor(() => expect(screen.getByRole("alert")).toBeTruthy());
    // The pending row was rolled back and the armed timer disarmed.
    expect(store.getState().pending.has("cid-1")).toBe(false);
    expect(cancel).toHaveBeenCalled();
  });

  it("toggles the viewer's own staying with the CAS version and forced callsign", async () => {
    const updateCheckInFn = vi.fn().mockResolvedValue({} as SessionSummaryBody);
    const ownCheckIn: OwnCheckIn = { checkInId: "ci-9", staying: "in-and-out", version: 1 };
    mountControl({ account: account(), ownCheckIn, updateCheckInFn });

    await userEvent.click(screen.getByRole("button", { name: /stay for comments/i }));

    await waitFor(() => expect(updateCheckInFn).toHaveBeenCalledTimes(1));
    expect(updateCheckInFn).toHaveBeenCalledWith("abc", "ci-9", {
      callsign: "W2BCD",
      staying: "staying-for-comments",
      expectedVersion: 1,
    });
  });

  it("checks the viewer out of their own entry via the version CAS", async () => {
    const removeCheckInFn = vi.fn().mockResolvedValue({} as SessionSummaryBody);
    const ownCheckIn: OwnCheckIn = {
      checkInId: "ci-9",
      staying: "staying-for-comments",
      version: 2,
    };
    mountControl({ account: account(), ownCheckIn, removeCheckInFn });

    await userEvent.click(screen.getByRole("button", { name: /check out/i }));

    await waitFor(() => expect(removeCheckInFn).toHaveBeenCalledTimes(1));
    expect(removeCheckInFn).toHaveBeenCalledWith("abc", "ci-9", 2);
  });

  it("on a stale-version 409 refetches the public snapshot and retries the same staying once with the fresh version", async () => {
    // A late callbook fill bumps the entry's version; the participant's intent
    // is one field of their own, so it is retried, not abandoned.
    const updateCheckInFn = vi.fn().mockRejectedValueOnce(stale()).mockResolvedValue({} as SessionSummaryBody);
    const getPublicSessionFn = vi.fn().mockResolvedValue(publicSnapshot([ownRow(2)]));
    const store = createSessionStore();
    const seed = vi.spyOn(store.getState(), "seedFromSnapshot");
    const ownCheckIn: OwnCheckIn = { checkInId: "ci-9", staying: "in-and-out", version: 1 };
    mountControl({ account: account(), ownCheckIn, updateCheckInFn, getPublicSessionFn, store });

    await userEvent.click(screen.getByRole("button", { name: /stay for comments/i }));

    await waitFor(() => expect(updateCheckInFn).toHaveBeenCalledTimes(2));
    expect(getPublicSessionFn).toHaveBeenCalledTimes(1);
    expect(getPublicSessionFn).toHaveBeenCalledWith("abc");
    expect(seed).toHaveBeenCalledTimes(1);
    expect(updateCheckInFn).toHaveBeenNthCalledWith(1, "abc", "ci-9", {
      callsign: "W2BCD",
      staying: "staying-for-comments",
      expectedVersion: 1,
    });
    expect(updateCheckInFn).toHaveBeenNthCalledWith(2, "abc", "ci-9", {
      callsign: "W2BCD",
      staying: "staying-for-comments",
      expectedVersion: 2,
    });
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("alerts and stops after a second stale-version 409 on the retry", async () => {
    const updateCheckInFn = vi.fn().mockRejectedValue(stale());
    const getPublicSessionFn = vi.fn().mockResolvedValue(publicSnapshot([ownRow(2)]));
    const ownCheckIn: OwnCheckIn = { checkInId: "ci-9", staying: "in-and-out", version: 1 };
    mountControl({ account: account(), ownCheckIn, updateCheckInFn, getPublicSessionFn });

    await userEvent.click(screen.getByRole("button", { name: /stay for comments/i }));

    await waitFor(() => expect(screen.getByRole("alert")).toBeTruthy());
    expect(updateCheckInFn).toHaveBeenCalledTimes(2);
    expect(getPublicSessionFn).toHaveBeenCalledTimes(1);
  });

  it("neither refetches nor retries on a failure that is not a stale version", async () => {
    const updateCheckInFn = vi
      .fn()
      .mockRejectedValue(new ProblemError({ type: "/errors/forbidden", status: 403 }));
    const getPublicSessionFn = vi.fn().mockResolvedValue(publicSnapshot([ownRow(2)]));
    const ownCheckIn: OwnCheckIn = { checkInId: "ci-9", staying: "in-and-out", version: 1 };
    mountControl({ account: account(), ownCheckIn, updateCheckInFn, getPublicSessionFn });

    await userEvent.click(screen.getByRole("button", { name: /stay for comments/i }));

    await waitFor(() => expect(screen.getByRole("alert")).toBeTruthy());
    expect(updateCheckInFn).toHaveBeenCalledTimes(1);
    expect(getPublicSessionFn).not.toHaveBeenCalled();
  });

  it("does not rewind the store to a refetched snapshot older than what the socket folded", async () => {
    const updateCheckInFn = vi.fn().mockRejectedValueOnce(stale()).mockResolvedValue({} as SessionSummaryBody);
    const getPublicSessionFn = vi.fn().mockResolvedValue(publicSnapshot([ownRow(1)]));
    const store = createSessionStore();
    store.getState().seedFromSnapshot(publicSnapshot([ownRow(1)]));
    store.getState().applyEvent({
      seq: 8,
      kind: "checkin.enriched",
      at: "2026-07-16T00:01:00Z",
      payload: { checkInId: "ci-9" },
    });
    const ownCheckIn: OwnCheckIn = { checkInId: "ci-9", staying: "in-and-out", version: 1 };
    mountControl({ account: account(), ownCheckIn, updateCheckInFn, getPublicSessionFn, store });

    await userEvent.click(screen.getByRole("button", { name: /stay for comments/i }));

    await waitFor(() => expect(updateCheckInFn).toHaveBeenCalledTimes(2));
    expect(store.getState().session.lastSeq).toBe(8);
    expect(updateCheckInFn).toHaveBeenNthCalledWith(2, "abc", "ci-9", {
      callsign: "W2BCD",
      staying: "staying-for-comments",
      expectedVersion: 2,
    });
  });

  it("does not retry when the refetched snapshot no longer holds the viewer's entry", async () => {
    // Checked out elsewhere between the click and the refusal: there is no
    // version to retry with, and the page's next fold drops the control.
    const updateCheckInFn = vi.fn().mockRejectedValue(stale());
    const getPublicSessionFn = vi.fn().mockResolvedValue(publicSnapshot([]));
    const ownCheckIn: OwnCheckIn = { checkInId: "ci-9", staying: "in-and-out", version: 1 };
    mountControl({ account: account(), ownCheckIn, updateCheckInFn, getPublicSessionFn });

    await userEvent.click(screen.getByRole("button", { name: /stay for comments/i }));

    await waitFor(() => expect(screen.getByRole("alert")).toBeTruthy());
    expect(updateCheckInFn).toHaveBeenCalledTimes(1);
    expect(getPublicSessionFn).toHaveBeenCalledTimes(1);
  });

  it("prefers the server's problem detail over the slug-map fallback", async () => {
    // This control once held only the problem's `type` in state, so the
    // server's explanation was thrown away before the render could see it. The assertion is the preference ORDER, not the copy.
    const detail = "the field-naming answer the server sent";
    const addCheckInFn = vi
      .fn()
      .mockRejectedValue(
        new ProblemError({ type: "/errors/forbidden", status: 403, detail }),
      );
    mountControl({ account: account(), addCheckInFn });

    await userEvent.click(screen.getByRole("button", { name: /check in/i }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(detail);
    expect(alert).not.toHaveTextContent(
      messageForProblemType("/errors/forbidden"),
    );
  });

  it("composes a lock-held holder callsign into a sentence rather than showing it bare", async () => {
    // `updateCheckIn` throws `/errors/lock-held`, whose
    // `detail` is a BARE callsign. This control reaches that rejection too,
    // and a blanket detail-first ordering would render the callsign alone.
    const holder = "W2BCD";
    const updateCheckInFn = vi
      .fn()
      .mockRejectedValue(
        new ProblemError({ type: "/errors/lock-held", status: 409, detail: holder }),
      );
    const ownCheckIn: OwnCheckIn = {
      checkInId: "ci-9",
      staying: "in-and-out",
      version: 1,
    };
    mountControl({ account: account(), ownCheckIn, updateCheckInFn });

    await userEvent.click(screen.getByRole("button", { name: /stay for comments/i }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(holder);
    expect(alert.textContent).not.toBe(holder);
    expect(alert).not.toHaveTextContent(
      messageForProblemType("/errors/lock-held"),
    );
  });

});

// A refused or timed-out request must not leave the control busy for good.
describe("SelfCheckInControl after a refusal", () => {
  const timedOut = () => new ProblemError({ type: "/errors/request-timeout", status: 0 });

  it("lets go of a check-in, so a second press sends again", async () => {
    const addCheckInFn = vi.fn().mockRejectedValueOnce(timedOut()).mockResolvedValue({} as SessionSummaryBody);
    mountControl({ account: account(), addCheckInFn });

    await userEvent.click(screen.getByRole("button", { name: /check in/i }));
    await screen.findByRole("alert");
    await userEvent.click(screen.getByRole("button", { name: /check in/i }));

    await waitFor(() => expect(addCheckInFn).toHaveBeenCalledTimes(2));
  });

  it("lets go of a staying toggle, so a second press sends again", async () => {
    const updateCheckInFn = vi.fn().mockRejectedValueOnce(timedOut()).mockResolvedValue({} as SessionSummaryBody);
    const ownCheckIn: OwnCheckIn = { checkInId: "ci-9", staying: "in-and-out", version: 1 };
    mountControl({ account: account(), ownCheckIn, updateCheckInFn });

    await userEvent.click(screen.getByRole("button", { name: /stay for comments/i }));
    await screen.findByRole("alert");
    await userEvent.click(screen.getByRole("button", { name: /stay for comments/i }));

    await waitFor(() => expect(updateCheckInFn).toHaveBeenCalledTimes(2));
  });

  it("lets go of a check-out, so a second press sends again", async () => {
    const removeCheckInFn = vi.fn().mockRejectedValueOnce(timedOut()).mockResolvedValue({} as SessionSummaryBody);
    const ownCheckIn: OwnCheckIn = { checkInId: "ci-9", staying: "staying-for-comments", version: 2 };
    mountControl({ account: account(), ownCheckIn, removeCheckInFn });

    await userEvent.click(screen.getByRole("button", { name: /check out/i }));
    await screen.findByRole("alert");
    await userEvent.click(screen.getByRole("button", { name: /check out/i }));

    await waitFor(() => expect(removeCheckInFn).toHaveBeenCalledTimes(2));
  });
});
