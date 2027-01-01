// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { CSSProperties, ReactElement, ReactNode, Ref } from "react";

import { useTooltip } from "../../ui/components/useTooltip";
import { tokens } from "../../ui/tokens/tokens";
import type { RowState } from "./rosterGrid";

/** The grid's attributes for a cell: its roving tab stop and where it sits. */
export interface GridCellAttributes {
  readonly ref: Ref<HTMLTableCellElement>;
  readonly tabIndex: number;
  readonly "data-grid-row": string;
  readonly "data-grid-column": number;
}

/** Props. */
export interface StateCellProps {
  readonly state: RowState;
  /** The operator holding the row, named while it is `editing`. */
  readonly lockedBy: string | null;
  readonly cell: GridCellAttributes;
}

const cellStyle: CSSProperties = {
  position: "relative",
  whiteSpace: "nowrap",
  fontSize: tokens.typography.meta.fontSize,
  fontWeight: 700,
};

const markStyle: CSSProperties = { display: "inline-flex", alignItems: "center", gap: "var(--space-1)" };

const pendingTagStyle: CSSProperties = {
  padding: "0 var(--space-1)",
  border: "1px dashed var(--warn)",
  borderRadius: "var(--rounded-sm)",
  background: "var(--surface)",
  color: "var(--warn)",
};

function Glyph({ children }: { readonly children: ReactNode }): ReactElement {
  return (
    <svg width="12" height="12" viewBox="0 0 10 10" fill="none" stroke="currentColor" aria-hidden="true">
      {children}
    </svg>
  );
}

const TICK = (
  <Glyph>
    <path d="M2 5.5 L4 7.5 L8 2.5" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
  </Glyph>
);

const DASHED_RING = (
  <Glyph>
    <circle cx="5" cy="5" r="3.75" strokeWidth="1.5" strokeDasharray="2 1.5" />
  </Glyph>
);

const LOCK = (
  <Glyph>
    <rect x="2" y="4.5" width="6" height="4.5" rx="0.8" strokeWidth="1.3" />
    <path d="M3.5 4.5 V3 a1.5 1.5 0 0 1 3 0 V4.5" strokeWidth="1.3" />
  </Glyph>
);

function Mark({ glyph, word, color }: { readonly glyph: ReactNode; readonly word: string; readonly color: string }): ReactElement {
  return (
    <span style={{ ...markStyle, color }}>
      {glyph}
      {word}
    </span>
  );
}

function content(state: RowState): ReactNode {
  switch (state) {
    case "worked":
      return <Mark glyph={TICK} word="worked" color="var(--staying)" />;
    case "no-answer":
      return <Mark glyph={DASHED_RING} word="no answer" color="var(--text-muted)" />;
    case "editing":
      return (
        <span style={markStyle}>
          <span style={{ display: "inline-flex", color: "var(--warn)" }}>{LOCK}</span>
          <span style={{ color: "var(--text)" }}>editing</span>
        </span>
      );
    case "pending":
      return <span style={pendingTagStyle}>Pending</span>;
    case "none":
      return null;
  }
}

/** The console roster's State cell: one glyph and one short word, never colour alone. */
export function StateCell({ state, lockedBy, cell }: StateCellProps): ReactElement {
  const editing = state === "editing" && lockedBy !== null;
  const tooltip = useTooltip(editing ? `${lockedBy} is editing this check-in` : null);
  return (
    <td
      role="gridcell"
      {...cell}
      data-state={state}
      // The word alone would not say who; the name carries the holder.
      aria-label={editing ? `editing, by ${lockedBy}` : undefined}
      aria-describedby={editing ? tooltip.describedBy : undefined}
      style={cellStyle}
      {...(editing ? tooltip.handlers : {})}
    >
      {content(state)}
      {editing && tooltip.bubble}
    </td>
  );
}
