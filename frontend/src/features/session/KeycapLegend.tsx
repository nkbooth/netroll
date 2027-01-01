// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { CSSProperties, ReactElement } from "react";

import { KeyboardShortcutsCheckbox } from "../../ui/a11y/KeyboardShortcutsCheckbox";
import { useKeyboardShortcuts } from "../../ui/a11y/keyboardShortcuts";
import { tokens } from "../../ui/tokens/tokens";
import { canViewerDo } from "./capabilities";
import type { ViewerRole } from "./capabilities";
import "./keycapLegend.css";

/**
 * The console's keys legend on the breadcrumb line: the keys this viewer has
 * right now, grouped by where they act, with the Keyboard shortcuts box. It
 * only names keys; the strip, the bar and the roster grid own them.
 */

/** Props. */
export interface KeycapLegendProps {
  readonly role: ViewerRole | null;
  /** Live and not paused: the strip's decisions, the roster's Enter, `w` and `Alt+↑↓` act. */
  readonly decisionsOpen: boolean;
}

// `display` lives in keycapLegend.css, which hides the legend on a phone.
const legendStyle: CSSProperties = {
  flexWrap: "wrap",
  alignItems: "center",
  gap: "var(--space-1) var(--space-3)",
  color: "var(--text-muted)",
  fontSize: tokens.typography.meta.fontSize,
};

const keycapStyle: CSSProperties = {
  display: "inline-block",
  minWidth: "1.4em",
  padding: "0 var(--space-1)",
  marginRight: "var(--space-1)",
  background: "var(--surface-2)",
  color: "var(--text-muted)",
  border: "1px solid var(--border)",
  borderBottomWidth: "2px",
  borderRadius: "var(--rounded-keycap)",
  fontFamily: tokens.typography.mono.fontFamily,
  fontSize: tokens.typography.keycap.fontSize,
  fontWeight: tokens.typography.keycap.fontWeight,
  textAlign: "center",
};

// Coral is the working station's colour, and `w` is the key that sets it.
const coralKeycapStyle: CSSProperties = { ...keycapStyle, color: "var(--cursor-ink)" };

interface Key {
  readonly cap: string;
  /** The key as `aria-keyshortcuts` names it. */
  readonly shortcut: string;
  readonly coral?: boolean;
}

function Keys({ keys, does }: { readonly keys: readonly Key[]; readonly does: string }): ReactElement | null {
  if (keys.length === 0) {
    return null;
  }
  return (
    <span>
      {keys.map((key) => (
        // Not aria-hidden: outside a control the cap is the only place the key is named.
        <kbd
          key={`${key.shortcut}${key.cap}`}
          aria-keyshortcuts={key.shortcut}
          style={key.coral === true ? coralKeycapStyle : keycapStyle}
        >
          {key.cap}
        </kbd>
      ))}
      {does}
    </span>
  );
}

/** The console keys legend: find · strip · back · roster · move, and the shortcuts box. */
export function KeycapLegend({ role, decisionsOpen }: KeycapLegendProps): ReactElement {
  const [shortcutsEnabled] = useKeyboardShortcuts();
  const decides = decisionsOpen && canViewerDo(role, "set-worked-station");
  const edits = decisionsOpen && canViewerDo(role, "edit-check-in");
  const arranges = decisionsOpen && canViewerDo(role, "reorder-roster");
  const strip: readonly Key[] = [
    ...(decides
      ? [
          { cap: "↵", shortcut: "Enter" },
          { cap: "x", shortcut: "x" },
        ]
      : []),
    ...(edits
      ? [
          { cap: "t", shortcut: "t" },
          { cap: "p", shortcut: "p" },
        ]
      : []),
    ...(decides ? [{ cap: "⌫", shortcut: "Backspace" }] : []),
  ];
  const roster: readonly Key[] = [
    { cap: "↑", shortcut: "ArrowUp" },
    { cap: "↓", shortcut: "ArrowDown" },
    { cap: "←", shortcut: "ArrowLeft" },
    { cap: "→", shortcut: "ArrowRight" },
    ...(edits ? [{ cap: "↵", shortcut: "Enter" }] : []),
    ...(decides ? [{ cap: "w", shortcut: "w", coral: true }] : []),
  ];
  return (
    <div role="group" aria-label="Keyboard shortcuts" className="console-keys-legend" style={legendStyle}>
      {shortcutsEnabled && (
        <Keys
          keys={[
            { cap: "/", shortcut: "/" },
            { cap: "n", shortcut: "n" },
          ]}
          does="find"
        />
      )}
      <Keys keys={strip} does="strip" />
      <Keys keys={[{ cap: "Esc", shortcut: "Escape" }]} does="back" />
      <Keys keys={roster} does="roster" />
      <Keys
        keys={
          arranges
            ? [
                { cap: "Alt", shortcut: "Alt+ArrowUp Alt+ArrowDown" },
                { cap: "↑", shortcut: "Alt+ArrowUp" },
                { cap: "↓", shortcut: "Alt+ArrowDown" },
              ]
            : []
        }
        does="move"
      />
      <KeyboardShortcutsCheckbox />
    </div>
  );
}
