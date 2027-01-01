// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it } from "vitest";

import {
  EMPTY_STACK,
  afterAdvance,
  afterBack,
  backRequest,
  decisionRequest,
  fenced,
  hasLanded,
  openingAdvance,
  receiptOf,
  restoreFor,
  startWithRequest,
} from "./rollCall";
import type { Receipt, UndoStack } from "./rollCall";
import type { SessionSummaryBody } from "./sessionWire";

const NONE = { outcome: "none", attempts: 0 } as const;
const roster = (...ids: string[]): ReadonlySet<string> => new Set(ids);
const receipt = (rollSeq: number, workingCheckInId: string | null, next: string | null = null): Receipt => ({
  rollSeq,
  workingCheckInId,
  next,
});

describe("receiptOf", () => {
  it("keeps the roll seq, the working station and next from the owner summary", () => {
    const summary = { rollSeq: 14, workingCheckInId: "b", next: "c" } as unknown as SessionSummaryBody;
    expect(receiptOf(summary)).toEqual({ rollSeq: 14, workingCheckInId: "b", next: "c" });
  });

  it("reads an absent next as none", () => {
    const summary = { rollSeq: 2, workingCheckInId: null } as unknown as SessionSummaryBody;
    expect(receiptOf(summary)).toEqual({ rollSeq: 2, workingCheckInId: null, next: null });
  });
});

describe("restoreFor (each restore shape)", () => {
  it("is none/0 for a station never called this round", () => {
    expect(restoreFor(null)).toEqual({ outcome: "none", attempts: 0 });
  });

  it("is worked/0 for a re-heard station", () => {
    expect(restoreFor({ kind: "worked" })).toEqual({ outcome: "worked", attempts: 0 });
  });

  it("keeps the attempt count for a no-answer in the re-offer pass", () => {
    expect(restoreFor({ kind: "no-answer", attempts: 1 })).toEqual({ outcome: "no-answer", attempts: 1 });
  });
});

describe("hasLanded (the in-flight rule)", () => {
  const sent = receipt(10, "b", "c");

  it("is false when the response arrives before its events fold", () => {
    expect(hasLanded(sent, { rollSeq: 8, nextSeq: 8 })).toBe(false);
  });

  it("is false when the events fold but the commit's next frame has not arrived", () => {
    expect(hasLanded(sent, { rollSeq: 10, nextSeq: 8 })).toBe(false);
  });

  it("is true once the fold and next both reach the receipt", () => {
    expect(hasLanded(sent, { rollSeq: 10, nextSeq: 10 })).toBe(true);
  });

  it("is true when the fold has already passed the receipt (events folded first)", () => {
    expect(hasLanded(sent, { rollSeq: 11, nextSeq: 12 })).toBe(true);
  });
});

describe("the undo stack", () => {
  it("pushes an advance with a from, and takes the receipt's roll seq as its token", () => {
    const stack = afterAdvance(EMPTY_STACK, { from: "a", to: "b", restore: NONE }, receipt(5, "b"));
    expect(stack).toEqual({ entries: [{ from: "a", to: "b", restore: NONE }], token: 5 });
  });

  it("pushes nothing for Start with (no from) but moves the token", () => {
    const held: UndoStack = { entries: [{ from: "a", to: null, restore: NONE }], token: 4 };
    const stack = afterAdvance(held, { from: null, to: "b", restore: NONE }, receipt(6, "b"));
    expect(stack).toEqual({ entries: held.entries, token: 6 });
  });

  it("empties on a receipt whose working station is not the decision's to", () => {
    const held: UndoStack = { entries: [{ from: "x", to: "a", restore: NONE }], token: 3 };
    const stack = afterAdvance(held, { from: "a", to: "b", restore: NONE }, receipt(5, "z"));
    expect(stack).toEqual(EMPTY_STACK);
  });

  it("steps back twice, each Back with the right to, restore and roll seq", () => {
    const first = afterAdvance(
      EMPTY_STACK,
      { from: "a", to: "b", restore: { outcome: "no-answer", attempts: 1 } },
      receipt(5, "b"),
    );
    const second = afterAdvance(first, { from: "b", to: "c", restore: NONE }, receipt(7, "c"));

    expect(backRequest(second, 7)).toEqual({ to: "b", restore: NONE, expectedRollSeq: 7 });
    const once = afterBack(second, receipt(9, "b"));
    expect(once.token).toBe(9);

    expect(backRequest(once, 9)).toEqual({
      to: "a",
      restore: { outcome: "no-answer", attempts: 1 },
      expectedRollSeq: 9,
    });
    const twice = afterBack(once, receipt(11, "a"));
    expect(twice).toEqual({ entries: [], token: 11 });
    expect(backRequest(twice, 11)).toBeNull();
  });

  it("steps back from round complete, after the round's last Heard sent to null", () => {
    const stack = afterAdvance(
      EMPTY_STACK,
      { from: "a", to: null, restore: NONE },
      receipt(5, null),
    );
    expect(backRequest(stack, 5)).toEqual({ to: "a", restore: NONE, expectedRollSeq: 5 });
  });

  it("empties after a Back whose receipt names another working station", () => {
    const stack: UndoStack = {
      entries: [
        { from: "a", to: "b", restore: NONE },
        { from: "b", to: "c", restore: NONE },
      ],
      token: 7,
    };
    expect(afterBack(stack, receipt(9, "q"))).toEqual(EMPTY_STACK);
  });

  it("has nothing to undo when empty", () => {
    expect(backRequest(EMPTY_STACK, 3)).toBeNull();
  });
});

