// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useSyncExternalStore } from "react";

import type { Account } from "./authApi";

/**
 * The one client-side record of who is signed in. A module store rather than a
 * context, so a page rendered alone in its test needs no provider; every place
 * that learns of an account change (sign-in, Profile, deletion, sign-out)
 * publishes here, and the shell's header and callsign banner follow it.
 */

type Listener = () => void;

const listeners = new Set<Listener>();
// undefined = not yet known; null = signed out.
let current: Account | null | undefined = undefined;
let revision = 0;
let signOuts = 0;

const subscribe = (listener: Listener): (() => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};

const getSnapshot = (): Account | null | undefined => current;

function notify(): void {
  for (const listener of listeners) {
    listener();
  }
}

// Every page mount re-reads the account; an answer that repeats what is known
// must not hand out a new object, or every effect keyed on it runs again.
function sameAccount(known: Account | null | undefined, next: Account | null): boolean {
  if (known === null || known === undefined || next === null) {
    return known === next;
  }
  const keys = Object.keys(next) as (keyof Account)[];
  return Object.keys(known).length === keys.length && keys.every((key) => known[key] === next[key]);
}

/**
 * Replaces the known account: an account, or `null` for signed out. Always
 * counts as a publish, so a read it overtook yields, but subscribers are only
 * told when a field differs.
 */
export function publishAccount(account: Account | null): void {
  revision += 1;
  // Every sign-out counts, one onto a store already signed out included: a
  // request begun before any of them is stale.
  if (account === null) {
    signOuts += 1;
  }
  if (sameAccount(current, account)) {
    return;
  }
  current = account;
  notify();
}

/**
 * A session check that failed (not a 401) reads as signed out only while
 * nothing is known; it never replaces an account or a sign-out. Deliberately
 * not a publish: it leaves the revision alone, so another mount's check that
 * was in flight beside it and then succeeds still lands. The shell may show
 * signed out for the moment between the two answers; that is intended.
 */
export function settleUnknownAsSignedOut(): void {
  if (current !== undefined) {
    return;
  }
  current = null;
  notify();
}

/** How many sign-outs there have been, so a request that began before one can tell. */
export function signOutGeneration(): number {
  return signOuts;
}

/** How many publishes there have been, so a slow read can tell it was overtaken. */
export function accountRevision(): number {
  return revision;
}

/** The known account: `undefined` until known, `null` when signed out. */
export function useAccount(): Account | null | undefined {
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}

/** Empties the store between tests, as `resetAppConfigForTests` does. */
export function resetAccountStoreForTests(): void {
  current = undefined;
  revision = 0;
  signOuts = 0;
  notify();
}
