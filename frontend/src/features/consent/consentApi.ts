// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/** The consent API. */

import { requestNothing } from "../../api/client";

/**
 * Records consent to `termsVersion` for the signed-in account. Resolves on
 * 201 (idempotent server-side); a stale version rejects with
 * `/errors/consent-version-mismatch`.
 */
export async function recordConsent(termsVersion: string): Promise<void> {
  return requestNothing("/api/consents", { method: "POST", json: { termsVersion } });
}
