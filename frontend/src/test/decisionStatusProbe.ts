// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act } from "@testing-library/react";

import type { DecisionStatus } from "../features/session/decisionStatus";

const PROBE = "probe";

/**
 * Whether a failure stands on a decision status, told by the status's own rule
 * rather than its wording: a success written now cannot replace a standing
 * failure. `shown` reads the text wherever the test sees it. Where no failure
 * stands the probe is left as the text, so read anything else first.
 */
export function failureStands(
  status: () => DecisionStatus | null,
  shown: () => string | null | undefined,
): boolean {
  act(() => status()?.confirm(PROBE));
  return shown() !== PROBE;
}
