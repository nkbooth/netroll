// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties, KeyboardEvent as ReactKeyboardEvent, ReactElement } from "react";

import { useKeyboardShortcuts } from "../../ui/a11y/keyboardShortcuts";
import { useRosterAnnouncements } from "../../ui/a11y/rosterAnnouncements";
import type { RosterAnnouncements } from "../../ui/a11y/rosterAnnouncements";
import { tokens } from "../../ui/tokens/tokens";
import type { ActionId } from "./magicBarActions";
import type { SessionMenuItem } from "./sessionMenuItems";

/**
 * The Session menu: a menu button in the session header holding the session
 * actions the viewer's role allows and the viewer's console settings. Its
 * actions start in the magic bar, which picks any target; it holds no picker.
 */

/** Props. */
export interface SessionMenuProps {
  /** The action items the viewer sees now (`sessionMenuItems`). */
  readonly items: readonly SessionMenuItem[];
  /** The viewer's role, as the role note names it. */
  readonly roleName: string;
  /** An enabled action item was chosen; `returnFocus` puts focus back on the trigger. */
  readonly onAction: (id: ActionId, returnFocus: () => void) => void;
  /** The menu opened: the console re-reads what its items depend on. */
  readonly onOpen?: () => void;
}

/** One rendered row of the menu, an action or a setting. */
interface Row {
  readonly key: string;
  readonly role: "menuitem" | "menuitemcheckbox" | "menuitemradio";
  readonly label: string;
  readonly checked: boolean;
  readonly disabled: boolean;
  /** `keepOpen` is a Space on a checkable item (APG): it changes and stays. */
  readonly activate: (keepOpen: boolean) => void;
}

const ANNOUNCEMENT_CHOICES: readonly { readonly value: RosterAnnouncements; readonly label: string }[] = [
  { value: "all", label: "All" },
  { value: "arrivals", label: "Arrivals only" },
  { value: "off", label: "Off" },
];

const wrapStyle: CSSProperties = { position: "relative" };

/** What a press outside the menu may hand focus to; anything else would drop it on the body. */
const FOCUSABLE = "button, a[href], input, select, textarea, [tabindex]";

const triggerStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-1)",
  minHeight: "36px",
  padding: "var(--space-1) var(--space-3)",
  background: "var(--surface)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  fontWeight: 700,
  cursor: "pointer",
};

// Right-aligned under the trigger, which is the header line's last item, and
// never wider than the viewport less its gutters.
const popupStyle: CSSProperties = {
  position: "absolute",
  top: "100%",
  right: 0,
  zIndex: 40,
  marginTop: "var(--space-1)",
  minWidth: "240px",
  maxWidth: "calc(100vw - 32px)",
  background: "var(--surface)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-lg)",
  boxShadow: "var(--shadow)",
  padding: "var(--space-2) 0",
};

const menuStyle: CSSProperties = { display: "flex", flexDirection: "column" };

function itemStyle(disabled: boolean): CSSProperties {
  return {
    display: "flex",
    alignItems: "center",
    gap: "var(--space-2)",
    width: "100%",
    minHeight: "36px",
    padding: "var(--space-1) var(--space-3)",
    background: "transparent",
    color: disabled ? "var(--text-muted)" : "var(--text)",
    border: "none",
    font: "inherit",
    textAlign: "left",
    cursor: disabled ? "default" : "pointer",
  };
}

const markStyle: CSSProperties = {
  display: "inline-block",
  width: "1em",
  fontWeight: 800,
  color: "var(--accent-ink)",
};

const separatorStyle: CSSProperties = {
  height: 0,
  margin: "var(--space-2) 0",
  borderTop: "1px solid var(--border)",
};

const groupLabelStyle: CSSProperties = {
  padding: "var(--space-1) var(--space-3)",
  fontSize: tokens.typography.label.fontSize,
  color: "var(--text-muted)",
};

const noteStyle: CSSProperties = {
  margin: 0,
  padding: "var(--space-2) var(--space-3) 0",
  borderTop: "1px solid var(--border)",
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
};

