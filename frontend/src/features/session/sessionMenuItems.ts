// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// The Session menu's action items: the bar's registry, in the menu's order.

import { offeredActions } from "./magicBarActions";
import type { ActionId, ViewerContext } from "./magicBarActions";
import type { ConnectionState } from "./sessionStore";

/** One action item in the Session menu. */
export interface SessionMenuItem {
  /** The registry action the item starts. */
  readonly id: ActionId;
  readonly label: string;
  /** `checkbox` items show their state: `checked` says whether it is on. */
  readonly kind: "action" | "checkbox";
  readonly checked: boolean;
  /** Listed but inert: a write while the console is not live. */
  readonly disabled: boolean;
}

// Session-wide actions only: the roll call's and the corrections' row actions
// (Set working…, Set precedence…, Correct a field…) and the bar's own Check in
// and Go to stay in the bar; moderation acts against an account, so it is here,
// and Move station… sets the call order, which is the session's, beside the
// other two roster-order actions.
const MENU_ORDER: readonly ActionId[] = [
  "take-check-ins-on",
  "change-frequency",
  "take-control",
  "close-net",
  "hand-off",
  "grant-role",
  "revoke-role",
  "remove-station",
  "block-station",
  "move-station",
  "reorder-by-precedence",
  "sink-worked",
  "show-call-order",
  "net-note",
];

const SINK_LABEL = "Sink worked stations";

/**
 * The action items this viewer sees now, in the menu's order. The registry
 * decides what is offered, so the menu and the bar never disagree; Sink
 * worked stations is one checkbox over the two order-mode actions.
 */
export function sessionMenuItems(
  viewer: ViewerContext,
  transport: ConnectionState,
): readonly SessionMenuItem[] {
  const offered = new Map(offeredActions(viewer).map((action) => [action.id, action]));
  const live = transport === "live";
  return MENU_ORDER.flatMap((id): SessionMenuItem[] => {
    const action = offered.get(id);
    if (action === undefined) {
      return [];
    }
    const disabled = !live && action.write;
    if (id === "sink-worked" || id === "show-call-order") {
      return [{ id, label: SINK_LABEL, kind: "checkbox", checked: id === "show-call-order", disabled }];
    }
    return [{ id, label: action.label, kind: "action", checked: false, disabled }];
  });
}
