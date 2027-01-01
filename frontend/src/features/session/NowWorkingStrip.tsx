// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import {
  useEffect,
  useId,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import type {
  CSSProperties,
  FocusEvent as ReactFocusEvent,
  KeyboardEvent as ReactKeyboardEvent,
  ReactElement,
  Ref,
} from "react";
import { useStore } from "zustand";
import type { StoreApi } from "zustand/vanilla";

import { messageForProblem } from "../../errors/problemMessages";
import { ProblemError } from "../auth/authApi";
import { visuallyHiddenStyle } from "../../ui/a11y/visuallyHidden";
import { BREAKPOINT_DESKTOP } from "../../ui/layout/responsive";
import { tokens } from "../../ui/tokens/tokens";
import { canViewerDo } from "./capabilities";
import { CloseNetConfirm } from "./CloseNetConfirm";
import type { OwnCloseSignal } from "./CloseNetConfirm";
import type { DecisionStatus } from "./decisionStatus";
import { isTypingTarget } from "./keyTargets";
import { PrecedenceChip } from "./PrecedenceChip";
import { claimControl, closeSession, getSession, updateCheckIn } from "./sessionApi";
import type { EditCheckInOptions } from "./sessionApi";
import { buildRoster } from "./sessionStore";
import type { DisplayRosterEntry, SessionStore } from "./sessionStore";
import type { Precedence, StayingStatus } from "./sessionWire";
import { reportShapeForMode } from "./signalReport";
import { sendRetryingStale } from "./staleRetry";
import type { GuardedField } from "./staleRetry";
import { StayingIndicator } from "./StayingIndicator";
import type { RollCall } from "./useRollCall";

/**
 * The Now-working strip: the station being worked, the decisions that move the
 * roll call on, and channel 1 as its undo line. Nothing here changes on a
 * press; the strip follows the fold, so every console shows the same station.
 */

/** The strip's own server calls (the choosers, Close net, Take control); injectable for tests. */
export interface StripApi {
  readonly updateCheckIn: typeof updateCheckIn;
  readonly closeSession: typeof closeSession;
  readonly claimControl: typeof claimControl;
  /** The owner summary a chooser's stale-version retry folds before sending again. */
  readonly getSession: typeof getSession;
}

/** The real calls. */
const DEFAULT_STRIP_API: StripApi = { updateCheckIn, closeSession, claimControl, getSession };

const CHOOSER_FIELDS: readonly GuardedField[] = ["precedence", "traffic", "signalReport", "staying"];

// Each chooser commits exactly one of the four fields; that field guards its retry.
function choosersField(field: Partial<EditCheckInOptions>): GuardedField {
  const committed = CHOOSER_FIELDS.filter((name) => name in field);
  if (committed.length !== 1 || committed[0] === undefined) {
    throw new Error("now-working strip: a chooser commits exactly one field");
  }
  return committed[0];
}

/** What the console asks of the strip from outside it. */
export interface NowWorkingStripHandle {
  /**
   * Takes focus for the working station: the toolbar's primary item while the
   * strip is working and has a toolbar, otherwise the strip itself, which acts
   * on no key.
   */
  takeFocus(): void;
}

/** Props. */
export interface NowWorkingStripProps {
  /** The handle Go to on the working station focuses the strip through. */
  readonly ref?: Ref<NowWorkingStripHandle>;
  readonly sessionId: string;
  readonly store: StoreApi<SessionStore>;
  readonly rollCall: RollCall;
  readonly decisionStatus: DecisionStatus;
  /** The net's mode token, shaping the Report chooser. */
  readonly mode?: string;
  readonly api?: StripApi;
  /** The station this console holds open in the detail modal: its own lock is no lock. */
  readonly editingCheckInId?: string | null;
  /** Injectable clock for the Backspace arrival guard. */
  readonly now?: () => number;
  /** The phone dock's height, so the roster can pad beneath it. */
  readonly onDockHeight?: (px: number) => void;
  /** Told around Close net's request. */
  readonly closeSignal?: OwnCloseSignal;
  /** The toolbar disappeared with focus inside it: the console says where focus goes. */
  readonly onToolbarLost?: () => void;
  /** Whether the strip's Close the net? question is up, so the bar's Details can stand aside. */
  readonly onAskingClose?: (asking: boolean) => void;
}

type StripState = "working" | "nothing-working" | "waiting" | "round-complete" | "paused";

type ItemName =
  | "report"
  | "staying"
  | "heard"
  | "no-answer"
  | "traffic"
  | "precedence"
  | "start-with"
  | "start-round"
  | "close-net"
  | "take-control"
  | "back";

type ChooserName = "report" | "staying" | "traffic" | "precedence";

const CHOOSERS: ReadonlySet<ItemName> = new Set(["report", "staying", "traffic", "precedence"]);
const PRIMARY: ReadonlySet<ItemName> = new Set(["heard", "start-with", "start-round", "take-control"]);

/** `Esc` then `Backspace` from a field must not undo: the key was meant for the field. */
const BACKSPACE_ARRIVAL_GUARD_MS = 400;

