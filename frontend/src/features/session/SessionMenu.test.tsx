// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, fireEvent, render, renderHook, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { KeyboardShortcutsCheckbox } from "../../ui/a11y/KeyboardShortcutsCheckbox";
import { useKeyboardShortcuts } from "../../ui/a11y/keyboardShortcuts";
import { useRosterAnnouncements } from "../../ui/a11y/rosterAnnouncements";
import { expectNoAxeViolations } from "../../test/axe";
import { SessionMenu } from "./SessionMenu";
import type { SessionMenuProps } from "./SessionMenu";
import type { SessionMenuItem } from "./sessionMenuItems";

/**
 * The Session menu: APG menu-button semantics, its keys, where focus goes, and
 * what each item does. Asserted through roles, ARIA state, focus and the
 * calls made, never through wording.
 */

function action(id: SessionMenuItem["id"], label: string, extra: Partial<SessionMenuItem> = {}): SessionMenuItem {
  return { id, label, kind: "action", checked: false, disabled: false, ...extra };
}

const NCS_ITEMS: readonly SessionMenuItem[] = [
  action("take-check-ins-on", "Take check-ins on…"),
  action("change-frequency", "Change frequency…"),
  action("close-net", "Close net…"),
  action("revoke-role", "Revoke role…"),
  action("reorder-by-precedence", "Reorder by precedence"),
  { id: "sink-worked", label: "Sink worked stations", kind: "checkbox", checked: false, disabled: false },
  action("net-note", "Net note…"),
];

function renderMenu(props: Partial<SessionMenuProps> = {}) {
  const onAction = vi.fn();
  const view = render(
    <div>
      <button type="button">before</button>
      <p>plain</p>
      <SessionMenu items={NCS_ITEMS} roleName="NCS" onAction={onAction} {...props} />
      <button type="button">after</button>
    </div>,
  );
  return { onAction, view };
}

const trigger = (): HTMLElement => screen.getByRole("button", { name: "Session" });
const menu = (): HTMLElement => screen.getByRole("menu");
const allItems = (): HTMLElement[] => [...menu().querySelectorAll<HTMLElement>("[data-menu-item]")];
const focusedId = (): string | null => document.activeElement?.getAttribute("data-menu-item") ?? null;

async function openWith(key: string) {
  const user = userEvent.setup();
  trigger().focus();
  await user.keyboard(key);
  return user;
}

afterEach(() => {
  window.localStorage.clear();
});

describe("SessionMenu semantics", () => {
  it("is a menu button whose menu is labelled by it and described by the role note", async () => {
    renderMenu({ roleName: "Logger" });
    expect(trigger()).toHaveAttribute("aria-haspopup", "menu");
    expect(trigger()).toHaveAttribute("aria-expanded", "false");
    expect(trigger()).not.toHaveAttribute("aria-controls");
    await openWith("{ArrowDown}");

    expect(trigger()).toHaveAttribute("aria-expanded", "true");
    expect(trigger().getAttribute("aria-controls")).toBe(menu().id);
    expect(menu().getAttribute("aria-labelledby")).toBe(trigger().id);
    expect(menu()).toHaveAccessibleDescription(expect.stringContaining("Logger"));
  });

  it("holds the actions, a separator, then the two settings, with checkable items checkable", async () => {
    renderMenu();
    await openWith("{ArrowDown}");
    const roles = [...menu().querySelectorAll("[role]")].map((element) => element.getAttribute("role"));
    const separator = roles.indexOf("separator");
    expect(separator).toBe(NCS_ITEMS.length);
    expect(roles.slice(0, separator)).toEqual(NCS_ITEMS.map((item) => (item.kind === "checkbox" ? "menuitemcheckbox" : "menuitem")));
    expect(roles.slice(separator + 1)).toEqual(["menuitemcheckbox", "group", "menuitemradio", "menuitemradio", "menuitemradio"]);
    const group = within(menu()).getByRole("group");
    expect(group).toHaveAccessibleName();
    expect(within(group).getAllByRole("menuitemradio").filter((radio) => radio.getAttribute("aria-checked") === "true")).toHaveLength(1);
  });

  it("passes axe open", async () => {
    const { view } = renderMenu();
    await openWith("{ArrowDown}");
    await expectNoAxeViolations(view.container);
  });
});

