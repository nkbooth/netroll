// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { publishAccount } from "./accountStore";
import type { Account } from "./authApi";
import { useCurrentAccount } from "./useCurrentAccount";

const ACCOUNT: Account = {
  id: "1",
  email: "op@example.com",
  emailVerifiedAt: "2026-07-15T00:00:00Z",
  consentRequired: false,
  requiredTermsVersion: "2026-07-15",
  callsign: "W1AW",
  displayName: null,
  location: null,
  grid: null,
  avatarUrl: null,
  gravatarUrl: "https://gravatar.com/avatar/abc",
  qrzCredentialsSet: false,
  isAdmin: false,
};

const ok = (body: Account): Response =>
  new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
const unauthenticated = (): Response =>
  new Response(JSON.stringify({ type: "/errors/unauthenticated", status: 401 }), {
    status: 401,
    headers: { "content-type": "application/problem+json" },
  });
const serverError = (): Response =>
  new Response(JSON.stringify({ type: "/errors/internal", status: 500 }), {
    status: 500,
    headers: { "content-type": "application/problem+json" },
  });

type Answer = (response: Response | Error) => void;

// Each `/me` read waits to be answered by hand, in whatever order a test picks.
function heldReads(): Answer[] {
  const answers: Answer[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(
      () =>
        new Promise<Response>((resolve, reject) => {
          answers.push((response) => (response instanceof Error ? reject(response) : resolve(response)));
        }),
    ),
  );
  return answers;
}

async function answer(read: Answer | undefined, response: Response | Error): Promise<void> {
  expect(read).toBeDefined();
  await act(async () => {
    (read as Answer)(response);
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("useCurrentAccount · a session check that fails", () => {
  it.each([
    ["a server error", serverError()],
    ["a network failure", new TypeError("network down")],
  ])("reads signed out after %s while nothing is known yet", async (_name, failure) => {
    const reads = heldReads();
    const { result } = renderHook(() => useCurrentAccount());
    expect(result.current.loading).toBe(true);

    await answer(reads[0], failure);

    expect(result.current.loading).toBe(false);
    expect(result.current.account).toBeNull();
  });

  it.each([
    ["a server error", serverError()],
    ["a network failure", new TypeError("network down")],
  ])("keeps a known account when a later mount's check ends in %s", async (_name, failure) => {
    const reads = heldReads();
    act(() => publishAccount(ACCOUNT));
    const { result } = renderHook(() => useCurrentAccount());
    expect(result.current.account).toEqual(ACCOUNT);

    await answer(reads[0], failure);

    expect(result.current.loading).toBe(false);
    expect(result.current.account).toEqual(ACCOUNT);
  });

  it("still signs a known account out when the server answers that the session is gone", async () => {
    const reads = heldReads();
    act(() => publishAccount(ACCOUNT));
    const { result } = renderHook(() => useCurrentAccount());

    await answer(reads[0], unauthenticated());

    expect(result.current.account).toBeNull();
  });

  it("lets a check that succeeds stand when another mount's check failed first", async () => {
    const reads = heldReads();
    const page = renderHook(() => useCurrentAccount());
    const shell = renderHook(() => useCurrentAccount());
    await waitFor(() => expect(reads).toHaveLength(2));

    await answer(reads[0], serverError());
    await answer(reads[1], ok(ACCOUNT));

    expect(shell.result.current.account).toEqual(ACCOUNT);
    expect(page.result.current.account).toEqual(ACCOUNT);
  });

  it("lets a check that succeeds stand when another mount's check fails after it", async () => {
    const reads = heldReads();
    const page = renderHook(() => useCurrentAccount());
    const shell = renderHook(() => useCurrentAccount());
    await waitFor(() => expect(reads).toHaveLength(2));

    await answer(reads[0], ok(ACCOUNT));
    await answer(reads[1], serverError());

    expect(shell.result.current.account).toEqual(ACCOUNT);
    expect(page.result.current.account).toEqual(ACCOUNT);
  });

  it("does not let a failed check undo a sign-out that happened while it was in flight", async () => {
    const reads = heldReads();
    act(() => publishAccount(ACCOUNT));
    const { result } = renderHook(() => useCurrentAccount());
    act(() => publishAccount(null));

    await answer(reads[0], serverError());

    expect(result.current.account).toBeNull();
  });
});

describe("useCurrentAccount · every mount shares one account", () => {
  it("signs every mount out when one of them signs out", async () => {
    const reads = heldReads();
    act(() => publishAccount(ACCOUNT));
    const shell = renderHook(() => useCurrentAccount());
    const page = renderHook(() => useCurrentAccount());
    await waitFor(() => expect(reads).toHaveLength(2));

    let signedOut: Promise<void> = Promise.resolve();
    act(() => {
      signedOut = shell.result.current.signOut();
    });
    await waitFor(() => expect(reads).toHaveLength(3));
    await answer(reads[2], new Response(null, { status: 204 }));
    await act(() => signedOut);

    expect(shell.result.current.account).toBeNull();
    expect(page.result.current.account).toBeNull();
  });
});

describe("useCurrentAccount · a check that answers what is already known", () => {
  it("hands back the same account object, so nothing keyed on it runs again", async () => {
    const reads = heldReads();
    act(() => publishAccount(ACCOUNT));
    const { result } = renderHook(() => useCurrentAccount());
    const known = result.current.account;
    expect(known).not.toBeNull();

    await answer(reads[0], ok({ ...ACCOUNT }));

    expect(result.current.account).toBe(known);
  });

  it("takes the new account when the check answers something different", async () => {
    const reads = heldReads();
    act(() => publishAccount(ACCOUNT));
    const { result } = renderHook(() => useCurrentAccount());

    await answer(reads[0], ok({ ...ACCOUNT, callsign: "N1CCK" }));

    expect(result.current.account?.callsign).toBe("N1CCK");
  });
});

describe("useCurrentAccount · a check that answers after a sign-out", () => {
  it("does not sign the account back in when its read began before the sign-out", async () => {
    const reads = heldReads();
    act(() => publishAccount(ACCOUNT));
    const { result } = renderHook(() => useCurrentAccount());
    act(() => publishAccount(null));

    await answer(reads[0], ok(ACCOUNT));

    expect(result.current.account).toBeNull();
  });

  it("takes a read that began after the sign-out", async () => {
    const reads = heldReads();
    act(() => publishAccount(ACCOUNT));
    act(() => publishAccount(null));
    const { result } = renderHook(() => useCurrentAccount());

    await answer(reads[0], ok(ACCOUNT));

    expect(result.current.account).toEqual(ACCOUNT);
  });
});
