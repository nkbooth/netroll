// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useRosterAnnouncements } from "./rosterAnnouncements";

afterEach(() => {
  window.localStorage.clear();
  vi.restoreAllMocks();
});

describe("useRosterAnnouncements", () => {
  it("defaults to arrivals only", () => {
    const { result } = renderHook(() => useRosterAnnouncements());
    expect(result.current[0]).toBe("arrivals");
  });

  it("remembers a viewer's choice in this browser", () => {
    const first = renderHook(() => useRosterAnnouncements());
    act(() => first.result.current[1]("all"));
    expect(first.result.current[0]).toBe("all");

    const later = renderHook(() => useRosterAnnouncements());
    expect(later.result.current[0]).toBe("all");
  });

  it("reads an unknown stored value as the default", () => {
    window.localStorage.setItem("netroll.rosterAnnouncements", "loud");
    const { result } = renderHook(() => useRosterAnnouncements());
    expect(result.current[0]).toBe("arrivals");
  });

  it("still changes for this page when the browser refuses to save the choice", () => {
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new DOMException("denied", "QuotaExceededError");
    });
    const { result } = renderHook(() => useRosterAnnouncements());
    act(() => result.current[1]("off"));
    expect(result.current[0]).toBe("off");
  });

  it("falls back to the default, without throwing, when the browser refuses storage", () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new DOMException("denied", "SecurityError");
    });
    const { result } = renderHook(() => useRosterAnnouncements());
    expect(result.current[0]).toBe("arrivals");
  });

  it("is one setting per page: changing it in one place changes it everywhere", () => {
    const menu = renderHook(() => useRosterAnnouncements());
    const digest = renderHook(() => useRosterAnnouncements());
    act(() => menu.result.current[1]("off"));
    expect(digest.result.current[0]).toBe("off");
    act(() => digest.result.current[1]("all"));
    expect(menu.result.current[0]).toBe("all");
  });
});