describe("SessionMenu keys", () => {
  it("opens on the first item with ↓, Enter or Space, and on the last with ↑", async () => {
    for (const key of ["{ArrowDown}", "{Enter}", " "]) {
      const { view } = renderMenu();
      await openWith(key);
      expect(document.activeElement).toBe(allItems()[0]);
      view.unmount();
    }
    renderMenu();
    await openWith("{ArrowUp}");
    expect(document.activeElement).toBe(allItems().at(-1));
  });

  it("moves with ↑ ↓ (wrapping), Home and End", async () => {
    renderMenu();
    const user = await openWith("{ArrowDown}");
    const items = allItems();
    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(items.at(-1));
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(items[0]);
    await user.keyboard("{End}");
    expect(document.activeElement).toBe(items.at(-1));
    await user.keyboard("{Home}");
    expect(document.activeElement).toBe(items[0]);
  });

  it("moves to the next item starting with a typed letter", async () => {
    renderMenu();
    const user = await openWith("{ArrowDown}");
    await user.keyboard("r");
    expect(focusedId()).toBe("revoke-role");
    await user.keyboard("r");
    expect(focusedId()).toBe("reorder-by-precedence");
    await user.keyboard("C");
    expect(focusedId()).toBe("change-frequency");
    await user.keyboard("c");
    expect(focusedId()).toBe("close-net");
  });

  it("closes on Esc with focus back on the trigger", async () => {
    renderMenu();
    const user = await openWith("{ArrowDown}");
    await user.keyboard("{ArrowDown}{Escape}");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(trigger()).toHaveFocus();
    expect(trigger()).toHaveAttribute("aria-expanded", "false");
  });

  it("closes on Tab, leaving the browser's own Tab to move on from the trigger", async () => {
    renderMenu();
    await openWith("{ArrowDown}");
    // jsdom has no sequential focus navigation; the move on is the browser
    // spec's (`session-menu.spec.ts`). Here: closed, not prevented, from the trigger.
    const tab = fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Tab" });
    expect(tab).toBe(true);
    expect(screen.queryByRole("menu")).toBeNull();
    expect(trigger()).toHaveFocus();
  });

  it("closes on a press outside it: focus to a pressed control, else back on the trigger", async () => {
    renderMenu();
    await openWith("{ArrowDown}");
    fireEvent.mouseDown(screen.getByText("plain"));
    expect(screen.queryByRole("menu")).toBeNull();
    expect(trigger()).toHaveFocus();

    await openWith("{ArrowDown}");
    // Not prevented: the browser's own mousedown focuses the pressed button.
    expect(fireEvent.mouseDown(screen.getByRole("button", { name: "before" }))).toBe(true);
    expect(screen.queryByRole("menu")).toBeNull();
    expect(trigger()).not.toHaveFocus();
  });

  it("swallows the Space keyup on the trigger and the items, so a keyup click cannot activate twice", async () => {
    renderMenu();
    expect(fireEvent.keyUp(trigger(), { key: " " })).toBe(false);
    await openWith("{ArrowDown}");
    expect(fireEvent.keyUp(document.activeElement as HTMLElement, { key: " " })).toBe(false);
  });
});

describe("SessionMenu items", () => {
  it("starts an action with Enter, closing the menu and handing over a way back to the trigger", async () => {
    const { onAction } = renderMenu();
    const user = await openWith("{ArrowDown}");
    await user.keyboard("{ArrowDown}{Enter}");

    expect(onAction).toHaveBeenCalledTimes(1);
    expect(onAction.mock.calls[0]![0]).toBe("change-frequency");
    expect(screen.queryByRole("menu")).toBeNull();
    screen.getByRole("button", { name: "after" }).focus();
    act(() => onAction.mock.calls[0]![1]());
    expect(trigger()).toHaveFocus();
  });

  it("never leaves focus on the page body when an action item closes the menu", async () => {
    const { onAction } = renderMenu();
    const user = await openWith("{ArrowUp}");
    await user.keyboard("{ArrowUp}{ArrowUp}{ArrowUp}{ArrowUp}{ArrowUp}{ArrowUp}{Enter}");
    expect(onAction).toHaveBeenCalledWith("reorder-by-precedence", expect.any(Function));
    expect(document.activeElement).not.toBe(document.body);
  });

  it("does nothing for an inert item", async () => {
    const { onAction } = renderMenu({
      items: [action("take-check-ins-on", "Take check-ins on…"), action("close-net", "Close net…", { disabled: true })],
    });
    const user = await openWith("{ArrowDown}");
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toHaveAttribute("aria-disabled", "true");
    await user.keyboard("{Enter}");
    expect(onAction).not.toHaveBeenCalled();
    expect(screen.getByRole("menu")).toBeInTheDocument();
  });

  it("shows Sink worked stations' folded state and starts its action without checking it itself", async () => {
    const { onAction, view } = renderMenu();
    const user = await openWith("{ArrowDown}");
    const sink = (): HTMLElement => within(menu()).getByRole("menuitemcheckbox", { name: /sink/i });
    expect(sink()).toHaveAttribute("aria-checked", "false");
    sink().focus();
    await user.keyboard(" ");

    expect(onAction).toHaveBeenCalledWith("sink-worked", expect.any(Function));
    expect(sink()).toHaveAttribute("aria-checked", "false");
    expect(screen.getByRole("menu")).toBeInTheDocument();
    // Another console's order-mode change lands while the menu is open.
    view.rerender(
      <div>
        <button type="button">before</button>
        <p>plain</p>
        <SessionMenu
          items={NCS_ITEMS.map((item) => (item.kind === "checkbox" ? { ...item, id: "show-call-order", checked: true } : item))}
          roleName="NCS"
          onAction={onAction}
        />
        <button type="button">after</button>
      </div>,
    );
    expect(sink()).toHaveAttribute("aria-checked", "true");
    expect(sink()).toHaveFocus();
  });

  it("moves focus to the first item when the focused item leaves an open menu", async () => {
    const { onAction, view } = renderMenu();
    const user = await openWith("{ArrowDown}");
    await user.keyboard("{ArrowDown}{ArrowDown}");
    expect(focusedId()).toBe("close-net");
    view.rerender(
      <div>
        <button type="button">before</button>
        <p>plain</p>
        <SessionMenu items={NCS_ITEMS.filter((item) => item.id !== "close-net")} roleName="NCS" onAction={onAction} />
        <button type="button">after</button>
      </div>,
    );
    expect(document.activeElement).toBe(allItems()[0]);
  });
});

