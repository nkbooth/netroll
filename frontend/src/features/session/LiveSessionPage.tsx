// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, ReactElement } from "react";
import { useLocation, useParams, useNavigate } from "react-router";
import { useStore } from "zustand";

import { messageForProblem } from "../../errors/problemMessages";
import {
  rfConnection,
  sessionWaysIn,
} from "../nets/connectionPresentation";
import { ProblemError } from "../auth/authApi";
import type { Problem } from "../auth/authApi";
import { useCurrentAccount } from "../auth/useCurrentAccount";
import { Breadcrumb } from "../../ui/components/Breadcrumb";
import { Panel } from "../../ui/components/Panel";
import { StatTile } from "../../ui/components/StatTile";
import { ResponsiveList } from "../../ui/layout/ResponsiveList";
import { formatDurationHm, formatElapsedHms } from "../../ui/util/humanizeTime";
import { ConnectionStatus } from "./ConnectionStatus";
import { ReplayingState } from "./ReplayingState";
import { RosterColumnHeads } from "./RosterColumnHeads";
import { RosterEntry } from "./RosterEntry";
import { RosterGrid } from "./RosterGrid";
import type { RosterGridHandle } from "./RosterGrid";
import type { NowWorkingStripHandle } from "./NowWorkingStrip";
import { rosterCounts } from "./rosterGrid";
import { CheckInDetailModal } from "./CheckInDetailModal";
import { StartNetControl } from "./StartNetControl";
import { MagicBar } from "./MagicBar";
import type { MagicBarHandle } from "./MagicBar";
import { NowWorkingStrip } from "./NowWorkingStrip";
import { useDecisionStatus } from "./decisionStatus";
import { useRollCall } from "./useRollCall";
import { connectionOption, offeredActions, stationOption, tunableConnections } from "./magicBarActions";
import type { ActionId, CorrectableField, HandoffTarget, ViewerContext } from "./magicBarActions";
import { KeycapLegend } from "./KeycapLegend";
import { NetNoteDialog } from "./NetNoteDialog";
import { SessionHeader } from "./SessionHeader";
import { SessionMenu } from "./SessionMenu";
import { sessionMenuItems } from "./sessionMenuItems";
import { ROLE_NAMES, canViewerDo } from "./capabilities";
import type { NetConnection } from "../nets/netsApi";
import { exportUrl, getSession, listRoles } from "./sessionApi";
import type { OwnCloseSignal } from "./CloseNetConfirm";
import {
  buildRoster,
  countDistinctStates,
  displayedConnection,
  rosterView,
} from "./sessionStore";
import type { Closer, ConnectionState, DisplayRosterEntry } from "./sessionStore";
import { useSessionStream } from "./useSessionStream";
import { useRosterDigest } from "./useRosterDigest";
import { useSessionAlerts } from "./useSessionAlerts";
import { LiveChannelRegion } from "./LiveChannelRegion";
import { PAUSED_LINE, useArrangement } from "./useArrangement";
import type { MoveIntent } from "./rosterArrangement";
import { permuted } from "./sessionReducer";
import { visuallyHiddenStyle } from "../../ui/a11y/visuallyHidden";
import { tokens } from "../../ui/tokens/tokens";

/**
 * The owner-facing live-session page (route `/net-sessions/:id`). It loads
 * the folded snapshot, opens the self-recovering live stream, and renders the
 * session header with its Session menu, the recovery banner, the strip, the
 * magic bar, the live roster, and Start Net before and after the run.
 * Signed-out visitors
 * self-gate to `/sign-in`; the server remains the real authority.
 */

const pageStyle: CSSProperties = {
  // The content measure the shell chrome shares (DESIGN.md § Layout).
  maxWidth: "1200px",
  margin: "0 auto",
  padding: "var(--space-6) var(--space-page-x)",
};

/** The pre-live and closed session-header band (design handoff `4a`): eyebrow,
 * title and meta on the left, status or exports right-aligned. The live console
 * draws `SessionHeader` instead. Sits flush against the panel frame on the
 * tonal header gradient; the panel clips it, so it needs no negative-margin
 * compensation. */
const sessionHeaderStyle: CSSProperties = {
  display: "flex",
  justifyContent: "space-between",
  gap: "var(--space-4)",
  flexWrap: "wrap",
  alignItems: "flex-start",
  padding: "var(--space-5) var(--space-row-x)",
  background: "var(--head-grad)",
  borderBottom: "1px solid var(--border)",
};

const eyebrowStyle: CSSProperties = {
  fontSize: tokens.typography.label.fontSize,
  fontWeight: 800,
  letterSpacing: "0.11em",
  color: "var(--accent-ink)",
};

const titleStyle: CSSProperties = {
  fontSize: tokens.typography.sessionTitle.fontSize,
  fontWeight: tokens.typography.sessionTitle.fontWeight,
  letterSpacing: tokens.typography.sessionTitle.letterSpacing,
  margin: "3px 0 0",
};

const freqStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-2)",
  marginTop: "var(--space-3)",
  color: "var(--freq-text)",
  background: "var(--freq-fill)",
  border: "1px solid var(--freq-border)",
  borderRadius: "var(--rounded-freq)",
  padding: "var(--space-2) var(--space-3)",
  fontSize: "14px",
};

const headerRightStyle: CSSProperties = { display: "flex", flexDirection: "column", alignItems: "flex-end" };

const statPairStyle: CSSProperties = {
  display: "flex",
  gap: "var(--space-4)",
  marginTop: "var(--space-3)",
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
  flexWrap: "wrap",
};

