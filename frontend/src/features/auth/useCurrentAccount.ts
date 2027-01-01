// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useCallback, useEffect, useState } from "react";

import { accountRevision, publishAccount, settleUnknownAsSignedOut, useAccount } from "./accountStore";
import { deleteCurrentSession, fetchCurrentAccount } from "./authApi";
import type { Account } from "./authApi";

/**
 * Session awareness for the shell and the pages that ask who is signed in:
 * reads the shared account store, refreshes it from `/api/accounts/me` on
 * mount, and exposes sign-out. A failed session check reads as signed-out
 * while nothing else is known (the shell never blocks on auth) and leaves a
 * known account alone; `loading` is surfaced so the shell can avoid flashing
 * "Sign in" at a user whose session is still being checked.
 */
export function useCurrentAccount(): {
  account: Account | null;
  loading: boolean;
  signOutFailed: boolean;
  signOut: () => Promise<void>;
} {
  const known = useAccount();
  const [signOutFailed, setSignOutFailed] = useState(false);

  useEffect(() => {
    let cancelled = false;
    const startedAt = accountRevision();
    // A publish while this read was in flight (a sign-in, a save) is newer
    // than whatever the read returns, so the read yields to it.
    const settle = (account: Account | null): void => {
      if (!cancelled && accountRevision() === startedAt) {
        publishAccount(account);
      }
    };
    fetchCurrentAccount()
      .then(settle)
      .catch(() => {
        // A 5xx or a dropped connection says nothing about the session, so
        // it must not sign out an account another read or a sign-in put there.
        if (!cancelled) {
          settleUnknownAsSignedOut();
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const signOut = useCallback(async () => {
    setSignOutFailed(false);
    try {
      await deleteCurrentSession();
      publishAccount(null);
    } catch {
      // The server session was never revoked and the cookie is still live;
      // clearing local state would show a signed-out UI the next reload
      // silently contradicts. Stay signed in and say so.
      setSignOutFailed(true);
    }
  }, []);

  return { account: known ?? null, loading: known === undefined, signOutFailed, signOut };
}