describe("SessionMenu settings", () => {
  it("toggles Keyboard shortcuts with Enter and closes; with Space and stays open", async () => {
    renderMenu();
    const shortcuts = renderHook(() => useKeyboardShortcuts());
    const user = await openWith("{ArrowDown}");
    const box = (): HTMLElement => within(menu()).getByRole("menuitemcheckbox", { name: /keyboard/i });
    box().focus();
    await user.keyboard(" ");
    expect(shortcuts.result.current[0]).toBe(false);
    expect(box()).toHaveAttribute("aria-checked", "false");
    expect(box()).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(shortcuts.result.current[0]).toBe(true);
    expect(screen.queryByRole("menu")).toBeNull();
    expect(trigger()).toHaveFocus();
  });

  it("still changes a setting while every write is inert (out of sync)", async () => {
    const { onAction } = renderMenu({
      items: NCS_ITEMS.map((item) => ({ ...item, disabled: item.id !== "take-check-ins-on" })),
    });
    const shortcuts = renderHook(() => useKeyboardShortcuts());
    const user = await openWith("{ArrowDown}");
    menu().querySelector<HTMLElement>("[data-menu-item='reorder-by-precedence']")?.focus();
    await user.keyboard("{Enter}");
    expect(onAction).not.toHaveBeenCalled();
    within(menu()).getByRole("menuitemcheckbox", { name: /keyboard/i }).focus();
    await user.keyboard("{Enter}");
    expect(shortcuts.result.current[0]).toBe(false);
  });

  it("is the same setting as the legend's checkbox, each moving the other", async () => {
    render(<KeyboardShortcutsCheckbox />);
    renderMenu();
    const user = await openWith("{ArrowDown}");
    const box = (): HTMLElement => within(menu()).getByRole("menuitemcheckbox", { name: /keyboard/i });
    box().focus();
    await user.keyboard(" ");
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    await user.click(screen.getByRole("checkbox"));
    await openWith("{ArrowDown}");
    expect(box()).toHaveAttribute("aria-checked", "true");
  });

  it("sets Roster announcements to one of three, exactly one checked", async () => {
    renderMenu();
    const setting = renderHook(() => useRosterAnnouncements());
    const user = await openWith("{ArrowUp}");
    const radios = (): HTMLElement[] => within(menu()).getAllByRole("menuitemradio");
    expect(radios().filter((radio) => radio.getAttribute("aria-checked") === "true")).toHaveLength(1);
    await user.keyboard(" ");
    expect(setting.result.current[0]).toBe("off");
    expect(radios().filter((radio) => radio.getAttribute("aria-checked") === "true")).toEqual([radios().at(-1)]);
    await user.keyboard("{Home}");
    const first = within(menu()).getByRole("menuitemradio", { name: /all/i });
    first.focus();
    await user.keyboard("{Enter}");
    expect(setting.result.current[0]).toBe("all");
    expect(screen.queryByRole("menu")).toBeNull();
  });
});
