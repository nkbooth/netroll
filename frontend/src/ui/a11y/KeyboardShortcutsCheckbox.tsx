// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useId } from "react";
import type { CSSProperties, ReactElement } from "react";

import { useKeyboardShortcuts } from "./keyboardShortcuts";

const toggleStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-1)",
};

/**
 * The per-viewer "Keyboard shortcuts" box every keys legend carries. Turning
 * shortcuts off hides only the `/` and `n` keycaps, never this box, so it can
 * always turn them back on.
 */
export function KeyboardShortcutsCheckbox(): ReactElement {
  const [enabled, setEnabled] = useKeyboardShortcuts();
  const id = useId();
  return (
    <span style={toggleStyle}>
      <input id={id} type="checkbox" checked={enabled} onChange={(event) => setEnabled(event.target.checked)} />
      <label htmlFor={id}>Keyboard shortcuts</label>
    </span>
  );
}
