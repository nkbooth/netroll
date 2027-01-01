// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/**
 * The identifying-email change flow. The request half needs the session; the confirm half is
 * token-scoped and public, opened from the new mailbox and possibly with no session.
 */

import { SLOW_REQUEST_TIMEOUT_MS, requestJson, requestNothing } from "../../api/client";

/**
 * Requests a change of the identifying email to `email`. Resolves on 202
 * (the confirmation link has been mailed to the new address); non-OK
 * responses throw `ProblemError`.
 */
export async function requestEmailChange(email: string): Promise<void> {
  return requestNothing("/api/accounts/me/email-change", {
    method: "POST",
    json: { email },
    timeoutMs: SLOW_REQUEST_TIMEOUT_MS,
  });
}

/**
 * Consumes an email-change confirmation token, completing the move.
 * Resolves with the account's new identifying email on 200; non-OK
 * responses throw `ProblemError`.
 */
export async function confirmEmailChange(
  token: string,
): Promise<{ email: string }> {
  return requestJson("/api/email-changes", {
    method: "POST",
    json: { token },
    timeoutMs: SLOW_REQUEST_TIMEOUT_MS,
  });
}
