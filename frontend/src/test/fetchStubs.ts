// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { vi } from "vitest";
import type { Mock } from "vitest";

/** A JSON (or, at 400 and over, problem+json) response. A 204 has no body, whatever `body` is. */
export function jsonResponse(status: number, body: unknown): Response {
  return new Response(status === 204 ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": status >= 400 ? "application/problem+json" : "application/json" },
  });
}

/** A 204 answer. */
export function noContent(): Response {
  return new Response(null, { status: 204 });
}

/** Replaces `fetch` with a mock that resolves to `response`, whose body can be read once. */
export function stubFetch(response: Response): Mock {
  const mock = vi.fn().mockResolvedValue(response);
  vi.stubGlobal("fetch", mock);
  return mock;
}
