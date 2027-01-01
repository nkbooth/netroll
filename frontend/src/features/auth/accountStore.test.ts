// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { accountRevision, publishAccount, resetAccountStoreForTests, signOutGeneration, useAccount } from "./accountStore";
import type { Account } from "./authApi";

const ACCOUNT: Account = {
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
};

describe("accountStore", () => {
  it("reads unknown until something is published", () => {
    const { result } = renderHook(() => useAccount());

    expect(result.current).toBeUndefined();
  });

  it("delivers a published account to every subscriber", () => {
    const first = renderHook(() => useAccount());
    const second = renderHook(() => useAccount());

    act(() => publishAccount(ACCOUNT));

    expect(first.result.current).toEqual(ACCOUNT);
    expect(second.result.current).toEqual(ACCOUNT);
  });

  it("replaces the account with each publish", () => {
    const { result } = renderHook(() => useAccount());

    act(() => publishAccount(ACCOUNT));
    act(() => publishAccount({ ...ACCOUNT, callsign: "W1AW" }));

    expect(result.current?.callsign).toBe("W1AW");
  });

  it("reads signed out, not unknown, once null is published", () => {
    const { result } = renderHook(() => useAccount());

    act(() => publishAccount(ACCOUNT));
    act(() => publishAccount(null));

    expect(result.current).toBeNull();
  });

  it("keeps the same account object, with no re-render, when an identical account is published", () => {
    let renders = 0;
    const { result } = renderHook(() => {
      renders += 1;
      return useAccount();
    });
    act(() => publishAccount(ACCOUNT));
    const known = result.current;
    const rendersBefore = renders;

    act(() => publishAccount({ ...ACCOUNT }));

    expect(result.current).toBe(known);
    expect(renders).toBe(rendersBefore);
  });

  // One changed value per field. Typed by `keyof Account`, so a field added to
  // the account without a row here fails the type check.
  const CHANGED: { readonly [Key in keyof Account]: Account[Key] } = {
    id: "2",
    email: "other@example.com",
    emailVerifiedAt: null,
    consentRequired: true,
    requiredTermsVersion: "2026-12-01",
    callsign: "W1AW",
    displayName: "Hiram",
    location: "Hartford, CT",
    grid: "FN31pr",
    avatarUrl: "https://example.com/a.png",
    gravatarUrl: "https://gravatar.com/avatar/def",
    qrzCredentialsSet: true,
    isAdmin: true,
  };

  it.each(Object.keys(CHANGED) as (keyof Account)[])("replaces the account when only %s differs", (field) => {
    const { result } = renderHook(() => useAccount());
    act(() => publishAccount(ACCOUNT));
    const known = result.current;
    expect(CHANGED[field]).not.toBe(ACCOUNT[field]);

    act(() => publishAccount({ ...ACCOUNT, [field]: CHANGED[field] }));

    expect(result.current).not.toBe(known);
    expect(result.current?.[field]).toBe(CHANGED[field]);
  });

  it("counts an identical publish as a publish, so a read it overtook still yields", () => {
    act(() => publishAccount(ACCOUNT));
    const before = accountRevision();

    act(() => publishAccount({ ...ACCOUNT }));

    expect(accountRevision()).toBe(before + 1);
  });

  it("returns to unknown on reset, so one test's account never leaks into the next", () => {
    const { result } = renderHook(() => useAccount());
    act(() => publishAccount(ACCOUNT));
    expect(result.current).toEqual(ACCOUNT);

    act(() => resetAccountStoreForTests());

    expect(result.current).toBeUndefined();
  });
});

describe("accountStore sign-out generation", () => {
  it("moves on every sign-out, and on nothing else", () => {
    const start = signOutGeneration();
    act(() => publishAccount(ACCOUNT));
    expect(signOutGeneration()).toBe(start);

    act(() => publishAccount(null));
    const afterFirst = signOutGeneration();
    expect(afterFirst).toBeGreaterThan(start);

    act(() => publishAccount({ ...ACCOUNT, displayName: "Maria" }));
    expect(signOutGeneration()).toBe(afterFirst);

    act(() => publishAccount(null));
    const afterSecond = signOutGeneration();
    expect(afterSecond).toBeGreaterThan(afterFirst);

    // A further sign-out counts even though the store already reads signed out.
    act(() => publishAccount(null));
    expect(signOutGeneration()).toBeGreaterThan(afterSecond);
  });

  it("does not move when a failed session check settles the unknown as signed out", async () => {
    const { settleUnknownAsSignedOut } = await import("./accountStore");
    const start = signOutGeneration();
    act(() => settleUnknownAsSignedOut());
    expect(signOutGeneration()).toBe(start);
  });

  it("starts again from its first value after the test reset", () => {
    const fresh = signOutGeneration();
    act(() => publishAccount(null));
    act(() => resetAccountStoreForTests());
    expect(signOutGeneration()).toBe(fresh);
  });
});
