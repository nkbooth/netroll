// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { CSSProperties, ReactElement, ReactNode } from "react";

import { absoluteLocalTime, humanizeTime } from "../../ui/util/humanizeTime";
import { PrecedenceChip } from "./PrecedenceChip";
import { SourceBadge } from "./SourceBadge";
import { StayingIndicator } from "./StayingIndicator";
import { YourTurnIndicator } from "./YourTurnIndicator";
import type { Correction } from "./sessionReducer";
import type { DisplayRosterEntry } from "./sessionStore";
import { tokens } from "../../ui/tokens/tokens";
import { visuallyHiddenStyle } from "../../ui/a11y/visuallyHidden";

/**
 * One roster row of the list rosters: the participant page, the roster before
 * the net starts and the closed summary (the live console draws `RosterGrid`).
 * The callsign in the monospace radio-data face, stable `seq` order. An
 * optimistic (not-yet-echoed) entry is dimmed and flagged via
 * `data-optimistic`. Under `showSource` it also carries the check-in source
 * badge, the mode-shaped signal report, the staying indicator, the amber
 * correction annotations and, when ANOTHER operator holds the soft-lock, a
 * read-only amber-wash lock flag.
 *
 * `showSource` is the STAFF display flag, NOT "the public surface": the
 * observer surfaces pass `showStaying` and `showPrecedence`, and the public
 * note renders unconditionally, while the signal report, the soft-lock flag
 * and the correction annotations stay operator-only.
 *
 * Layout (design handoff `2a`/`2b`): flex cells at the SAME proportions as the
 * mock's fixed `grid-template-columns` (participant `26px 1.9fr 92px 84px 74px`,
 * operator adds a 96px Precedence cell) — reproduced as `flex-basis` on plain
 * flex children rather than switching to CSS grid, so the existing flex-wrap
 * responsive behavior (`ResponsiveList`/`responsive.ts`) stays intact. Fields the
 * mock has no column for (staying, traffic, lock flag, corrections) nest inside
 * the growing "info" cell, wrapping onto their own line when space runs out.
 */

const rowStyle: CSSProperties = {
  display: "flex",
  alignItems: "baseline",
  gap: "var(--space-3)",
  padding: "var(--space-2) 0",
  borderBottom: "1px solid var(--border)",
  listStyle: "none",
};

/**
 * The roster's cell widths, as `flex` shorthands at the SAME proportions as the
 * mock's fixed `grid-template-columns`. Exported because `RosterColumnHeads`
 * lays its labels out on these exact bases — a head strip built on a second,
 * hand-copied set of widths is a head strip that drifts out of alignment.
 */
export const ROSTER_CELL_BASIS = {
  position: "0 0 26px",
  info: "1 1 160px",
  badge: "0 1 92px",
  report: "0 1 84px",
  precedence: "0 1 96px",
  heard: "0 0 74px",
} as const;

/** The list-position ordinal cell — a muted mono index, fixed
 * to the mock's 26px `#` column. */
const positionStyle: CSSProperties = {
  flex: ROSTER_CELL_BASIS.position,
  color: "var(--text-muted)",
  textAlign: "center",
};

/** The growing "Station · operator" info cell — callsign/name plus the
 * working/next-up/lock/correction sub-lines, matching the mock's col2. */
const infoCellStyle: CSSProperties = {
  flex: ROSTER_CELL_BASIS.info,
  minWidth: 0,
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-1)",
};

/** The Source badge cell — fixed to the mock's 92px column. */
const badgeCellStyle: CSSProperties = { flex: ROSTER_CELL_BASIS.badge };

/** The report cell — mono radio-data face, fixed to the mock's 84px column
  */
const reportCellStyle: CSSProperties = { flex: ROSTER_CELL_BASIS.report };

const reportStyle: CSSProperties = {
  fontWeight: 800,
  color: "var(--text-muted)",
};

/** The Precedence cell — fixed to the mock's 96px column; the traffic count
 * rides alongside the chip since the mock reserves no separate
 * column for it.
 *
 * Gated `showSource || showPrecedence`, so it renders on the public roster
 * too. The 96px basis comes from the OPERATOR mock, the widest surface that
 * carries it. */
