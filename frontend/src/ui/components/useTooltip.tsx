// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useId, useState } from "react";
import type { CSSProperties, ReactElement, ReactNode } from "react";

import { tokens } from "../tokens/tokens";
import { motionDuration } from "../tokens/motion";

// The tooltip's behaviour, apart from `Tooltip`'s wrapper; see `Tooltip.tsx`.

const bubbleStyle: CSSProperties = {
  position: "absolute",
  bottom: "calc(100% + var(--space-1))",
  left: "50%",
  transform: "translateX(-50%)",
  padding: "var(--space-1) var(--space-2)",
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--border)",
  borderRadius: "var(--rounded-sm)",
  fontSize: tokens.typography.meta.fontSize,
  whiteSpace: "nowrap",
  zIndex: 1,
};

/** What `useTooltip` hands the element that triggers it. */
export interface TooltipBinding {
  /** The bubble's id while it is shown, for the trigger's `aria-describedby`. */
  readonly describedBy: string | undefined;
  /** Spread on the trigger (or a wrapper of it): hover and focus reveal. */
  readonly handlers: {
    readonly onMouseEnter: () => void;
    readonly onMouseLeave: () => void;
    readonly onFocus: () => void;
    readonly onBlur: () => void;
  };
  /** The bubble, or null while hidden; render it inside a positioned trigger. */
  readonly bubble: ReactElement | null;
}

/**
 * The tooltip's behaviour without its wrapper, for a trigger that cannot sit
 * inside a `<span>` (a table cell). `Tooltip` is this hook plus that wrapper.
 */
export function useTooltip(content: ReactNode): TooltipBinding {
  const [visible, setVisible] = useState(false);
  const tooltipId = useId();
  const absent = content === null;

  // A trigger whose content goes away while shown (a lock released under the
  // pointer) drops the hide handlers with it, so the state resets here or the
  // next content appears unasked.
  useEffect(() => {
    if (absent) {
      setVisible(false);
    }
  }, [absent]);

  useEffect(() => {
    if (!visible) {
      return;
    }
    // Only while shown: with no bubble, a modal's or a chooser's Esc is theirs.
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key === "Escape") {
        setVisible(false);
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [visible]);

  const show = (): void => setVisible(true);
  const hide = (): void => setVisible(false);

  return {
    describedBy: visible ? tooltipId : undefined,
    handlers: { onMouseEnter: show, onMouseLeave: hide, onFocus: show, onBlur: hide },
    bubble: visible ? (
      <span
        role="tooltip"
        id={tooltipId}
        style={{
          ...bubbleStyle,
          transition: `opacity ${motionDuration("durationFast")} var(--motion-ease)`,
        }}
      >
        {content}
      </span>
    ) : null,
  };
}
