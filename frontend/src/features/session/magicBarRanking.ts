// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// The magic bar's ranking: pure, so every ordering rule is a unit test.

import {
  isCallsignShaped,
  normalizedCallsignSegments,
  sharesABaseSegment,
} from "./callsignMatch";

/** A fuzzy match: higher scores rank first; `indices` are the matched characters. */
export interface FuzzyMatch {
  readonly score: number;
  readonly indices: readonly number[];
}

const MATCH_SCORE = 1;
const WORD_START_BONUS = 3;
const CONTIGUOUS_BONUS = 2;

function isWordStart(text: string, index: number): boolean {
  return index === 0 || !/[A-Za-z0-9]/.test(text[index - 1] ?? "");
}

/**
 * Case-insensitive ordered-subsequence match. Every alignment is scored and the
 * best kept, because the first occurrence of a letter is often mid-word while a
 * later one starts the word the operator meant. An empty query matches with
 * score 0.
 */
export function fuzzyMatch(query: string, text: string): FuzzyMatch | null {
  const q = query.toLowerCase();
  const t = text.toLowerCase();
  if (q.length === 0) {
    return { score: 0, indices: [] };
  }
  // best[i] = the best alignment of the query so far whose last match is at i.
  let best: ({ score: number; indices: number[] } | null)[] = Array.from(t, (ch, i) =>
    ch === q[0]
      ? { score: MATCH_SCORE + (isWordStart(text, i) ? WORD_START_BONUS : 0), indices: [i] }
      : null,
  );
  for (let qi = 1; qi < q.length; qi += 1) {
    const next: ({ score: number; indices: number[] } | null)[] = Array.from(t, () => null);
    for (let i = 0; i < t.length; i += 1) {
      if (t[i] !== q[qi]) {
        continue;
      }
      let chosen: { score: number; indices: number[] } | null = null;
      for (let j = 0; j < i; j += 1) {
        const prior = best[j];
        if (prior === null) {
          continue;
        }
        const score =
          prior.score +
          MATCH_SCORE +
          (isWordStart(text, i) ? WORD_START_BONUS : 0) +
          (j === i - 1 ? CONTIGUOUS_BONUS : 0);
        if (chosen === null || score > chosen.score) {
          chosen = { score, indices: [...prior.indices, i] };
        }
      }
      next[i] = chosen;
    }
    best = next;
  }
  let winner: { score: number; indices: number[] } | null = null;
  for (const candidate of best) {
    if (candidate !== null && (winner === null || candidate.score > winner.score)) {
      winner = candidate;
    }
  }
  return winner;
}

/** An action the viewer's role may run, as the ranking sees it. */
export interface ActionCandidate {
  readonly id: string;
  readonly label: string;
}

/** A roster row the bar can go to. */
export interface StationCandidate {
  readonly key: string;
  readonly callsign: string;
}

/** One top-level result. */
export type RankedResult =
  | { readonly kind: "check-in"; readonly callsign: string }
  | {
      readonly kind: "go-to";
      readonly key: string;
      readonly callsign: string;
      readonly indices: readonly number[];
    }
  | {
      readonly kind: "action";
      readonly id: string;
      readonly label: string;
      readonly indices: readonly number[];
    };

/** A ranked list, capped, with the count left over. */
export interface Ranking<T> {
  readonly results: readonly T[];
  readonly more: number;
}

/** The most results the bar lists before "N more". */
export const MAX_RESULTS = 6;

/** What the top level ranks over. */
export interface TopLevelInput {
  readonly text: string;
  /** False while check-ins are suspended (stalled); Go to is still offered. */
  readonly canCheckIn: boolean;
  /** The role's actions, in the spine table's order. */
  readonly actions: readonly ActionCandidate[];
  /** The roster's rows (authoritative and pending), in roster order. */
  readonly stations: readonly StationCandidate[];
  /** Action ids, most recent first. */
  readonly recentActionIds: readonly string[];
}

function capped<T>(all: readonly T[]): Ranking<T> {
  return {
    results: all.slice(0, MAX_RESULTS),
    more: Math.max(0, all.length - MAX_RESULTS),
  };
}