const precedenceCellStyle: CSSProperties = {
  flex: ROSTER_CELL_BASIS.precedence,
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-1)",
};

/** The traffic-count face — mono, under the precedence chip. */
const trafficStyle: CSSProperties = {
  fontWeight: 800,
  color: "var(--text-muted)",
};

/** The Heard cell — a muted, right-aligned relative time since check-in,
 * fixed to the mock's 74px column (both the 5-col participant and 6-col
 * operator layouts end on this column). */
const heardCellStyle: CSSProperties = {
  flex: ROSTER_CELL_BASIS.heard,
  textAlign: "right",
  color: "var(--text-muted)",
  fontSize: tokens.typography.meta.fontSize,
};

/** WHICH way in the station came in on — a sub-line in the same
 * meta face as the correction annotations it sits beside, since it answers the
 * same kind of question about the row. */
const viaStyle: CSSProperties = {
  color: "var(--text-muted)",
  fontSize: tokens.typography.meta.fontSize,
};

/** WHICH STATION passed this station's traffic — its own sub-line
 * beside the way in, in the same meta face, because the two answer different
 * questions about the row and collapsing them would be the very ambiguity the
 * separate field exists to remove. */
const relayedByStyle: CSSProperties = {
  color: "var(--text-muted)",
  fontSize: tokens.typography.meta.fontSize,
};

/** The per-station PUBLIC note — a wrapping prose sub-line under
 * the callsign, in the meta face. Full-strength muted text, not a dimmed one:
 * it is written to be read by someone who is not an operator. */
const publicNoteStyle: CSSProperties = {
  color: "var(--text-muted)",
  fontSize: tokens.typography.meta.fontSize,
  overflowWrap: "anywhere",
  whiteSpace: "pre-wrap",
};

/** The amber "{callsign} is editing…" lock flag. */
const lockFlagStyle: CSSProperties = {
  color: "var(--warn)",
  fontSize: tokens.typography.meta.fontSize,
  fontWeight: 700,
};

/** The amber correction annotation (`correction-note: warn`). */
const correctionStyle: CSSProperties = {
  color: "var(--warn)",
  fontSize: tokens.typography.meta.fontSize,
};

/** The green worked-tick — `--staying` green, color+icon+label. */
const workedTickStyle: CSSProperties = {
  color: "var(--staying)",
  display: "inline-flex",
  alignItems: "center",
};

/** A check mark for a completed (worked) station. */
const workedTickIcon: ReactNode = (
  <svg
    width="12"
    height="12"
    viewBox="0 0 10 10"
    fill="none"
    stroke="currentColor"
    strokeWidth="2"
    aria-hidden="true"
  >
    <path d="M2 5.5 L4 7.5 L8 2.5" strokeLinecap="round" strokeLinejoin="round" />
  </svg>
);

/** The neutral no-answer marker: muted ink, never a dim (DESIGN state-column). */
const noAnswerStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-1)",
  color: "var(--text-muted)",
  fontSize: tokens.typography.meta.fontSize,
  fontWeight: 700,
};

const noAnswerGlyphStyle: CSSProperties = { display: "inline-flex", alignItems: "center" };

/** A dashed ring for a station called this round with no answer. */
const noAnswerIcon: ReactNode = (
  <svg
    width="12"
    height="12"
    viewBox="0 0 10 10"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.5"
    strokeDasharray="2 1.5"
    aria-hidden="true"
  >
    <circle cx="5" cy="5" r="3.75" />
  </svg>
);

/** The neutral "next" tag (DESIGN next-tag): cyan and coral are both spoken for. */
const nextTagStyle: CSSProperties = {
  padding: "0 var(--space-1)",
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-sm)",
  fontSize: tokens.typography.meta.fontSize,
  fontWeight: 700,
};

