// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// Designator-aware station matching, shared by the duplicate derivation and the
// magic bar's ranking so both agree on what "the same station" means.

import { isPlausibleCallsign } from "../profile/callsignCheck";

/**
 * Whether two normalized callsigns name the same station: they share a segment,
 * and that shared segment is shaped like an assigned base call rather than a
 * designator.
 *
 * The base-shape test is what keeps the symmetry honest in both directions. A
 * bare intersection would match `K2ABC/P` against `W1AW/P` on the `/P` they
 * both carry, and a pending `DL` against `DL/N1CCK` — neither of which is the
 * same station.
 */
export function sharesABaseSegment(a: readonly string[], b: readonly string[]): boolean {
  return a.some((segment) => isBaseShapedSegment(segment) && b.includes(segment));
}

/**
 * One callsign, trimmed, ASCII-uppercased and split into its `/`-segments —
 * applied to BOTH sides of the comparison.
 *
 * Normalizing the typed side alone was wrong. `parse_callsign` does strip every
 * portable/compound designator (`W1AW/P` and `DL/W1AW/P` both land as `W1AW`),
 * and the guarantee is stronger than "the write path enforces it": the event
 * DECODER re-parses through `parse_callsign` too
 * (`netroll-adapters/src/pg/session_events.rs:415`), so a folded roster entry is
 * a bare base at READ time, not merely at write time.
 *
 * But the roster this selector reads is `selectRoster`'s, which deliberately
 * includes this client's own optimistic pending rows — and those never touch
 * the server. `addPending` stores the operator's RAW typed text: arbitrary
 * case, designators intact, not necessarily even a valid callsign. Comparing a
 * normalized left side against an unnormalized right side missed a portable
 * station double-entered inside the echo window, including a byte-identical
 * repeat.
 *
 * Segments are compared individually rather than reduced to one base: which
 * segment `parse_callsign` PICKS, and its refusal to guess between two valid
 * bases, are not mirrored here. See `isBaseShapedSegment`.
 */
export function normalizedCallsignSegments(callsign: string): readonly string[] {
  const upper = callsign.trim().toUpperCase();
  if (upper === "") {
    return [];
  }
  return upper.split("/").filter((segment) => segment !== "");
}

/**
 * Whether a segment is shaped like an assigned base call — the browser-side
 * mirror of the domain's `is_base`/`validate_base` (`callsign.rs:132-146`),
 * which is the only part of `parse_callsign` this file reproduces.
 *
 * Base grammar: prefix (1–3 alphanumerics, at least one letter) + one separator
 * digit + suffix (1–4 alphanumerics ending in a letter), 3–7 characters total.
 * Every designator form fails it — `P`, `MM`, `QRP`, `4`, and the prefixes `DL`
 * and `KP4` — which is the whole point.
 *
 * Deliberately NOT mirrored: `parse_callsign`'s base-PICKING and its
 * `AmbiguousBase` refusal. A typed `W1AW/K2ABC` (two valid bases, which the
 * server rejects outright) therefore still warns against a roster holding
 * `K2ABC`. That residual is bounded to one submit the server 400s anyway.
 */
export function isBaseShapedSegment(segment: string): boolean {
  if (segment.length > 7) {
    return false;
  }
  // Every digit is tried as the separator, as `validate_base` does — `2E0ABC`
  // splits on its second digit, not its first.
  for (let i = 0; i < segment.length; i += 1) {
    if (!/[0-9]/.test(segment[i] ?? "")) {
      continue;
    }
    const prefix = segment.slice(0, i);
    const suffix = segment.slice(i + 1);
    const prefixOk = /^[A-Z0-9]{1,3}$/.test(prefix) && /[A-Z]/.test(prefix);
    if (prefixOk && /^[A-Z0-9]{0,3}[A-Z]$/.test(suffix)) {
      return true;
    }
  }
  return false;
}

/**
 * Whether typed text is a whole callsign: plausible as typed, and carrying a
 * segment shaped like a base call. The bar looks a callsign up, and offers
 * Check in, only for this shape, so `W1` and `DL` mid-typing do neither.
 */
export function isCallsignShaped(text: string): boolean {
  return isPlausibleCallsign(text) && normalizedCallsignSegments(text).some(isBaseShapedSegment);
}
