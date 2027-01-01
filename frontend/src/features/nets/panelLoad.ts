// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { Problem } from "../auth/authApi";
import { ProblemError } from "../auth/authApi";

/**
 * Where an edit-mode sub-resource panel's read stands. Its write is a full
 * replace built from the panel's state, so only `loaded` may write: anything
 * else would send values the owner never saw stored.
 */
export type PanelLoad =
  | { status: "loading" }
  | { status: "loaded" }
  | { status: "failed"; problem: Problem | undefined };

/** Before the read answers. */
export const PANEL_LOADING: PanelLoad = { status: "loading" };
/** The only state that may write. */
export const PANEL_LOADED: PanelLoad = { status: "loaded" };

/** The failed state for a read that threw `error`. */
export function failedLoad(error: unknown): PanelLoad {
  return {
    status: "failed",
    problem: error instanceof ProblemError ? error.problem : undefined,
  };
}
