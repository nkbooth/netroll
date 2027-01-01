// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/**
 * The public abuse-report API. Unauthenticated: the "Report abuse" affordance lives on public
 * surfaces. Carries the same bot-mitigation fields (honeypot and form token) as sign-in.
 */

import { requestNothing } from "../../api/client";
import type { BotMitigationFields } from "../botMitigation/botMitigation";

/** The report a user submits. Only `body` is required. */
export interface AbuseReportInput {
  /** The free-text report. */
  body: string;
  /** Optional contact (email/callsign) the reporter chooses to leave. */
  reporterContact?: string;
  /** Optional URL the reporter was viewing. */
  contextUrl?: string;
}

/**
 * Submits an abuse report. Resolves on the server's neutral 202 acknowledgement
 * (no id is returned — no confirmation oracle); a rate-limit or validation
 * failure rejects with a `ProblemError` carrying the slug.
 */
export async function submitAbuseReport(
  input: AbuseReportInput,
  bot?: BotMitigationFields,
): Promise<void> {
  return requestNothing("/api/abuse-reports", { method: "POST", json: { ...input, ...bot } });
}
