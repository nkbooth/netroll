// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { CSSProperties, ReactElement } from "react";

import { KeyboardShortcutsCheckbox } from "../../ui/a11y/KeyboardShortcutsCheckbox";
import { tokens } from "../../ui/tokens/tokens";

/** Inputs to the Discovery keycap legend. */
export interface DiscoveryKeyLegendProps {
  /** Lists `/`, which does nothing while the viewer has shortcuts off. */
  readonly shortcutsEnabled: boolean;
  /** Lists `f`, which only a signed-in viewer can use. */
  readonly signedIn: boolean;
  /** False on a phone: the keycaps hide, the Keyboard shortcuts box stays. */
  readonly keycaps: boolean;
}

const legendStyle: CSSProperties = {
  display: "flex",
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
  border: "1px solid var(--border)",
  borderBottomWidth: "2px",
  borderRadius: "var(--rounded-keycap)",
  fontFamily: tokens.typography.mono.fontFamily,
  fontSize: tokens.typography.keycap.fontSize,
  fontWeight: tokens.typography.keycap.fontWeight,
  textAlign: "center",
};

function Keys({ keys, does }: { readonly keys: readonly string[]; readonly does: string }): ReactElement {
  return (
    <span>
      {keys.map((key) => (
        // Not aria-hidden: outside a control the cap is the only place the key is named.
        <kbd key={key} style={keycapStyle}>
          {key}
        </kbd>
      ))}
      {does}
    </span>
  );
}

/**
 * The quiet keycap legend on Discovery, with the per-viewer "Keyboard
 * shortcuts" box. With shortcuts off it hides only the global `/` keycap, and
 * on a phone only the keycaps hide, so the box that turns `/` off or back on
 * is always reachable.
 */
export function DiscoveryKeyLegend({ shortcutsEnabled, signedIn, keycaps }: DiscoveryKeyLegendProps): ReactElement {
  return (
    <div role="group" aria-label="Keys" style={legendStyle}>
      {keycaps && (
        <>
          {shortcutsEnabled && <Keys keys={["/"]} does="search" />}
          <Keys keys={["↑", "↓", "j", "k"]} does="rows" />
          <Keys keys={["←", "→"]} does="cells" />
          <Keys keys={["Enter"]} does="open" />
          {signedIn && <Keys keys={["f"]} does="favorite" />}
        </>
      )}
      <KeyboardShortcutsCheckbox />
    </div>
  );
}
