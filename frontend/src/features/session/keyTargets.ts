// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// Where a console key landed, for the guards every console key shares.

/** True when a keydown target is somewhere the operator is typing. */
export function isTypingTarget(target: EventTarget | null): boolean {
  return (
    target instanceof HTMLElement &&
    (target.isContentEditable ||
      target.closest("input, textarea, select, [contenteditable='true']") !== null)
  );
}

/** True inside a dialog, whose focus a hotkey must never pull out from behind it. */
export function isInsideDialog(target: EventTarget | null): boolean {
  return (
    target instanceof Element &&
    target.closest("[role='dialog'], [role='alertdialog']") !== null
  );
}

/** True inside an open menu, where a letter is type-ahead, not a console hotkey. */
export function isInsideMenu(target: EventTarget | null): boolean {
  return target instanceof Element && target.closest("[role='menu']") !== null;
}
