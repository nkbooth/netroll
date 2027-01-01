// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useState } from "react";

const STORAGE_KEY = "netroll.keyboardShortcuts";

function readStored(): boolean {
  try {
    return window.localStorage.getItem(STORAGE_KEY) !== "off";
  } catch {
    // Storage refused (private mode, blocked site data): the default stands.
    return true;
  }
}

function writeStored(enabled: boolean): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, enabled ? "on" : "off");
  } catch {
    // Storage refused: the choice holds for this page only, which is the most
    // a browser that refuses storage allows.
  }
}

// Every reader on the page, so a change in the legend or the Session menu reaches
// the bar's `/`.
const readers = new Set<(enabled: boolean) => void>();

/**
 * The viewer's "Keyboard shortcuts" setting (WCAG 2.1.4): when off, global
 * single-key shortcuts such as `/` do nothing. Defaults to on, is remembered
 * in this browser, and is one setting for the whole page.
 *
 * LOCAL STAND-IN: the spine saves it to the account when signed in; until an
 * account setting exists it lives in the browser for everyone.
 */
export function useKeyboardShortcuts(): readonly [boolean, (enabled: boolean) => void] {
  const [enabled, setEnabled] = useState<boolean>(readStored);
  useEffect(() => {
    readers.add(setEnabled);
    return () => {
      readers.delete(setEnabled);
    };
  }, []);
  const update = (next: boolean): void => {
    writeStored(next);
    for (const reader of readers) {
      reader(next);
    }
    setEnabled(next);
  };
  return [enabled, update];
}