/** The Session menu. */
export function SessionMenu({ items, roleName, onAction, onOpen }: SessionMenuProps): ReactElement {
  const ids = useId();
  const triggerId = `${ids}-trigger`;
  const menuId = `${ids}-menu`;
  const noteId = `${ids}-note`;
  const [open, setOpen] = useState(false);
  const [activeKey, setActiveKey] = useState<string | null>(null);
  const [shortcutsEnabled, setShortcutsEnabled] = useKeyboardShortcuts();
  const [announcements, setAnnouncements] = useRosterAnnouncements();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const wrapRef = useRef<HTMLDivElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const openRef = useRef(open);
  openRef.current = open;

  const focusTrigger = (): void => {
    triggerRef.current?.focus();
  };
  const close = (): void => {
    setOpen(false);
    setActiveKey(null);
  };
  // Handed to an action: back to the trigger once it runs or is abandoned,
  // unless the menu has been opened again meanwhile.
  const returnFocus = (): void => {
    if (!openRef.current && triggerRef.current?.isConnected === true) {
      focusTrigger();
    }
  };

  const actionRows: readonly Row[] = items.map((item) => ({
    key: item.id === "show-call-order" ? "sink-worked" : item.id,
    role: item.kind === "checkbox" ? "menuitemcheckbox" : "menuitem",
    label: item.label,
    checked: item.checked,
    disabled: item.disabled,
    activate: (keepOpen) => {
      if (!keepOpen) {
        close();
        focusTrigger();
      }
      onAction(item.id, returnFocus);
    },
  }));
  const shortcutsRow: Row = {
    key: "keyboard-shortcuts",
    role: "menuitemcheckbox",
    label: "Keyboard shortcuts",
    checked: shortcutsEnabled,
    disabled: false,
    activate: (keepOpen) => {
      setShortcutsEnabled(!shortcutsEnabled);
      if (!keepOpen) {
        close();
        focusTrigger();
      }
    },
  };
  const announcementRows: readonly Row[] = ANNOUNCEMENT_CHOICES.map(({ value, label }) => ({
    key: `announcements-${value}`,
    role: "menuitemradio",
    label,
    checked: announcements === value,
    disabled: false,
    activate: (keepOpen) => {
      setAnnouncements(value);
      if (!keepOpen) {
        close();
        focusTrigger();
      }
    },
  }));
  const rows: readonly Row[] = [...actionRows, shortcutsRow, ...announcementRows];
  const rowKeys = rows.map((row) => row.key).join("|");

  const focusRow = (key: string | undefined): void => {
    if (key === undefined) {
      return;
    }
    setActiveKey(key);
    menuRef.current?.querySelector<HTMLElement>(`[data-menu-item="${key}"]`)?.focus();
  };

  // Opening focuses the asked-for item; a re-filter that takes the focused
  // item away moves focus to the first, so it never leaves an open menu.
  useLayoutEffect(() => {
    if (!open) {
      return;
    }
    const keys = rowKeys.split("|");
    const target = activeKey !== null && keys.includes(activeKey) ? activeKey : keys[0];
    const element = menuRef.current?.querySelector<HTMLElement>(`[data-menu-item="${target}"]`);
    if (element !== null && element !== undefined && document.activeElement !== element) {
      element.focus();
    }
    if (target !== activeKey && target !== undefined) {
      setActiveKey(target);
    }
  }, [open, activeKey, rowKeys]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onMouseDown = (event: MouseEvent): void => {
      if (event.target instanceof Node && wrapRef.current?.contains(event.target)) {
        return;
      }
      // The browser's own mousedown then focuses a pressed control; a press
      // on nothing focusable would leave focus on the body, so the trigger
      // keeps it instead.
      if (!(event.target instanceof Element) || event.target.closest(FOCUSABLE) === null) {
        event.preventDefault();
        focusTrigger();
      }
      close();
    };
    document.addEventListener("mousedown", onMouseDown, true);
    return () => document.removeEventListener("mousedown", onMouseDown, true);
  }, [open]);

  const openAt = (which: "first" | "last"): void => {
    setActiveKey(which === "first" ? (rows[0]?.key ?? null) : (rows.at(-1)?.key ?? null));
    setOpen(true);
    onOpen?.();
  };

  // The items and the trigger are buttons: a browser that clicks on the Space
  // keyup would activate what the keydown already did.
  const swallowSpaceUp = (event: ReactKeyboardEvent<HTMLElement>): void => {
    if (event.key === " ") {
      event.preventDefault();
    }
  };

  const onTriggerKeyDown = (event: ReactKeyboardEvent<HTMLButtonElement>): void => {
    switch (event.key) {
      case "ArrowDown":
      case "Enter":
      case " ":
        event.preventDefault();
        openAt("first");
        return;
      case "ArrowUp":
        event.preventDefault();
        openAt("last");
        return;
      default:
        return;
    }
  };

  const onMenuKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>): void => {
    if (event.ctrlKey || event.altKey || event.metaKey) {
      return;
    }
    const index = Math.max(0, rows.findIndex((row) => row.key === activeKey));
    const at = (offset: number): string | undefined => rows[(index + offset + rows.length) % rows.length]?.key;
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        focusRow(at(1));
        return;
      case "ArrowUp":
        event.preventDefault();
        focusRow(at(-1));
        return;
      case "Home":
        event.preventDefault();
        focusRow(rows[0]?.key);
        return;
      case "End":
        event.preventDefault();
        focusRow(rows.at(-1)?.key);
        return;
      case "Escape":
        event.preventDefault();
        close();
        focusTrigger();
        return;
      case "Tab":
        // Not prevented: from the trigger, the browser's own Tab moves on.
        close();
        focusTrigger();
        return;
      case "Enter":
      case " ": {
        event.preventDefault();
        const row = rows[index];
        if (row !== undefined && !row.disabled && !event.repeat) {
          row.activate(event.key === " " && row.role !== "menuitem");
        }
        return;
      }
      default:
        break;
    }
    if (event.key.length === 1 && event.key.trim() !== "") {
      const letter = event.key.toLowerCase();
      for (let step = 1; step <= rows.length; step += 1) {
        const row = rows[(index + step) % rows.length];
        if (row !== undefined && row.label.toLowerCase().startsWith(letter)) {
          event.preventDefault();
          focusRow(row.key);
          return;
        }
      }
    }
  };

  const renderRow = (row: Row): ReactElement => (
    <button
      key={row.key}
      type="button"
      role={row.role}
      tabIndex={-1}
      data-menu-item={row.key}
      aria-checked={row.role === "menuitem" ? undefined : row.checked}
      aria-disabled={row.disabled ? "true" : undefined}
      style={itemStyle(row.disabled)}
      onFocus={() => setActiveKey(row.key)}
      onClick={() => {
        if (!row.disabled) {
          row.activate(false);
        }
      }}
    >
      {row.role !== "menuitem" && (
        <span aria-hidden="true" style={markStyle}>
          {row.checked ? (row.role === "menuitemradio" ? "●" : "✓") : ""}
        </span>
      )}
      {row.label}
    </button>
  );

  return (
    <div ref={wrapRef} style={wrapStyle} data-session-menu>
      <button
        ref={triggerRef}
        id={triggerId}
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
        style={triggerStyle}
        onKeyDown={onTriggerKeyDown}
        onKeyUp={swallowSpaceUp}
        onClick={() => (open ? close() : openAt("first"))}
      >
        Session
        <span aria-hidden="true">▾</span>
      </button>
      {open && (
        <div style={popupStyle} data-session-menu-popup>
          <div
            ref={menuRef}
            id={menuId}
            role="menu"
            aria-labelledby={triggerId}
            aria-describedby={noteId}
            style={menuStyle}
            onKeyDown={onMenuKeyDown}
            onKeyUp={swallowSpaceUp}
          >
            {actionRows.map(renderRow)}
            <div role="separator" style={separatorStyle} />
            {renderRow(shortcutsRow)}
            <div role="group" aria-label="Roster announcements">
              <div aria-hidden="true" style={groupLabelStyle}>
                Roster announcements
              </div>
              {announcementRows.map(renderRow)}
            </div>
          </div>
          <p id={noteId} data-role-note style={noteStyle}>
            {`Shown for your role: ${roleName}`}
          </p>
        </div>
      )}
    </div>
  );
}