/** Human labels for the correction field tokens. */
const FIELD_LABELS: Record<Correction["field"], string> = {
  callsign: "callsign",
  name: "name",
  location: "location",
  grid: "grid",
  "signal-report": "report",
  staying: "staying",
  precedence: "precedence",
  traffic: "traffic",
  via: "the way in",
  relayedBy: "the relaying station",
};

/** The LATEST correction per field, newest-wins (renders one note per field). */
function latestCorrectionsPerField(
  corrections: readonly Correction[],
): Correction[] {
  const byField = new Map<Correction["field"], Correction>();
  for (const correction of corrections) {
    byField.set(correction.field, correction);
  }
  return [...byField.values()];
}

/** The amber correction annotations, one per corrected field (staff surfaces only). */
export function CorrectionNotes({
  corrections,
}: {
  readonly corrections: readonly Correction[];
}): ReactElement {
  return (
    <>
      {latestCorrectionsPerField(corrections).map((correction) => (
        <span key={correction.field} data-correction={correction.field} style={correctionStyle}>
          Correcting {FIELD_LABELS[correction.field]}: {correction.to ?? "—"} (was{" "}
          {correction.from ?? "—"})
        </span>
      ))}
    </>
  );
}

export interface RosterEntryProps {
  readonly entry: DisplayRosterEntry;
  /**
   * Render the staff display — source badge, report, staying, corrections, the
   * lock flag, and the working/worked treatments. Defaults to `false` so the
   * public view shows none of them.
   */
  readonly showSource?: boolean;
  /**
   * Render the source badge WITHOUT the rest of the staff affordances — the
   * account-less public roster advertises provenance (Self/Staff).
   * `showSource` implies this. The public view passes
   * `showStaying`/`showPrecedence` beside it; the report stays operator-only.
   */
  readonly showSourceBadge?: boolean;
  /**
   * Render the coral working treatment WITHOUT the rest of the staff
   * affordances — the public view shows which station is being worked.
   * `showSource` implies this. The worked dim is staff-only: the
   * public stream carries no outcomes or round starts to keep it true.
   */
  readonly showWorking?: boolean;
  /** Whether this row is the server's next station: the neutral "next" tag. */
  readonly isNext?: boolean;
  /** The 1-based list position (the stable roster ordinal), rendered for every
   * viewer when provided. */
  readonly position?: number;
  /** Render the YourTurnIndicator on this row — set when the server's next
   * station is this row and the row is the viewer's own. Adds the cyan
   * left-bar + wash + "You" chip + note. */
  readonly yourTurn?: boolean;
  /** The reference instant the Heard column's relative time is computed
   * against. Defaults to the render instant — inject an explicit `Date` for
   * a deterministic test. */
  readonly now?: Date;
  /**
   * Render the Heard cell as an absolute local time (`absoluteLocalTime`)
   * instead of the relative "Xm/h/d ago" phrase (the post-net summary's
   * "Checked" column — a closed session's history reads better as a fixed
   * clock time than a relative-to-viewing-instant phrase).
   */
  readonly heardAbsolute?: boolean;
  /**
   * Render the Report cell WITHOUT the rest of the staff affordances —
   * `showSource` implies this too. Lets a non-interactive summary surface
   * (the post-net roster table) show Report/Precedence alongside the source
   * badge without the staying indicator, lock flag or corrections, none of
   * which apply once a session is closed.
   */
  readonly showReport?: boolean;
  /** Render the Precedence (+ traffic) cell WITHOUT the rest of the staff
   * affordances — `showSource` implies this too. See `showReport`. */
  readonly showPrecedence?: boolean;
  /**
   * Render the staying indicator WITHOUT the rest of the staff affordances
   * — `showSource` implies this too, exactly as it does for
   * `showReport`/`showPrecedence`.
   *
   * A DISTINCT prop rather than a widening of `showSource`: that flag also
   * carries the soft-lock flag and the correction annotations, neither of which
   * belongs on an observer's roster. Passing it separately is what keeps the
   * observer surface read-only.
   */
  readonly showStaying?: boolean;
}