/** Under this viewport height the dock would cover the strip it belongs to. */
const DOCK_MIN_VIEWPORT_HEIGHT = 480;

const KEYS: Partial<Record<ItemName, { readonly cap: string; readonly shortcut: string }>> = {
  heard: { cap: "↵", shortcut: "Enter" },
  "start-with": { cap: "↵", shortcut: "Enter" },
  "start-round": { cap: "↵", shortcut: "Enter" },
  "take-control": { cap: "↵", shortcut: "Enter" },
  "no-answer": { cap: "x", shortcut: "x" },
  traffic: { cap: "t", shortcut: "t" },
  precedence: { cap: "p", shortcut: "p" },
  back: { cap: "⌫", shortcut: "Backspace" },
};

const PRECEDENCES: readonly { readonly value: Precedence; readonly label: string }[] = [
  { value: "routine", label: "Routine" },
  { value: "priority", label: "Priority" },
  { value: "emergency", label: "Emergency" },
];

const STAYINGS: readonly { readonly value: StayingStatus; readonly label: string }[] = [
  { value: "staying-for-comments", label: "Staying" },
  { value: "in-and-out", label: "In & out" },
];

const sectionBaseStyle: CSSProperties = {
  borderBottom: "1px solid var(--border)",
  background: "var(--surface)",
  padding: "var(--space-3) var(--space-row-x)",
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-2)",
};

const workingWashStyle: CSSProperties = {
  background:
    "linear-gradient(90deg, color-mix(in srgb, var(--cursor) 14%, var(--surface)), var(--surface) 70%)",
  borderLeft: "var(--space-status-bar) solid var(--cursor)",
};

const labelStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-1)",
  color: "var(--cursor-ink)",
  fontSize: tokens.typography.label.fontSize,
  fontWeight: 800,
};

const stateLabelStyle: CSSProperties = {
  fontSize: tokens.typography.label.fontSize,
  fontWeight: 800,
  color: "var(--text)",
};

const stationLineStyle: CSSProperties = {
  display: "flex",
  alignItems: "baseline",
  gap: "var(--space-3)",
  flexWrap: "wrap",
};

const callsignStyle: CSSProperties = {
  fontFamily: tokens.typography.mono.fontFamily,
  fontSize: "32px",
  fontWeight: 800,
  color: "var(--text)",
};

const whoStyle: CSSProperties = { color: "var(--text)" };

const editingStyle: CSSProperties = {
  color: "var(--warn)",
  fontSize: tokens.typography.meta.fontSize,
  fontWeight: 700,
};

const factsStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: "var(--space-3)",
  flexWrap: "wrap",
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
};

const keysLineStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: "var(--space-2)",
  flexWrap: "wrap",
};

const quietButtonStyle: CSSProperties = {
  background: "transparent",
  border: "none",
  padding: "var(--space-1)",
  color: "var(--text)",
  font: "inherit",
  cursor: "pointer",
};

const keyButtonStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-2)",
  minHeight: "36px",
  padding: "0 var(--space-3)",
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  fontWeight: 700,
  cursor: "pointer",
};

const primaryButtonStyle: CSSProperties = {
  ...keyButtonStyle,
  background: "var(--accent-deep)",
  color: "var(--on-accent)",
  border: "1px solid var(--accent-deep)",
};

const nextPreviewStyle: CSSProperties = {
  marginLeft: "auto",
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
};

const undoLineStyle: CSSProperties = {
  margin: 0,
  minHeight: "1lh",
  paddingTop: "var(--space-1)",
  borderTop: "1px solid var(--border)",
  color: "var(--text)",
};

const popoverStyle: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-1)",
  alignSelf: "flex-start",
  padding: "var(--space-2)",
  background: "var(--surface)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-lg)",
  boxShadow: "var(--shadow)",
};

const menuItemStyle: CSSProperties = {
  ...quietButtonStyle,
  textAlign: "left",
  padding: "var(--space-1) var(--space-3)",
};

const fieldStyle: CSSProperties = {
  padding: "var(--space-1) var(--space-2)",
  background: "var(--surface)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  fontSize: "16px",
  fontFamily: tokens.typography.mono.fontFamily,
  width: "7em",
};

function keycapStyle(focused: boolean, primary: boolean, hidden: boolean): CSSProperties {
  return {
    display: hidden ? "none" : "inline-flex",
    fontFamily: tokens.typography.mono.fontFamily,
    fontSize: tokens.typography.keycap.fontSize,
    fontWeight: tokens.typography.keycap.fontWeight,
    // Unfocused keycaps dim by ink only; the primary key's ink is fixed for contrast.
    color: primary ? "var(--on-accent)" : focused ? "var(--text)" : "var(--text-muted)",
  };
}

