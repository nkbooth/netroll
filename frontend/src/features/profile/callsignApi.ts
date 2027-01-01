// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/** Callsign reservation and change. */

import { requestJson } from "../../api/client";
import type { Account } from "../auth/authApi";

/**
 * Reserves or changes the signed-in account's callsign. Resolves with the
 * full account body (the server-normalized callsign included) on 200;
 * non-OK responses throw `ProblemError`.
 */
export async function setCallsign(callsign: string): Promise<Account> {
  return requestJson("/api/accounts/me/callsign", { method: "PUT", json: { callsign } });
}
