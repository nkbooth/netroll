// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { useDecisionStatus } from "./decisionStatus";

describe("useDecisionStatus", () => {
  it("shows a confirmation while no failure stands", () => {
    const { result } = renderHook(() => useDecisionStatus());
    act(() => result.current.confirm("first"));
    expect(result.current.text).toBe("first");
    act(() => result.current.confirm("second"));
    expect(result.current.text).toBe("second");
  });

  it("keeps a failure standing past a later confirmation", () => {
    const { result } = renderHook(() => useDecisionStatus());
    act(() => result.current.reportFailure("failed"));
    act(() => result.current.confirm("ok"));
    expect(result.current.text).toBe("failed");
  });

  it("replaces a standing failure with a later failure", () => {
    const { result } = renderHook(() => useDecisionStatus());
    act(() => result.current.reportFailure("one"));
    act(() => result.current.reportFailure("two"));
    expect(result.current.text).toBe("two");
  });

  it("lets a confirmation through once the operator acts again", () => {
    const { result } = renderHook(() => useDecisionStatus());
    act(() => result.current.reportFailure("failed"));
    act(() => result.current.liftHold());
    expect(result.current.text).toBe("failed");
    act(() => result.current.confirm("ok"));
    expect(result.current.text).toBe("ok");
  });

  it("sets text without lifting the hold", () => {
    const { result } = renderHook(() => useDecisionStatus());
    act(() => result.current.reportFailure("failed"));
    act(() => result.current.set("action ran"));
    expect(result.current.text).toBe("action ran");
    act(() => result.current.confirm("echo"));
    expect(result.current.text).toBe("action ran");
  });

  it("keeps its functions stable across renders, so effects can depend on them", () => {
    const { result } = renderHook(() => useDecisionStatus());
    const first = result.current;
    act(() => result.current.confirm("x"));
    expect(result.current.confirm).toBe(first.confirm);
    expect(result.current.reportFailure).toBe(first.reportFailure);
    expect(result.current.liftHold).toBe(first.liftHold);
    expect(result.current.set).toBe(first.set);
  });
});