/** The "Net closed · logged" eyebrow (design handoff `4a`) — the `--staying`
 * green replaces the live eyebrow's accent-ink, with a checkmark icon so the
 * closed state is never color alone. */
const closedEyebrowStyle: CSSProperties = {
  ...eyebrowStyle,
  color: "var(--staying)",
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-1)",
};

/** The closed summary's who-and-when and "Not saved" lines, under the heading. */
const closedLineStyle: CSSProperties = {
  fontSize: tokens.typography.meta.fontSize,
  margin: "var(--space-1) 0 0",
};

const closedMetaStyle: CSSProperties = {
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
  marginTop: "var(--space-2)",
};

/** The post-net export header buttons (design handoff `4a`) — promoted from
 * plain download links to icon buttons in the header's top-right, one filled
 * (CSV) and one outlined (ADIF), matching the mock. */
const exportButtonBaseStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-1)",
  padding: "var(--space-2) var(--space-3)",
  borderRadius: "var(--rounded-md)",
  fontSize: tokens.typography.meta.fontSize,
  fontWeight: 700,
  textDecoration: "none",
};

const exportButtonPrimaryStyle: CSSProperties = {
  ...exportButtonBaseStyle,
  background: "var(--accent-deep)",
  color: "var(--on-accent)",
  border: "none",
};

const exportButtonSecondaryStyle: CSSProperties = {
  ...exportButtonBaseStyle,
  background: "transparent",
  color: "var(--text)",
  border: "1px solid var(--border)",
};

/** The post-net summary's stat-tile row (design handoff `4a`): Check-ins /
 * Traffic passed / Duration / States-provinces, reusing the shared `StatTile`
 * primitive verbatim. */
const statTileRowStyle: CSSProperties = {
  display: "flex",
  gap: "var(--space-3)",
  marginTop: "var(--space-4)",
  flexWrap: "wrap",
};

/** A download-cloud glyph for the CSV/ADIF export buttons. */
function ExportIcon(): ReactElement {
  return (
    <svg
      width="15"
      height="15"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.2"
      aria-hidden="true"
    >
      <path d="M12 3v12M8 11l4 4 4-4M5 21h14" />
    </svg>
  );
}

/** The checkmark icon carrying the closed-eyebrow's `--staying` green
 * treatment (color + icon + label, never color alone). */
function ClosedCheckIcon(): ReactElement {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.6"
      aria-hidden="true"
    >
      <path d="M20 6 9 17l-5-5" />
    </svg>
  );
}

const listStyle: CSSProperties = { listStyle: "none", padding: 0, margin: 0 };

/** Where focus lands when the net closes under the console. */
const CLOSED_HEADING_ID = "closed-summary-heading";

/** What a close this console did not ask for cost it, read before the console unmounted. */
interface LostAtClose {
  /** The bar's unsent text, or `null` when it held none. */
  readonly bar: string | null;
  /** Whether the net note dialog held a draft. */
  readonly note: boolean;
}

/** `21:04Z`: the close in UTC, the way the log's operators read time. */
function utcClock(iso: string): string {
  return `${new Date(iso).toISOString().slice(11, 16)}Z`;
}

/** The who-and-when line's words for each closer. */
function closerLine(closer: Closer, closedAt: string): string {
  const at = utcClock(closedAt);
  switch (closer.kind) {
    case "operator":
      return `Closed by ${closer.callsign} at ${at}`;
    case "automatic":
      return `Closed automatically at ${at}`;
    case "unknown":
      return `Closed at ${at}`;
  }
}

// What a move says when net control could arrange but the console cannot now.
function arrangeRefusalLine(stalled: boolean, transport: ConnectionState): string {
  if (stalled) {
    return PAUSED_LINE;
  }
  return transport === "out-of-sync"
    ? "Out of sync — the roster can't be arranged until the console resyncs."
    : "Catching up — the roster can't be arranged right now.";
}

/** The breadcrumb line: the trail, and the console's keys legend right-aligned. */
const breadcrumbLineStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  justifyContent: "space-between",
  gap: "var(--space-3)",
  flexWrap: "wrap",
};

const errorStyle: CSSProperties = { color: "var(--sync-text)" };

/** The console panel: the header band and the strip run flush to its edges,
 * while everything below them (the bar, the roster, modals) sits in this padded
 * body. */
const panelStyle: CSSProperties = { margin: "var(--space-4) 0" };

const panelBodyStyle: CSSProperties = {
  padding: "var(--space-4) var(--space-row-x)",
};

/**
 * The live-session page component. A thin param-reading shell over
 * `LiveSessionPageForSession`, keyed on the route's `id`: react-router reuses
 * the SAME element across a param-only navigation (e.g. Start Net's re-run
 * creates a new session and navigates to its id on this same route), so a
 * `key` change is what forces React to fully remount — and therefore fully
 * reset — the inner component's store/phase/stream instead of carrying stale
 * state from the previous session into the new one.
 */
export function LiveSessionPage(): ReactElement {
  const { id } = useParams();
  return <LiveSessionPageForSession key={id ?? ""} sessionId={id ?? ""} />;
}

interface LiveSessionPageForSessionProps {
  readonly sessionId: string;
}

