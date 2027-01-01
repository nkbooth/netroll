// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/**
 * Account self-deletion. The delete revokes every session, so a 401 means the session is already
 * gone, and it resolves like `deleteCurrentSession` does.
 */

import { requestNothing } from "../../api/client";

/**
 * Soft-deletes the signed-in account into the undelete window. Resolves on a
 * 204 (or a 401 — already signed out); any other non-OK response throws
 * `ProblemError`.
 */
export async function deleteAccount(): Promise<void> {
  return requestNothing("/api/accounts/me", { method: "DELETE" }, [401]);
}
