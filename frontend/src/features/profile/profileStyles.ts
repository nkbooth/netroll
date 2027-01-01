// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { CSSProperties } from "react";

import { tokens } from "../../ui/tokens/tokens";

/**
 * The accent-colored eyebrow that heads a section inside the card, paired with
 * `dividedSectionStyle`'s border-top on every section but the first.
 */
export const eyebrowStyle: CSSProperties = {
  fontSize: tokens.typography.label.fontSize,
  fontWeight: tokens.typography.label.fontWeight,
  color: "var(--accent-ink)",
  margin: "0 0 var(--space-3)",
};

/**
 * A section below a divider line: every one after the first, which abuts the
 * header band's own border instead.
 */
export const dividedSectionStyle: CSSProperties = {
  paddingTop: "var(--space-5)",
  borderTop: "1px solid var(--border)",
};

/** Controls side by side, wrapping. */
export const rowStyle: CSSProperties = {
  display: "flex",
  flexWrap: "wrap",
  gap: "var(--space-3)",
  alignItems: "center",
};

/**
 * A field for use INSIDE a `fieldWrapStyle` `<label>` (the avatar,
 * Display & location, QRZ credentials): no `flex` of its own — the
 * `<label>` wrapper already carries the row's width-basis, so the input
 * just fills it. Reusing EmailSection's `flex: "1 1 160px"` field style here
 * was a real bug: nested inside a COLUMN-stacked label/container, that
 * same flex-basis becomes a 160px HEIGHT instead of a width, ballooning
 * every field into a ~160px box with nothing to shrink it back down.
 */
export const stackedFieldInputStyle: CSSProperties = {
  width: "100%",
  padding: "var(--space-2) var(--space-3)",
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
};

/**
 * The `<label>` wrapper around one stacked field: caption above input, own
 * flex-basis so the ROW of fields (not the input itself) wraps/sizes. The basis
 * does nothing under a parent that is not a row, as for the avatar picker.
 */
export const fieldWrapStyle: CSSProperties = {
  flex: "1 1 200px",
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-1)",
};

/**
 * Small muted caption above each stacked field: an `aria-label` alone would be
 * invisible to sighted users.
 */
export const fieldCaptionStyle: CSSProperties = {
  fontSize: tokens.typography.label.fontSize,
  fontWeight: tokens.typography.label.fontWeight,
  color: "var(--text-muted)",
};

/** The filled button that sends a section's form. */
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

/** A failed request's message, in the section that sent it. */
export const errorStyle: CSSProperties = {
  color: "var(--warn)",
  marginTop: "var(--space-3)",
};

/** An outlined button, for every action but a form's own send and deleting the account. */
export const secondaryButtonStyle: CSSProperties = {
  padding: "var(--space-2) var(--space-4)",
  background: "transparent",
  color: "var(--text)",
  border: "1px solid var(--border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  cursor: "pointer",
};

/** Muted helper text. */
export const hintStyle: CSSProperties = {
  color: "var(--text-muted)",
  marginTop: "var(--space-2)",
};
