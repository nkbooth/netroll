// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/** Profile management: the descriptive fields and the uploaded avatar. */

import { SLOW_REQUEST_TIMEOUT_MS, requestJson } from "../../api/client";
import type { Account } from "../auth/authApi";

/** PUT full-replace body: `null` (or an omitted key) clears a field. */
export interface ProfileFields {
  displayName?: string | null;
  location?: string | null;
  grid?: string | null;
  avatarUrl?: string | null;
}

/**
 * Replaces the signed-in account's profile fields. Resolves with the full
 * account body (the server-normalized grid included) on 200; non-OK
 * responses throw `ProblemError`.
 */
export async function updateProfile(fields: ProfileFields): Promise<Account> {
  return requestJson("/api/accounts/me/profile", { method: "PUT", json: fields });
}

/**
 * Uploads `file` as the signed-in account's avatar, resolving with the updated
 * account (its `avatarUrl` now the stored same-origin path).
 *
 * No `content-type` header is set on purpose: the browser must generate one
 * with the multipart boundary, and hand-setting `multipart/form-data` omits
 * that boundary — the server then cannot parse the body at all.
 */
export async function uploadAvatar(file: File): Promise<Account> {
  const body = new FormData();
  body.append("file", file);
  return requestJson("/api/accounts/me/avatar", {
    method: "POST",
    body,
    timeoutMs: SLOW_REQUEST_TIMEOUT_MS,
  });
}

/**
 * Removes an uploaded avatar, falling the account back to its Gravatar.
 * Leaves an externally-hosted `avatarUrl` untouched (the server decides).
 */
export async function removeAvatar(): Promise<Account> {
  return requestJson("/api/accounts/me/avatar", { method: "DELETE" });
}

/**
 * The client half of the avatar default rule: the custom avatar wins,
 * else the server-derived Gravatar. Named (not inlined JSX) so the rule
 * stays testable.
 */
export function effectiveAvatarUrl(
  account: Pick<Account, "avatarUrl" | "gravatarUrl">,
): string {
  return account.avatarUrl ?? account.gravatarUrl;
}