function itemsFor(state: StripState, role: Parameters<typeof canViewerDo>[0]): readonly ItemName[] {
  const decides = canViewerDo(role, "set-worked-station");
  const edits = canViewerDo(role, "edit-check-in");
  const reports = canViewerDo(role, "edit-staff-fields");
  const closes = canViewerDo(role, "run-session");
  const offered = (entries: readonly [ItemName, boolean][]): readonly ItemName[] =>
    entries.filter(([, allowed]) => allowed).map(([name]) => name);
  switch (state) {
    case "working":
      return offered([
        ["report", reports],
        ["staying", edits],
        ["heard", decides],
        ["no-answer", decides],
        ["traffic", edits],
        ["precedence", edits],
        ["back", decides],
      ]);
    case "nothing-working":
      return offered([
        ["start-with", decides],
        ["back", decides],
      ]);
    case "waiting":
      return offered([["back", decides]]);
    case "round-complete":
      return offered([
        ["start-round", decides],
        ["close-net", decides && closes],
        ["back", decides],
      ]);
    case "paused":
      // No pause or resume command exists: the stall is presence-driven, and
      // claiming control is the way back.
      return offered([["take-control", canViewerDo(role, "claim-control")]]);
  }
}

function itemNameOf(target: EventTarget | null): ItemName | null {
  if (!(target instanceof Element)) {
    return null;
  }
  return (target.closest("[data-strip-item]")?.getAttribute("data-strip-item") as ItemName | null) ?? null;
}

function problemOf(error: unknown): ProblemError["problem"] | undefined {
  return error instanceof ProblemError ? error.problem : undefined;
}

interface Viewport {
  readonly width: number;
  readonly height: number;
  /** How far the visual viewport's bottom sits above the layout viewport's. */
  readonly bottomInset: number;
}

function readViewport(): Viewport {
  const visual = window.visualViewport;
  const height = visual?.height ?? window.innerHeight;
  const bottomInset = visual === null || visual === undefined
    ? 0
    : Math.max(0, window.innerHeight - (visual.offsetTop + visual.height));
  return { width: window.innerWidth, height, bottomInset };
}

let cachedViewport: Viewport | null = null;

function viewportSnapshot(): Viewport {
  const read = readViewport();
  if (
    cachedViewport === null ||
    cachedViewport.width !== read.width ||
    cachedViewport.height !== read.height ||
    cachedViewport.bottomInset !== read.bottomInset
  ) {
    cachedViewport = read;
  }
  return cachedViewport;
}

function subscribeToViewport(onChange: () => void): () => void {
  window.addEventListener("resize", onChange);
  window.visualViewport?.addEventListener("resize", onChange);
  window.visualViewport?.addEventListener("scroll", onChange);
  return () => {
    window.removeEventListener("resize", onChange);
    window.visualViewport?.removeEventListener("resize", onChange);
    window.visualViewport?.removeEventListener("scroll", onChange);
  };
}

const SERVER_VIEWPORT: Viewport = { width: BREAKPOINT_DESKTOP, height: 800, bottomInset: 0 };

function useViewport(): Viewport {
  return useSyncExternalStore(subscribeToViewport, viewportSnapshot, () => SERVER_VIEWPORT);
}

