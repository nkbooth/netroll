// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/** The auth API, and the signed-in account's wire shape. */

import { SLOW_REQUEST_TIMEOUT_MS, requestJson, requestJsonOrNull, requestNothing } from "../../api/client";
import type { BotMitigationFields } from "../botMitigation/botMitigation";

export { ProblemError } from "../../api/problem";
export type { Problem } from "../../api/problem";

/** The signed-in account as returned by the API (camelCase wire). */
export interface Account {
  id: string;
  email: string;
  emailVerifiedAt: string | null;
  /** Whether the consent gate must be shown before gated actions. */
  consentRequired: boolean;
  /** The terms version the server currently requires — never hardcoded. */
  requiredTermsVersion: string;
  /** The operator's reserved base callsign, or `null` before one is set. */
  callsign: string | null;
  /** Chosen display name, or `null` before one is set. */
  displayName: string | null;
  /** Free-text location ("Hartford, CT"), or `null` before one is set. */
  location: string | null;
  /** Canonical Maidenhead grid locator (`FN31pr`), or `null` before set. */
  grid: string | null;
  /** User-supplied HTTPS avatar URL, or `null` before one is set. */
  avatarUrl: string | null;
  /** Always present — derived server-side from the account email. */
  gravatarUrl: string;
  /**
   * Whether QRZ callbook credentials are stored. Write-only: the
   * stored callsign/password are never returned — only this boolean.
   */
  qrzCredentialsSet: boolean;
  /**
   * Whether this account is a platform admin (the backend `AccountBody`'s
   * `isAdmin`, from the boot `ADMIN_ACCOUNT_EMAILS` allowlist). Drives whether
   * the shell offers the admin entry at all; the server gate is the authority.
   */
  isAdmin: boolean;
}

/** Requests a magic link for `email`. Resolves on 202. */
export async function requestMagicLink(
  email: string,
  bot?: BotMitigationFields,
): Promise<void> {
  return requestNothing("/api/magic-links", {
    method: "POST",
    json: { email, ...bot },
    timeoutMs: SLOW_REQUEST_TIMEOUT_MS,
  });
}

/** Consumes a magic-link token, establishing the cookie session. */
export async function createSession(token: string): Promise<Account> {
  return requestJson("/api/sessions", { method: "POST", json: { token } });
}

/** The current account, or null when signed out (401 is not an error). */
export async function fetchCurrentAccount(): Promise<Account | null> {
  return requestJsonOrNull("/api/accounts/me", 401);
}

/** Revokes the current session server-side (sign-out). */
export async function deleteCurrentSession(): Promise<void> {
  return requestNothing("/api/sessions/current", { method: "DELETE" }, [401]);
}
