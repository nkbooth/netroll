// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { vi } from "vitest";
import type { Mock } from "vitest";

/**
 * `fetch` stubs for a server that never answers. A hung request settles only
 * when its own `signal` aborts, and then rejects as a real `fetch` does, so a
 * request with no bound hangs for good and a bounded one lets go.
 */

/** What a stubbed route answers: a response, `"hang"` for one that never comes, or `"hang-body"` for headers alone. */
export type RouteAnswer = Response | "hang" | "hang-body";

function abortError(): DOMException {
  return new DOMException("The operation was aborted.", "AbortError");
}

/** A promise that never settles unless `signal` aborts, then rejects with its reason, as a real `fetch` does. */
export function untilAborted(signal: AbortSignal | null | undefined): Promise<never> {
  return new Promise<never>((_, reject) => {
    if (signal === null || signal === undefined) {
      return;
    }
    // A real fetch rejects with the signal's reason, which defaults to an AbortError.
    if (signal.aborted) {
      reject(signal.reason ?? abortError());
      return;
    }
    signal.addEventListener("abort", () => reject(signal.reason ?? abortError()), { once: true });
  });
}

/** A response whose headers have arrived and whose body never does unless `signal` aborts. */
export function hangingBody(signal: AbortSignal | null | undefined, status = 200): Response {
  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      signal?.addEventListener("abort", () => controller.error(signal.reason ?? abortError()), { once: true });
    },
  });
  return new Response(body, {
    status,
    headers: { "content-type": status >= 400 ? "application/problem+json" : "application/json" },
  });
}

/**
 * A `fetch` stub routed by URL and method: `answer` says what each request gets.
 * The default answers every request with a hang.
 */
export function routedFetch(
  answer: (url: string, init: RequestInit | undefined) => RouteAnswer = () => "hang",
): Mock<(input: string, init?: RequestInit) => Promise<Response>> {
  return vi.fn((input: string, init?: RequestInit): Promise<Response> => {
    const answered = answer(input, init);
    if (answered === "hang") {
      return untilAborted(init?.signal);
    }
    if (answered === "hang-body") {
      return Promise.resolve(hangingBody(init?.signal));
    }
    return Promise.resolve(answered);
  });
}
