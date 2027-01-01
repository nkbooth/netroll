// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { hangingBody, routedFetch } from "../test/hangingFetch";
import { track } from "../test/trackSettling";
import { requestJson, requestJsonOrNull, requestNothing } from "./client";
import type { RequestOptions } from "./client";
import { ProblemError } from "./problem";
import { jsonResponse } from "../test/fetchStubs";

const TIMEOUT_PROBLEM = { type: "/errors/request-timeout", status: 0 };
const REFUSAL = { type: "/errors/stale-version", status: 409, detail: "d" };

/** Each way in, as one call shape: the rules below hold for all three. */
const WAYS_IN: ReadonlyArray<readonly [string, (options?: RequestOptions) => Promise<unknown>]> = [
  ["requestJson", (options) => requestJson("/api/x", options)],
  ["requestNothing", (options) => requestNothing("/api/x", options)],
  ["requestJsonOrNull", (options) => requestJsonOrNull("/api/x", 404, options)],
];

function stubFetchWith(answer: () => Response) {
  const fetchMock = vi.fn((_url: string, _init?: RequestInit) => Promise.resolve(answer()));
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

function problemOf(error: unknown): unknown {
  return error instanceof ProblemError ? error.problem : error;
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe.each(WAYS_IN)("%s: what is sent", (_, send) => {
  it("sends the URL and the cookie, and no body or header it was not given", async () => {
    const fetchMock = stubFetchWith(() => jsonResponse(200, {}));

    await send();

    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe("/api/x");
    expect(init?.credentials).toBe("same-origin");
    expect(init?.method ?? "GET").toBe("GET");
    expect(init?.body ?? null).toBeNull();
    expect([...new Headers(init?.headers).keys()]).toEqual([]);
    expect(init?.keepalive ?? false).toBe(false);
  });

  it("sends `json` as a JSON body, dropping undefined fields and keeping null ones", async () => {
    const fetchMock = stubFetchWith(() => jsonResponse(200, {}));

    await send({ method: "PUT", json: { kept: null, dropped: undefined, n: 1 } });

    const init = fetchMock.mock.calls[0][1];
    expect(init?.method).toBe("PUT");
    expect([...new Headers(init?.headers)]).toEqual([["content-type", "application/json"]]);
    expect(init?.body).toBe('{"kept":null,"n":1}');
  });

  it("sends `body` as it is, leaving its content-type to the browser", async () => {
    const fetchMock = stubFetchWith(() => jsonResponse(200, {}));
    const form = new FormData();

    await send({ method: "POST", body: form });

    const init = fetchMock.mock.calls[0][1];
    expect(init?.method).toBe("POST");
    expect(init?.body).toBe(form);
    expect([...new Headers(init?.headers).keys()]).toEqual([]);
  });

  it("passes keepalive through", async () => {
    const fetchMock = stubFetchWith(() => jsonResponse(200, {}));

    await send({ method: "DELETE", keepalive: true });

    expect(fetchMock.mock.calls[0][1]?.keepalive).toBe(true);
  });
});

describe.each(WAYS_IN)("%s: failures", (_, send) => {
  it("rejects a refusal with the problem the server sent", async () => {
    stubFetchWith(() => jsonResponse(409, REFUSAL));

    const outcome = track(() => send());
    await vi.advanceTimersByTimeAsync(0);

    expect(problemOf(outcome.error)).toEqual(REFUSAL);
  });

  it("rejects a refusal that carries no problem as unknown, with its status", async () => {
    stubFetchWith(() => new Response("<html>", { status: 502 }));

    const outcome = track(() => send());
    await vi.advanceTimersByTimeAsync(0);

    expect(problemOf(outcome.error)).toEqual({ type: "/errors/unknown", status: 502 });
  });

  it.each([
    ["a network failure", new TypeError("Failed to fetch")],
    ["an abort the bound did not make", new DOMException("The operation was aborted.", "AbortError")],
  ])("passes %s through unchanged and leaves no timer", async (_name, failure) => {
    vi.stubGlobal("fetch", vi.fn(() => Promise.reject(failure)));

    const outcome = track(() => send());
    await vi.advanceTimersByTimeAsync(0);

    expect(outcome.error).toBe(failure);
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe.each(WAYS_IN)("%s: the bound", (_, send) => {
  it.each([
    ["the default", undefined, 10_000],
    ["the caller's own", 300, 300],
  ])("times out at %s, not before, and sends once", async (_name, timeoutMs, bound) => {
    const fetchMock = routedFetch();
    vi.stubGlobal("fetch", fetchMock);

    const outcome = track(() => send({ timeoutMs }));
    await vi.advanceTimersByTimeAsync(bound - 1);
    expect(outcome.settled).toBe(false);
    await vi.advanceTimersByTimeAsync(1);

    expect(problemOf(outcome.error)).toEqual(TIMEOUT_PROBLEM);
    await vi.advanceTimersByTimeAsync(bound);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("times out a refusal whose problem never arrives", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn((_url: string, init?: RequestInit) => Promise.resolve(hangingBody(init?.signal, 500))),
    );

    const outcome = track(() => send());
    await vi.advanceTimersByTimeAsync(9_999);
    expect(outcome.settled).toBe(false);
    await vi.advanceTimersByTimeAsync(1);

    expect(problemOf(outcome.error)).toEqual(TIMEOUT_PROBLEM);
  });

  it("aborts the request it gives up on, and not before", async () => {
    const fetchMock = routedFetch();
    vi.stubGlobal("fetch", fetchMock);

    track(() => send());
    await vi.advanceTimersByTimeAsync(9_999);
    const signal = fetchMock.mock.calls[0][1]?.signal;
    expect(signal?.aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(1);

    expect(signal?.aborted).toBe(true);
  });

  it("counts the bound from the send, not from the headers", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(
        (_url: string, init?: RequestInit) =>
          new Promise<Response>((resolve) => {
            setTimeout(() => {
              resolve(hangingBody(init?.signal, 500));
            }, 6_000);
          }),
      ),
    );

    const outcome = track(() => send());
    await vi.advanceTimersByTimeAsync(9_999);
    expect(outcome.settled).toBe(false);
    await vi.advanceTimersByTimeAsync(1);

    expect(problemOf(outcome.error)).toEqual(TIMEOUT_PROBLEM);
  });

  it.each([
    ["answered", () => jsonResponse(200, {})],
    ["refused", () => jsonResponse(409, REFUSAL)],
  ])("leaves no timer and never aborts once %s", async (_name, answer) => {
    const fetchMock = stubFetchWith(answer);

    const outcome = track(() => send());
    await vi.advanceTimersByTimeAsync(0);

    expect(outcome.settled).toBe(true);
    expect(vi.getTimerCount()).toBe(0);
    const signal = fetchMock.mock.calls[0][1]?.signal;
    expect(signal).toBeInstanceOf(AbortSignal);
    await vi.advanceTimersByTimeAsync(20_000);
    expect(signal?.aborted).toBe(false);
  });
});

describe("what a success answers", () => {
  it.each([
    ["requestJson", () => requestJson("/api/x")],
    ["requestJsonOrNull", () => requestJsonOrNull("/api/x", 404)],
  ] as const)("%s parses the body, and times out one that never arrives", async (_, call) => {
    stubFetchWith(() => jsonResponse(200, { a: 1 }));
    await expect(call()).resolves.toEqual({ a: 1 });

    vi.stubGlobal("fetch", routedFetch(() => "hang-body"));
    const outcome = track(call);
    await vi.advanceTimersByTimeAsync(9_999);
    expect(outcome.settled).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    expect(problemOf(outcome.error)).toEqual(TIMEOUT_PROBLEM);
  });

  it("requestNothing does not wait for a body it will not read", async () => {
    vi.stubGlobal("fetch", routedFetch(() => "hang-body"));

    const outcome = track(() => requestNothing("/api/x"));
    await vi.advanceTimersByTimeAsync(0);

    expect(outcome).toEqual({ settled: true, value: undefined });
  });
});

describe("statuses that are not failures", () => {
  it.each([401, 404])("requestNothing takes a listed %i as done", async (status) => {
    stubFetchWith(() => jsonResponse(status, { type: "/errors/x", status }));

    await expect(requestNothing("/api/x", {}, [401, 404])).resolves.toBeUndefined();
  });

  it("requestNothing takes a listed status as done without reading its body", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn((_url: string, init?: RequestInit) => Promise.resolve(hangingBody(init?.signal, 401))),
    );

    const outcome = track(() => requestNothing("/api/x", {}, [401]));
    await vi.advanceTimersByTimeAsync(0);

    expect(outcome).toEqual({ settled: true, value: undefined });
  });

  it.each([
    [404, 401],
    [401, 404],
    [204, 401],
  ])("requestJsonOrNull asked for %i refuses a %i", async (nullOn, status) => {
    stubFetchWith(() => jsonResponse(status, { type: "/errors/x", status }));

    const outcome = track(() => requestJsonOrNull("/api/x", nullOn));
    await vi.advanceTimersByTimeAsync(0);

    expect(problemOf(outcome.error)).toEqual({ type: "/errors/x", status });
  });

  it("requestNothing refuses a status that is not listed", async () => {
    stubFetchWith(() => jsonResponse(409, REFUSAL));

    await expect(requestNothing("/api/x", {}, [401, 404])).rejects.toBeInstanceOf(ProblemError);
  });

  it("requestJsonOrNull answers null for a refusal status, without reading its body", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn((_url: string, init?: RequestInit) => Promise.resolve(hangingBody(init?.signal, 401))),
    );

    const outcome = track(() => requestJsonOrNull("/api/x", 401));
    await vi.advanceTimersByTimeAsync(0);

    expect(outcome).toEqual({ settled: true, value: null });
  });

  it("requestJsonOrNull asked for \"refused\" answers null for any refusal, without reading its body", async () => {
    for (const status of [401, 404, 429, 500]) {
      vi.stubGlobal(
        "fetch",
        vi.fn((_url: string, init?: RequestInit) => Promise.resolve(hangingBody(init?.signal, status))),
      );

      const outcome = track(() => requestJsonOrNull("/api/x", "refused"));
      await vi.advanceTimersByTimeAsync(0);

      expect(outcome).toEqual({ settled: true, value: null });
    }
  });

  it("requestJsonOrNull asked for \"refused\" still parses an answer and times out", async () => {
    stubFetchWith(() => jsonResponse(200, { a: 1 }));
    await expect(requestJsonOrNull("/api/x", "refused")).resolves.toEqual({ a: 1 });

    vi.stubGlobal("fetch", routedFetch());
    const outcome = track(() => requestJsonOrNull("/api/x", "refused"));
    await vi.advanceTimersByTimeAsync(10_000);

    expect(problemOf(outcome.error)).toEqual(TIMEOUT_PROBLEM);
  });

  it("requestJsonOrNull answers null for a 204, which has no body to parse", async () => {
    stubFetchWith(() => new Response(null, { status: 204 }));

    await expect(requestJsonOrNull("/api/x", 204)).resolves.toBeNull();
  });
});

describe("ProblemError", () => {
  it("names itself and takes the problem's title as its message, or its type when there is none", () => {
    const titled = new ProblemError({ type: "/errors/x", title: "T", status: 400 });
    const untitled = new ProblemError({ type: "/errors/x", status: 400 });

    expect([titled.name, titled.message, untitled.message]).toEqual(["ProblemError", "T", "/errors/x"]);
  });
});
