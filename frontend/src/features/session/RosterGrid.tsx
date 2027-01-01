// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useId, useImperativeHandle, useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties, FocusEvent, KeyboardEvent, PointerEvent, ReactElement, Ref } from "react";

import { visuallyHiddenStyle } from "../../ui/a11y/visuallyHidden";
import { Tooltip } from "../../ui/components/Tooltip";
import { humanizeTime } from "../../ui/util/humanizeTime";
import { PrecedenceChip } from "./PrecedenceChip";
import { CorrectionNotes } from "./RosterEntry";
import {
  DISCLOSURE_ROW,
  GRID_COLUMNS,
  STATION_COLUMN,
  cursorAfterKey,
  gridRowCount,
  resolveCurrentRow,
  rowState,
} from "./rosterGrid";
import type { GridCursor, RowState } from "./rosterGrid";
import { dropSlot, edgeScrollVelocity } from "./rosterDrag";
import type { DropSlot, RowBox } from "./rosterDrag";
import { SourceBadge } from "./SourceBadge";
import { StateCell } from "./StateCell";
import type { GridCellAttributes } from "./StateCell";
import { StayingIndicator } from "./StayingIndicator";
import type { MoveIntent } from "./rosterArrangement";
import type { DisplayRosterEntry } from "./sessionStore";
import "./rosterGrid.css";

/** What the console asks of the grid: Go to, and the modal handing focus back. */
export interface RosterGridHandle {
  /** Focus a station's row (Go to), expanding the worked group to reach it; a key with no row moves nothing. */
  focusRow: (key: string) => void;
  /** Focus the current cell, or hand focus on when no row is left. */
  focusCurrent: () => void;
}

/** Props. */
export interface RosterGridProps {
  /** The waiting rows to draw, the working station already left out. */
  readonly waiting: readonly DisplayRosterEntry[];
  /** This round's worked rows, drawn below the disclosure row while expanded. */
  readonly worked: readonly DisplayRosterEntry[];
  /** Every station in roll-call order, the working one included. */
  readonly placeOrder: readonly string[];
  /** Pending client ids to their real check-in ids, so an echo keeps the current row. */
  readonly echoed: ReadonlyMap<string, string>;
  /** The server's next station, or null. */
  readonly nextKey: string | null;
  /** The heading's counts, the strip's station included. */
  readonly stationCount: number;
  readonly workedCount: number;
  readonly noAnswerCount: number;
  /** The net's elapsed clock for the heading, or null before it starts. */
  readonly elapsed: string | null;
  /**
   * The viewer may open a row's detail modal: every row (Logger and above, not
   * paused), or the rows the predicate allows (a Relay's own).
   */
  readonly canOpen: boolean | ((entry: DisplayRosterEntry) => boolean);
  /** The viewer may set a station working with `w` (NCS, not paused). */
  readonly canSetWorking: boolean;
  readonly onOpen: (key: string) => void;
  readonly onSetWorking: (key: string) => void;
  /** Says why a key did nothing on a row another operator holds. */
  readonly onRefused: (message: string) => void;
  /** Focus has nowhere to go in the grid: the last row left. */
  readonly onEmpty: () => void;
  /** The reference instant for the Heard column. */
  readonly now?: Date;
  /** The viewer may arrange now (NCS and above, live, not paused, transport live). */
  readonly canArrange: boolean;
  /** What a chord says when the viewer could arrange but cannot now (paused), else `null`. */
  readonly arrangeRefusal: string | null;
  /** The folded `arranged`: the heading says so. */
  readonly arranged: boolean;
  /** The viewer's role arranges (NCS and above), paused or not: picks the note's text. */
  readonly viewerArranges: boolean;
  /** One place up or down within the row's group (`Alt+↑` `Alt+↓`). */
  readonly onStep: (key: string, direction: "up" | "down") => void;
  /** A drag dropped a row in a new place. */
  readonly onDrop: (intent: MoveIntent) => void;
  /** The handle was activated: open Move station… with the station, then hand focus back. */
  readonly onOpenMove: (entry: DisplayRosterEntry, returnFocus: () => void) => void;
  readonly ref?: Ref<RosterGridHandle>;
}

