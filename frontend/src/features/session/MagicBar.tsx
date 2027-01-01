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
  FormEvent,
  KeyboardEvent as ReactKeyboardEvent,
  ReactElement,
  ReactNode,
  Ref,
} from "react";
import { useStore } from "zustand";
import type { StoreApi } from "zustand/vanilla";

import { messageForProblem } from "../../errors/problemMessages";
import { ProblemError } from "../auth/authApi";
import type { ViaWire } from "../nets/connectionPresentation";
import { isPlausibleCallsign } from "../profile/callsignCheck";
import { useKeyboardShortcuts } from "../../ui/a11y/keyboardShortcuts";
import { visuallyHiddenStyle } from "../../ui/a11y/visuallyHidden";
import { BREAKPOINT_DESKTOP, layoutModeForWidth } from "../../ui/layout/responsive";
import { tokens } from "../../ui/tokens/tokens";
import { isCallsignShaped } from "./callsignMatch";
import { isInsideDialog, isInsideMenu, isTypingTarget } from "./keyTargets";
import { ROLE_NAMES, canViewerDo } from "./capabilities";
import { CloseNetConfirm } from "./CloseNetConfirm";
import type { OwnCloseSignal } from "./CloseNetConfirm";
import {
  DEFAULT_ACTION_API,
  LOOKUP_SOURCE_PHRASES,
  chainComplete,
  goToMissLine,
  offeredActions,
  runAction,
  stageOptions,
  tunableConnections,
} from "./magicBarActions";
import type {
  ActionApi,
  ActionId,
  ActionSpec,
  CorrectableField,
  HandoffTarget,
  StageOption,
  StageValue,
} from "./magicBarActions";
import { rankStage, rankTopLevel } from "./magicBarRanking";
import type { RankedResult } from "./magicBarRanking";
import {
  addCheckIn,
  listRoles,
  lookupCheckInAutofill as defaultLookup,
} from "./sessionApi";
import type { CheckInAutofill, RoleGrant } from "./sessionApi";
import { buildRoster, rosterView, selectDuplicateCheckIn } from "./sessionStore";
import type { DisplayRosterEntry, RosterView, SessionStore } from "./sessionStore";
import type { MoveIntent } from "./rosterArrangement";
import type { StayingStatus } from "./sessionWire";
import { reportShapeForMode } from "./signalReport";
import { ViaPicker, sendableVia } from "./ViaPicker";
import { useDecisionStatus } from "./decisionStatus";
import "./detailsButton.css";
import type { DecisionStatus } from "./decisionStatus";

/**
 * The magic bar: the live console's intake and its second focus home. A
 * callsign checks in; anything else is fuzzy-matched against the actions the
 * viewer's role allows, and an action ending in "…" chains in the bar. The
 * check-in path is optimistic: `Enter` adds the pending row, clears the bar and
 * keeps focus before any network promise settles, so type-ahead is never lost.
 */

/**
 * The bounded window an optimistic entry waits for its echo before the timeout
 * rolls it back: the safety net for a delta silently lost with no reconnect,
 * not the normal reconcile path.
 */
const ECHO_TIMEOUT_MS = 8000;

/** The pause after the last keystroke before a callsign is looked up. */
const LOOKUP_DELAY_MS = 300;

/** How many recent actions the bar remembers for this console load. */
const MAX_RECENT = 6;

const DEFAULT_STAYING: StayingStatus = "staying-for-comments";

/** Injectable timer (defaults to `window.setTimeout`) — fake-clock testable. */
export type ScheduleTimeout = (fn: () => void, ms: number) => () => void;

const defaultScheduleTimeout: ScheduleTimeout = (fn, ms) => {
  const id = window.setTimeout(fn, ms);
  return () => window.clearTimeout(id);
};

/** What the top option says about the callbook while Check in is offered. */
type LookupState = "idle" | "pending" | "found" | "not-found" | "unavailable";

/** The latest settled lookup and the text it answered for. */
interface LookupAnswer {
  readonly text: string;
  readonly answer: CheckInAutofill;
}

/** One check-in from `Enter` until its echo, failure or rollback. */
interface CommitEntry {
  readonly clientEventId: string;
  readonly callsign: string;
  readonly signalReport: string | undefined;
  readonly staying: StayingStatus;
  readonly via: ViaWire | undefined;
  readonly relayedBy: string | undefined;
  readonly name: string | undefined;
  readonly location: string | undefined;
  /** The fields as typed, so a failure can put them back. */
  readonly typed: {
    readonly report: string;
    readonly viaOverride: ViaWire | null | undefined;
    readonly relayedBy: string;
  };
}

/** A chained action in progress: the action and the stages chosen so far. */
interface Chain {
  readonly action: ActionSpec;
  readonly chosen: readonly StageOption[];
}

/** One rendered option, top level or stage. */
interface ListedOption {
  readonly key: string;
  readonly group: "check-in" | "go-to" | "actions" | "recent" | "stage";
  readonly kind: "check-in" | "go-to" | "action" | "stage";
  readonly name: string;
  readonly label: string;
  readonly indices: readonly number[];
  readonly disabled: boolean;
  readonly result?: RankedResult;
  readonly stage?: StageOption;
  readonly lookupState?: LookupState;
  readonly stationState?: "waiting" | "worked";
}

const GROUP_HEADINGS: Record<ListedOption["group"], string> = {
  "check-in": "Check in",
  "go-to": "Go to",
  actions: "Actions",
  recent: "Recent",
  stage: "Choose",
};

const subscribeToWidth = (onChange: () => void): (() => void) => {
  window.addEventListener("resize", onChange);
  return () => window.removeEventListener("resize", onChange);
};

function useBarLayoutMode(): "row" | "stacked-card" {
  const width = useSyncExternalStore(
    subscribeToWidth,
    () => window.innerWidth,
    () => BREAKPOINT_DESKTOP,
  );
  return layoutModeForWidth(width).mode;
}

const formStyle: CSSProperties = {
  position: "relative",
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-2)",
  padding: "var(--space-3) var(--space-4)",
  marginBottom: "var(--space-4)",
  background: "var(--surface-2)",
  borderLeft: "4px solid var(--accent)",
  borderRadius: "var(--rounded-md)",
};

const labelRowStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: "var(--space-2)",
  fontSize: tokens.typography.meta.fontSize,
  fontWeight: 700,
  color: "var(--accent-ink)",
};

const keycapStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  justifyContent: "center",
  minWidth: "1.4em",
  padding: "1px var(--space-1)",
  background: "var(--surface)",
  color: "var(--text-muted)",
  border: "1px solid var(--border)",
  borderBottomWidth: "2px",
  borderRadius: "var(--rounded-keycap)",
  fontFamily: tokens.typography.mono.fontFamily,
  fontSize: tokens.typography.keycap.fontSize,
  fontWeight: tokens.typography.keycap.fontWeight,
};

const lineStyle: CSSProperties = {
  display: "flex",
  alignItems: "flex-end",
  gap: "var(--space-3)",
  flexWrap: "wrap",
};

const lineStyleStacked: CSSProperties = {
  ...lineStyle,
  flexDirection: "column",
  alignItems: "stretch",
};

const inputWrapStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: "var(--space-1)",
  flex: "1 1 240px",
  minWidth: 0,
};

const chipStyle: CSSProperties = {
  padding: "2px var(--space-2)",
  background: "var(--surface)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-sm)",
  fontWeight: 700,
  whiteSpace: "nowrap",
};

const fieldStyle: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-1)",
  minWidth: 0,
};

const fieldLabelStyle: CSSProperties = {
  fontSize: tokens.typography.label.fontSize,
  color: "var(--text-muted)",
};

const controlInputStyle: CSSProperties = {
  padding: "var(--space-1) var(--space-2)",
  background: "var(--surface)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  fontSize: "16px",
  minWidth: 0,
};