/** A single roster station row. */
export function RosterEntry({
  entry,
  showSource = false,
  showSourceBadge = false,
  showWorking = false,
  isNext = false,
  position,
  yourTurn = false,
  now = new Date(),
  heardAbsolute = false,
  showReport = false,
  showPrecedence = false,
  showStaying = false,
}: RosterEntryProps): ReactElement {
  const lockedByOther = entry.lockedBy !== null;
  // The source badge and the working treatment render on the public view
  // too: `showSource` (staff) implies both; the public view
  // opts into them individually via `showSourceBadge` / `showWorking`.
  //
  // An account-less viewer gets no WRITE affordance; visibility is a separate
  // question from that, and staying, precedence, the traffic count and the
  // public note are all visible to an observer.
  const badge = showSource || showSourceBadge;
  const isWorking = (showSource || showWorking) && entry.working;
  // This round's outcome only: a round start un-marks every row.
  const outcomeKind = showSource && !entry.working ? (entry.outcome?.kind ?? null) : null;
  const isWorked = outcomeKind === "worked";
  const isNoAnswer = outcomeKind === "no-answer";
  // Row background precedence: the coral working wash, else the cyan your-turn
  // wash, else another operator's amber lock wash, else none. Opacity dims only an
  // optimistic row; worked is muted by ink. (Working and your-turn are mutually exclusive —
  // your-turn is the entry AFTER the cursor — but working wins defensively.)
  const background = isWorking
    ? "color-mix(in srgb, var(--cursor) 14%, transparent)"
    : yourTurn
      ? "color-mix(in srgb, var(--accent) 9%, transparent)"
      : lockedByOther
        ? "color-mix(in srgb, var(--warn) 12%, transparent)"
        : undefined;
  // A worked row is de-emphasized by muted ink on its callsign, not opacity:
  // 0.55 opacity dropped its muted text to ~2.6:1, below AA.
  const opacity = entry.optimistic ? 0.6 : 1;
  return (
    <li
      data-optimistic={String(entry.optimistic)}
      data-locked={String(lockedByOther)}
      data-working={String(isWorking)}
      data-worked={String(isWorked)}
      data-outcome={outcomeKind ?? undefined}
      data-next={String(isNext)}
      data-your-turn={String(yourTurn)}
      style={{
        ...rowStyle,
        opacity,
        background,
        // The 4px left-bar: coral marks the working station, cyan marks
        // the viewer's own next-up row (DESIGN.md:197-203).
        borderLeft: isWorking
          ? "var(--space-status-bar) solid var(--cursor)"
          : yourTurn
            ? "var(--space-status-bar) solid var(--accent)"
            : undefined,
        flexWrap: "wrap",
      }}
    >
      {position !== undefined && (
        <span className="mono" data-position style={positionStyle}>
          {position}
        </span>
      )}
      {/* The growing "Station · operator" info cell (mock col2): callsign on
          its own line, then the working/next-up/lock/correction sub-lines —
          everything the mock's fixed columns have no slot for. */}
      <div style={infoCellStyle}>
        <span style={{ display: "inline-flex", alignItems: "center", gap: "var(--space-2)" }}>
          <span
            className="mono"
            data-callsign
            style={isWorked ? { color: "var(--text-muted)" } : undefined}
          >
            {entry.callsign}
          </span>
          {/* The hidden word sits beside the callsign, not inside it: the cell
              reads "W1AW next" while the callsign element stays the callsign. */}
          {isNext && (
            <span data-next-label style={visuallyHiddenStyle}>
              next
            </span>
          )}
          {isNext && (
            <span data-next-tag aria-hidden="true" style={nextTagStyle}>
              next
            </span>
          )}
          {/* `role="img"` on the tick below is load-bearing, not decoration:
              `aria-label` is PROHIBITED on a bare span (role=generic) and axe
              fails it. The worked block collapses behind a
              disclosure and runs axe over the EXPANDED group, which is what
              first put a WORKED row under the accessibility gate — the baseline
              RosterEntry axe case renders an unworked entry only. */}
          {isWorked && (
            <span data-worked-tick role="img" aria-label="Worked" style={workedTickStyle}>
              {workedTickIcon}
            </span>
          )}
          {isNoAnswer && (
            <span style={noAnswerStyle}>
              <span data-no-answer-glyph role="img" aria-label="No answer" style={noAnswerGlyphStyle}>
                {noAnswerIcon}
              </span>
              <span aria-hidden="true">no answer</span>
            </span>
          )}
        </span>
        {yourTurn && <YourTurnIndicator />}
        {(showSource || showStaying) && <StayingIndicator staying={entry.staying} />}
        {showSource && lockedByOther && (
          <span data-lock-flag style={lockFlagStyle}>
            {entry.lockedBy} is editing…
          </span>
        )}
        {showSource && <CorrectionNotes corrections={entry.corrections} />}
        {/* The PUBLIC note — prose the operator wrote FOR
            observers, so it renders on every roster surface with no flag to opt
            into. The STAFF note has no roster render at all and stays in the
            detail modal. Deliberately NOT dimmed or truncated: the muted token is
            the quietest ink that still clears AA, so "make it quieter to keep
            the row clean" is unavailable. */}
        {entry.publicNote !== null && (
          <span data-public-note style={publicNoteStyle}>
            {entry.publicNote}
          </span>
        )}
        {/* WHICH way in this station came in on. It renders
            in the info cell's sub-line row, not in a column: the roster's fixed
            columns are #/station/source/report/precedence/heard and there is no
            band or mode head to hang it under. The LABEL, never the connection
            id — a UUID says nothing to an operator, and an unresolvable `via`
            says so in words rather than going blank, which would make it
            indistinguishable from a station nobody recorded a way in for. */}
        {entry.viaLabel !== null && (
          <span data-via style={viaStyle}>
            via {entry.viaLabel}
          </span>
        )}
        {/* WHO passed this station's traffic. A SEPARATE
            sub-line from the way in above, never folded into it: one answers
            how the traffic travelled and the other who passed it, and they
            differ often enough that one line cannot carry both. The callsign
            renders as itself — there is nothing to resolve it against, which is
            why there is no label projection here the way `via` has one. */}
        {entry.relayedBy !== null && (
          <span data-relayed-by style={relayedByStyle}>
            relayed by {entry.relayedBy}
          </span>
        )}
      </div>
      {badge && (
        <span style={badgeCellStyle}>
          <SourceBadge source={entry.source} />
        </span>
      )}
      {/* The slot stays open on a report-bearing surface even with no report
          yet (an em-dash, as the mock shows for an unreported station): a
          missing cell would shift every column after it left on that row
          alone, breaking alignment with the head strip. */}
      {(showSource || showReport) && (
        <span
          className="mono"
          data-testid="report-cell"
          style={{ ...reportCellStyle, ...reportStyle }}
        >
          {entry.signalReport ?? "—"}
        </span>
      )}
      {/* The Precedence cell — the traffic count rides alongside it since the
          mock reserves no separate column. Gated on the PAIR of props, never on
          "is this the operator console": the observer surfaces
          pass `showPrecedence` and render this cell too. */}
      {(showSource || showPrecedence) && (
        <span style={precedenceCellStyle}>
          <PrecedenceChip precedence={entry.precedence} />
          {/* The count is not new here, but it was a BARE INTEGER under a head strip that says only
              "Precedence". The operator who typed it can read it; nobody else
              can tell it from a report, a list position or a round number — so
              it is labelled on every surface that shows it, this console
              included. `aria-label` carries the same words for assistive tech,
              phrased as a sentence fragment rather than the terse visible form. */}
          {entry.traffic !== null && (
            <span
              className="mono"
              data-traffic
              aria-label={`Traffic: ${entry.traffic}`}
              style={trafficStyle}
            >
              {entry.traffic} traffic
            </span>
          )}
        </span>
      )}
      <span style={heardCellStyle}>
        {heardAbsolute ? absoluteLocalTime(entry.addedAt) : humanizeTime(entry.addedAt, now)}
      </span>
    </li>
  );
}