const HEADS: Readonly<Record<(typeof GRID_COLUMNS)[number], string>> = {
  position: "#",
  station: "Station",
  source: "Source",
  via: "Via",
  report: "Report",
  precedence: "Precedence",
  state: "State",
  heard: "Heard",
};

const ROW_WASH: Partial<Record<RowState, CSSProperties>> = {
  editing: { background: "color-mix(in srgb, var(--warn) 5%, transparent)" },
  pending: {
    background:
      "repeating-linear-gradient(135deg, color-mix(in srgb, var(--warn) 8%, transparent) 0 6px, transparent 6px 12px)",
  },
};

const mutedInk: CSSProperties = { color: "var(--text-muted)" };

const cellKey = (key: string, column: number): string => (key === DISCLOSURE_ROW ? key : `${key}\u0000${column}`);

function refusal(entry: DisplayRosterEntry): string {
  return `${entry.lockedBy} is editing ${entry.callsign}. Try again in a moment.`;
}

function notOnRoster(entry: DisplayRosterEntry): string {
  return `${entry.callsign} isn't on the roster yet — wait for it to land, then move it.`;
}

// A mouse or pen lifts once it has moved this far; a touch, after a still press
// this long, so a swipe from the handle stays a swipe.
const LIFT_DISTANCE_PX = 4;
const LONG_PRESS_MS = 500;

/** The arranged note for a reader who arranges (NCS and above). */
export const ARRANGED_NOTE_ARRANGER = "You set this order. Next follows it, Emergency first. Reorder by precedence clears it.";
/** The arranged note for every other console reader. */
export const ARRANGED_NOTE_OBSERVER = "The NCS set this order. Next follows it, Emergency first.";

interface Drag {
  readonly key: string;
  readonly pointerId: number;
  readonly startX: number;
  readonly startY: number;
  readonly y: number;
  readonly lifted: boolean;
  readonly slot: DropSlot | null;
  // The drop line's offset from the section's top, or null with no slot.
  readonly lineTop: number | null;
  // The row's box when it lifted: its source slot, which the transform does not move.
  readonly origin: RowBox | null;
  // The page's scroll when the press began, so an edge scroll keeps the row under the pointer.
  readonly startScroll: number;
}

/** The who-line after the callsign: name · location · relayed by · staying. */
function WhoLine({ entry }: { readonly entry: DisplayRosterEntry }): ReactElement {
  const parts = [entry.name, entry.location, entry.relayedBy === null ? null : `relayed by ${entry.relayedBy}`].filter(
    (part): part is string => part !== null && part !== "",
  );
  return (
    <span className="roster-grid-who">
      {parts.map((part, index) => (
        // Free text: a name can equal a location, so the slot keys the part.
        <span key={`${index}-${part}`}>{part} · </span>
      ))}
      <StayingIndicator staying={entry.staying} />
    </span>
  );
}

/**
 * The live console's roster as a data grid: one tab stop, cell focus, and a
 * current row tracked by check-in id so a re-render never moves the operator.
 * The current-row pattern is Discovery's, copied rather than shared (two grids).
 * For a viewer who can arrange, each settled row's `#` cell is its move handle:
 * a drag within the row's group, `Alt+↑` `Alt+↓`, or Move station… on activation.
 */
