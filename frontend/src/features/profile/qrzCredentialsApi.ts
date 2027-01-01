// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/**
 * The write-only QRZ credential surface. The stored callsign and password are NEVER fetched or
 * returned: only `qrzCredentialsSet` on the account body reveals whether they exist.
 */

import { requestNothing } from "../../api/client";

/**
 * Stores (or replaces) the signed-in account's QRZ callbook credentials. The
 * server seals them under envelope encryption; nothing is returned on success.
 * A 503 `/errors/crypto-unavailable` (no KEK on this instance) or a 422
 * `/errors/qrz-credentials-invalid` surfaces as a `ProblemError`.
 */
export async function setQrzCredentials(
  callsign: string,
  password: string,
): Promise<void> {
  return requestNothing("/api/accounts/me/qrz-credentials", {
    method: "PUT",
    json: { callsign, password },
  });
}

/**
 * Clears any stored QRZ credentials for the signed-in account. Idempotent on
 * the server; non-OK responses throw `ProblemError`.
 */
export async function clearQrzCredentials(): Promise<void> {
  return requestNothing("/api/accounts/me/qrz-credentials", { method: "DELETE" });
}
