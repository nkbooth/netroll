// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useState } from "react";

/** What the roster digest announces: everything, other consoles' arrivals, or nothing. */
export type RosterAnnouncements = "all" | "arrivals" | "off";

const STORAGE_KEY = "netroll.rosterAnnouncements";
const DEFAULT_SETTING: RosterAnnouncements = "arrivals";

function isSetting(value: string | null): value is RosterAnnouncements {
  return value === "all" || value === "arrivals" || value === "off";
}

function readStored(): RosterAnnouncements {
  try {
    const stored = window.localStorage.getItem(STORAGE_KEY);
    return isSetting(stored) ? stored : DEFAULT_SETTING;
  } catch {
    // Storage refused (private mode, blocked site data): the default stands.
    return DEFAULT_SETTING;
  }
}

function writeStored(setting: RosterAnnouncements): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, setting);
  } catch {
    // Storage refused: the choice holds for this page only.
  }
}

// Every reader on the page, so the menu's choice reaches the digest at once.
const readers = new Set<(setting: RosterAnnouncements) => void>();

/**
 * The viewer's "Roster announcements" setting, which governs only the roster
 * digest: all, arrivals only (the default) or off. Remembered in this browser
 * and one setting for the whole page.
 *
 * LOCAL STAND-IN, like Keyboard shortcuts: the spine saves it to the account.
 */
export function useRosterAnnouncements(): readonly [RosterAnnouncements, (next: RosterAnnouncements) => void] {
  const [setting, setSetting] = useState<RosterAnnouncements>(readStored);
  useEffect(() => {
    readers.add(setSetting);
    return () => {
      readers.delete(setSetting);
    };
  }, []);
  const update = (next: RosterAnnouncements): void => {
    writeStored(next);
    for (const reader of readers) {
      reader(next);
    }
    setSetting(next);
  };
  return [setting, update];
}
