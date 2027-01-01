// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { CSSProperties, ReactElement } from "react";

import { tokens } from "../../ui/tokens/tokens";

interface SegmentOption {
  readonly value: string;
  readonly label: string;
}

const segmentGroupStyle: CSSProperties = {
  display: "flex",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  overflow: "hidden",
  width: "fit-content",
};

const segmentButtonBaseStyle: CSSProperties = {
  flex: "1 1 auto",
  textAlign: "center",
  padding: "var(--space-2) var(--space-3)",
  fontSize: tokens.typography.label.fontSize,
  fontWeight: 700,
  fontFamily: "inherit",
  border: "none",
  cursor: "pointer",
};

const segmentButtonActiveStyle: CSSProperties = {
  background: "var(--accent-deep)",
  color: "var(--on-accent)",
  fontWeight: 800,
};

const segmentButtonInactiveStyle: CSSProperties = {
  background: "var(--surface-2)",
  color: "var(--text-muted)",
};

/** Pill-style segmented control for a single-select, small option set (Net
 * type, Schedule kind) — same underlying string state as the `<select>` it
 * replaces, just a click-to-choose row of `role="radio"` buttons instead of
 * a dropdown. */
export function SegmentedControl({
  legend,
  value,
  options,
  onChange,
  disabled,
}: {
  legend: string;
  value: string;
  options: readonly SegmentOption[];
  onChange: (value: string) => void;
  disabled?: boolean;
}): ReactElement {
  return (
    <div role="radiogroup" aria-label={legend} style={segmentGroupStyle}>
      {options.map((option, index) => {
        const checked = value === option.value;
        return (
          <button
            key={option.value}
            type="button"
            role="radio"
            aria-checked={checked}
            disabled={disabled}
            onClick={() => onChange(option.value)}
            style={{
              ...segmentButtonBaseStyle,
              ...(checked ? segmentButtonActiveStyle : segmentButtonInactiveStyle),
              ...(index > 0 ? { borderLeft: "1px solid var(--border)" } : {}),
            }}
          >
            {option.label}
          </button>
        );
      })}
    </div>
  );
}
