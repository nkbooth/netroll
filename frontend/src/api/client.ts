// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/**
 * The one place the app calls `fetch`. A request carries the session cookie, is sent once, and
 * settles within its bound, body included; a refusal or a timeout rejects with `ProblemError`.
 */

import { ProblemError, throwProblem } from "./problem";

/** How long a request may take, its body included, before it fails as timed out. */
export const REQUEST_TIMEOUT_MS = 10_000;

/**
 * The bound for a request that uploads a file, or that sends mail before it answers. It stays under
 * the server's own 30 s, so this side is the first to give up.
 */
export const SLOW_REQUEST_TIMEOUT_MS = 25_000;

// The server's own request timeout answers a 503 with the same slug;
// `problemMessages.ts` carries the one line for both.
const REQUEST_TIMEOUT_TYPE = "/errors/request-timeout";

/** What a request sends besides its URL, and how long it may take. */
export interface RequestOptions {
  /** GET when absent. */
  readonly method?: "POST" | "PUT" | "DELETE";
  /** Sent as the JSON body. */
  readonly json?: object;
  /** Sent as multipart. The browser writes its `content-type`, because only it knows the boundary. */
  readonly body?: FormData;
  /** Lets the request outlive the page that sent it. */
  readonly keepalive?: boolean;
  /** Replaces `REQUEST_TIMEOUT_MS`. */
  readonly timeoutMs?: number;
}

function toRequestInit({ method, json, body, keepalive }: RequestOptions): RequestInit {
  return {
    method,
    credentials: "same-origin",
    keepalive,
    ...(json === undefined
      ? { body }
      : { headers: { "content-type": "application/json" }, body: JSON.stringify(json) }),
  };
}

// The timer runs until `read` has finished with the body, so a response whose
// headers arrive and whose body never does still settles. A flag, not the
// error's name, marks the bound's own abort: any other abort passes through.
async function send<T>(
  url: string,
  options: RequestOptions,
  read: (response: Response) => Promise<T>,
): Promise<T> {
  const controller = new AbortController();
  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, options.timeoutMs ?? REQUEST_TIMEOUT_MS);
  try {
    return await read(await fetch(url, { ...toRequestInit(options), signal: controller.signal }));
  } catch (error: unknown) {
    if (timedOut) {
      throw new ProblemError({ type: REQUEST_TIMEOUT_TYPE, status: 0 });
    }
    throw error;
  } finally {
    clearTimeout(timer);
  }
}

async function parseJson<T>(response: Response): Promise<T> {
  if (!response.ok) {
    await throwProblem(response);
  }
  return (await response.json()) as T;
}

/** Sends a request and parses its JSON answer. A refusal rejects with `ProblemError`. */
export async function requestJson<T>(url: string, options: RequestOptions = {}): Promise<T> {
  return send(url, options, parseJson<T>);
}

/**
 * Sends a request whose answer is not read. A refusal rejects with `ProblemError`, unless its
 * status is in `alsoFine`: the refusals that mean the work is already done.
 */
export async function requestNothing(
  url: string,
  options: RequestOptions = {},
  alsoFine: readonly number[] = [],
): Promise<void> {
  return send(url, options, async (response) => {
    if (!response.ok && !alsoFine.includes(response.status)) {
      await throwProblem(response);
    }
  });
}

/**
 * Like `requestJson`, but resolves `null`, reading no body, when the status is `nullOn`: the one
 * that means "nothing here". `"refused"` stands for every refusal, for a caller that falls back
 * whatever the reason was.
 */
export async function requestJsonOrNull<T>(
  url: string,
  nullOn: number | "refused",
  options: RequestOptions = {},
): Promise<T | null> {
  return send(url, options, (response) => {
    const isNothing = nullOn === "refused" ? !response.ok : response.status === nullOn;
    return isNothing ? Promise.resolve(null) : parseJson<T>(response);
  });
}