/** The Now-working strip. */
export function NowWorkingStrip({
  sessionId,
  store,
  rollCall,
  decisionStatus,
  mode,
  api = DEFAULT_STRIP_API,
  editingCheckInId = null,
  now = Date.now,
  onDockHeight,
  closeSignal,
  onToolbarLost,
  onAskingClose,
  ref,
}: NowWorkingStripProps): ReactElement {
  const ids = useId();
  const headingId = `${ids}-heading`;
  const session = useStore(store, (state) => state.session);
  const next = useStore(store, (state) => state.next);
  const transport = useStore(store, (state) => state.connection);
  const locks = useStore(store, (state) => state.locks);
  const viewerRole = useStore(store, (state) => state.meta?.viewerRole ?? null);
  const viewport = useViewport();

  const [roving, setRoving] = useState<ItemName | null>(null);
  const [chooser, setChooser] = useState<ChooserName | null>(null);
  const [confirmingClose, setConfirmingClose] = useState(false);
  const onAskingCloseRef = useRef(onAskingClose);
  onAskingCloseRef.current = onAskingClose;
  useEffect(() => {
    onAskingCloseRef.current?.(confirmingClose);
  }, [confirmingClose]);
  // A strip that leaves with its question up must not leave Details hidden for good.
  useEffect(() => () => onAskingCloseRef.current?.(false), []);
  const [focusWithin, setFocusWithin] = useState(false);
  // The strip itself can hold focus (Go to on the working station), where no
  // key acts: the keycaps light only for focus on something inside it.
  const [keysLit, setKeysLit] = useState(false);
  const sectionRef = useRef<HTMLElement>(null);
  const toolbarRef = useRef<HTMLDivElement>(null);
  const dockRef = useRef<HTMLDivElement>(null);
  // True while focus belongs in the toolbar, so a re-render that removes the
  // focused button can put it back (focus never falls to the page body).
  const focusInsideRef = useRef(false);
  const arrivedAtRef = useRef<number | null>(null);

  // The lock rule (and its self-expiry) lives in `buildRoster`; the strip reads
  // the working station's row through it rather than restating it.
  const stations = useMemo(
    () =>
      buildRoster(
        session.roster,
        new Map(),
        locks,
        editingCheckInId,
        Date.now(),
        session.workingCheckInId,
        session.connections,
      ),
    [session.roster, locks, editingCheckInId, session.workingCheckInId, session.connections],
  );
  const working: DisplayRosterEntry | null =
    stations.find((entry) => entry.key === session.workingCheckInId) ?? null;
  const nextEntry: DisplayRosterEntry | null =
    stations.find((entry) => entry.key === next.checkInId) ?? null;

  const state: StripState =
    session.controlState === "stalled"
      ? "paused"
      : working !== null
        ? "working"
        : next.roundComplete
          ? "round-complete"
          : session.roster.length === 0
            ? "waiting"
            : "nothing-working";
  const live = transport === "live";
  // Start with needs a station to start with; between frames `next` can lag.
  const items = itemsFor(state, viewerRole).filter((name) => name !== "start-with" || nextEntry !== null);
  const primary = items.find((name) => PRIMARY.has(name)) ?? items[0] ?? null;
  const current = roving !== null && items.includes(roving) ? roving : primary;
  const topOfStack = rollCall.stack.entries.at(-1) ?? null;
  const lockedBy = working?.lockedBy ?? null;
  const reportShape = reportShapeForMode(mode);
  const docked =
    viewport.width < BREAKPOINT_DESKTOP && viewport.height >= DOCK_MIN_VIEWPORT_HEIGHT && items.length > 0;

  const enabled = (name: ItemName): boolean => {
    if (!live) {
      return false;
    }
    if (CHOOSERS.has(name)) {
      return lockedBy === null;
    }
    return name !== "back" || topOfStack !== null;
  };

  // The toolbar unmounted with focus inside (paused, a Logger with nothing
  // working): the console hands focus on, and a later render must not pull it
  // back in.
  const onToolbarLostRef = useRef(onToolbarLost);
  onToolbarLostRef.current = onToolbarLost;
  useLayoutEffect(() => {
    if (items.length > 0 || !focusInsideRef.current) {
      return;
    }
    focusInsideRef.current = false;
    const active = document.activeElement;
    if (active === null || active === document.body) {
      onToolbarLostRef.current?.();
    }
  }, [items.length]);

  useLayoutEffect(() => {
    const toolbar = toolbarRef.current;
    if (!focusInsideRef.current || toolbar === null) {
      return;
    }
    const active = document.activeElement;
    if (active === null || active === document.body) {
      toolbar.querySelector<HTMLElement>("[tabindex='0']")?.focus();
    }
  });

  useLayoutEffect(() => {
    onDockHeight?.(docked ? (dockRef.current?.offsetHeight ?? 0) : 0);
  });
  // The roster pads beneath the dock; a strip that unmounts takes its padding with it.
  const onDockHeightRef = useRef(onDockHeight);
  onDockHeightRef.current = onDockHeight;
  useEffect(() => () => onDockHeightRef.current?.(0), []);

  const focusItem = (name: ItemName | null): void => {
    if (name === null) {
      return;
    }
    setRoving(name);
    toolbarRef.current?.querySelector<HTMLElement>(`[data-strip-item="${name}"]`)?.focus();
  };

  /** After a decision or a chooser, focus stays in the toolbar on the primary item. */
  const returnToPrimary = (): void => {
    setRoving(null);
    focusInsideRef.current = true;
    const target = primary ?? items[0] ?? null;
    if (target !== null) {
      toolbarRef.current?.querySelector<HTMLElement>(`[data-strip-item="${target}"]`)?.focus();
    }
  };

  // A Relay's strip and a paused one offer no item that is safe to land on: the
  // section takes focus and leaves `focusInsideRef` alone, so no re-render pulls
  // focus into the toolbar.
  useImperativeHandle(ref, () => ({
    takeFocus: (): void => {
      if (state === "working" && items.length > 0) {
        returnToPrimary();
        return;
      }
      sectionRef.current?.focus();
    },
  }));

  // A chooser belongs to the station it was opened on; closing it under the
  // operator must not drop focus to the page body. Refs, because the effect
  // answers the station change only, not every chooser toggle or render.
  const chooserRef = useRef<ChooserName | null>(null);
  chooserRef.current = chooser;
  const returnToPrimaryRef = useRef(returnToPrimary);
  returnToPrimaryRef.current = returnToPrimary;
  useEffect(() => {
    if (chooserRef.current !== null) {
      setChooser(null);
      returnToPrimaryRef.current();
    }
  }, [session.workingCheckInId]);

  const commitField = (field: Partial<EditCheckInOptions>, confirmation: string): void => {
    if (working === null) {
      return;
    }
    const station = working;
    const guarded = choosersField(field);
    setChooser(null);
    returnToPrimary();
    decisionStatus.liftHold();
    // The retry targets the station captured here, even if the working station moves meanwhile.
    sendRetryingStale({
      send: (expectedVersion) =>
        api.updateCheckIn(sessionId, station.key, { callsign: station.callsign, ...field, expectedVersion }),
      refetch: () => api.getSession(sessionId),
      store,
      checkInId: station.key,
      version: station.version,
      field: guarded,
      chosenFrom: station[guarded],
      callsign: station.callsign,
    })
      .then(() => decisionStatus.confirm(`${station.callsign}: ${confirmation}`))
      .catch((error: unknown) => decisionStatus.reportFailure(messageForProblem(problemOf(error))));
  };

  const closeChooser = (): void => {
    setChooser(null);
    returnToPrimary();
  };

  // A chooser also closes, uncommitted and without moving focus, when focus
  // leaves it by keyboard (Tab goes on in tab order) or a pointer presses
  // outside it. The press on its own button is that button's toggle.
  const popoverHostRef = useRef<HTMLDivElement>(null);
  const claimingRef = useRef(false);
  const pointerPressRef = useRef(false);
  useEffect(() => {
    if (chooser === null) {
      return;
    }
    const onPointerDown = (event: PointerEvent): void => {
      pointerPressRef.current = true;
      const target = event.target;
      const own = toolbarRef.current?.querySelector(`[data-strip-item="${chooser}"]`);
      if (target instanceof Node && (popoverHostRef.current?.contains(target) || own?.contains(target))) {
        return;
      }
      setChooser(null);
    };
    const onPointerUp = (): void => {
      pointerPressRef.current = false;
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("pointerup", onPointerUp, true);
    // A touch that turns into a scroll ends in pointercancel, never pointerup.
    document.addEventListener("pointercancel", onPointerUp, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("pointerup", onPointerUp, true);
      document.removeEventListener("pointercancel", onPointerUp, true);
      pointerPressRef.current = false;
    };
  }, [chooser]);

  const onPopoverBlur = (event: ReactFocusEvent<HTMLDivElement>): void => {
    const next = event.relatedTarget;
    // No next element is the window losing focus (another app), not the operator leaving.
    if (pointerPressRef.current || next === null || event.currentTarget.contains(next)) {
      return;
    }
    setChooser(null);
  };

  const takeControl = (): void => {
    // One claim at a time: a second would be refused as not stalled and its
    // refusal would overwrite the confirmation on channel 1.
    if (claimingRef.current) {
      return;
    }
    claimingRef.current = true;
    decisionStatus.liftHold();
    api
      .claimControl(sessionId)
      .then((summary) => {
        store.getState().seedFromSnapshot(summary);
        decisionStatus.confirm("You have control.");
      })
      .catch((error: unknown) => decisionStatus.reportFailure(messageForProblem(problemOf(error))))
      .finally(() => {
        claimingRef.current = false;
      });
  };

  const activate = (name: ItemName): void => {
    if (!items.includes(name) || !live) {
      return;
    }
    if (CHOOSERS.has(name)) {
      // Nothing was committed, so a standing failure keeps its hold (as the bar's
      // station stage does); the text still says why the chooser did not open.
      if (lockedBy !== null && working !== null) {
        decisionStatus.set(`${lockedBy} is editing ${working.callsign}. Try again in a moment.`);
        return;
      }
      setChooser(chooser === name ? null : (name as ChooserName));
      return;
    }
    if (!enabled(name)) {
      return;
    }
    switch (name) {
      case "heard":
        rollCall.heard();
        break;
      case "no-answer":
        rollCall.noAnswer();
        break;
      case "start-with":
        rollCall.startWith();
        break;
      case "start-round":
        rollCall.startRound();
        break;
      case "back":
        rollCall.back();
        break;
      case "close-net":
        setConfirmingClose(true);
        return;
      case "take-control":
        takeControl();
        return;
      default:
        return;
    }
    returnToPrimary();
  };

  const move = (from: ItemName | null, step: "next" | "previous" | "first" | "last"): void => {
    if (items.length === 0) {
      return;
    }
    const index = from === null ? 0 : Math.max(0, items.indexOf(from));
    const target =
      step === "first"
        ? 0
        : step === "last"
          ? items.length - 1
          : (index + (step === "next" ? 1 : -1) + items.length) % items.length;
    focusItem(items[target] ?? null);
  };

  const onToolbarKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>): void => {
    if (event.ctrlKey || event.altKey || event.metaKey) {
      return;
    }
    const from = itemNameOf(event.target);
    const handled = (run: () => void): void => {
      event.preventDefault();
      run();
    };
    switch (event.key) {
      case "Enter":
      case " ":
        // The button's own activation runs the item; a held key must not repeat it.
        if (event.repeat) {
          event.preventDefault();
        }
        return;
      case "ArrowRight":
        handled(() => move(from, "next"));
        return;
      case "ArrowLeft":
        handled(() => move(from, "previous"));
        return;
      case "Home":
        handled(() => move(from, "first"));
        return;
      case "End":
        handled(() => move(from, "last"));
        return;
      default:
        break;
    }
    if (event.repeat) {
      return;
    }
    const keyed: Partial<Record<string, ItemName>> = {
      x: "no-answer",
      t: "traffic",
      p: "precedence",
      Backspace: "back",
    };
    // Shift or Caps Lock must not kill an accelerator; the document `w` accepts "W" too.
    const name = keyed[event.key.length === 1 ? event.key.toLowerCase() : event.key];
    if (name === undefined || !items.includes(name)) {
      return;
    }
    // A chooser's key reaches `activate`, which says why a locked one stays shut.
    if (!CHOOSERS.has(name) && !enabled(name)) {
      return;
    }
    if (
      name === "back" &&
      arrivedAtRef.current !== null &&
      now() - arrivedAtRef.current < BACKSPACE_ARRIVAL_GUARD_MS
    ) {
      return;
    }
    handled(() => activate(name));
  };

  const onToolbarFocus = (event: ReactFocusEvent<HTMLDivElement>): void => {
    const toolbar = toolbarRef.current;
    const arrivedFromOutside =
      toolbar !== null && !(event.relatedTarget instanceof Node && toolbar.contains(event.relatedTarget));
    if (arrivedFromOutside) {
      arrivedAtRef.current = isTypingTarget(event.relatedTarget) ? now() : null;
    }
    focusInsideRef.current = true;
    const name = itemNameOf(event.target);
    if (name !== null) {
      setRoving(name);
    }
  };

  const onToolbarBlur = (event: ReactFocusEvent<HTMLDivElement>): void => {
    const toolbar = toolbarRef.current;
    const leaving = event.relatedTarget;
    if (toolbar !== null && leaving instanceof Node && toolbar.contains(leaving)) {
      return;
    }
    const blurred = event.target;
    // A button removed from the DOM blurs (in some engines) with nowhere to go;
    // that is a re-render, not the operator leaving, so the layout effect puts
    // focus back. Anything else is the operator leaving: re-entry starts over.
    queueMicrotask(() => {
      if (blurred.isConnected || leaving !== null) {
        focusInsideRef.current = false;
        setRoving(null);
      }
    });
  };

  const renderKey = (name: ItemName, label: string, extra: Record<string, string | undefined> = {}): ReactElement => {
    const key = KEYS[name];
    const isPrimary = PRIMARY.has(name);
    const isEnabled = enabled(name);
    // The primary item keeps one DOM node across Heard / Start with / Start
    // round, so focus on it survives the state change between them.
    return (
      <button
        key={isPrimary ? "primary" : name}
        type="button"
        data-strip-item={name}
        tabIndex={current === name ? 0 : -1}
        aria-disabled={isEnabled ? undefined : "true"}
        aria-keyshortcuts={key?.shortcut}
        style={isPrimary ? primaryButtonStyle : keyButtonStyle}
        onClick={() => activate(name)}
        {...extra}
      >
        {key !== undefined && (
          <kbd aria-hidden="true" style={keycapStyle(keysLit, isPrimary, docked)}>
            {key.cap}
          </kbd>
        )}
        {label}
      </button>
    );
  };

  const chooserButton = (name: ChooserName, content: ReactElement | string, label: string): ReactElement => {
    const open = chooser === name;
    const menu = name === "precedence" || name === "staying";
    const key = KEYS[name];
    return (
      <button
        key={name}
        type="button"
        data-strip-item={name}
        tabIndex={current === name ? 0 : -1}
        aria-disabled={enabled(name) ? undefined : "true"}
        aria-keyshortcuts={key?.shortcut}
        aria-haspopup={menu ? "menu" : undefined}
        aria-expanded={open}
        aria-controls={open ? `${ids}-${name}-popup` : undefined}
        aria-label={label}
        style={name === "report" || name === "staying" ? quietButtonStyle : keyButtonStyle}
        onClick={() => activate(name)}
      >
        {key !== undefined && (
          <kbd aria-hidden="true" style={keycapStyle(keysLit, false, docked)}>
            {key.cap}
          </kbd>
        )}
        {content}
      </button>
    );
  };

  const renderItem = (name: ItemName): ReactElement => {
      switch (name) {
        case "report":
          return chooserButton(
            "report",
            <span className="mono">{working?.signalReport ?? "—"}</span>,
            `Report for ${working?.callsign ?? ""}`,
          );
        case "staying":
          return chooserButton(
            "staying",
            <StayingIndicator staying={working?.staying ?? "in-and-out"} />,
            `Staying for ${working?.callsign ?? ""}`,
          );
        case "traffic":
          return chooserButton("traffic", "Traffic", "Traffic");
        case "precedence":
          return chooserButton("precedence", "Precedence", "Precedence");
        case "heard":
          return renderKey("heard", "Heard, next");
        case "no-answer":
          return renderKey("no-answer", "No answer");
        case "start-with":
          return renderKey("start-with", `Start with ${nextEntry?.callsign ?? ""}`);
        case "start-round":
          return renderKey("start-round", `Start round ${session.round + 1}`);
        case "close-net":
          return renderKey("close-net", "Close net");
        case "take-control":
          return renderKey("take-control", "Take control");
        case "back":
          return renderKey(
            "back",
            topOfStack === null
              ? "Back, nothing to undo"
              : `Back to ${stations.find((entry) => entry.key === topOfStack.from)?.callsign ?? ""}`,
            { "data-back-to": topOfStack?.from },
          );
      }
    };

  const stateName =
    state === "working" && working !== null
      ? `Working now: ${working.callsign}`
      : state === "nothing-working"
        ? "Nothing working"
        : state === "round-complete"
          ? `Round ${session.round} complete`
          : state === "paused"
            ? "Net paused"
            : "Waiting for check-ins";

  const who = working === null ? "" : [working.name, working.location, working.grid].filter(Boolean).join(", ");
  const showPreview = state === "working" && nextEntry !== null && nextEntry.key !== working?.key;
  // Report and Staying read as facts on the station line; the keys follow.
  // One toolbar either way, so the arrow order is the DOM order.
  const isFact = (name: ItemName): boolean => name === "report" || name === "staying";
  const factItems = items.filter(isFact).map(renderItem);
  const keyItems = items.filter((name) => !isFact(name)).map(renderItem);

  return (
    <section
      ref={sectionRef}
      tabIndex={-1}
      aria-labelledby={headingId}
      data-now-working-strip
      data-strip-state={state}
      data-transport={transport}
      data-working-key={working?.key}
      data-round={String(session.round)}
      onFocus={(event) => {
        setFocusWithin(true);
        setKeysLit(event.target !== event.currentTarget);
      }}
      onBlur={(event) => {
        if (!(event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget))) {
          setFocusWithin(false);
          setKeysLit(false);
        }
      }}
      style={{
        ...sectionBaseStyle,
        ...(state === "working" ? workingWashStyle : {}),
        outline: focusWithin ? "2px solid var(--focus-ring)" : "none",
        outlineOffset: "2px",
      }}
    >
      <h2 id={headingId} style={visuallyHiddenStyle}>
        {stateName}
      </h2>
      {state === "working" && working !== null && (
        <div style={stationLineStyle}>
          <span style={labelStyle}>
            <span className="cursor-wash" aria-hidden="true">
              &#8767;
            </span>
            Working now
          </span>
          <span style={callsignStyle}>{working.callsign}</span>
          {who !== "" && <span style={whoStyle}>{who}</span>}
          {lockedBy !== null && (
            <span data-strip-editing style={editingStyle}>
              editing, by {lockedBy}
            </span>
          )}
        </div>
      )}
      {state === "round-complete" && <span style={stateLabelStyle}>Round {session.round} complete</span>}
      {state === "waiting" && <span style={stateLabelStyle}>Waiting for check-ins</span>}
      {state === "paused" && <span style={stateLabelStyle}>Net paused</span>}
      {state !== "paused" && transport === "catching-up" && (
        <span style={factsStyle}>Catching up — decisions resume when live</span>
      )}
      {items.length > 0 ? (
        <div
          ref={toolbarRef}
          role="toolbar"
          aria-label={working !== null ? `Decisions for ${working.callsign}` : stateName}
          data-strip-toolbar
          onKeyDown={onToolbarKeyDown}
          onFocus={onToolbarFocus}
          onBlur={onToolbarBlur}
          style={{ display: "flex", flexDirection: "column", gap: "var(--space-2)" }}
        >
          {state === "working" && working !== null && (
            <div style={factsStyle}>
              {factItems}
              <PrecedenceChip precedence={working.precedence} />
              {(working.traffic ?? 0) > 0 && <span className="mono">{working.traffic} traffic</span>}
            </div>
          )}
          <div
            ref={dockRef}
            data-strip-dock={docked ? "docked" : "inline"}
            style={
              docked
                ? {
                    ...keysLineStyle,
                    position: "fixed",
                    left: 0,
                    right: 0,
                    bottom: `${viewport.bottomInset}px`,
                    zIndex: 30,
                    padding: "var(--space-2) var(--space-3)",
                    background: "var(--surface)",
                    borderTop: "1px solid var(--border)",
                  }
                : keysLineStyle
            }
          >
            {keyItems}
            {showPreview && nextEntry !== null && (
              <span data-next-preview data-next-key={nextEntry.key} style={nextPreviewStyle}>
                next:{" "}
                <b className="mono" style={{ color: "var(--text)" }}>
                  {nextEntry.callsign}
                </b>
                {nextEntry.name !== null && <> {nextEntry.name}</>}
              </span>
            )}
          </div>
        </div>
      ) : (
        state === "working" &&
        working !== null && (
          <div style={factsStyle}>
            <span className="mono">{working.signalReport ?? "—"}</span>
            <StayingIndicator staying={working.staying} />
            <PrecedenceChip precedence={working.precedence} />
            {(working.traffic ?? 0) > 0 && <span className="mono">{working.traffic} traffic</span>}
            {showPreview && nextEntry !== null && (
              <span data-next-preview data-next-key={nextEntry.key} style={nextPreviewStyle}>
                next: <b className="mono">{nextEntry.callsign}</b>
              </span>
            )}
          </div>
        )
      )}
      {chooser !== null && working !== null && (
        <div ref={popoverHostRef} onBlur={onPopoverBlur} style={{ display: "contents" }}>
          <Chooser
            key={chooser}
            id={`${ids}-${chooser}-popup`}
            name={chooser}
            station={working}
            reportLabel={reportShape.ariaHint}
            onCommit={commitField}
            onClose={closeChooser}
          />
        </div>
      )}
      {confirmingClose && (
        <CloseNetConfirm
          onConfirm={() => {
            setConfirmingClose(false);
            decisionStatus.liftHold();
            closeSignal?.requested();
            api
              .closeSession(sessionId)
              .then((summary) => {
                store.getState().seedFromSnapshot(summary);
                decisionStatus.confirm("Net closed.");
              })
              .catch((error: unknown) => {
                closeSignal?.refused();
                decisionStatus.reportFailure(messageForProblem(problemOf(error)));
              });
          }}
          onCancel={() => {
            setConfirmingClose(false);
            returnToPrimary();
          }}
        />
      )}
      <p role="status" data-decision-status style={undoLineStyle}>
        {decisionStatus.text}
      </p>
    </section>
  );
}