const reportInputStyle: CSSProperties = {
  ...controlInputStyle,
  fontFamily: tokens.typography.mono.fontFamily,
  width: "6em",
};

const relayedByInputStyle: CSSProperties = {
  ...controlInputStyle,
  fontFamily: tokens.typography.mono.fontFamily,
  width: "8em",
};

const toggleGroupStyle: CSSProperties = {
  display: "inline-flex",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  overflow: "hidden",
};

function segmentStyle(selected: boolean): CSSProperties {
  return {
    padding: "var(--space-1) var(--space-3)",
    background: selected ? "var(--accent-deep)" : "transparent",
    color: selected ? "var(--on-accent)" : "var(--text)",
    border: "none",
    font: "inherit",
    fontSize: tokens.typography.label.fontSize,
    fontWeight: 700,
    cursor: "pointer",
  };
}

const phoneButtonStyle: CSSProperties = {
  minHeight: "44px",
  width: "100%",
  background: "var(--accent-deep)",
  color: "var(--on-accent)",
  border: "none",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  fontWeight: 700,
  cursor: "pointer",
};

const panelStyle: CSSProperties = {
  position: "absolute",
  top: "100%",
  left: 0,
  right: 0,
  zIndex: 20,
  marginTop: "var(--space-1)",
  background: "var(--surface)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-lg)",
  boxShadow: "var(--shadow)",
  padding: "var(--space-2) 0",
};

const listboxStyle: CSSProperties = { margin: 0, padding: 0 };

const groupHeadingStyle: CSSProperties = {
  padding: "var(--space-1) var(--space-3)",
  fontSize: tokens.typography.label.fontSize,
  color: "var(--text-muted)",
};

function optionStyle(active: boolean, disabled: boolean): CSSProperties {
  return {
    padding: "var(--space-1) var(--space-3)",
    cursor: disabled ? "default" : "pointer",
    color: disabled ? "var(--text-muted)" : "var(--text)",
    background: active ? "var(--surface-2)" : "transparent",
    outline: active ? "2px solid var(--accent)" : "none",
    outlineOffset: "-2px",
  };
}

const matchStyle: CSSProperties = {
  textDecoration: "underline",
  textDecorationColor: "var(--accent-ink)",
  textDecorationThickness: "2px",
};

const mutedLineStyle: CSSProperties = {
  margin: 0,
  padding: "var(--space-1) var(--space-3)",
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
};

const footerStyle: CSSProperties = {
  display: "flex",
  justifyContent: "space-between",
  gap: "var(--space-3)",
  flexWrap: "wrap",
  marginTop: "var(--space-1)",
  padding: "var(--space-1) var(--space-3) 0",
  borderTop: "1px solid var(--border)",
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
};

const lookupLineStyle: CSSProperties = {
  margin: 0,
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
};

/** The phone's Details button; its size and its place at the undo line's end are `detailsButton.css`'s. */
const detailsButtonStyle: CSSProperties = {
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  fontSize: tokens.typography.body.fontSize,
  fontWeight: 700,
  cursor: "pointer",
};

/** The check-in a phone confirmation offered Details for, and the channel-1 write that offered it. */
interface DetailsOffer {
  readonly checkInId: string;
  readonly callsign: string;
  readonly seq: number;
}

const decisionStyle: CSSProperties = {
  margin: 0,
  minHeight: "1lh",
  fontSize: tokens.typography.meta.fontSize,
};

/**
 * Matched characters underlined. The underline is presentation only: each
 * option is named whole by its `aria-label`, so the marks are hidden from AT.
 */
function underlined(label: string, indices: readonly number[]): ReactNode {
  if (indices.length === 0) {
    return label;
  }
  const marked = new Set(indices);
  return [...label].map((ch, i) =>
    marked.has(i) ? (
      <span key={i} aria-hidden="true" style={matchStyle}>
        {ch}
      </span>
    ) : (
      ch
    ),
  );
}

const AUTOFILL_UNAVAILABLE: CheckInAutofill = {
  name: null,
  location: null,
  outcome: "unavailable",
  source: null,
};

function checkInName(callsign: string, state: LookupState, answer: CheckInAutofill | null): string {
  switch (state) {
    case "pending":
      return `Check in ${callsign}, looking up`;
    case "found": {
      const who = [answer?.name, answer?.location].filter(Boolean).join(", ");
      const from = answer === null || answer.source === null ? "" : LOOKUP_SOURCE_PHRASES[answer.source];
      return `Check in ${callsign}, ${who}${from}`;
    }
    case "not-found":
      return `Check in ${callsign} (no callbook match)`;
    case "unavailable":
      return `Check in ${callsign} (lookup unavailable)`;
    case "idle":
      return `Check in ${callsign}`;
  }
}

/** What the console can ask of the bar from outside it. */
export interface MagicBarHandle {
  /**
   * Does what choosing `id` in the bar does, with `chosen` stages filled in,
   * and returns focus through `returnFocus` once the action runs or is
   * abandoned. Does nothing when the action is not offered to the viewer now.
   */
  startAction(id: ActionId, chosen?: readonly StageOption[], returnFocus?: () => void): void;
  /** The text a close would lose: the input's, then any typed Report and Relayed by. */
  unsentText(): string;
}

/** Props. */
export interface MagicBarProps {
  /** The handle the Session menu and the frequency pills start actions through. */
  readonly ref?: Ref<MagicBarHandle>;
  /** Net note… was chosen: open the dialog, and call `returnFocus` when it closes. */
  readonly onOpenNetNote?: (returnFocus: () => void) => void;
  /** Whether the bar holds unsent text, each time that changes. */
  readonly onHoldsText?: (holds: boolean) => void;
  readonly sessionId: string;
  /** The bound session store: pending rows, the stamp, the roster and the transport. */
  readonly store: StoreApi<SessionStore>;
  /** The net's mode token, shaping the Report field. */
  readonly mode?: string;
  /** Whether the viewer is the session's active NCS (Hand off NCS… is theirs alone). */
  readonly isActiveNcs?: boolean;
  /** The eligible hand-off targets the console already loaded. */
  readonly handoffTargets?: readonly HandoffTarget[];
  /** Moves focus to a station by its key (Go to): its roster row, or the strip for the working station. */
  readonly onGoTo?: (key: string) => void;
  /** Opens the detail modal for a row at one field (Correct a field…). */
  readonly onCorrectField?: (key: string, field: CorrectableField) => void;
  /** Injectable echo-timeout scheduler (fake-clock testable). */
  readonly scheduleTimeout?: ScheduleTimeout;
  /** Injectable client-event-id minter (defaults to `crypto.randomUUID`). */
  readonly mintClientEventId?: () => string;
  /** Injectable best-effort lookup (defaults to `lookupCheckInAutofill`). */
  readonly lookup?: (sessionId: string, callsign: string) => Promise<CheckInAutofill>;
  /** The pause before a lookup runs. */
  readonly lookupDelayMs?: number;
  /** Injectable registry calls. */
  readonly api?: ActionApi;
  /** Injectable grants read for Revoke role…. */
  readonly loadGrants?: (sessionId: string) => Promise<RoleGrant[]>;
  /**
   * The console's one decision status. Given, the bar reports into it and
   * renders no region of its own; absent, the bar keeps its own.
   */
  readonly decisionStatus?: DecisionStatus;
  /** The console's roll call; Set working… is offered only with it, and it reports its own result. */
  readonly setWorking?: (checkInId: string) => boolean;
  /** `Esc` at the bar's last step: hand focus to the strip toolbar. */
  readonly onEscapeToStrip?: () => void;
  /**
   * The roster's groups as the grid draws them, the working station left out,
   * so Move station… offers what the grid shows. Absent, the bar groups the fold.
   */
  readonly groups?: RosterView<DisplayRosterEntry>;
  /** The console's arrangement; Move station… is offered only with it, and it reports the move. */
  readonly moveStation?: (intent: MoveIntent) => void;
  /** The phone's Details button was pressed for a check-in this console logged. */
  readonly onDetails?: (checkInId: string) => void;
  /** Told around Close net…'s request. */
  readonly closeSignal?: OwnCloseSignal;
  /**
   * The console's hand-off targets may be stale: the bar is about to list its
   * actions, Hand off NCS… was chosen, or this bar's grant or revoke landed.
   */
  readonly onHandoffTargetsStale?: () => void;
  /** Another surface (the strip) is asking Close the net?, so Details stands aside. */
  readonly closeAskedElsewhere?: boolean;
}