describe("fenced", () => {
  const held: UndoStack = {
    entries: [
      { from: "a", to: "b", restore: NONE },
      { from: "b", to: "c", restore: NONE },
    ],
    token: 7,
  };

  it("keeps the stack while every roll-call event folded is this console's", () => {
    expect(fenced(held, 7, roster("a", "b", "c"))).toEqual(held);
  });

  it("empties when another console's roll-call event folds above the token", () => {
    expect(fenced(held, 8, roster("a", "b", "c"))).toEqual(EMPTY_STACK);
  });

  it("empties when a round start folds (it moves the roll seq)", () => {
    expect(fenced(held, 12, roster("a", "b", "c")).entries).toEqual([]);
  });

  it("drops the entry whose station left the roster, leaving the one below on top", () => {
    const stack = fenced(held, 7, roster("a", "c"));
    expect(stack.entries).toEqual([{ from: "a", to: "b", restore: NONE }]);
    expect(backRequest(stack, 7)?.to).toBe("a");
  });

  it("returns the same stack when nothing changed", () => {
    expect(fenced(held, 7, roster("a", "b", "c"))).toBe(held);
  });
});

describe("request building", () => {
  it("builds Heard from the working station to the server's next with the folded roll seq", () => {
    expect(decisionRequest({ workingCheckInId: "a", next: "e", rollSeq: 4 }, "worked")).toEqual({
      outcome: "worked",
      from: "a",
      to: "e",
      expectedRollSeq: 4,
    });
  });

  it("builds No answer the same way", () => {
    expect(decisionRequest({ workingCheckInId: "a", next: "e", rollSeq: 4 }, "no-answer")).toEqual({
      outcome: "no-answer",
      from: "a",
      to: "e",
      expectedRollSeq: 4,
    });
  });

  it("ends the round's calling when next is null", () => {
    expect(decisionRequest({ workingCheckInId: "a", next: null, rollSeq: 4 }, "worked")?.to).toBeNull();
  });

  it("sends nothing while next still names the working station (its frame has not arrived)", () => {
    expect(decisionRequest({ workingCheckInId: "a", next: "a", rollSeq: 4 }, "worked")).toBeNull();
  });

  it("sends no decision while nothing is working", () => {
    expect(decisionRequest({ workingCheckInId: null, next: "a", rollSeq: 4 }, "worked")).toBeNull();
  });

  it("builds Start with as a worked advance with no from", () => {
    expect(startWithRequest({ workingCheckInId: null, next: "e", rollSeq: 2 })).toEqual({
      outcome: "worked",
      from: null,
      to: "e",
      expectedRollSeq: 2,
    });
  });

  it("offers no Start with while a station is working or nobody is next", () => {
    expect(startWithRequest({ workingCheckInId: "a", next: "e", rollSeq: 2 })).toBeNull();
    expect(startWithRequest({ workingCheckInId: null, next: null, rollSeq: 2 })).toBeNull();
  });

  it("opens the new round from the round start's own receipt", () => {
    expect(openingAdvance(receipt(20, null, "k"))).toEqual({
      outcome: "worked",
      from: null,
      to: "k",
      expectedRollSeq: 20,
    });
  });

  it("opens nothing when the round start's receipt has no next", () => {
    expect(openingAdvance(receipt(20, null, null))).toBeNull();
  });
});
