// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

/** What the polite region says once a callsign is saved (the server's normalized value). */
export function callsignSavedMessage(callsign: string): string {
  return `Callsign saved, ${callsign}.`;
}
