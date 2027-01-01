// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { CSSProperties } from "react";

import { tokens } from "../../ui/tokens/tokens";

/** A row of fields that wraps. */
export const gridStyle: CSSProperties = {
  display: "flex",
  flexWrap: "wrap",
  gap: "var(--space-3)",
};

/** One label above its control. */
export const fieldStyle: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-1)",
  flex: "1 1 200px",
};

/** A field's label, also used for a panel's explanatory text. */
export const labelStyle: CSSProperties = {
  fontSize: tokens.typography.label.fontSize,
  fontWeight: tokens.typography.label.fontWeight,
  color: "var(--text-muted)",
};

/** A text input, select or textarea. */
export const controlStyle: CSSProperties = {
  padding: "var(--space-2) var(--space-3)",
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
};

/** The one main action of a panel. */
export const primaryButtonStyle: CSSProperties = {
  padding: "var(--space-2) var(--space-4)",
  background: "var(--accent-deep)",
  color: "var(--on-accent)",
  border: "none",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  fontWeight: 700,
  cursor: "pointer",
};

/** Every other button in a panel. */
export const secondaryButtonStyle: CSSProperties = {
  padding: "var(--space-1) var(--space-3)",
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  cursor: "pointer",
};

/** A refusal or a failed read. */
export const errorStyle: CSSProperties = {
  color: "var(--warn)",
  marginTop: "var(--space-3)",
};

/** A sub-resource panel's "still loading" line. Its writes are
 * disabled while the load is unresolved; without a visible
 * reason, a request that never settles is indistinguishable from a brief one
 * and reads as a dead panel. */
export const panelPendingStyle: CSSProperties = {
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
  margin: 0,
};

/** One titled group of the form. */
export const fieldsetStyle: CSSProperties = {
  border: "none",
  padding: 0,
  margin: 0,
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-3)",
};

/** A group's title. */
export const legendStyle: CSSProperties = {
  fontSize: tokens.typography.label.fontSize,
  fontWeight: 800,
  color: "var(--accent-ink)",
  padding: 0,
  margin: "0 0 var(--space-1)",
};