interface ChooserProps {
  readonly id: string;
  readonly name: ChooserName;
  readonly station: DisplayRosterEntry;
  readonly reportLabel: string;
  readonly onCommit: (field: Partial<EditCheckInOptions>, confirmation: string) => void;
  readonly onClose: () => void;
}

/** One inline chooser, anchored under the toolbar: a menu, a count or a report. */
function Chooser({ id, name, station, reportLabel, onCommit, onClose }: ChooserProps): ReactElement {
  switch (name) {
    case "precedence":
      return (
        <RadioMenu
          id={id}
          label={`Precedence for ${station.callsign}`}
          options={PRECEDENCES}
          current={station.precedence}
          onChoose={(option) => onCommit({ precedence: option.value }, option.label)}
          onClose={onClose}
        />
      );
    case "staying":
      return (
        <RadioMenu
          id={id}
          label={`Staying for ${station.callsign}`}
          options={STAYINGS}
          current={station.staying}
          onChoose={(option) => onCommit({ staying: option.value }, option.label)}
          onClose={onClose}
        />
      );
    case "traffic":
      return (
        <ValuePopover
          id={id}
          label={`Traffic for ${station.callsign}`}
          kind="count"
          initial={String(station.traffic ?? 0)}
          onCommit={(value) => {
            const count = Number(value);
            if (/^\d{1,3}$/.test(value.trim())) {
              onCommit({ traffic: count }, `traffic ${count}`);
            }
          }}
          onClose={onClose}
        />
      );
    case "report":
      return (
        <ValuePopover
          id={id}
          label={`${reportLabel} for ${station.callsign}`}
          kind="text"
          initial={station.signalReport ?? ""}
          onCommit={(value) => {
            const report = value.trim();
            onCommit({ signalReport: report === "" ? null : report }, `report ${report === "" ? "cleared" : report}`);
          }}
          onClose={onClose}
        />
      );
  }
}

