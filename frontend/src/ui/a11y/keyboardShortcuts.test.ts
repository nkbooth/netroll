// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useKeyboardShortcuts } from "./keyboardShortcuts";

afterEach(() => {
  window.localStorage.clear();
  vi.restoreAllMocks();
});

describe("useKeyboardShortcuts", () => {
  it("defaults to on", () => {
    const { result } = renderHook(() => useKeyboardShortcuts());
    expect(result.current[0]).toBe(true);
  });

  it("remembers a viewer's choice in this browser", () => {
    const first = renderHook(() => useKeyboardShortcuts());
    act(() => first.result.current[1](false));
    expect(first.result.current[0]).toBe(false);

    const later = renderHook(() => useKeyboardShortcuts());
    expect(later.result.current[0]).toBe(false);
  });

  it("still turns off for this page when the browser refuses to save the choice", () => {
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new DOMException("denied", "QuotaExceededError");
    });
    const { result } = renderHook(() => useKeyboardShortcuts());
    act(() => result.current[1](false));
    expect(result.current[0]).toBe(false);
  });

  it("stays on, without throwing, when the browser refuses storage", () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new DOMException("denied", "SecurityError");
    });
    const { result } = renderHook(() => useKeyboardShortcuts());
    expect(result.current[0]).toBe(true);
  });

  it("is one setting per page: turning it off in one place turns it off everywhere", () => {
    const legend = renderHook(() => useKeyboardShortcuts());
    const bar = renderHook(() => useKeyboardShortcuts());
    act(() => legend.result.current[1](false));
    expect(bar.result.current[0]).toBe(false);
    act(() => bar.result.current[1](true));
    expect(legend.result.current[0]).toBe(true);
  });
});
