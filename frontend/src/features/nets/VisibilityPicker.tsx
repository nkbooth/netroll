// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useId } from "react";
import type { CSSProperties, ReactElement } from "react";

import { tokens } from "../../ui/tokens/tokens";
import { VISIBILITIES, sentenceCase } from "./netEnums";

const VISIBILITY_DESCRIPTIONS: Record<string, string> = {
  // The consequence used to sit on the `unlisted` card, which a reader only meets
  // AFTER choosing unlisted — but the publishing happens the moment `listed` is
  // chosen, so the warning belonged on the choice that causes it. Neither
  // string is pinned by a test: prose assertions breach the testing contract.
  listed:
    "Shows on Discovery and in search. Discovery links the title to this net's permalink, so listing publishes its link token to anyone browsing.",
  unlisted:
    "Reachable only by its link token. Links already shared keep working — including any picked up from Discovery while this net was listed.",
};

const visibilityCardBaseStyle: CSSProperties = {
  display: "flex",
  gap: "var(--space-2)",
  alignItems: "flex-start",
  width: "100%",
  padding: "var(--space-3)",
  borderRadius: "var(--rounded-md)",
  background: "transparent",
  fontFamily: "inherit",
  textAlign: "left",
  cursor: "pointer",
};

const visibilityCardActiveStyle: CSSProperties = {
  border: "1px solid var(--accent)",
  background: "color-mix(in srgb, var(--accent) 8%, transparent)",
};

const visibilityCardInactiveStyle: CSSProperties = {
  border: "1px solid var(--border)",
};

const visibilityTitleStyle: CSSProperties = {
  fontSize: tokens.typography.meta.fontSize,
  fontWeight: 700,
  color: "var(--text)",
};

const visibilityDescStyle: CSSProperties = {
  display: "block",
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
  marginTop: "2px",
};

function visibilityDotStyle(checked: boolean): CSSProperties {
  return {
    width: "14px",
    height: "14px",
    borderRadius: "var(--rounded-full)",
    border: checked ? "4px solid var(--accent)" : "2px solid var(--control-border)",
    flex: "0 0 auto",
    marginTop: "2px",
  };
}

/** One Listed/Unlisted radio-card. The visible title is the accessible
 * NAME (`aria-label`); the longer description is exposed separately via `aria-describedby` rather than folded into the name
 * (WCAG 2.5.3 Label in Name — the name must still literally match the
 * visible title, which a name built from all child text would not). */
function VisibilityCard({
  value,
  checked,
  onSelect,
  disabled,
}: {
  value: string;
  checked: boolean;
  onSelect: () => void;
  disabled?: boolean;
}): ReactElement {
  const descId = useId();
  return (
    <button
      type="button"
      role="radio"
      aria-checked={checked}
      aria-label={sentenceCase(value)}
      aria-describedby={descId}
      disabled={disabled}
      onClick={onSelect}
      style={{
        ...visibilityCardBaseStyle,
        ...(checked ? visibilityCardActiveStyle : visibilityCardInactiveStyle),
      }}
    >
      <span aria-hidden="true" style={visibilityDotStyle(checked)} />
      <span>
        <span style={visibilityTitleStyle}>{sentenceCase(value)}</span>
        <span id={descId} style={visibilityDescStyle}>
          {VISIBILITY_DESCRIPTIONS[value] ?? ""}
        </span>
      </span>
    </button>
  );
}

/** The Listed/Unlisted choice as a group of radio-cards. */
export function VisibilityPicker({
  value,
  onChange,
  disabled,
}: {
  value: string;
  onChange: (value: string) => void;
  disabled: boolean;
}): ReactElement {
  return (
    <div
      role="radiogroup"
      aria-label="Visibility"
      style={{ display: "flex", flexDirection: "column", gap: "var(--space-2)" }}
    >
      {VISIBILITIES.map((v) => (
        <VisibilityCard
          key={v}
          value={v}
          checked={value === v}
          onSelect={() => onChange(v)}
          disabled={disabled}
        />
      ))}
    </div>
  );
}
