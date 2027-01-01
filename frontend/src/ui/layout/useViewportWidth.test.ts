// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useViewportWidth } from "./useViewportWidth";

const ORIGINAL_WIDTH = window.innerWidth;

function resizeTo(width: number): void {
  act(() => {
    window.innerWidth = width;
    window.dispatchEvent(new Event("resize"));
  });
}

afterEach(() => {
  window.innerWidth = ORIGINAL_WIDTH;
});

describe("useViewportWidth", () => {
  it("reads the window's width on first render", () => {
    window.innerWidth = 812;

    const { result } = renderHook(() => useViewportWidth());

    expect(result.current).toBe(812);
  });

  it("follows a resize without a remount", () => {
    window.innerWidth = 1280;
    const { result } = renderHook(() => useViewportWidth());

    resizeTo(390);
    expect(result.current).toBe(390);
    resizeTo(1024);
    expect(result.current).toBe(1024);
  });

  it("stops listening once unmounted", () => {
    const add = vi.spyOn(window, "addEventListener");
    const remove = vi.spyOn(window, "removeEventListener");
    const { unmount } = renderHook(() => useViewportWidth());
    const added = add.mock.calls.filter(([type]) => type === "resize").map(([, listener]) => listener);

    unmount();

    const removed = remove.mock.calls.filter(([type]) => type === "resize").map(([, listener]) => listener);
    add.mockRestore();
    remove.mockRestore();
    expect(added).toHaveLength(1);
    expect(removed).toEqual(added);
  });
});
