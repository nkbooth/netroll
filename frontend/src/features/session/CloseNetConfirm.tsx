// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useId, useRef } from "react";
import type { CSSProperties, ReactElement } from "react";

const dialogStyle: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-2)",
  padding: "var(--space-3)",
  background: "var(--surface)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-lg)",
};

const dialogButtonStyle: CSSProperties = {
  padding: "var(--space-1) var(--space-4)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  background: "transparent",
  color: "var(--text)",
  font: "inherit",
  cursor: "pointer",
};

/**
 * Told by the bar and the strip around their close request, so the console
 * knows a close it asked for from one it only learned of.
 */
export interface OwnCloseSignal {
  /** This console is about to ask the server to close the net. */
  readonly requested: () => void;
  /** The server refused this console's close; the net is still live. */
  readonly refused: () => void;
}

/** Props. */
export interface CloseNetConfirmProps {
  readonly onConfirm: () => void;
  readonly onCancel: () => void;
}

/**
 * The one "Close the net?" question, asked by the magic bar's Close net… and
 * the strip's Close net alike. Focus starts on Cancel: closing is final.
 */
export function CloseNetConfirm({ onConfirm, onCancel }: CloseNetConfirmProps): ReactElement {
  const ids = useId();
  const titleId = `${ids}-title`;
  const bodyId = `${ids}-body`;
  const cancelRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    cancelRef.current?.focus();
  }, []);
  return (
    <div
      role="alertdialog"
      aria-labelledby={titleId}
      aria-describedby={bodyId}
      style={dialogStyle}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          onCancel();
        }
      }}
    >
      <strong id={titleId}>Close the net?</strong>
      <span id={bodyId}>Check-ins stop and the log is final. The summary and exports follow.</span>
      <div style={{ display: "flex", gap: "var(--space-2)" }}>
        <button type="button" style={dialogButtonStyle} onClick={onConfirm}>
          Close net
        </button>
        <button type="button" ref={cancelRef} style={dialogButtonStyle} onClick={onCancel}>
          Cancel
        </button>
      </div>
    </div>
  );
}