interface RadioMenuProps<T extends string> {
  readonly id: string;
  readonly label: string;
  readonly options: readonly { readonly value: T; readonly label: string }[];
  readonly current: T;
  readonly onChoose: (option: { readonly value: T; readonly label: string }) => void;
  readonly onClose: () => void;
}

function RadioMenu<T extends string>({ id, label, options, current, onChoose, onClose }: RadioMenuProps<T>): ReactElement {
  const menuRef = useRef<HTMLDivElement>(null);
  const [active, setActive] = useState(() => Math.max(0, options.findIndex((option) => option.value === current)));
  useEffect(() => {
    menuRef.current?.querySelectorAll<HTMLElement>("[role='menuitemradio']")[active]?.focus();
  }, [active]);
  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>): void => {
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        setActive((index) => (index + 1) % options.length);
        return;
      case "ArrowUp":
        event.preventDefault();
        setActive((index) => (index - 1 + options.length) % options.length);
        return;
      case "Escape":
        event.preventDefault();
        onClose();
        return;
      default:
        return;
    }
  };
  return (
    <div id={id} ref={menuRef} role="menu" aria-label={label} style={popoverStyle} onKeyDown={onKeyDown}>
      {options.map((option, index) => (
        <button
          key={option.value}
          type="button"
          role="menuitemradio"
          aria-checked={option.value === current}
          tabIndex={index === active ? 0 : -1}
          style={menuItemStyle}
          onClick={() => onChoose(option)}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}

interface ValuePopoverProps {
  readonly id: string;
  readonly label: string;
  readonly kind: "count" | "text";
  readonly initial: string;
  readonly onCommit: (value: string) => void;
  readonly onClose: () => void;
}

function ValuePopover({ id, label, kind, initial, onCommit, onClose }: ValuePopoverProps): ReactElement {
  const [value, setValue] = useState(initial);
  const inputRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
  }, []);
  return (
    <div id={id} style={popoverStyle}>
      <input
        ref={inputRef}
        type={kind === "count" ? "number" : "text"}
        min={kind === "count" ? 0 : undefined}
        max={kind === "count" ? 999 : undefined}
        autoComplete="off"
        aria-label={label}
        value={value}
        style={fieldStyle}
        onChange={(event) => setValue(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            onCommit(value);
          } else if (event.key === "Escape") {
            event.preventDefault();
            onClose();
          }
        }}
      />
    </div>
  );
}
