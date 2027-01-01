// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

/** How a tracked call settled; `value` or `error` is present once it has. */
export interface Outcome {
  settled: boolean;
  value?: unknown;
  error?: unknown;
}

/** Starts `call`, recording how it settles without letting a rejection go unhandled. */
export function track(call: () => Promise<unknown>): Outcome {
  const outcome: Outcome = { settled: false };
  void call().then(
    (value) => {
      outcome.settled = true;
      outcome.value = value;
    },
    (error: unknown) => {
      outcome.settled = true;
      outcome.error = error;
    },
  );
  return outcome;
}
