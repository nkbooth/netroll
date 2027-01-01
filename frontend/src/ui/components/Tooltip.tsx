// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { cloneElement } from "react";
import type { CSSProperties, ReactElement, ReactNode } from "react";

import { useTooltip } from "./useTooltip";

/**
 * Accessible tooltip primitive: its content is reachable on hover,
 * on focus, AND on focus-within (a nested control gaining focus), so keyboard
 * users can reach the same wayfinding help pointer users get. The bubble is
 * associated to its trigger via `aria-describedby`, and its reveal routes
 * through `motionDuration()` to inherit the welded reduced-motion behavior.
 * `Esc` dismisses a shown bubble (WCAG 1.4.13) until the next hover or focus.
 */

const wrapperStyle: CSSProperties = {
  position: "relative",
  display: "inline-flex",
};

export interface TooltipProps {
  /** The help content revealed on hover/focus/focus-within. */
  readonly content: ReactNode;
  /** The single trigger element the tooltip describes. */
  readonly children: ReactElement<{ "aria-describedby"?: string }>;
}

/** Hover/focus/focus-within tooltip wrapping its trigger. */
export function Tooltip({ content, children }: TooltipProps): ReactElement {
  const { describedBy, handlers, bubble } = useTooltip(content);

  // Associate the description with the actual trigger element (not the
  // wrapper) so a screen reader announces it on focus.
  const trigger =
    describedBy !== undefined ? cloneElement(children, { "aria-describedby": describedBy }) : children;

  return (
    // onFocus/onBlur bubble from descendants in React, so a nested control
    // gaining focus (focus-within) reveals the tooltip just like direct focus.
    <span style={wrapperStyle} {...handlers}>
      {trigger}
      {bubble}
    </span>
  );
}