/** The actual page body, mounted fresh per `sessionId` by its `key`ed parent. */
function LiveSessionPageForSession({
  sessionId,
}: LiveSessionPageForSessionProps): ReactElement {
  const navigate = useNavigate();
  const location = useLocation();
  const { store, phase, resync } = useSessionStream(sessionId);

  // The PURE transport state (catching-up/live/out-of-sync) from the socket
  // controller; net-paused is DERIVED, never stored here.
  const transport = useStore(store, (s) => s.connection);
  const session = useStore(store, (s) => s.session);
  const meta = useStore(store, (s) => s.meta);
  const pending = useStore(store, (s) => s.pending);
  const locks = useStore(store, (s) => s.locks);
  const nextCheckInId = useStore(store, (s) => s.next.checkInId);
  const echoed = useStore(store, (s) => s.echoed);
  const viaStamp = useStore(store, (s) => s.viaStamp);
  // Channel 1 and the roll call belong to the console, not to one control:
  // the strip, the bar and `w` all report into the one and act through the other.
  const decisionStatus = useDecisionStatus();
  const rollCall = useRollCall({ sessionId, store, status: decisionStatus });
  // Surface the stalled control-status as net-paused for render.
  const connection = displayedConnection(transport, session.controlState);
  const stalled = session.controlState === "stalled";
  // The viewer's own role gates which affordances RENDER: the bar and the
  // Session menu list only what the role can run. UX ONLY: every mutation is
  // still server-enforced; this only avoids offering what would just 403.
  const viewerRole = meta?.viewerRole ?? null;
  // Roster WRITE affordances are additionally gated on NOT stalled — the
  // roster is frozen while the net is paused (UX only; the server refuses
  // every such write with 409 session-paused regardless).
  const canSetWorked = canViewerDo(viewerRole, "set-worked-station") && !stalled;
  const canEditCheckIn = canViewerDo(viewerRole, "edit-check-in") && !stalled;
  const canRunSession = canViewerDo(viewerRole, "run-session");
  // Handles, chords and Move station… in one place, so the grid, the bar and the
  // menu agree; a transport that is not live cannot carry the order token.
  const mayArrange = canViewerDo(viewerRole, "reorder-roster") && session.lifecycle === "live";
  const canArrange = mayArrange && !stalled && transport === "live";
  const arrangeRefusal = mayArrange && !canArrange ? arrangeRefusalLine(stalled, transport) : null;
  const arrangement = useArrangement({
    sessionId,
    store,
    status: decisionStatus,
    canArrange,
    refusal: arrangeRefusal,
  });
  // CSV/ADIF export is an NCS/owner (NetControl-floor) act. The
  // UI only surfaces the download links once the session is CLOSED (the post-net
  // use case); the server enforces the capability regardless of lifecycle.
  const canExport = canViewerDo(viewerRole, "export-session");
  // Only the CURRENT
  // active NCS may voluntarily hand off — compare the viewer's own account id
  // (never a client-asserted role) against the folded `activeNcsAccountId`.
  const { account } = useCurrentAccount();
  // A Relay opens the limited sheet on a check-in it logged, paused excepted as
  // for a Logger. An unknown account logged nothing, a row with no logger included.
  const ownId = account?.id ?? null;
  const canOpenRow = useCallback(
    (entry: DisplayRosterEntry): boolean =>
      canEditCheckIn ||
      (canViewerDo(viewerRole, "log-check-in") &&
        !stalled &&
        ownId !== null &&
        // A self check-in carries its station's own id, but the server counts
        // only a staff entry as one the Relay logged.
        entry.source === "staff" &&
        entry.addedBy === ownId),
    [canEditCheckIn, viewerRole, stalled, ownId],
  );
  const isActiveNcs =
    account !== null && session.activeNcsAccountId === account.id;
  // The check-in currently open in the detail modal, or null. Its
  // id is passed to buildRoster so THIS operator's own edit row is not flagged
  // "locked by another".
  const [editingKey, setEditingKey] = useState<string | null>(null);
  // The field the detail modal opens at when the magic bar's Correct a field…
  // opened it; `undefined` opens at the first field, as the grid's Enter does.
  const [editingField, setEditingField] = useState<CorrectableField | undefined>(undefined);
  // Where the modal was opened from, so closing it hands focus back there.
  const modalOriginRef = useRef<"grid" | "bar" | "details">("grid");
  const gridRef = useRef<RosterGridHandle>(null);
  const stripRef = useRef<NowWorkingStripHandle>(null);
  const barRef = useRef<MagicBarHandle>(null);
  // Open while the net note dialog is up: where focus goes when it closes.
  const [netNoteReturn, setNetNoteReturn] = useState<(() => void) | null>(null);
  // Set from the bar's and the strip's close until the server refuses it: a
  // close this console asked for costs it nothing it did not choose to lose.
  // The account is not the test, as one operator may run two consoles.
  const ownCloseRef = useRef(false);
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  // The event carries no closer; the summary does. A failed read leaves the
  // line naming only the time, which is still true.
  const rereadCloser = useCallback((): void => {
    void getSession(sessionId)
      .then((summary) => {
        if (mountedRef.current && summary !== null) {
          store.getState().seedFromSnapshot(summary);
        }
      })
      .catch(() => undefined);
  }, [store, sessionId]);
  const closeSignal = useMemo<OwnCloseSignal>(
    () => ({
      requested: () => {
        ownCloseRef.current = true;
      },
      refused: () => {
        ownCloseRef.current = false;
        // Another console's close may have landed while this one's request was
        // out: the listener took it for this console's own and read no closer.
        const state = store.getState();
        if (state.session.lifecycle === "closed" && state.meta?.closer.kind === "unknown") {
          rereadCloser();
        }
      },
    }),
    [store, rereadCloser],
  );
  const noteDraftRef = useRef(false);
  const [lostAtClose, setLostAtClose] = useState<LostAtClose | null>(null);
  // The store's listener runs inside the write that closes the session, before
  // React unmounts the console, so the bar and the note can still be read.
  useEffect(() => {
    const unsubscribe = store.subscribe((state, previous) => {
      if (previous.session.lifecycle !== "live" || state.session.lifecycle !== "closed" || ownCloseRef.current) {
        return;
      }
      const bar = barRef.current?.unsentText() ?? "";
      setLostAtClose({ bar: bar === "" ? null : bar, note: noteDraftRef.current });
      if (state.meta?.closer.kind === "unknown") {
        rereadCloser();
      }
    });
    return unsubscribe;
  }, [store, rereadCloser]);
  // The digest waits while the operator has text in the bar.
  const [barHoldsText, setBarHoldsText] = useState(false);
  const rosterDigest = useRosterDigest({
    store,
    accountId: account?.id ?? null,
    viewerRole,
    barHoldsText,
  });
  // Channels 4 and 3: never paused by the bar, never governed by the setting.
  const alerts = useSessionAlerts({ store, accountId: account?.id ?? null, viewerRole });
  const stripHostRef = useRef<HTMLDivElement>(null);
  const barHostRef = useRef<HTMLDivElement>(null);
  // The phone dock's height: the roster pads beneath it so no row hides there.
  const [dockHeight, setDockHeight] = useState(0);
  // The strip's Close the net? is up: the bar's Details stands aside for it.
  const [stripAsksClose, setStripAsksClose] = useState(false);
  // The eligible NetControl-tier handoff targets: explicit session-scoped
  // grants at NetControl rank or
  // above, excluding the caller. Sourced from `listRoles` — the SAME
  // NetControl-floor read `ManageRoles` already uses (`RunSession` shares its
  // rank), so it works for a granted-NetControl active NCS too, not only a
  // definition owner. A co-owner who was never explicitly granted a session
  // role (owners resolve implicitly, not via the grants table) will not appear
  // here — a known, documented limitation.
  //
  // Nothing on the stream announces a grant, so the targets are read again
  // whenever they are about to matter: the Session menu opens, the bar lists
  // its actions, Hand off NCS… is chosen, or this console's own grant or revoke
  // lands. Only the latest read is kept, and it settles any earlier read's alert.
  const [handoffTargets, setHandoffTargets] = useState<HandoffTarget[]>([]);
  const [handoffTargetsProblem, setHandoffTargetsProblem] = useState<
    Problem | undefined | null
  >(null);
  const handoffReadRef = useRef(0);
  const refreshHandoffTargets = useCallback((): void => {
    handoffReadRef.current += 1;
    const reading = handoffReadRef.current;
    if (!isActiveNcs || !canRunSession || stalled || account === null) {
      setHandoffTargets([]);
      setHandoffTargetsProblem(null);
      return;
    }
    void listRoles(sessionId)
      .then((grants) => {
        if (handoffReadRef.current !== reading || !mountedRef.current) {
          return;
        }
        const eligible = grants
          .filter(
            (grant) =>
              grant.accountId !== account.id && canViewerDo(grant.role, "run-session"),
          )
          .map((grant) => ({
            accountId: grant.accountId,
            callsign: grant.callsign ?? grant.accountId,
          }));
        setHandoffTargets(eligible);
        setHandoffTargetsProblem(null);
      })
      .catch((error: unknown) => {
        if (handoffReadRef.current === reading && mountedRef.current) {
          setHandoffTargetsProblem(error instanceof ProblemError ? error.problem : undefined);
        }
      });
  }, [isActiveNcs, canRunSession, stalled, account, sessionId]);
  useEffect(() => {
    refreshHandoffTargets();
    return () => {
      // A read still in flight answers for conditions that no longer hold.
      handoffReadRef.current += 1;
    };
  }, [refreshHandoffTargets]);
  // A periodic tick so a `locks` entry that outlives its own `expiresAt`
  // (a known staleness gap: a lost release frame after a
  // broadcast-channel lag, or a resumed WS connection that never re-syncs
  // lock state) self-clears within a bounded window rather than needing an
  // unrelated roster/pending/locks change to re-render (see `isLockExpired`
  // in sessionStore.ts).
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now()), 5_000);
    return () => window.clearInterval(id);
  }, []);
  // Memoize on the stable roster/pending/locks refs — a selector returning a
  // fresh array would loop useSyncExternalStore.
  // Moves not yet confirmed are drawn over the fold, so each step shows at once.
  const shownSessionRoster = useMemo(
    () => (arrangement.shownOrder === null ? session.roster : permuted(session.roster, arrangement.shownOrder)),
    [session.roster, arrangement.shownOrder],
  );
  const roster = useMemo(
    () =>
      buildRoster(
        shownSessionRoster,
        pending,
        locks,
        editingKey,
        now,
        session.workingCheckInId,
        // A row's `via` LABEL is resolved against the session's own
        // connections, here, so a mid-net frequency move re-labels every row
        // that came in on it. The parameter is REQUIRED — it had a `[]` default
        // and this comment used to say omitting it "renders no way in at all",
        // which was wrong in the dangerous direction: an empty set resolves
        // every recorded `via` to UNRESOLVABLE_VIA_LABEL, so every row would
        // have claimed the net had LOST the way it came in on.
        session.connections,
      ),
    [
      shownSessionRoster,
      pending,
      locks,
      editingKey,
      now,
      session.workingCheckInId,
      session.connections,
    ],
  );
  // The owner snapshot and its deltas carry the BASE order; the worked-sink
  // view is applied here, by the same function the parity corpus holds equal to
  // the server's, so the console and the public page group the same rows.
  //
  // Gated on `isLive` inside `rosterView`, matching the toggle's own gate below:
  // a closed session keeps the mode it was run under (the log records what was
  // in force) but offers no way to expand the group, so grouping there would
  // hide the whole roster on the page that exists to display it.
  const isLive = session.lifecycle === "live";
  const { waiting: waitingRows, worked: workedRows } = rosterView(
    roster,
    session.workingCheckInId,
    session.rosterOrderMode,
    session.lifecycle,
  );
  // The working station is in the strip, so its row leaves the roster. Filtered
  // after `rosterView`, which stays the server's twin (it keeps the cursor's
  // row waiting) and keeps the row's place for the focus rule below.
  const unworkedRows = isLive
    ? waitingRows.filter((entry) => entry.key !== session.workingCheckInId)
    : waitingRows;
  const rowOrder = [...waitingRows, ...workedRows].map((entry) => entry.key);

  const editingEntry: DisplayRosterEntry | null =
    editingKey === null ? null : (roster.find((r) => r.key === editingKey) ?? null);
  const modalShown = isLive && editingEntry !== null;

  // The bar's input, or the grid's current cell when there is no bar to take focus.
  const focusBar = (): void => {
    const input = barHostRef.current?.querySelector<HTMLInputElement>("[role='combobox']");
    if (input !== null && input !== undefined && !input.disabled) {
      input.focus();
      return;
    }
    // An empty grid hands focus back here (`onEmpty`), so with no bar and no
    // row there is nowhere left to go, and the hand-off must stop.
    if (unworkedRows.length + workedRows.length > 0) {
      gridRef.current?.focusCurrent();
    }
  };
  const focusBarRef = useRef(focusBar);
  focusBarRef.current = focusBar;

  // The modal returns focus where it was opened from: the grid's current cell
  // (beside it if that row left meanwhile), the phone's Details button while it
  // stands, or the bar. Closing by save, Esc, cancel or the row vanishing under
  // it all land here; the net closing stands this down, as the closed summary's
  // heading takes focus and nothing this names is left.
  const modalWasShownRef = useRef(false);
  useLayoutEffect(() => {
    const wasShown = modalWasShownRef.current;
    modalWasShownRef.current = modalShown;
    if (!wasShown || modalShown || !isLive) {
      return;
    }
    if (modalOriginRef.current === "grid") {
      gridRef.current?.focusCurrent();
      return;
    }
    const details =
      modalOriginRef.current === "details"
        ? barHostRef.current?.querySelector<HTMLElement>("[data-details-button]")
        : null;
    if (details !== null && details !== undefined) {
      details.focus();
    } else {
      focusBarRef.current();
    }
  }, [modalShown, isLive]);

  // Only the move from live to closed moves focus, after the console has
  // unmounted: a closed session loaded as closed, or rendered again, keeps it.
  const closedHeadingRef = useRef<HTMLHeadingElement>(null);
  const lifecycleRef = useRef(session.lifecycle);
  useLayoutEffect(() => {
    const was = lifecycleRef.current;
    lifecycleRef.current = session.lifecycle;
    if (was === "live" && session.lifecycle === "closed") {
      closedHeadingRef.current?.focus();
    }
  }, [session.lifecycle]);

  useEffect(() => {
    document.documentElement.style.scrollPaddingBottom = dockHeight > 0 ? `${dockHeight}px` : "";
    return () => {
      document.documentElement.style.scrollPaddingBottom = "";
    };
  }, [dockHeight]);

  useEffect(() => {
    if (phase.status === "signed-out") {
      // Carry `returnTo` so the sign-in flow returns the operator to this live
      // page after authenticating — the gate-and-return pattern the participant
      // self-check-in flow relies on, wired on the live pages too.
      void navigate("/sign-in", {
        replace: true,
        state: { returnTo: location.pathname },
      });
    }
  }, [phase.status, navigate, location.pathname]);

  // An open aria-modal dialog hides the page from a screen reader, so its own
  // copy takes the alert and the page's writes nothing meanwhile.
  const dialogOpen = modalShown || (isLive && netNoteReturn !== null);
  // The first two children of every phase's <main>, so React keeps the same
  // nodes from loading to ready: a region mounted with its message is not heard.
  const alertRegion = <LiveChannelRegion channel={4} line={alerts.alert} active={!dialogOpen} />;
  const connectionRegion = <LiveChannelRegion channel={3} line={alerts.connection} />;

  if (phase.status === "loading" || phase.status === "signed-out") {
    // Loading the snapshot or redirecting a signed-out visitor: render the
    // shell rather than flash partial content.
    return (
      <main style={pageStyle}>
        {alertRegion}
        {connectionRegion}
      </main>
    );
  }

  if (phase.status === "error") {
    return (
      <main style={pageStyle}>
        {alertRegion}
        {connectionRegion}
        <p role="alert" style={errorStyle}>
          {messageForProblem(phase.problem)}
        </p>
      </main>
    );
  }

  const isClosed = session.lifecycle === "closed";
  const closer: Closer = meta?.closer ?? { kind: "unknown" };
  const definitionTitle = meta?.definition.title ?? "Live session";
  // Band/mode moved off the snapshot's top level and into its
  // connection set, so the ONE presenter that already renders a connection set
  // answers here too rather than a second, parallel formatter growing beside it.
  const wayIn = sessionWaysIn(session.connections);
  const rfWay = rfConnection(session.connections);
  const netMode = rfWay?.mode ?? undefined;
  const bandCategoryLabel =
    meta === null
      ? "Nets"
      : `${rfWay?.band ?? "Internet"} · ${meta.definition.netCategory}`;
  // The post-net summary's derived values (design handoff `4a`). The NCS is the
  // callsign the start or the last hand-off stored, folded like the rest; a roster
  // row it logged is a station, not net control, so nothing comes from the roster.
  const ncsCallsign = session.activeNcsCallsign ?? undefined;
  const trafficPassed = roster.reduce((sum, r) => sum + (r.traffic ?? 0), 0);
  const statesCount = countDistinctStates(roster.map((r) => r.location));
  // The folded SessionState carries `startedAt`/`closedAt` but not a
  // pre-computed duration (that field lives only on the wire summary body,
  // never folded) — derive the post-net summary's Duration stat directly.
  const durationSeconds =
    session.startedAt !== null && session.closedAt !== null
      ? Math.max(
          0,
          Math.round(
            (new Date(session.closedAt).getTime() - new Date(session.startedAt).getTime()) / 1000,
          ),
        )
      : 0;

  // The live console draws the grid; this list is the roster before the net
  // starts and the closed summary. The summary is a frozen historical record,
  // so it opts into the badge/report/precedence cells and an absolute
  // "Checked" time instead of the live relative "Heard" phrase (design
  // handoff `4a`). Staying is passed WHEREVER report and precedence are: the
  // closed summary hiding a field every other roster shows would leave
  // "uniform" failing on the surface nobody demoes.
  const renderListRow = (entry: DisplayRosterEntry): ReactElement => (
    <RosterEntry
      key={entry.key}
      entry={entry}
      showSourceBadge={isClosed}
      showReport={isClosed}
      showPrecedence={isClosed}
      showStaying={isClosed}
      heardAbsolute={isClosed}
    />
  );

  // Go to lands on the station's row, expanding the worked group to reach it.
  // The working station has no row: it lands on the strip, never a neighbour
  // that the next `Enter` or `w` would act on. The store is read at `Enter`,
  // not at the render that ranked the result.
  const goToRow = (key: string): void => {
    if (store.getState().session.workingCheckInId === key) {
      stripRef.current?.takeFocus();
      return;
    }
    gridRef.current?.focusRow(key);
  };

  const counts = rosterCounts(roster);

  // The registry decides what the bar, the menu and the pills offer, so the
  // three never disagree about the viewer.
  const viewer: ViewerContext = {
    viewerRole,
    isActiveNcs,
    stalled,
    rosterOrderMode: session.rosterOrderMode,
    hasTunableConnection: tunableConnections(session.connections).length > 0,
    hasHandoffTarget: handoffTargets.length > 0,
  };
  const canRetune = offeredActions(viewer).some((action) => action.id === "change-frequency");
  const startFromMenu = (id: ActionId, returnFocus: () => void): void => {
    barRef.current?.startAction(id, [], returnFocus);
  };
  const retune = (target: NetConnection, returnFocus: () => void): void => {
    barRef.current?.startAction("change-frequency", [connectionOption(target)], returnFocus);
  };
  const openMove = (entry: DisplayRosterEntry, returnFocus: () => void): void => {
    barRef.current?.startAction("move-station", [stationOption(entry)], returnFocus);
  };
  const moveFromBar = (intent: MoveIntent): void => {
    if (arrangeRefusal !== null) {
      decisionStatus.set(arrangeRefusal);
      return;
    }
    arrangement.move(intent, "settle");
  };
  const closeNetNote = (): void => {
    const back = netNoteReturn;
    setNetNoteReturn(null);
    back?.();
  };
  const hasConsole = isLive && canViewerDo(viewerRole, "log-check-in");

  // `Esc` at the bar's last step: the strip toolbar's roving item.
  const focusStripToolbar = (): void => {
    stripHostRef.current?.querySelector<HTMLElement>("[data-strip-toolbar] [tabindex='0']")?.focus();
  };

  return (
    <main style={pageStyle}>
      {alertRegion}
      {connectionRegion}
      <div style={breadcrumbLineStyle} data-breadcrumb-line>
        <Breadcrumb
          items={[
            { label: "Nets", href: "/" },
            { label: bandCategoryLabel },
            { label: `${definitionTitle} · NCS console` },
          ]}
        />
        {isLive && <KeycapLegend role={viewerRole} decisionsOpen={!stalled} />}
      </div>
      <Panel style={panelStyle}>
        {hasConsole ? (
          <SessionHeader
            title={definitionTitle}
            connectionState={connection}
            connections={session.connections}
            viaStamp={viaStamp}
            canRetune={canRetune}
            onRetune={retune}
            menu={
              <SessionMenu
                items={sessionMenuItems(viewer, transport)}
                roleName={viewerRole === null ? "" : ROLE_NAMES[viewerRole]}
                onAction={startFromMenu}
                onOpen={refreshHandoffTargets}
              />
            }
          />
        ) : (
        <div style={sessionHeaderStyle} data-session-header>
        <div>
          {isClosed ? (
            <div style={closedEyebrowStyle}>
              <ClosedCheckIcon />
              Net closed · logged
            </div>
          ) : (
            <div style={eyebrowStyle}>Net session</div>
          )}
          {isClosed ? (
            <>
              <h1 ref={closedHeadingRef} id={CLOSED_HEADING_ID} tabIndex={-1} style={titleStyle}>
                Net closed: {definitionTitle}
              </h1>
              {session.closedAt !== null && (
                <p data-closed-line data-closer={closer.kind} style={closedLineStyle}>
                  {closerLine(closer, session.closedAt)}
                </p>
              )}
              {/* Plain text, not a live region: the focus move is the
                  announcement, and what was typed stays selectable. */}
              {lostAtClose?.bar !== null && lostAtClose?.bar !== undefined && (
                <p data-not-saved="bar" style={closedLineStyle}>
                  Not saved: &lsquo;<span className="mono">{lostAtClose.bar}</span>&rsquo; (typed in the bar)
                </p>
              )}
              {lostAtClose?.note === true && (
                <p data-not-saved="note" style={closedLineStyle}>
                  Not saved: your net note draft.
                </p>
              )}
            </>
          ) : (
            <h1 style={titleStyle}>{definitionTitle}</h1>
          )}
          {isClosed ? (
            // The closed-session meta line (design handoff `4a`): date/time
            // range, NCS callsign, frequency, band/mode — replacing the live
            // freq pill with a plain text line (a closed net has no ongoing
            // frequency to advertise as a pill).
            <p style={closedMetaStyle}>
              {session.startedAt !== null && (
                <>{new Date(session.startedAt).toLocaleDateString()} · </>
              )}
              {session.startedAt !== null && session.closedAt !== null && (
                <>
                  {new Date(session.startedAt).toLocaleTimeString()}–
                  {new Date(session.closedAt).toLocaleTimeString()} ·{" "}
                </>
              )}
              {ncsCallsign !== undefined && (
                <>
                  NCS{" "}
                  <span className="mono" style={{ color: "var(--text)" }}>
                    {ncsCallsign}
                  </span>{" "}
                  ·{" "}
                </>
              )}
              <span className="mono" style={{ color: "var(--freq-text)" }}>
                {wayIn}
              </span>
            </p>
          ) : (
            meta !== null && (
              <div style={freqStyle}>
                <span className="mono" style={{ fontSize: tokens.typography.callsign.fontSize, fontWeight: 800 }}>
                  {wayIn}
                </span>
              </div>
            )
          )}
        </div>
        {isClosed ? (
          // Post-net export, promoted to header icon-buttons (design handoff
          // `4a`). Owner/NCS-only (ExportSession); the server enforces the
          // capability regardless — this only hides buttons a lower
          // role couldn't use.
          canExport && (
            <div style={{ display: "flex", gap: "var(--space-2)" }}>
              <a download href={exportUrl(sessionId, "csv")} style={exportButtonPrimaryStyle}>
                <ExportIcon />
                Download CSV
              </a>
              <a download href={exportUrl(sessionId, "adif")} style={exportButtonSecondaryStyle}>
                <ExportIcon />
                Download ADIF
              </a>
            </div>
          )
        ) : (
          <div style={headerRightStyle}>
            <ConnectionStatus connection={connection} />
            <div style={statPairStyle}>
              {session.startedAt !== null && (
                <span>
                  Elapsed{" "}
                  <b className="mono" style={{ color: "var(--text)" }}>
                    {formatElapsedHms(session.startedAt, new Date(now))}
                  </b>
                </span>
              )}
              <span>
                Checked in <b style={{ color: "var(--text)" }}>{session.roster.length}</b>
              </span>
            </div>
          </div>
        )}
        {isClosed && (
          <div style={statTileRowStyle}>
            <StatTile value={String(session.roster.length)} label="Check-ins" />
            <StatTile value={String(trafficPassed)} label="Traffic passed" />
            <StatTile value={formatDurationHm(durationSeconds)} label="Duration" mono />
            <StatTile value={String(statesCount)} label="States / provinces" />
          </div>
        )}
      </div>
        )}

      {/* The Now-working strip, under the session header and above the magic
          bar, for every staff role (a Relay sees it without a toolbar). */}
      {isLive && canViewerDo(viewerRole, "log-check-in") && (
        <div ref={stripHostRef}>
          <NowWorkingStrip
            ref={stripRef}
            sessionId={sessionId}
            store={store}
            rollCall={rollCall}
            decisionStatus={decisionStatus}
            mode={netMode}
            editingCheckInId={editingKey}
            onDockHeight={setDockHeight}
            onToolbarLost={focusBar}
            closeSignal={closeSignal}
            onAskingClose={setStripAsksClose}
          />
        </div>
      )}

      <div
        style={
          dockHeight > 0
            ? { ...panelBodyStyle, paddingBottom: `calc(var(--space-4) + ${dockHeight}px)` }
            : panelBodyStyle
        }
      >
      {/* ReplayingState shows the TRANSPORT degradations (catching-up/
          out-of-sync), silently: channels 3 and 4 speak them. net-paused is a
          control-status render, not a transport resync trigger — so it reads
          the pure transport, not the derived value. */}
      <ReplayingState connection={transport} onResync={resync} />

      {/* Channel 2, the roster digest: other consoles' roster changes, batched.
          Present from mount so its first message is heard; the roster below
          stays free of aria-live. */}
      {hasConsole && (
        <p role="status" data-roster-digest style={visuallyHiddenStyle}>
          {/* Keyed by flush: a repeat of the same words is a new node, so it is heard. */}
          <span key={rosterDigest.seq}>{rosterDigest.text}</span>
        </p>
      )}

      {/* Post-net export now lives as header icon-buttons in
          the closed-state session header above (design handoff `4a`) — this
          spot previously held a plain `<nav>` download-link bar. */}

      {/* The magic bar sits above the roster, never behind a button, for
          every staff console (LogCheckIn = Relay+). It renders disabled before
          the net starts and offers while stalled only what a stalled net
          takes; the server refuses a stalled add regardless (UX only). The
          Session menu and the pills start their actions through it. */}
      {!isClosed && canViewerDo(viewerRole, "log-check-in") && (
        <div ref={barHostRef}>
        <MagicBar
          ref={barRef}
          sessionId={sessionId}
          store={store}
          mode={netMode}
          isActiveNcs={isActiveNcs}
          handoffTargets={handoffTargets}
          onGoTo={goToRow}
          decisionStatus={decisionStatus}
          setWorking={canSetWorked ? rollCall.setWorking : undefined}
          onEscapeToStrip={focusStripToolbar}
          groups={{ waiting: unworkedRows, worked: workedRows }}
          moveStation={mayArrange ? moveFromBar : undefined}
          onOpenNetNote={(returnFocus) => setNetNoteReturn(() => returnFocus)}
          onHoldsText={setBarHoldsText}
          closeSignal={closeSignal}
          onHandoffTargetsStale={refreshHandoffTargets}
          closeAskedElsewhere={stripAsksClose}
          onDetails={(checkInId) => {
            modalOriginRef.current = "details";
            setEditingField(undefined);
            setEditingKey(checkInId);
          }}
          onCorrectField={(key, field) => {
            modalOriginRef.current = "bar";
            setEditingField(field);
            setEditingKey(key);
          }}
        />
        </div>
      )}

      {/* Deliberately NOT a live region: every row change, a late callbook
          name included, would be read out mid-net. The operator's own check-in
          is confirmed on the decision status in the strip (channel 1).
          Wrapped in ResponsiveList: the roster's columns scroll horizontally
          inside THIS container on a narrow desktop window, never the page
          body. */}
      <ResponsiveList>
        {isLive ? (
          <RosterGrid
            ref={gridRef}
            waiting={unworkedRows}
            worked={workedRows}
            placeOrder={rowOrder}
            echoed={echoed}
            nextKey={nextCheckInId}
            stationCount={counts.stations}
            workedCount={counts.worked}
            noAnswerCount={counts.noAnswer}
            elapsed={session.startedAt === null ? null : formatElapsedHms(session.startedAt, new Date(now))}
            // Enter is Logger+ (EditCheckIn); `w` is NCS (SetWorkedStation).
            // The server enforces both regardless.
            canOpen={canOpenRow}
            canSetWorking={canSetWorked}
            onOpen={(key) => {
              modalOriginRef.current = "grid";
              setEditingField(undefined);
              setEditingKey(key);
            }}
            onSetWorking={rollCall.setWorking}
            onRefused={decisionStatus.set}
            onEmpty={focusBar}
            now={new Date(now)}
            canArrange={canArrange}
            viewerArranges={canViewerDo(viewerRole, "reorder-roster")}
            arrangeRefusal={arrangeRefusal}
            arranged={session.arranged}
            onStep={arrangement.step}
            onDrop={(intent) => arrangement.move(intent, "now")}
            onOpenMove={openMove}
          />
        ) : (
          <>
            {waitingRows.length > 0 && (
              <RosterColumnHeads
                showBadge={isClosed}
                showReport={isClosed}
                showPrecedence={isClosed}
                heardAbsolute={isClosed}
              />
            )}
            <ul style={listStyle} aria-label="Roster">
              {waitingRows.map(renderListRow)}
            </ul>
          </>
        )}
      </ResponsiveList>

      {/* The net note dialog — one level deep, live only. */}
      {isLive && netNoteReturn !== null && (
        <NetNoteDialog
          sessionId={sessionId}
          netNote={session.netNote}
          onSaved={(summary) => {
            store.getState().seedFromSnapshot(summary);
            decisionStatus.confirm("Net note saved.");
          }}
          onClose={closeNetNote}
          onDraftChange={(hasDraft) => {
            noteDraftRef.current = hasDraft;
          }}
          alertLine={alerts.alert}
        />
      )}

      {/* The check-in detail modal — one level deep, live only. */}
      {modalShown && editingEntry !== null && (
        <CheckInDetailModal
          sessionId={sessionId}
          entry={editingEntry}
          store={store}
          mode={netMode}
          viewerRole={viewerRole}
          initialField={editingField}
          onClose={() => setEditingKey(null)}
          alertLine={alerts.alert}
        />
      )}

      {handoffTargetsProblem !== null && (
        <p role="alert" style={{ color: "var(--sync-text)", marginTop: "var(--space-2)" }}>
          {messageForProblem(handoffTargetsProblem)}
        </p>
      )}

      {/* Start Net is a RunSession act (NCS/Owner) on a session that is not
          live; closing a live one is the Session menu's and the bar's. */}
      {canRunSession && !isLive && (
        <div style={{ marginTop: "var(--space-4)" }}>
          <StartNetControl definitionId={session.definitionId ?? ""} />
        </div>
      )}
      </div>
      </Panel>
    </main>
  );
}
