// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// The roll call's pure rules: the undo stack and its fences, when a decision has
// landed, and each command's body built from the folded state and `next`.

import type { StationOutcome } from "./sessionReducer";
import type {
  AdvanceOutcome,
  AdvanceRequest,
  BackRequest,
  RestorePair,
} from "./sessionApi";
import type { SessionSummaryBody } from "./sessionWire";

/** One advance this console can take back. */
export interface UndoEntry {
  /** The station the advance marked; Back makes it working again. */
  readonly from: string;
  /** The station the advance made working, or `null` at the round's end. */
  readonly to: string | null;
  /** `from`'s outcome before the advance overwrote it. */
  readonly restore: RestorePair;
}

/** The console's undo stack and the roll seq it is valid for. */
export interface UndoStack {
  /** Oldest first; Back takes the last. */
  readonly entries: readonly UndoEntry[];
  /** The roll seq of this console's last landed roll-call action, or `null`. */
  readonly token: number | null;
}

/** Nothing to undo. */
export const EMPTY_STACK: UndoStack = { entries: [], token: null };

/** What a roll-call command's response said, kept instead of seeding it. */
export interface Receipt {
  readonly rollSeq: number;
  readonly workingCheckInId: string | null;
  readonly next: string | null;
}

/** The folded roll-call state a request is built from. */
export interface RollCallView {
  readonly workingCheckInId: string | null;
  /** The server's next as the strip shows it. */
  readonly next: string | null;
  readonly rollSeq: number;
}

/** How far this console's fold and its `next` slice have caught up. */
export interface FoldProgress {
  readonly rollSeq: number;
  readonly nextSeq: number;
}

/** The receipt a command's owner summary carries. */
export function receiptOf(summary: SessionSummaryBody): Receipt {
  return {
    rollSeq: summary.rollSeq ?? 0,
    workingCheckInId: summary.workingCheckInId,
    next: summary.next ?? null,
  };
}

/** A station's outcome as Back's restore pair: `none`/0, `worked`/0 or `no-answer`/n. */
export function restoreFor(outcome: StationOutcome | null): RestorePair {
  if (outcome === null) {
    return { outcome: "none", attempts: 0 };
  }
  return outcome.kind === "worked"
    ? { outcome: "worked", attempts: 0 }
    : { outcome: "no-answer", attempts: outcome.attempts };
}

/**
 * Whether a decision's events and the commit's `next` frame have both folded
 * here. Until then the strip still shows the state the decision was made from.
 */
export function hasLanded(receipt: Receipt, progress: FoldProgress): boolean {
  return progress.rollSeq >= receipt.rollSeq && progress.nextSeq >= receipt.rollSeq;
}

/** The stack after an advance landed with `receipt`. */
export function afterAdvance(
  stack: UndoStack,
  advanced: { readonly from: string | null; readonly to: string | null; readonly restore: RestorePair },
  receipt: Receipt,
): UndoStack {
  // Another operator's move landed between the commit and the summary read, so
  // what this console would undo is no longer the state it left.
  if (receipt.workingCheckInId !== advanced.to) {
    return EMPTY_STACK;
  }
  if (advanced.from === null) {
    return { entries: stack.entries, token: receipt.rollSeq };
  }
  const entry: UndoEntry = { from: advanced.from, to: advanced.to, restore: advanced.restore };
  return { entries: [...stack.entries, entry], token: receipt.rollSeq };
}

/** The stack after Back landed with `receipt`. */
export function afterBack(stack: UndoStack, receipt: Receipt): UndoStack {
  const top = stack.entries.at(-1);
  if (top === undefined || receipt.workingCheckInId !== top.from) {
    return EMPTY_STACK;
  }
  return { entries: stack.entries.slice(0, -1), token: receipt.rollSeq };
}

/**
 * The stack as the fold now allows it: emptied by a roll-call event this console
 * did not send, and without the entries whose station has left the roster.
 */
export function fenced(
  stack: UndoStack,
  foldedRollSeq: number,
  rosterIds: ReadonlySet<string>,
): UndoStack {
  // The server's stale check cannot see a move this console has already folded,
  // so a Back built from a stack that outlived someone else's move would pass it
  // and undo their work.
  if (stack.token !== null && foldedRollSeq > stack.token) {
    return EMPTY_STACK;
  }
  const kept = stack.entries.filter((entry) => rosterIds.has(entry.from));
  return kept.length === stack.entries.length ? stack : { entries: kept, token: stack.token };
}

/** Heard or No answer on the working station, or `null` when nothing can be sent. */
export function decisionRequest(view: RollCallView, outcome: AdvanceOutcome): AdvanceRequest | null {
  // `next` naming the working station means its commit's frame is still on the
  // way; sending would be `from == to`, a 400.
  if (view.workingCheckInId === null || view.next === view.workingCheckInId) {
    return null;
  }
  return { outcome, from: view.workingCheckInId, to: view.next, expectedRollSeq: view.rollSeq };
}

/** "Start with" the server's next while nothing is working, or `null`. */
export function startWithRequest(view: RollCallView): AdvanceRequest | null {
  if (view.workingCheckInId !== null || view.next === null) {
    return null;
  }
  return { outcome: "worked", from: null, to: view.next, expectedRollSeq: view.rollSeq };
}

/** Back to the top entry's station, or `null` with nothing to undo. */
export function backRequest(stack: UndoStack, foldedRollSeq: number): BackRequest | null {
  const top = stack.entries.at(-1);
  if (top === undefined) {
    return null;
  }
  return { to: top.from, restore: top.restore, expectedRollSeq: foldedRollSeq };
}

/**
 * Start round's second step: make the new round's first station working, built
 * from the round start's own receipt (the fold and `next` may both lag it), or
 * `null` when the round has nobody to call.
 */
export function openingAdvance(receipt: Receipt): AdvanceRequest | null {
  if (receipt.next === null) {
    return null;
  }
  return { outcome: "worked", from: null, to: receipt.next, expectedRollSeq: receipt.rollSeq };
}