/** The first roster row naming the same station as `text`, designators aside. */
function rosterMatch(
  text: string,
  stations: readonly StationCandidate[],
): StationCandidate | undefined {
  const typed = normalizedCallsignSegments(text);
  return stations.find((candidate) =>
    sharesABaseSegment(typed, normalizedCallsignSegments(candidate.callsign)),
  );
}

/** One Go to per callsign: a deliberate duplicate's later rows add nothing to find. */
function distinctStations(stations: readonly StationCandidate[]): StationCandidate[] {
  const seen = new Set<string>();
  return stations.filter((candidate) => {
    const callsign = candidate.callsign.trim().toUpperCase();
    if (seen.has(callsign)) {
      return false;
    }
    seen.add(callsign);
    return true;
  });
}

function fuzzyResults(
  text: string,
  actions: readonly ActionCandidate[],
  stations: readonly StationCandidate[],
): RankedResult[] {
  const scored: { score: number; result: RankedResult }[] = [];
  for (const action of actions) {
    const match = fuzzyMatch(text, action.label);
    if (match !== null) {
      scored.push({
        score: match.score,
        result: { kind: "action", id: action.id, label: action.label, indices: match.indices },
      });
    }
  }
  for (const candidate of distinctStations(stations)) {
    const match = fuzzyMatch(text, candidate.callsign);
    if (match !== null) {
      scored.push({
        score: match.score,
        result: {
          kind: "go-to",
          key: candidate.key,
          callsign: candidate.callsign,
          indices: match.indices,
        },
      });
    }
  }
  // Array.prototype.sort is stable, so equal scores keep actions-then-roster order.
  return scored.sort((a, b) => b.score - a.score).map((entry) => entry.result);
}

function emptyTextResults(input: TopLevelInput): Ranking<RankedResult> & { readonly recent: boolean } {
  const byId = new Map(input.actions.map((action) => [action.id, action]));
  const recent = input.recentActionIds.flatMap((id) => {
    const action = byId.get(id);
    return action === undefined ? [] : [action];
  });
  const listed = recent.length > 0 ? recent : input.actions;
  return {
    ...capped(
      listed.map(
        (action): RankedResult => ({ kind: "action", id: action.id, label: action.label, indices: [] }),
      ),
    ),
    recent: recent.length > 0,
  };
}

/**
 * The bar's top-level results. A callsign on the roster ranks Go to first and
 * Check in second, so a deliberate duplicate is one `↓` away; a callsign not on
 * it ranks Check in first; anything else is fuzzy-ranked over the role's actions
 * and the roster. Nothing typed lists recent actions, else the role's actions.
 */
export function rankTopLevel(
  input: TopLevelInput,
): Ranking<RankedResult> & { readonly recent: boolean } {
  const text = input.text.trim();
  if (text === "") {
    return emptyTextResults(input);
  }
  const head: RankedResult[] = [];
  if (isCallsignShaped(text)) {
    const found = rosterMatch(text, input.stations);
    if (found !== undefined) {
      head.push({ kind: "go-to", key: found.key, callsign: found.callsign, indices: [] });
    }
    if (input.canCheckIn) {
      head.push({ kind: "check-in", callsign: text });
    }
  }
  const headKeys = new Set(head.flatMap((result) => (result.kind === "go-to" ? [result.key] : [])));
  const rest = fuzzyResults(text, input.actions, input.stations).filter(
    (result) => !(result.kind === "go-to" && headKeys.has(result.key)),
  );
  return { ...capped([...head, ...rest]), recent: false };
}

/** A stage option with its match. */
export interface StageResult<T> {
  readonly option: T;
  readonly indices: readonly number[];
}

/** One chained stage's options, fuzzy-ranked against what is typed after the chips. */
export function rankStage<T extends { readonly label: string }>(
  query: string,
  options: readonly T[],
): Ranking<StageResult<T>> {
  const scored: { score: number; result: StageResult<T> }[] = [];
  for (const option of options) {
    const match = fuzzyMatch(query.trim(), option.label);
    if (match !== null) {
      scored.push({ score: match.score, result: { option, indices: match.indices } });
    }
  }
  return capped(scored.sort((a, b) => b.score - a.score).map((entry) => entry.result));
}
