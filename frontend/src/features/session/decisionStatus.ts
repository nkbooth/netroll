// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// The console's one decision status (live-region channel 1): the result of this
// operator's own strip and bar actions, and the hold that keeps a failure up.

import { useMemo, useRef, useState } from "react";

/** Channel 1's text and the four ways it changes. */
export interface DecisionStatus {
  /** What the region says now. */
  readonly text: string;
  /**
   * Which write the text came from. Every write takes the next number, the same
   * words twice included, so a caller can tell its own line is still the one shown.
   */
  readonly seq: number;
  /** Replaces the text, leaving a standing failure's hold as it is. */
  readonly set: (message: string) => void;
  /** A success: shown unless a failure stands, which it never replaces. Returns its write's `seq`, or `null` when not shown. */
  readonly confirm: (message: string) => number | null;
  /** A failure: shown, and it stands until the operator acts again. */
  readonly reportFailure: (message: string) => void;
  /** The operator acted (a keystroke in the bar, a strip decision): a failure stops standing. */
  readonly liftHold: () => void;
}

interface Line {
  readonly text: string;
  readonly seq: number;
}

/** One console's decision status; the strip renders it, the bar and the strip report into it. */
export function useDecisionStatus(): DecisionStatus {
  const [line, setLine] = useState<Line>({ text: "", seq: 0 });
  // Refs, not state: async callbacks must read the hold and the count as they are now.
  const standingRef = useRef(false);
  const writesRef = useRef(0);
  const actions = useMemo(() => {
    const write = (message: string): number => {
      writesRef.current += 1;
      const seq = writesRef.current;
      setLine({ text: message, seq });
      return seq;
    };
    return {
      set: (message: string): void => {
        write(message);
      },
      confirm: (message: string): number | null => (standingRef.current ? null : write(message)),
      reportFailure: (message: string): void => {
        standingRef.current = true;
        write(message);
      },
      liftHold: (): void => {
        standingRef.current = false;
      },
    };
  }, []);
  return { text: line.text, seq: line.seq, ...actions };
}
