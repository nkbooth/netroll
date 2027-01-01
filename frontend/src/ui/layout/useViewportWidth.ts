// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useSyncExternalStore } from "react";

const subscribe = (onChange: () => void): (() => void) => {
  window.addEventListener("resize", onChange);
  return () => window.removeEventListener("resize", onChange);
};

const readWidth = (): number => window.innerWidth;

/** The window's width in CSS px, re-read on every resize. */
export function useViewportWidth(): number {
  return useSyncExternalStore(subscribe, readWidth, readWidth);
}
