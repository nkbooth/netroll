// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { afterEach, describe, expect, it, vi } from "vitest";

import { deleteAccount } from "./accountDeletionApi";
import { jsonResponse, noContent, stubFetch } from "../../test/fetchStubs";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("deleteAccount", () => {
  it("DELETEs /api/accounts/me with same-origin credentials and resolves on 204", async () => {
    const mock = stubFetch(noContent());

    await expect(deleteAccount()).resolves.toBeUndefined();

    const [url, init] = mock.mock.calls[0] as [string, RequestInit];
    expect(url).toBe("/api/accounts/me");
    expect(init.method).toBe("DELETE");
    expect(init.credentials).toBe("same-origin");
  });

  it("treats a 401 as already-signed-out and resolves rather than throwing", async () => {
    stubFetch(jsonResponse(401, { type: "/errors/unauthenticated", status: 401 }));

    await expect(deleteAccount()).resolves.toBeUndefined();
  });

  it("surfaces an unexpected failure as a ProblemError carrying the slug", async () => {
    stubFetch(jsonResponse(500, { type: "/errors/internal", status: 500 }));

    await expect(deleteAccount()).rejects.toMatchObject({
      problem: { type: "/errors/internal" },
    });
  });
});