export function RosterGrid({
  waiting,
  worked,
  placeOrder,
  echoed,
  nextKey,
  stationCount,
  workedCount,
  noAnswerCount,
  elapsed,
  canOpen,
  canSetWorking,
  onOpen,
  onSetWorking,
  onRefused,
  onEmpty,
  now = new Date(),
  canArrange,
  arrangeRefusal,
  arranged,
  viewerArranges,
  onStep,
  onDrop,
  onOpenMove,
  ref,
}: RosterGridProps): ReactElement {
  const headingId = useId();
  const handleDescriptionId = useId();
  const [cursor, setCursor] = useState<{ readonly key: string | null; readonly column: number }>({
    key: null,
    column: STATION_COLUMN,
  });
  const [expanded, setExpanded] = useState(false);
  const drawnWorked = expanded ? worked : [];
  const rows = [
    ...waiting.map((entry) => entry.key),
    ...(worked.length > 0 ? [DISCLOSURE_ROW, ...drawnWorked.map((entry) => entry.key)] : []),
  ];
  const byKey = new Map([...waiting, ...drawnWorked].map((entry) => [entry.key, entry]));
  const previousRows = useRef<readonly string[]>(rows);
  const currentKey = resolveCurrentRow(cursor.key, rows, previousRows.current, echoed);
  const column = cursor.column;
  const tableRef = useRef<HTMLTableElement>(null);
  const cells = useRef(new Map<string, HTMLElement>());
  // A focus Go to asked for before the row it names was drawn.
  const pendingFocus = useRef<GridCursor | null>(null);
  // Read before this render's commit can remove the focused row: afterwards
  // focus has already fallen to <body> and nothing says it was here.
  const focusWasInside = useRef(false);
  focusWasInside.current = tableRef.current?.contains(document.activeElement) ?? false;
  // The same, for a handle or the heading's i that this render may remove.
  const handleWasFocused = useRef<string | null>(null);
  handleWasFocused.current =
    document.activeElement instanceof HTMLElement && document.activeElement.dataset.moveHandle !== undefined
      ? (document.activeElement.dataset.gridRow ?? null)
      : null;
  // And for a plain # cell that this render may turn into a handle's cell.
  const positionWasFocused = useRef<string | null>(null);
  positionWasFocused.current =
    document.activeElement instanceof HTMLElement &&
    document.activeElement.dataset.gridColumn === "0" &&
    document.activeElement.dataset.moveHandle === undefined
      ? (document.activeElement.dataset.gridRow ?? null)
      : null;
  const infoRef = useRef<HTMLButtonElement>(null);
  const infoWasFocused = useRef(false);
  infoWasFocused.current = infoRef.current !== null && infoRef.current === document.activeElement;
  const sectionRef = useRef<HTMLElement>(null);
  const rowElements = useRef(new Map<string, HTMLTableRowElement>());
  const [drag, setDrag] = useState<Drag | null>(null);
  const dragRef = useRef<Drag | null>(null);
  dragRef.current = drag;
  const pressTimer = useRef<number | null>(null);
  // The click that follows a lifted drag's release, dropped or cancelled, is not an activation.
  const swallowClick = useRef(false);
  const swallowTimer = useRef<number | null>(null);
  const onEmptyRef = useRef(onEmpty);
  onEmptyRef.current = onEmpty;

  const register =
    (key: string, at: number) =>
    (element: HTMLElement | null): void => {
      if (element === null) {
        cells.current.delete(cellKey(key, at));
      } else {
        cells.current.set(cellKey(key, at), element);
      }
    };

  const focusCell = (target: GridCursor): void => {
    cells.current.get(cellKey(target.key, target.column))?.focus();
  };

  const moveTo = (target: GridCursor): void => {
    setCursor(target);
    focusCell(target);
  };

  useLayoutEffect(() => {
    const asked = pendingFocus.current;
    if (asked !== null) {
      pendingFocus.current = null;
      focusCell(asked);
      return;
    }
    const lostHandle = handleWasFocused.current;
    if (lostHandle !== null && !canArrange) {
      // The handles left (a pause, a revoke): the row keeps focus on its Station
      // cell, and the grid's onFocus makes that cell current.
      focusCell({ key: lostHandle, column: STATION_COLUMN });
      return;
    }
    const position = positionWasFocused.current;
    const handle = position === null ? undefined : cells.current.get(cellKey(position, 0));
    if (handle !== undefined && handle.dataset.moveHandle !== undefined && handle !== document.activeElement) {
      // The handles came back (a resume, a reconnect): the # cell's focus target is
      // now its handle, and the cell that held focus is no longer one the keys know.
      handle.focus();
      return;
    }
    if (infoWasFocused.current && !(infoRef.current?.isConnected ?? false)) {
      // The heading's i left with the arrangement: focus goes on into the grid, never to <body>.
      if (currentKey === null) {
        onEmptyRef.current();
      } else {
        focusCell({ key: currentKey, column });
      }
      return;
    }
    if (!focusWasInside.current || tableRef.current?.contains(document.activeElement)) {
      return;
    }
    if (currentKey === null) {
      onEmptyRef.current();
      return;
    }
    focusCell({ key: currentKey, column });
  });

  useEffect(() => {
    previousRows.current = rows;
  });

  useEffect(() => {
    if (cursor.key !== null && currentKey !== cursor.key) {
      // The current row left or was re-keyed; hold on to its successor from now on.
      setCursor((previous) => ({ ...previous, key: currentKey }));
    }
  }, [cursor.key, currentKey]);

  useEffect(() => {
    if (worked.length === 0) {
      setExpanded(false);
    }
  }, [worked.length]);

  const focusCurrent = (): void => {
    if (currentKey === null) {
      onEmptyRef.current();
      return;
    }
    focusCell({ key: currentKey, column });
  };
  const focusCurrentRef = useRef(focusCurrent);
  focusCurrentRef.current = focusCurrent;

  useImperativeHandle(ref, () => ({
    focusRow: (key: string): void => {
      const target = { key, column: STATION_COLUMN };
      if (rows.includes(key)) {
        moveTo(target);
        return;
      }
      if (worked.some((entry) => entry.key === key)) {
        setExpanded(true);
        setCursor(target);
        pendingFocus.current = target;
      }
    },
    focusCurrent,
  }));

  const opens = (entry: DisplayRosterEntry): boolean =>
    typeof canOpen === "function" ? canOpen(entry) : canOpen;

  const open = (entry: DisplayRosterEntry): void => {
    if (entry.lockedBy !== null) {
      onRefused(refusal(entry));
      return;
    }
    onOpen(entry.key);
  };

  const onChord = (event: KeyboardEvent<HTMLTableElement>, key: string): void => {
    const entry = byKey.get(key);
    if (entry === undefined) {
      return;
    }
    if (!canArrange) {
      if (arrangeRefusal !== null) {
        event.preventDefault();
        if (!event.repeat) {
          onRefused(arrangeRefusal);
        }
      }
      return;
    }
    event.preventDefault();
    if (event.repeat) {
      return;
    }
    if (entry.optimistic) {
      onRefused(notOnRoster(entry));
      return;
    }
    onStep(entry.key, event.key === "ArrowDown" ? "down" : "up");
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTableElement>): void => {
    const at = event.target instanceof Element ? event.target.closest<HTMLElement>("[data-grid-row]") : null;
    const chord =
      event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && (event.key === "ArrowDown" || event.key === "ArrowUp");
    if (at !== null && chord) {
      onChord(event, at.dataset.gridRow ?? "");
      return;
    }
    if (at === null || event.altKey || event.metaKey) {
      return;
    }
    const onHandle = at.dataset.moveHandle !== undefined;
    const key = at.dataset.gridRow ?? "";
    const from: GridCursor = { key, column: key === DISCLOSURE_ROW ? column : Number(at.dataset.gridColumn) };
    const next = cursorAfterKey(rows, from, event.key, event.ctrlKey);
    if (next !== null) {
      event.preventDefault();
      moveTo(next);
      return;
    }
    const entry = byKey.get(key);
    if (event.ctrlKey || entry === undefined || entry.optimistic) {
      return;
    }
    // The handle is a button: Enter and Space are its own activation (Move station…).
    if (onHandle && (event.key === "Enter" || event.key === " ")) {
      return;
    }
    if (event.key === "Enter" && opens(entry)) {
      event.preventDefault();
      if (!event.repeat) {
        open(entry);
      }
      return;
    }
    // Shift or Caps Lock must not kill the key.
    if ((event.key === "w" || event.key === "W") && canSetWorking && !event.repeat) {
      event.preventDefault();
      if (entry.lockedBy !== null) {
        onRefused(refusal(entry));
        return;
      }
      onSetWorking(entry.key);
    }
  };

  // A click or Tab into a cell makes it current, so the keys start there.
  const onFocus = (event: FocusEvent<HTMLTableElement>): void => {
    const at = event.target.closest<HTMLElement>("[data-grid-row]");
    if (at === null) {
      return;
    }
    const key = at.dataset.gridRow ?? "";
    const atColumn = key === DISCLOSURE_ROW ? column : Number(at.dataset.gridColumn);
    if (key !== cursor.key || atColumn !== cursor.column) {
      setCursor({ key, column: atColumn });
    }
  };

  const groupOf = (key: string): readonly DisplayRosterEntry[] =>
    waiting.some((entry) => entry.key === key) ? waiting : drawnWorked;

  const boxOf = (key: string): RowBox | null => {
    const rect = rowElements.current.get(key)?.getBoundingClientRect();
    return rect === undefined ? null : { key, top: rect.top, bottom: rect.bottom };
  };

  const slotAt = (
    key: string,
    y: number,
    lifted: RowBox | null,
    startScroll: number,
  ): { readonly slot: DropSlot | null; readonly lineTop: number | null } => {
    if (lifted === null) {
      return { slot: null, lineTop: null };
    }
    // The box was measured at the lift; the page has scrolled under it since,
    // and the other rows are measured now.
    const scrolled = window.scrollY - startScroll;
    const origin: RowBox = { key: lifted.key, top: lifted.top - scrolled, bottom: lifted.bottom - scrolled };
    const others = groupOf(key)
      .filter((entry) => entry.key !== key && !entry.optimistic)
      .map((entry) => boxOf(entry.key))
      .filter((box): box is RowBox => box !== null);
    const slot = dropSlot(y, origin, others);
    if (slot === null) {
      return { slot: null, lineTop: null };
    }
    const edge = slot.index < others.length ? others[slot.index].top : others[others.length - 1].bottom;
    return { slot, lineTop: edge - (sectionRef.current?.getBoundingClientRect().top ?? 0) };
  };
  // The edge scroll's frames outlive the render that lifted the row; they measure
  // the groups as drawn now.
  const slotAtRef = useRef(slotAt);
  slotAtRef.current = slotAt;

  const setDragNow = (next: Drag | null): void => {
    dragRef.current = next;
    setDrag(next);
  };

  const clearPress = (): void => {
    if (pressTimer.current !== null) {
      window.clearTimeout(pressTimer.current);
      pressTimer.current = null;
    }
  };

  const clearSwallow = (): void => {
    if (swallowTimer.current !== null) {
      window.clearTimeout(swallowTimer.current);
      swallowTimer.current = null;
    }
    swallowClick.current = false;
  };

  const lift = (pressed: Drag): void => {
    const origin = boxOf(pressed.key);
    setDragNow({ ...pressed, lifted: true, origin, ...slotAt(pressed.key, pressed.y, origin, pressed.startScroll) });
  };

  const cancelDrag = (): void => {
    clearPress();
    setDragNow(null);
  };

  const onHandlePointerDown = (event: PointerEvent<HTMLButtonElement>, key: string): void => {
    if (event.pointerType === "mouse" && event.button !== 0) {
      return;
    }
    clearSwallow();
    clearPress();
    // jsdom has no pointer capture; a browser always does.
    event.currentTarget.setPointerCapture?.(event.pointerId);
    const pressed: Drag = {
      key,
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      y: event.clientY,
      lifted: false,
      slot: null,
      lineTop: null,
      origin: null,
      startScroll: window.scrollY,
    };
    setDragNow(pressed);
    if (event.pointerType === "touch") {
      pressTimer.current = window.setTimeout(() => {
        pressTimer.current = null;
        const current = dragRef.current;
        if (current !== null && current.pointerId === pressed.pointerId && !current.lifted) {
          lift(current);
        }
      }, LONG_PRESS_MS);
    }
  };

  const onHandlePointerMove = (event: PointerEvent<HTMLButtonElement>): void => {
    const current = dragRef.current;
    if (current === null || current.pointerId !== event.pointerId) {
      return;
    }
    if (!current.lifted) {
      if (Math.hypot(event.clientX - current.startX, event.clientY - current.startY) <= LIFT_DISTANCE_PX) {
        return;
      }
      if (event.pointerType === "touch") {
        // Moved before the long press: a scroll or a swipe, never a lift.
        cancelDrag();
        return;
      }
      lift({ ...current, y: event.clientY });
      return;
    }
    setDragNow({
      ...current,
      y: event.clientY,
      ...slotAt(current.key, event.clientY, current.origin, current.startScroll),
    });
  };

  const onHandlePointerUp = (event: PointerEvent<HTMLButtonElement>): void => {
    // The release's own click comes before any timer; a release that sends none
    // (a touch drop) must not leave the next keyboard activation swallowed.
    swallowTimer.current = window.setTimeout(clearSwallow, 0);
    const current = dragRef.current;
    if (current === null || current.pointerId !== event.pointerId) {
      return;
    }
    cancelDrag();
    if (!current.lifted) {
      return;
    }
    swallowClick.current = true;
    const { slot } = slotAt(current.key, event.clientY, current.origin, current.startScroll);
    if (slot !== null) {
      onDrop({ key: current.key, anchor: slot.anchor });
    }
  };

  const onHandleLostCapture = (event: PointerEvent<HTMLButtonElement>): void => {
    // After a release this finds no drag; mid-drag, the browser took the pointer away.
    if (dragRef.current?.pointerId === event.pointerId) {
      cancelDrag();
    }
  };

  const lifted = drag?.lifted ?? false;
  useEffect(() => {
    if (!lifted) {
      return;
    }
    const onEscape = (event: globalThis.KeyboardEvent): void => {
      const current = dragRef.current;
      if (event.key !== "Escape" || current === null) {
        return;
      }
      event.preventDefault();
      // The button is still down: its release will click the handle.
      swallowClick.current = true;
      cancelDrag();
      cells.current.get(cellKey(current.key, 0))?.focus();
    };
    let frame = 0;
    const scrollNearEdges = (): void => {
      const current = dragRef.current;
      const velocity = current === null ? 0 : edgeScrollVelocity(current.y, window.innerHeight);
      if (current !== null && velocity !== 0) {
        window.scrollBy(0, velocity);
        setDragNow({ ...current, ...slotAtRef.current(current.key, current.y, current.origin, current.startScroll) });
      }
      frame = window.requestAnimationFrame(scrollNearEdges);
    };
    document.addEventListener("keydown", onEscape);
    frame = window.requestAnimationFrame(scrollNearEdges);
    return () => {
      document.removeEventListener("keydown", onEscape);
      window.cancelAnimationFrame(frame);
    };
    // The handlers read the drag through its ref; only a lift starts or ends them.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [lifted]);

  useEffect(
    () => () => {
      clearPress();
      clearSwallow();
    },
    [],
  );

  // A handle that unmounts mid-drag (a pause, a transport drop, the row removed or
  // set working) takes the pointer's release with it, so nothing else would end the drag.
  const dragOrphaned = drag !== null && (!canArrange || !byKey.has(drag.key));
  useEffect(() => {
    if (dragOrphaned) {
      cancelDrag();
    }
  });

  // Where Move station… hands focus back: the handle, else its row's Station cell.
  const backToHandle =
    (key: string) =>
    (): void => {
      const handle = cells.current.get(cellKey(key, 0));
      if (handle?.dataset.moveHandle !== undefined && handle.isConnected) {
        handle.focus();
        return;
      }
      const station = cells.current.get(cellKey(key, STATION_COLUMN));
      if (station !== undefined && station.isConnected) {
        station.focus();
        return;
      }
      focusCurrentRef.current();
    };

  const onHandleClick = (entry: DisplayRosterEntry): void => {
    if (swallowClick.current) {
      swallowClick.current = false;
      return;
    }
    onOpenMove(entry, backToHandle(entry.key));
  };

  const attributes = (key: string, at: number): GridCellAttributes => ({
    ref: register(key, at),
    tabIndex: key === currentKey && at === column ? 0 : -1,
    "data-grid-row": key,
    "data-grid-column": at,
  });

  const renderRow = (entry: DisplayRosterEntry, index: number): ReactElement => {
    const state = rowState(entry);
    const isWorked = state === "worked";
    const isNext = entry.key === nextKey;
    const cell = (at: number): GridCellAttributes & { readonly role: "gridcell" } => ({
      role: "gridcell",
      ...attributes(entry.key, at),
    });
    const position = placeOrder.indexOf(entry.key);
    const numeral = position < 0 ? "" : position + 1;
    const isLifted = drag !== null && drag.lifted && drag.key === entry.key;
    const liftStyle: CSSProperties | undefined =
      isLifted && drag !== null
        ? { transform: `translateY(${drag.y - drag.startY + window.scrollY - drag.startScroll}px)` }
        : undefined;
    return (
      <tr
        key={entry.key}
        ref={(element) => {
          if (element === null) {
            rowElements.current.delete(entry.key);
          } else {
            rowElements.current.set(entry.key, element);
          }
        }}
        role="row"
        aria-rowindex={index + 2}
        data-row-key={entry.key}
        data-state={state}
        data-next={String(isNext)}
        data-lifted={isLifted ? "" : undefined}
        className="roster-grid-row"
        style={{ ...ROW_WASH[state], ...liftStyle }}
      >
        {canArrange && !entry.optimistic ? (
          <td role="gridcell" className="roster-grid-position mono">
            <span className="roster-grid-position-line">
              <button
                type="button"
                ref={register(entry.key, 0)}
                tabIndex={entry.key === currentKey && column === 0 ? 0 : -1}
                data-grid-row={entry.key}
                data-grid-column={0}
                data-move-handle
                className="roster-grid-handle"
                aria-label={`Move ${entry.callsign}`}
                aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"
                aria-describedby={handleDescriptionId}
                onPointerDown={(event) => onHandlePointerDown(event, entry.key)}
                onPointerMove={onHandlePointerMove}
                onPointerUp={onHandlePointerUp}
                onPointerCancel={cancelDrag}
                onLostPointerCapture={onHandleLostCapture}
                onClick={() => onHandleClick(entry)}
              >
                <span aria-hidden="true">⋮⋮</span>
              </button>
              <span className="roster-grid-numeral">{numeral}</span>
            </span>
          </td>
        ) : (
          <td {...cell(0)} className="roster-grid-position mono">
            {numeral}
          </td>
        )}
        <td {...cell(1)} className="roster-grid-station" data-roster-key={entry.key}>
          <span className="roster-grid-station-line">
            {opens(entry) && !entry.optimistic ? (
              <button
                type="button"
                tabIndex={-1}
                data-callsign
                className="roster-grid-callsign mono"
                style={isWorked ? mutedInk : undefined}
                onClick={() => open(entry)}
              >
                {entry.callsign}
              </button>
            ) : (
              <span data-callsign className="roster-grid-callsign mono" style={isWorked ? mutedInk : undefined}>
                {entry.callsign}
              </span>
            )}
            {isNext && (
              <>
                <span style={visuallyHiddenStyle}>next</span>
                <span aria-hidden="true" className="roster-grid-next">
                  next
                </span>
              </>
            )}
            <WhoLine entry={entry} />
          </span>
          {/* The one extra line the spine's one-line row has no slot for. */}
          {(entry.corrections.length > 0 || entry.publicNote !== null) && (
            <span className="roster-grid-extra">
              <CorrectionNotes corrections={entry.corrections} />
              {entry.publicNote !== null && <span data-public-note>{entry.publicNote}</span>}
            </span>
          )}
        </td>
        <td {...cell(2)}>
          <SourceBadge source={entry.source} />
        </td>
        <td {...cell(3)} className="roster-grid-meta">
          {entry.viaLabel ?? (
            <>
              <span aria-hidden="true">—</span>
              <span style={visuallyHiddenStyle}>not recorded</span>
            </>
          )}
        </td>
        <td {...cell(4)} className="mono roster-grid-report" style={isWorked ? mutedInk : undefined}>
          {entry.signalReport ?? "—"}
        </td>
        <td {...cell(5)}>
          <PrecedenceChip precedence={entry.precedence} />
          {entry.traffic !== null && (
            <span data-traffic className="mono roster-grid-traffic" aria-label={`Traffic: ${entry.traffic}`}>
              {entry.traffic} traffic
            </span>
          )}
        </td>
        <StateCell state={state} lockedBy={entry.lockedBy} cell={attributes(entry.key, 6)} />
        <td {...cell(7)} className="roster-grid-meta roster-grid-heard">
          {humanizeTime(entry.addedAt, now)}
        </td>
      </tr>
    );
  };

  const disclosureFocused = currentKey === DISCLOSURE_ROW;
  return (
    <section ref={sectionRef} className="roster-grid-section">
      <h2 id={headingId} className="roster-grid-heading" data-arranged={String(arranged)}>
        Roster · {stationCount} stations
        {arranged && (
          <>
            {" · "}
            <span className="roster-grid-arranged">arranged</span>
            <Tooltip content={viewerArranges ? ARRANGED_NOTE_ARRANGER : ARRANGED_NOTE_OBSERVER}>
              <button ref={infoRef} type="button" className="roster-grid-info" aria-label="About the arranged order">
                i
              </button>
            </Tooltip>
          </>
        )}
        {" · "}
        {workedCount} worked · {noAnswerCount} no answer
        {elapsed !== null && (
          <>
            {" · "}
            <span className="mono">{elapsed}</span>
          </>
        )}
      </h2>
      <table
        ref={tableRef}
        role="grid"
        aria-labelledby={headingId}
        aria-rowcount={gridRowCount(waiting.length, worked.length)}
        className="roster-grid"
        onKeyDown={onKeyDown}
        onFocus={onFocus}
      >
        <thead className="roster-grid-head">
          <tr role="row" aria-rowindex={1}>
            {GRID_COLUMNS.map((name) => (
              <th key={name} role="columnheader" scope="col">
                {HEADS[name]}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {waiting.map((entry, index) => renderRow(entry, index))}
          {worked.length > 0 && (
            <tr role="row" aria-rowindex={waiting.length + 2} className="roster-grid-disclosure">
              <td role="gridcell" colSpan={GRID_COLUMNS.length}>
                <button
                  type="button"
                  ref={register(DISCLOSURE_ROW, 0)}
                  data-grid-row={DISCLOSURE_ROW}
                  tabIndex={disclosureFocused ? 0 : -1}
                  aria-expanded={expanded}
                  onClick={() => setExpanded((previous) => !previous)}
                >
                  Worked <b>{worked.length}</b> <span aria-hidden="true">{expanded ? "▾" : "▸"}</span>
                </button>
              </td>
            </tr>
          )}
          {drawnWorked.map((entry, index) => renderRow(entry, waiting.length + 1 + index))}
        </tbody>
      </table>
      {canArrange && (
        <span id={handleDescriptionId} style={visuallyHiddenStyle}>
          Drag, or Alt with an arrow key, moves the row within its group; Enter opens Move station…
        </span>
      )}
      {drag !== null && drag.lifted && drag.lineTop !== null && (
        <div data-drop-line aria-hidden="true" className="roster-grid-drop-line" style={{ top: drag.lineTop }} />
      )}
    </section>
  );
}