/** The magic bar. */
export function MagicBar({
  sessionId,
  store,
  mode,
  isActiveNcs = false,
  handoffTargets = [],
  onGoTo = () => {},
  onCorrectField = () => {},
  scheduleTimeout = defaultScheduleTimeout,
  mintClientEventId = () => crypto.randomUUID(),
  lookup = defaultLookup,
  lookupDelayMs = LOOKUP_DELAY_MS,
  api = DEFAULT_ACTION_API,
  loadGrants = listRoles,
  decisionStatus,
  setWorking,
  onEscapeToStrip,
  groups,
  moveStation,
  ref,
  onOpenNetNote,
  onHoldsText,
  onDetails,
  closeSignal,
  onHandoffTargetsStale,
  closeAskedElsewhere = false,
}: MagicBarProps): ReactElement | null {
  const ids = useId();
  const inputId = `${ids}-input`;
  const listboxId = `${ids}-listbox`;
  const hintId = `${ids}-hint`;
  const roleNoteId = `${ids}-role`;

  const session = useStore(store, (state) => state.session);
  const viewerRole = useStore(store, (state) => state.meta?.viewerRole ?? null);
  const transport = useStore(store, (state) => state.connection);
  const pending = useStore(store, (state) => state.pending);
  const locks = useStore(store, (state) => state.locks);
  const viaStamp = useStore(store, (state) => state.viaStamp);

  const [text, setText] = useState("");
  const [chain, setChain] = useState<Chain | null>(null);
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);
  // Whether an arrow key chose an option. With nothing typed at the top level,
  // nothing is selected until one does, so `Enter` cannot run an unseen result.
  const [chosen, setChosen] = useState(false);
  const [report, setReport] = useState("");
  const [staying, setStaying] = useState<StayingStatus>(DEFAULT_STAYING);
  // `undefined` follows the stamp; `null` records no way in for this station.
  const [viaOverride, setViaOverride] = useState<ViaWire | null | undefined>(undefined);
  // Remounts the picker so its free-text draft clears with the selection.
  const [viaPickerGeneration, setViaPickerGeneration] = useState(0);
  // Never sticky: each relayed station was relayed by whoever heard it.
  const [relayedBy, setRelayedBy] = useState("");
  const [lookupAnswer, setLookupAnswer] = useState<LookupAnswer | null>(null);
  const ownStatus = useDecisionStatus();
  const status = decisionStatus ?? ownStatus;
  // A failure stands until the operator's next keystroke in the bar, a strip
  // decision or a later failure; a success confirmation never replaces it.
  // The functions are stable; `status` itself is a new object every render,
  // so effects depend on these, never on it.
  const reportFailure = status.reportFailure;
  const confirm = status.confirm;
  const [recentIds, setRecentIds] = useState<readonly ActionId[]>([]);
  const [grants, setGrants] = useState<readonly RoleGrant[] | null>(null);
  const [confirmingClose, setConfirmingClose] = useState(false);
  const [focused, setFocused] = useState(false);
  const [shortcutsEnabled] = useKeyboardShortcuts();
  const layoutMode = useBarLayoutMode();
  const phone = layoutMode === "stacked-card";
  // The latest offer, and the one the button held when it took focus: a later
  // check-in's echo must not rename a button under the operator's hand.
  const [detailsOffer, setDetailsOffer] = useState<DetailsOffer | null>(null);
  const [pinnedOffer, setPinnedOffer] = useState<DetailsOffer | null>(null);
  const [detailsFocused, setDetailsFocused] = useState(false);
  // Read by the echo listener, which runs outside React's render.
  const phoneRef = useRef(phone);
  phoneRef.current = phone;
  const viewerRoleRef = useRef(viewerRole);
  viewerRoleRef.current = viewerRole;

  const inputRef = useRef<HTMLInputElement>(null);
  const relayedByRef = useRef<HTMLInputElement>(null);
  // Set when a refused relay had no field to focus: the fields mount on the
  // render the refusal causes, and focus follows them there.
  const relayFocusOwedRef = useRef(false);
  // Mirrors read by async callbacks, which must see the bar as it is now.
  const textRef = useRef(text);
  const chainRef = useRef<Chain | null>(chain);
  textRef.current = text;
  chainRef.current = chain;
  // Echo timers by clientEventId, so unmount can roll their rows back too.
  const timersRef = useRef<Map<string, () => void>>(new Map());
  // Commits entered while the transport was not live, in `Enter` order.
  const heldRef = useRef<CommitEntry[]>([]);
  // Sent commits awaiting their echo, for the decision-status confirmation.
  const awaitingEchoRef = useRef<Map<string, string>>(new Map());
  // Commits whose POST answered 201: the server holds them, so a lost echo is not reported.
  const savedRef = useRef<Set<string>>(new Set());
  const actionInFlightRef = useRef(false);
  // Where focus goes back to when an action started from outside the bar runs
  // or is abandoned, and how many of its stages arrived already chosen.
  const originRef = useRef<(() => void) | null>(null);
  const prefilledRef = useRef(0);
  const formRef = useRef<HTMLFormElement>(null);
  const frozenRef = useRef<{ readonly signature: string; readonly options: readonly ListedOption[] } | null>(null);

  const lifecycle = session.lifecycle;
  const stalled = session.controlState === "stalled";
  const outOfSync = transport === "out-of-sync";
  const canCheckIn = canViewerDo(viewerRole, "log-check-in") && !stalled;
  const canSetReport = canViewerDo(viewerRole, "edit-staff-fields");
  const reportShape = reportShapeForMode(mode);
  const connections = session.connections;
  const viaInForce = viaOverride === undefined ? viaStamp : viaOverride;

  const stations = useMemo(
    () =>
      buildRoster(
        session.roster,
        pending,
        locks,
        null,
        Date.now(),
        session.workingCheckInId,
        session.connections,
      ),
    [session.roster, pending, locks, session.workingCheckInId, session.connections],
  );

  const shownGroups = useMemo((): RosterView<DisplayRosterEntry> => {
    if (groups !== undefined) {
      return groups;
    }
    const view = rosterView(stations, session.workingCheckInId, session.rosterOrderMode, session.lifecycle);
    return { waiting: view.waiting.filter((entry) => !entry.working), worked: view.worked };
  }, [groups, stations, session.workingCheckInId, session.rosterOrderMode, session.lifecycle]);

  const actions = useMemo(
    () =>
      offeredActions({
        viewerRole,
        isActiveNcs,
        stalled,
        rosterOrderMode: session.rosterOrderMode,
        hasTunableConnection: tunableConnections(session.connections).length > 0,
        hasHandoffTarget: handoffTargets.length > 0,
      }).filter(
        (action) =>
          (action.id !== "set-working" || setWorking !== undefined) &&
          (action.id !== "move-station" || moveStation !== undefined),
      ),
    [
      viewerRole,
      isActiveNcs,
      stalled,
      session.rosterOrderMode,
      session.connections,
      handoffTargets,
      setWorking,
      moveStation,
    ],
  );
  const offersGoTo = actions.some((action) => action.id === "go-to");
  const chainable = useMemo(
    () => actions.filter((action) => action.id !== "check-in" && action.id !== "go-to"),
    [actions],
  );

  const holdsText = text !== "";
  const onHoldsTextRef = useRef(onHoldsText);
  onHoldsTextRef.current = onHoldsText;
  useEffect(() => {
    onHoldsTextRef.current?.(holdsText);
  }, [holdsText]);

  // --- Lookup -------------------------------------------------------------
  const trimmed = text.trim();
  const lookupWanted = chain === null && canCheckIn && isCallsignShaped(trimmed);
  useEffect(() => {
    if (!lookupWanted) {
      return;
    }
    const looked = trimmed;
    return defaultScheduleTimeout(() => {
      // The default lookup never rejects; an injected one that does reads as
      // unavailable rather than leaving the option looking up for ever.
      void lookup(sessionId, looked)
        .catch((): CheckInAutofill => AUTOFILL_UNAVAILABLE)
        .then((answer) => {
          // An answer for text the bar no longer holds is someone else's station.
          if (textRef.current.trim() !== looked) {
            return;
          }
          setLookupAnswer({ text: looked, answer });
        });
    }, lookupDelayMs);
  }, [lookupWanted, trimmed, sessionId, lookup, lookupDelayMs]);

  const lookupState: LookupState = !lookupWanted
    ? "idle"
    : lookupAnswer !== null && lookupAnswer.text === trimmed
      ? lookupAnswer.answer.outcome
      : "pending";
  const currentAnswer =
    lookupAnswer !== null && lookupAnswer.text === trimmed ? lookupAnswer.answer : null;

  // --- Grants for Revoke role… ----------------------------------------------
  const needsGrants = chain !== null && chain.action.stages.includes("granted-operator");
  useEffect(() => {
    if (!needsGrants || grants !== null) {
      return;
    }
    let cancelled = false;
    loadGrants(sessionId)
      .then((loaded) => {
        if (!cancelled) {
          setGrants(loaded);
        }
      })
      .catch((error: unknown) => {
        if (!cancelled) {
          reportFailure(messageForProblem(error instanceof ProblemError ? error.problem : undefined));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [needsGrants, grants, loadGrants, sessionId, reportFailure]);

  // --- Options ------------------------------------------------------------
  const freshOptions = useMemo((): {
    readonly options: readonly ListedOption[];
    readonly more: number;
  } => {
    if (chain !== null) {
      const kind = chain.action.stages[chain.chosen.length];
      if (kind === undefined) {
        return { options: [], more: 0 };
      }
      const ranked = rankStage(
        text,
        stageOptions(
          kind,
          {
            stations,
            groups: shownGroups,
            chosen: chain.chosen.map((stage) => stage.value),
            connections,
            handoffTargets,
            grants: grants ?? [],
            viewerRole,
          },
          text,
        ),
      );
      return {
        options: ranked.results.map((result) => ({
          key: `stage-${result.option.id}`,
          group: "stage",
          kind: "stage",
          name: result.option.label,
          label: result.option.label,
          indices: result.indices,
          disabled: outOfSync && chain.action.write,
          stage: result.option,
        })),
        more: ranked.more,
      };
    }
    const ranking = rankTopLevel({
      text,
      canCheckIn,
      actions: chainable,
      stations: offersGoTo ? stations : [],
      recentActionIds: recentIds,
    });
    return {
      options: ranking.results.map((result): ListedOption => {
        switch (result.kind) {
          case "check-in":
            return {
              key: "check-in",
              group: "check-in",
              kind: "check-in",
              name: checkInName(result.callsign, lookupState, currentAnswer),
              label: checkInName(result.callsign, lookupState, currentAnswer),
              indices: [],
              disabled: outOfSync,
              result,
              lookupState,
            };
          case "go-to": {
            const stationState =
              selectDuplicateCheckIn(stations, result.callsign) === "worked" ? "worked" : "waiting";
            return {
              key: `go-to-${result.key}`,
              group: "go-to",
              kind: "go-to",
              name: `Go to ${result.callsign}, already checked in, ${stationState}`,
              label: `Go to ${result.callsign}`,
              indices: result.indices.map((i) => i + "Go to ".length),
              disabled: false,
              result,
              stationState,
            };
          }
          case "action": {
            const spec = chainable.find((action) => action.id === result.id);
            return {
              key: `action-${result.id}`,
              group: ranking.recent ? "recent" : "actions",
              kind: "action",
              name: result.label,
              label: result.label,
              indices: result.indices,
              disabled: outOfSync && (spec?.write ?? true),
              result,
            };
          }
        }
      }),
      more: ranking.more,
    };
  }, [
    chain,
    text,
    stations,
    shownGroups,
    connections,
    handoffTargets,
    grants,
    viewerRole,
    outOfSync,
    canCheckIn,
    chainable,
    offersGoTo,
    recentIds,
    lookupState,
    currentAnswer,
  ]);

  // Results never reorder under a selection the operator moved off the top: a
  // roster change merges in on the next keystroke, which changes the signature.
  const signature = `${chain?.action.id ?? ""}|${chain?.chosen.length ?? 0}|${text}`;
  let listed = freshOptions.options;
  if (activeIndex > 0 && frozenRef.current?.signature === signature) {
    // Order and membership stay frozen; each option's content (the lookup
    // state, a station's waiting/worked) still changes in place.
    const fresh = new Map(freshOptions.options.map((option) => [option.key, option]));
    listed = frozenRef.current.options.map((option) => fresh.get(option.key) ?? option);
  } else {
    frozenRef.current = { signature, options: listed };
  }
  const more = freshOptions.more;
  const safeIndex = Math.min(activeIndex, Math.max(0, listed.length - 1));
  // With nothing typed, a choice lasts only while the results are open: closed,
  // they announce no option, so `Enter` runs none.
  const awaitingChoice = chain === null && trimmed === "" && !(chosen && open);
  const selectedIndex = awaitingChoice ? -1 : safeIndex;
  const selected: ListedOption | undefined = listed[selectedIndex];
  const optionId = (index: number): string => `${ids}-option-${index}`;
  const checkInSelected = chain === null && selected?.kind === "check-in";
  const showResults =
    open && (listed.length > 0 || chain !== null || trimmed !== "");
  // Another console may have granted net control since the targets were read.
  const listsActions = showResults && chain === null;
  const onHandoffTargetsStaleRef = useRef(onHandoffTargetsStale);
  onHandoffTargetsStaleRef.current = onHandoffTargetsStale;
  useEffect(() => {
    if (listsActions) {
      onHandoffTargetsStaleRef.current?.();
    }
  }, [listsActions]);
  // The combobox's popup is the listbox alone; the no-match line and the
  // footer are not it, so `aria-expanded` and `aria-controls` follow the listbox.
  const popupOpen = showResults && listed.length > 0;
  const lookupLineVisible = !showResults && checkInSelected && lookupState !== "idle";
  const fieldsShown = checkInSelected && !phone;

  // The optional fields unmount when Check in stops ranking first (another
  // console's echo of the typed callsign puts Go to there). Focus inside one
  // would fall to <body>: it goes to the input, the text and values kept.
  // Read before the commit that removes them, as afterwards nothing says.
  const lineRef = useRef<HTMLDivElement>(null);
  const focusInFieldsRef = useRef(false);
  const active = document.activeElement;
  focusInFieldsRef.current =
    active !== null && active !== inputRef.current && (lineRef.current?.contains(active) ?? false);
  useLayoutEffect(() => {
    const now = document.activeElement;
    if (!fieldsShown && focusInFieldsRef.current && (now === null || now === document.body)) {
      inputRef.current?.focus();
    }
  });

  // Cleared on every render, met or not, so a debt the fields never arrived
  // for cannot pull focus out of the bar later.
  useLayoutEffect(() => {
    const owed = relayFocusOwedRef.current;
    relayFocusOwedRef.current = false;
    if (owed) {
      relayedByRef.current?.focus();
    }
  });

  const resetSelection = (): void => {
    setActiveIndex(0);
    setChosen(false);
  };

  // --- Commit -------------------------------------------------------------
  const rollBack = (entry: CommitEntry): void => {
    timersRef.current.get(entry.clientEventId)?.();
    timersRef.current.delete(entry.clientEventId);
    awaitingEchoRef.current.delete(entry.clientEventId);
    savedRef.current.delete(entry.clientEventId);
    store.getState().removePending(entry.clientEventId);
  };

  const addPendingFor = (entry: CommitEntry): void => {
    store
      .getState()
      .addPending(
        entry.clientEventId,
        entry.callsign,
        entry.signalReport ?? null,
        entry.staying,
        "staff",
        entry.via ?? null,
        entry.relayedBy?.toUpperCase() ?? null,
      );
  };

  const restore = (entry: CommitEntry): void => {
    setText(entry.callsign);
    setReport(entry.typed.report);
    setStaying(entry.staying);
    setViaOverride(entry.typed.viaOverride);
    setViaPickerGeneration((generation) => generation + 1);
    setRelayedBy(entry.typed.relayedBy);
    resetSelection();
  };

  const send = async (entry: CommitEntry): Promise<void> => {
    // The socket's snapshot reset while the commit was held cleared the pending map.
    if (!store.getState().pending.has(entry.clientEventId)) {
      addPendingFor(entry);
    }
    const cancel = scheduleTimeout(() => {
      store.getState().removePending(entry.clientEventId);
      timersRef.current.delete(entry.clientEventId);
      awaitingEchoRef.current.delete(entry.clientEventId);
      // A saved commit's row reaches the roster by the socket or the next seed.
      if (savedRef.current.delete(entry.clientEventId)) {
        return;
      }
      // The POST has not answered, so it may still land: this cannot say "not
      // checked in"; it says the row is unconfirmed and where to look.
      reportFailure(
        `${entry.callsign}: no confirmation from the server yet — check the roster before entering it again.`,
      );
    }, ECHO_TIMEOUT_MS);
    timersRef.current.set(entry.clientEventId, cancel);
    awaitingEchoRef.current.set(entry.clientEventId, entry.callsign);
    try {
      await addCheckIn(sessionId, {
        callsign: entry.callsign,
        clientEventId: entry.clientEventId,
        signalReport: entry.signalReport,
        staying: entry.staying,
        name: entry.name,
        location: entry.location,
        via: entry.via,
        relayedBy: entry.relayedBy,
      });
      // Only while the echo wait still runs: after it, there is nothing left to silence.
      if (timersRef.current.has(entry.clientEventId)) {
        savedRef.current.add(entry.clientEventId);
      }
    } catch (error: unknown) {
      // The echo already put the station on the roster and said so: a failure now, or the
      // callsign back in the bar, would send the operator to enter it a second time.
      if (store.getState().echoed.has(entry.clientEventId)) {
        return;
      }
      // A request that timed out is told like any refusal: rolled back, restored, said.
      rollBack(entry);
      reportFailure(
        `${entry.callsign} not checked in: ${messageForProblem(
          error instanceof ProblemError ? error.problem : undefined,
        )}`,
      );
      // Put the entry back only where it cannot overwrite anything typed since.
      if (textRef.current === "" && chainRef.current === null) {
        restore(entry);
      }
    }
  };
  const sendRef = useRef(send);
  sendRef.current = send;
  const confirmRef = useRef(confirm);
  confirmRef.current = confirm;

  const commitCheckIn = (): void => {
    const callsign = text.trim();
    // Nothing commits while the close-net question stands.
    if (confirmingClose || !canCheckIn || outOfSync || !isCallsignShaped(callsign)) {
      return;
    }
    const reportValue = report.trim();
    // The phone layout has no Relayed by field: a relay left over from a wider
    // window could be neither seen nor corrected there, so it is not part of
    // the check-in.
    const relayedByValue = phone ? "" : relayedBy.trim();
    // The server refuses the whole check-in for a relay it cannot read, so the
    // station waits here with everything typed rather than losing the relay.
    if (relayedByValue !== "" && !isPlausibleCallsign(relayedByValue)) {
      if (relayedByRef.current === null) {
        relayFocusOwedRef.current = true;
      } else {
        relayedByRef.current.focus();
      }
      reportFailure(`Relayed by "${relayedByValue}" is not a callsign. Correct it or clear it to check in.`);
      return;
    }
    // The preview is saved only when it answered for exactly this callsign.
    const preview =
      lookupAnswer !== null && lookupAnswer.text === callsign && lookupAnswer.answer.outcome === "found"
        ? lookupAnswer.answer
        : null;
    const entry: CommitEntry = {
      clientEventId: mintClientEventId(),
      callsign,
      signalReport: canSetReport && reportValue !== "" ? reportValue : undefined,
      staying,
      // `sendableVia` alone decides what may go on the wire: a refused `via`
      // fails the whole POST and loses the station.
      via: sendableVia(viaInForce, connections),
      relayedBy: relayedByValue === "" ? undefined : relayedByValue,
      name: preview?.name ?? undefined,
      location: preview?.location ?? undefined,
      typed: { report, viaOverride, relayedBy },
    };
    addPendingFor(entry);
    setText("");
    textRef.current = "";
    setReport("");
    setStaying(DEFAULT_STAYING);
    setViaOverride(undefined);
    setViaPickerGeneration((generation) => generation + 1);
    setRelayedBy("");
    resetSelection();
    setOpen(false);
    inputRef.current?.focus();
    if (store.getState().connection === "live" && heldRef.current.length === 0) {
      void send(entry);
    } else {
      heldRef.current.push(entry);
    }
  };

  // Held commits go out on the next live, in order; a session that stops being
  // live takes them with it.
  useEffect(
    () =>
      store.subscribe((state, previous) => {
        if (state.session.lifecycle !== "live" && heldRef.current.length > 0) {
          const dropped = heldRef.current;
          heldRef.current = [];
          for (const entry of dropped) {
            store.getState().removePending(entry.clientEventId);
          }
        }
        if (state.connection === "live" && previous.connection !== "live") {
          const flushing = heldRef.current;
          heldRef.current = [];
          for (const entry of flushing) {
            void sendRef.current(entry);
          }
        }
        for (const [clientEventId, callsign] of awaitingEchoRef.current) {
          if (state.echoed.has(clientEventId) && !previous.echoed.has(clientEventId)) {
            awaitingEchoRef.current.delete(clientEventId);
            // The echo is the confirmation the wait was for; left armed, it would report "no
            // confirmation" over this one.
            timersRef.current.get(clientEventId)?.();
            timersRef.current.delete(clientEventId);
            savedRef.current.delete(clientEventId);
            const confirmation = `${callsign} checked in, ${state.session.roster.length} on the roster.`;
            if (!phoneRef.current) {
              confirmRef.current(confirmation);
              continue;
            }
            // The phone bar takes no fields, so its confirmation offers them.
            const hint = canViewerDo(viewerRoleRef.current, "edit-check-in")
              ? "Details to set report and more."
              : "Details to set staying and more.";
            const seq = confirmRef.current(`${confirmation} ${hint}`);
            const checkInId = state.echoed.get(clientEventId);
            if (seq !== null && checkInId !== undefined) {
              setDetailsOffer({ checkInId, callsign, seq });
            }
          }
        }
      }),
    [store],
  );

  useEffect(() => {
    const timers = timersRef.current;
    const held = heldRef;
    return () => {
      for (const [clientEventId, cancel] of timers) {
        cancel();
        store.getState().removePending(clientEventId);
      }
      timers.clear();
      for (const entry of held.current) {
        store.getState().removePending(entry.clientEventId);
      }
      held.current = [];
    };
  }, [store]);

  // --- `/` and `n` ----------------------------------------------------------
  const barEnabled = lifecycle === "live";
  useEffect(() => {
    if (!shortcutsEnabled || !barEnabled) {
      return;
    }
    // The key this listener took, until its keyup: its auto-repeats land in the
    // bar it just focused, where the typing-target guard would let them type.
    let held: string | null = null;
    // The physical key, not the character: Shift pressed or released during
    // the hold changes `key` (`/` to `?`, `n` to `N`) and never `code`. A
    // keyboard that reports no code is matched by its character.
    const physicalKey = (event: KeyboardEvent): string =>
      event.code !== "" ? event.code : event.key.toLowerCase();
    const onKeyDown = (event: KeyboardEvent): void => {
      if (held !== null && event.repeat && physicalKey(event) === held) {
        event.preventDefault();
        return;
      }
      if (event.key !== "/" && event.key !== "n" && event.key !== "N") {
        return;
      }
      if (event.ctrlKey || event.altKey || event.metaKey) {
        return;
      }
      if (isTypingTarget(event.target) || isInsideDialog(event.target) || isInsideMenu(event.target)) {
        return;
      }
      if ((window.getSelection()?.toString() ?? "") !== "") {
        return;
      }
      event.preventDefault();
      held = physicalKey(event);
      inputRef.current?.focus();
    };
    const onKeyUp = (event: KeyboardEvent): void => {
      if (held !== null && physicalKey(event) === held) {
        held = null;
      }
    };
    // A keyup lost to another window would leave the key held for ever.
    const onWindowBlur = (): void => {
      held = null;
    };
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", onWindowBlur);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", onWindowBlur);
    };
  }, [shortcutsEnabled, barEnabled]);

  // --- Actions --------------------------------------------------------------
  const remember = (id: ActionId): void => {
    setRecentIds((current) => [id, ...current.filter((recent) => recent !== id)].slice(0, MAX_RECENT));
  };

  const resetChain = (): void => {
    setChain(null);
    prefilledRef.current = 0;
    setText("");
    resetSelection();
  };

  /** The kept origin, cleared: whoever takes it owns the one return. */
  const takeOrigin = (): (() => void) | null => {
    const origin = originRef.current;
    originRef.current = null;
    return origin;
  };

  /**
   * Hands focus back to where an outside-started action came from, unless the
   * operator has moved on meanwhile: only focus still in the bar (or dropped to
   * the body by an unmount) is the action's to return.
   */
  const returnFocusTo = (origin: (() => void) | null): boolean => {
    if (origin === null) {
      return false;
    }
    const active = document.activeElement;
    const stillHere = active === null || active === document.body || (formRef.current?.contains(active) ?? false);
    if (stillHere) {
      origin();
    }
    return true;
  };

  const returnToOrigin = (): boolean => returnFocusTo(takeOrigin());

  const run = async (action: ActionSpec, chosen: readonly StageValue[]): Promise<void> => {
    if (actionInFlightRef.current) {
      return;
    }
    actionInFlightRef.current = true;
    // Taken now, so an action started from outside while this one is in flight
    // cannot redirect its return.
    const origin = takeOrigin();
    try {
      const line = await runAction(action.id, chosen, {
        sessionId,
        store,
        api,
        onCorrectField,
        setWorking,
        moveStation,
      });
      if (line !== null) {
        status.set(line);
      }
      if (action.id === "grant-role" || action.id === "revoke-role") {
        onHandoffTargetsStale?.();
      }
    } catch (error: unknown) {
      if (action.id === "close-net") {
        closeSignal?.refused();
      }
      reportFailure(messageForProblem(error instanceof ProblemError ? error.problem : undefined));
    } finally {
      actionInFlightRef.current = false;
      // Refused or not, the grants may have moved under the bar: reload on the next Revoke role….
      if (action.id === "grant-role" || action.id === "revoke-role") {
        setGrants(null);
      }
      returnFocusTo(origin);
    }
  };

  const chooseStage = (current: Chain, option: StageOption): void => {
    // A move edits no field of the row, so another operator's lock does not stop it.
    const editsTheRow = current.action.write && current.action.id !== "move-station";
    if (editsTheRow && option.value.kind === "station" && option.value.entry.lockedBy !== null) {
      status.set(
        `${option.value.entry.lockedBy} is editing ${option.value.entry.callsign}. Try again in a moment.`,
      );
      return;
    }
    const chosen = [...current.chosen, option];
    if (chainComplete(current.action, chosen.map((stage) => stage.value))) {
      // One action at a time: the finished chain stays put until the previous
      // run settles, so the choice is never discarded unseen.
      if (actionInFlightRef.current) {
        return;
      }
      resetChain();
      setOpen(false);
      void run(
        current.action,
        chosen.map((stage) => stage.value),
      );
      return;
    }
    setChain({ action: current.action, chosen });
    setText("");
    resetSelection();
  };

  const startAction = (action: ActionSpec): void => {
    if (actionInFlightRef.current && action.stages.length === 0) {
      return;
    }
    remember(action.id);
    if (action.id === "hand-off") {
      onHandoffTargetsStale?.();
    }
    if (action.id === "net-note") {
      setText("");
      setOpen(false);
      onOpenNetNote?.(takeOrigin() ?? (() => inputRef.current?.focus()));
      return;
    }
    if (action.id === "close-net") {
      setText("");
      setOpen(false);
      setConfirmingClose(true);
      return;
    }
    if (action.stages.length === 0) {
      setText("");
      setOpen(false);
      void run(action, []);
      return;
    }
    setChain({ action, chosen: [] });
    prefilledRef.current = 0;
    setText("");
    resetSelection();
    setOpen(true);
  };

  // The Session menu and the pills start an action here: the bar's own path,
  // with focus moved into the bar while a stage is open.
  const startFromOutside = (id: ActionId, chosen: readonly StageOption[], returnFocus?: () => void): void => {
    const action = chainable.find((offered) => offered.id === id);
    // Refused the way the bar refuses it, and before an origin is kept that
    // a later run would hand focus back to.
    const values = chosen.map((stage) => stage.value);
    const runsAtOnce = action !== undefined && (action.stages.length === 0 || chainComplete(action, values));
    if (action === undefined || confirmingClose || (actionInFlightRef.current && runsAtOnce)) {
      return;
    }
    originRef.current = returnFocus ?? null;
    if (chosen.length > 0 && chainComplete(action, values)) {
      remember(action.id);
      setText("");
      setOpen(false);
      void run(
        action,
        chosen.map((stage) => stage.value),
      );
      return;
    }
    if (chosen.length > 0) {
      remember(action.id);
      setChain({ action, chosen });
      prefilledRef.current = chosen.length;
      setText("");
      resetSelection();
      setOpen(true);
    } else {
      startAction(action);
    }
    if (action.stages.length > 0) {
      inputRef.current?.focus();
    }
  };

  const runSelectedResult = (result: RankedResult): void => {
    switch (result.kind) {
      case "check-in":
        commitCheckIn();
        return;
      case "go-to": {
        // A pending row is ranked under its clientEventId, and its echo may have
        // swapped in the real row since: `echoed` names the checkInId it became.
        const { session: current, pending: waiting, echoed } = store.getState();
        const key = echoed.get(result.key) ?? result.key;
        // The row may have left between ranking and Enter: keep what was typed,
        // so the results re-rank (Check in is offered again), and say why.
        if (!current.roster.some((entry) => entry.checkInId === key) && !waiting.has(key)) {
          resetSelection();
          setOpen(true);
          status.set(goToMissLine(result.callsign));
          return;
        }
        setText("");
        resetSelection();
        setOpen(false);
        onGoTo(key);
        return;
      }
      case "action": {
        const spec = chainable.find((action) => action.id === result.id);
        if (spec !== undefined) {
          originRef.current = null;
          startAction(spec);
        }
        return;
      }
    }
  };

  const runSelected = (): void => {
    if (confirmingClose || selected === undefined || selected.disabled) {
      return;
    }
    if (chain !== null && selected.stage !== undefined) {
      chooseStage(chain, selected.stage);
      return;
    }
    if (selected.result !== undefined) {
      runSelectedResult(selected.result);
    }
  };

  const confirmClose = (): void => {
    setConfirmingClose(false);
    inputRef.current?.focus();
    const spec = chainable.find((action) => action.id === "close-net");
    if (spec !== undefined) {
      closeSignal?.requested();
      void run(spec, []);
    }
  };

  const cancelClose = (): void => {
    setConfirmingClose(false);
    if (!returnToOrigin()) {
      inputRef.current?.focus();
    }
  };

  // Esc closes the topmost thing first: the question, then the results, then
  // one chained stage, and at the last step hands focus to the strip.
  const stepBack = (): void => {
    if (confirmingClose) {
      cancelClose();
      return;
    }
    if (showResults) {
      // Closed results show no choice, so the next `Enter` takes the top option.
      resetSelection();
      setOpen(false);
      return;
    }
    if (chain !== null) {
      // Stages that arrived chosen are part of how the chain was asked for, so
      // stepping back past the first open stage abandons it whole.
      if (chain.chosen.length > prefilledRef.current) {
        setChain({ action: chain.action, chosen: chain.chosen.slice(0, -1) });
        setText("");
        resetSelection();
        return;
      }
      resetChain();
      returnToOrigin();
      return;
    }
    // The last step returns focus to the strip toolbar, keeping the typed text.
    onEscapeToStrip?.();
  };

  const onInputKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>): void => {
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        setChosen(true);
        if (!open || awaitingChoice) {
          setOpen(true);
          setActiveIndex(0);
        } else {
          setActiveIndex(Math.min(safeIndex + 1, Math.max(0, listed.length - 1)));
        }
        return;
      case "ArrowUp":
        event.preventDefault();
        setChosen(true);
        setActiveIndex(awaitingChoice ? 0 : Math.max(0, safeIndex - 1));
        return;
      case "Enter":
        event.preventDefault();
        // A held key's auto-repeat must not walk a chain: each run resets the
        // bar to Recent, where the same destructive action ranks first.
        if (!event.repeat) {
          runSelected();
        }
        return;
      case "Escape":
        event.preventDefault();
        stepBack();
        return;
      case "Tab":
        if (checkInSelected && !phone) {
          setOpen(false);
        }
        return;
      default:
        return;
    }
  };

  // Only the phone's Check in button submits (every Enter is handled on
  // keydown), and that button checks the typed callsign in whatever ranks first.
  const onSubmit = (event: FormEvent): void => {
    event.preventDefault();
    commitCheckIn();
  };

  // `Enter` in any optional field commits and `Esc` steps back, as they do in
  // the bar; a key the bar's input already handled bubbles here too. The Staying
  // and Way in radios are buttons, so only a button that is not a radio keeps
  // `Enter` as its click.
  const onFieldsKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>): void => {
    const plainButton =
      event.target instanceof HTMLButtonElement && event.target.getAttribute("role") !== "radio";
    if (event.key === "Enter" && !event.defaultPrevented && !plainButton) {
      event.preventDefault();
      commitCheckIn();
      return;
    }
    if (event.key === "Escape" && !event.defaultPrevented) {
      stepBack();
    }
  };

  useImperativeHandle(ref, () => ({
    startAction: (id, chosen = [], returnFocus) => startFromOutside(id, chosen, returnFocus),
    unsentText: () => {
      const typed = text.trim();
      // A chained action holds a choice, not a station; the fields belong to
      // the callsign being typed and are never worth saving on their own.
      if (chain !== null || typed === "") {
        return "";
      }
      // What a commit would have sent: the phone sends no relay, and only a
      // role that sets the Report sends one.
      return [typed, canSetReport ? report.trim() : "", phone ? "" : relayedBy.trim()]
        .filter((part) => part !== "")
        .join(" ");
    },
  }));

  // The offer lasts as long as the line that made it, or while the button has
  // focus; a station gone, a widened window, a paused net or one no longer live
  // ends it, and it stands aside while the bar asks whether to close the net.
  // A focused button keeps the offer it had; when that hold ends, by blur or by
  // its station leaving, the latest offer takes its place.
  const shownOffer = detailsFocused && pinnedOffer !== null ? pinnedOffer : detailsOffer;
  const offeredStationPresent =
    shownOffer !== null && session.roster.some((entry) => entry.checkInId === shownOffer.checkInId);
  const detailsAllowed =
    shownOffer !== null &&
    phone &&
    lifecycle === "live" &&
    session.controlState !== "stalled" &&
    offeredStationPresent;
  const detailsShown =
    detailsAllowed &&
    !confirmingClose &&
    !closeAskedElsewhere &&
    (status.seq === shownOffer.seq || detailsFocused);
  useEffect(() => {
    if (shownOffer !== null && !detailsAllowed) {
      if (shownOffer === pinnedOffer) {
        setPinnedOffer(null);
      } else {
        setDetailsOffer(null);
      }
      setDetailsFocused(false);
    }
  }, [shownOffer, pinnedOffer, detailsAllowed]);
  // A focused button removed takes focus to <body>; it goes back to the input.
  const detailsHadFocusRef = useRef(false);
  useLayoutEffect(() => {
    const hadFocus = detailsHadFocusRef.current;
    detailsHadFocusRef.current = detailsShown && detailsFocused;
    const now = document.activeElement;
    if (hadFocus && !detailsShown && (now === null || now === document.body)) {
      inputRef.current?.focus();
    }
  });

  if (lifecycle === "closed") {
    return null;
  }


  const roleName = viewerRole === null ? "" : ROLE_NAMES[viewerRole];
  const openStage = chain === null ? undefined : chain.action.stages[chain.chosen.length];
  const noGrants = openStage === "granted-operator" && grants !== null && grants.length === 0;
  const pausedCallsign = chain === null && stalled && isCallsignShaped(trimmed);

  // Consecutive options of one kind share a group, so DOM order is index order.
  const runs: { readonly group: ListedOption["group"]; readonly items: { readonly option: ListedOption; readonly index: number }[] }[] = [];
  listed.forEach((option, index) => {
    const last = runs.at(-1);
    if (last !== undefined && last.group === option.group) {
      last.items.push({ option, index });
    } else {
      runs.push({ group: option.group, items: [{ option, index }] });
    }
  });

  return (
    <form
      ref={formRef}
      aria-label="Check in or run an action"
      onSubmit={onSubmit}
      style={formStyle}
      data-layout-mode={layoutMode}
    >
      <div style={labelRowStyle}>
        <label htmlFor={inputId}>Check in or run an action</label>
        {shortcutsEnabled && (
          <kbd aria-hidden="true" style={keycapStyle}>
            /
          </kbd>
        )}
      </div>
      <span id={hintId} style={visuallyHiddenStyle}>
        Type a callsign to check in, or an action name
      </span>
      <span id={roleNoteId} style={visuallyHiddenStyle}>
        {`Actions shown for your role: ${roleName}`}
      </span>
      <div ref={lineRef} style={phone ? lineStyleStacked : lineStyle} onKeyDown={onFieldsKeyDown}>
        <div style={inputWrapStyle}>
          {chain !== null && (
            <>
              <span data-chain-chip style={chipStyle}>
                {chain.action.label.replace(/…$/, "")} ›
              </span>
              {chain.chosen.map((stage) => (
                <span key={stage.id} data-chain-chip style={chipStyle}>
                  {stage.label} ›
                </span>
              ))}
            </>
          )}
          <input
            ref={inputRef}
            id={inputId}
            type="text"
            role="combobox"
            aria-autocomplete="list"
            aria-expanded={popupOpen}
            aria-controls={popupOpen ? listboxId : undefined}
            aria-activedescendant={popupOpen && selected !== undefined ? optionId(selectedIndex) : undefined}
            aria-describedby={`${roleNoteId} ${hintId}`}
            autoComplete="off"
            autoCapitalize="characters"
            spellCheck={false}
            disabled={!barEnabled}
            value={text}
            onChange={(event) => {
              status.liftHold();
              setText(event.target.value);
              resetSelection();
              setOpen(true);
            }}
            onKeyDown={onInputKeyDown}
            onFocus={() => setFocused(true)}
            onBlur={(event) => {
              setFocused(false);
              setOpen(false);
              // Focus moving into the bar's own fields keeps the Check in that
              // shows them; leaving the bar forgets an arrowed-to choice.
              const staysInBar =
                event.relatedTarget instanceof Node && (formRef.current?.contains(event.relatedTarget) ?? false);
              if (!staysInBar) {
                resetSelection();
              }
            }}
            style={{
              ...controlInputStyle,
              flex: "1 1 auto",
              width: phone ? "100%" : undefined,
              fontFamily: tokens.typography.mono.fontFamily,
              fontWeight: 800,
              minHeight: phone ? "44px" : undefined,
              // The bar draws its own ring and halo, so the global
              // :focus-visible outline would only double it.
              outline: focused ? "2px solid var(--focus-ring)" : "none",
              boxShadow: focused
                ? "0 0 0 4px color-mix(in srgb, var(--accent) 22%, transparent)"
                : "none",
            }}
          />
        </div>
        {phone && (
          <button type="submit" style={phoneButtonStyle}>
            Check in
          </button>
        )}
        {/* Here in the DOM, so the next swipe after Check in reaches it; drawn
            at the undo line's end by detailsButton.css. Outside every live
            region, so channel 1's hint is not read twice. */}
        {detailsShown && shownOffer !== null && (
          <button
            // Keyed by station: a new offer is a new button, never this one renamed.
            key={shownOffer.checkInId}
            type="button"
            data-details-button
            className="details-button"
            aria-label={`Details for ${shownOffer.callsign}`}
            style={detailsButtonStyle}
            onFocus={() => {
              setPinnedOffer(shownOffer);
              setDetailsFocused(true);
            }}
            onBlur={() => {
              setPinnedOffer(null);
              setDetailsFocused(false);
            }}
            onClick={() => onDetails?.(shownOffer.checkInId)}
          >
            Details
          </button>
        )}
        {fieldsShown && (
          <>
            {canSetReport && (
              <label style={fieldStyle}>
                <span style={fieldLabelStyle}>{reportShape.label}</span>
                <input
                  type="text"
                  autoComplete="off"
                  // A signed dB report needs a minus the numeric keypad lacks.
                  inputMode={reportShape.format === "rs" || reportShape.format === "rst" ? "numeric" : undefined}
                  aria-label={reportShape.ariaHint}
                  placeholder={reportShape.placeholder}
                  value={report}
                  onChange={(event) => setReport(event.target.value)}
                  style={reportInputStyle}
                />
              </label>
            )}
            <div role="radiogroup" aria-label="Staying status" style={fieldStyle}>
              <span style={fieldLabelStyle} aria-hidden="true">
                Staying
              </span>
              <div style={toggleGroupStyle}>
                {(
                  [
                    ["staying-for-comments", "Staying"],
                    ["in-and-out", "In & out"],
                  ] as const
                ).map(([value, label]) => (
                  <button
                    key={value}
                    type="button"
                    role="radio"
                    aria-checked={staying === value}
                    tabIndex={staying === value ? 0 : -1}
                    onClick={() => setStaying(value)}
                    onKeyDown={(event) => {
                      if (["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key)) {
                        event.preventDefault();
                        const next: StayingStatus =
                          staying === "in-and-out" ? "staying-for-comments" : "in-and-out";
                        setStaying(next);
                        const sibling = event.currentTarget.parentElement?.querySelector<HTMLButtonElement>(
                          `[data-staying="${next}"]`,
                        );
                        sibling?.focus();
                      }
                    }}
                    data-staying={value}
                    style={segmentStyle(staying === value)}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>
            <ViaPicker
              key={viaPickerGeneration}
              label="Way in"
              unsetLabel="Not recorded"
              connections={connections}
              value={viaInForce}
              onChange={setViaOverride}
            />
            <label style={fieldStyle}>
              <span style={fieldLabelStyle}>Relayed by</span>
              <input
                ref={relayedByRef}
                type="text"
                autoComplete="off"
                autoCapitalize="characters"
                value={relayedBy}
                onChange={(event) => {
                  // A refused relay is corrected here, so this is the keystroke
                  // that stops the refusal standing.
                  status.liftHold();
                  setRelayedBy(event.target.value);
                }}
                style={relayedByInputStyle}
              />
            </label>
          </>
        )}
      </div>
      {lookupLineVisible && (
        <p data-lookup-line data-lookup-state={lookupState} style={lookupLineStyle}>
          {checkInName(trimmed, lookupState, currentAnswer)}
        </p>
      )}
      {showResults && (
        <div style={panelStyle} onMouseDown={(event) => event.preventDefault()}>
          {listed.length > 0 && (
            <div id={listboxId} role="listbox" aria-label="Results" style={listboxStyle}>
              {runs.map((run, runIndex) => {
                const headingId = `${ids}-group-${runIndex}`;
                return (
                  <div
                    key={`${run.group}-${runIndex}`}
                    role="group"
                    aria-labelledby={headingId}
                    data-group={run.group}
                  >
                    <div id={headingId} role="presentation" style={groupHeadingStyle}>
                      {chain === null ? GROUP_HEADINGS[run.group] : chain.action.label}
                    </div>
                    {run.items.map(({ option, index }) => (
                      <div
                        key={option.key}
                        id={optionId(index)}
                        role="option"
                        aria-selected={index === selectedIndex}
                        aria-disabled={option.disabled ? "true" : undefined}
                        aria-label={option.name}
                        data-result-kind={option.kind}
                        data-action-id={option.result?.kind === "action" ? option.result.id : undefined}
                        data-station-key={option.result?.kind === "go-to" ? option.result.key : undefined}
                        data-station-state={option.stationState}
                        data-lookup-state={option.lookupState}
                        onClick={() => {
                          setActiveIndex(index);
                          if (!option.disabled) {
                            if (chain !== null && option.stage !== undefined) {
                              chooseStage(chain, option.stage);
                            } else if (option.result !== undefined) {
                              runSelectedResult(option.result);
                            }
                          }
                        }}
                        style={optionStyle(index === selectedIndex, option.disabled)}
                      >
                        {underlined(option.label, option.indices)}
                      </div>
                    ))}
                  </div>
                );
              })}
            </div>
          )}
          {noGrants && (
            <p data-stage-empty="no-grants" style={mutedLineStyle}>
              No operator holds a granted role.
            </p>
          )}
          {!noGrants && listed.length === 0 && trimmed !== "" && (
            <p data-no-match={pausedCallsign ? "paused" : "no-match"} style={mutedLineStyle}>
              {pausedCallsign
                ? "Check-ins are paused while the net is paused."
                : chain === null
                  ? `No callsign or action matches '${trimmed}'`
                  : `Nothing matches '${trimmed}'`}
            </p>
          )}
          {more > 0 && (
            <p data-results-more data-count={more} style={mutedLineStyle}>
              {`${more} more match, keep typing`}
            </p>
          )}
          <div data-results-footer data-viewer-role={viewerRole ?? undefined} style={footerStyle}>
            <span>↑↓ choose · ↵ run · Esc back</span>
            <span>{`Actions shown for your role: ${roleName}`}</span>
          </div>
        </div>
      )}
      {confirmingClose && <CloseNetConfirm onConfirm={confirmClose} onCancel={cancelClose} />}
      {decisionStatus === undefined && (
        <p role="status" data-decision-status style={decisionStyle}>
          {status.text}
        </p>
      )}
    </form>
  );
}
