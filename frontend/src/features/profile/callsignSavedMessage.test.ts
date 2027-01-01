// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import { callsignSavedMessage } from "./callsignSavedMessage";

describe("callsignSavedMessage", () => {
  it("names the saved callsign", () => {
    expect(callsignSavedMessage("W1AW")).toContain("W1AW");
    expect(callsignSavedMessage("K2ABC/P")).toContain("K2ABC/P");
  });

  it("differs by callsign, so the confirmation is never one fixed line", () => {
    expect(callsignSavedMessage("W1AW")).not.toBe(callsignSavedMessage("N1CCK"));
  });
});
