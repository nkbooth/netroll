// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useState } from "react";

import { ProblemError } from "../auth/authApi";
import type { Problem } from "../auth/authApi";
import { fetchRecentCheckIns } from "./checkInHistoryApi";
import type { CheckInHistoryEntry } from "./checkInHistoryApi";

/**
 * The check-in-history section's accumulated state. `rows` grows by
 * appending each fetched page; `nextCursor` is `null` once the walk is done.
 */
export type CheckInHistoryState =
  | { status: "loading" }
  | {
      status: "success";
      rows: CheckInHistoryEntry[];
      nextCursor: string | null;
    }
  | { status: "error"; problem?: Problem };

/** The history list, its paging state and the loader behind "Load more". */
export interface CheckInHistory {
  readonly state: CheckInHistoryState;
  readonly pagingProblem: Problem | undefined;
  readonly pageLoading: boolean;
  readonly loadMore: () => Promise<void>;
}

/** Reads the account's own check-ins: the first page on mount, then one page per `loadMore`. */
export function useCheckInHistory(): CheckInHistory {
  // Recent check-ins: the caller's own self check-ins,
  // one keyset page at a time. Deliberately NOT `useAuthRequest` like the
  // saves on Profile — its `run()` resets to `loading` and REPLACES
  // `data`, which is right for a refetch and wrong for "Load more": it would
  // wipe the rows already on screen.
  const [checkInHistoryState, setCheckInHistoryState] =
    useState<CheckInHistoryState>({ status: "loading" });
  // Held apart from the list state so a failed NEXT page leaves the pages
  // already fetched intact — those rows are still valid and the cursor is
  // still resumable, so the failure belongs beside the list, not instead of it.
  const [checkInPagingProblem, setCheckInPagingProblem] = useState<
    Problem | undefined
  >(undefined);
  // "Load more" is not idempotent — a second press with the same cursor
  // re-fetches and re-appends the SAME page — so the affordance is withdrawn
  // while a page request is outstanding rather than left double-clickable.
  //
  // The withdrawal is `disabled={pageLoading}` on the button, in
  // RecentCheckInsSection, and that binding is the WHOLE mechanism: React
  // dispatches no click to a disabled button, even for a programmatic
  // `dispatchEvent`. `loadMore` deliberately carries no in-flight guard of its
  // own — one was tried and proven inert, because the loader is redefined per
  // render and closes over that render's flag, so two invocations originating
  // from one render both read `false`. If the loader ever gains a caller that
  // is NOT this disabled-gated button, that caller needs its own protection;
  // this flag will not supply it.
  const [checkInPageLoading, setCheckInPageLoading] = useState(false);

  useEffect(() => {
    let live = true;
    void (async () => {
      try {
        const page = await fetchRecentCheckIns();
        if (live) {
          setCheckInHistoryState({
            status: "success",
            rows: page.items,
            nextCursor: page.nextCursor,
          });
        }
      } catch (error) {
        if (live) {
          setCheckInHistoryState({
            status: "error",
            problem: error instanceof ProblemError ? error.problem : undefined,
          });
        }
      }
    })();
    return () => {
      live = false;
    };
  }, []);

  const loadMoreCheckIns = async (): Promise<void> => {
    if (
      checkInHistoryState.status !== "success" ||
      checkInHistoryState.nextCursor === null
    ) {
      return;
    }
    const { rows, nextCursor } = checkInHistoryState;
    setCheckInPagingProblem(undefined);
    setCheckInPageLoading(true);
    try {
      const page = await fetchRecentCheckIns(nextCursor);
      setCheckInHistoryState({
        status: "success",
        rows: [...rows, ...page.items],
        nextCursor: page.nextCursor,
      });
    } catch (error) {
      setCheckInPagingProblem(
        error instanceof ProblemError ? error.problem : undefined,
      );
    } finally {
      setCheckInPageLoading(false);
    }
  };

  return {
    state: checkInHistoryState,
    pagingProblem: checkInPagingProblem,
    pageLoading: checkInPageLoading,
    loadMore: loadMoreCheckIns,
  };
}
