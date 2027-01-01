// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, ReactElement } from "react";
import { useParams } from "react-router";
import { useStore } from "zustand";

import { useCurrentAccount } from "../auth/useCurrentAccount";
import { Breadcrumb } from "../../ui/components/Breadcrumb";
import { Panel } from "../../ui/components/Panel";
import { formatDurationHm, formatElapsedHms } from "../../ui/util/humanizeTime";
import { ResponsiveList } from "../../ui/layout/ResponsiveList";
import { ConnectionStatus } from "./ConnectionStatus";
import { ReplayingState } from "./ReplayingState";
import { RosterColumnHeads } from "./RosterColumnHeads";
import { RosterEntry } from "./RosterEntry";
import { SelfCheckInControl } from "./SelfCheckInControl";
import type { OwnCheckIn } from "./SelfCheckInControl";
import { getPublicEventsSince, getPublicSession } from "./sessionApi";
import { buildRoster, displayedConnection } from "./sessionStore";
import { useSessionStream } from "./useSessionStream";
import { useSessionAlerts } from "./useSessionAlerts";
import { LiveChannelRegion } from "./LiveChannelRegion";
import type { ChannelLine } from "./alertQueue";
import type { SessionEndpoints } from "./useSessionStream";
import { tokens } from "../../ui/tokens/tokens";
import {
  rfConnection,
  sessionWaysIn,
} from "../nets/connectionPresentation";

/**
 * The PUBLIC, account-less live-session view (route `/live/:id`).
 * A directly-shared link renders this READ-ONLY page: the connection status
 * pill, the recovery banner, the operating-frequency pill, and the live roster —
 * with ZERO write affordances (no Start/Close/Frequency/Add-check-in controls)
 * and NO sign-in gate. It reuses the shipped reducer/store/socket/`RosterEntry`
 * wholesale, only pointed at the REDACTED account-less endpoints — so the
 * anonymous visitor folds the exact same event stream the owner does, minus the
 * operator/internal ids the public surface strips.
 *
 * A 404 (the session does not exist, or its id was never learnable) renders a
 * neutral not-found state — NEVER a redirect to `/sign-in`, because this view is
 * for a visitor with no account by design.
 */

/** The eyebrow over a closed net's title. */
export const PUBLIC_CLOSED_EYEBROW = "Net closed";

/** What channel 3 says once when the net closes under the viewer. */
export const PUBLIC_CLOSED_LINE = "Net closed.";

/** The id of the title heading, which takes focus when the net closes under the viewer. */
export const PUBLIC_CLOSED_HEADING_ID = "public-closed-heading";

/** The account-less redacted endpoint set — a module constant (stable ref). */
const PUBLIC_ENDPOINTS: SessionEndpoints = {
  fetchSnapshot: getPublicSession,
  fetchEventsSince: getPublicEventsSince,
  wsBasePath: (id) => `/api/net-sessions/${id}/live/ws`,
};

const pageStyle: CSSProperties = {
  // The content measure the shell chrome shares (DESIGN.md § Layout).
  maxWidth: "1200px",
  margin: "0 auto",
  padding: "var(--space-6) var(--space-page-x)",
};

/** The session-header band (design handoff `2a`): eyebrow + title + freq pill
 * on the left, the Live badge + Elapsed/Checked-in stat pair right-aligned.
 * Flush against the panel frame on the tonal header gradient. */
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

// The static tag in the pill's place once closed: the console's closed green, no dot, no pulse.
const closedTagStyle: CSSProperties = {
  ...eyebrowStyle,
  color: "var(--staying)",
};

const SILENT_LINE: ChannelLine = { text: "", seq: 0 };

const headerRightStyle: CSSProperties = { display: "flex", flexDirection: "column", alignItems: "flex-end" };

const statPairStyle: CSSProperties = {
  display: "flex",
  gap: "var(--space-4)",
  marginTop: "var(--space-3)",
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
  flexWrap: "wrap",
};

const listStyle: CSSProperties = { listStyle: "none", padding: 0, margin: 0 };

const notFoundStyle: CSSProperties = { color: "var(--text-muted)" };

/** The participant panel: the header band and the self-check-in footer bar run
 * flush to its edges, with the roster body padded between them. */
const panelStyle: CSSProperties = { margin: "var(--space-4) 0" };

const panelBodyStyle: CSSProperties = {
  padding: "var(--space-4) var(--space-row-x)",
};

/** The self-check-in footer bar (design handoff `2a`): an info icon + a line
 * naming the viewer's own callsign, with the Staying/Check-out control
 * pushed to the far right — wrapping `SelfCheckInControl` (which owns all of
 * the check-in/toggle/check-out logic) in the mock's footer-bar chrome. */
const selfCheckInBarStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: "var(--space-3)",
  padding: "var(--space-4) var(--space-row-x)",
  background: "var(--surface-2)",
  borderTop: "1px solid var(--border)",
  flexWrap: "wrap",
};

const selfCheckInTextStyle: CSSProperties = {
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
};

/**
 * The public live-session page. A thin param-reading shell, keyed on the route's
 * `id` so a param-only navigation fully remounts the inner store/stream (the
 * same reset posture as the owner page).
 */
export function PublicLiveSessionPage(): ReactElement {
  const { id } = useParams();
  return <PublicLiveSessionForSession key={id ?? ""} sessionId={id ?? ""} />;
}

interface PublicLiveSessionForSessionProps {
  readonly sessionId: string;
}

/** The actual public page body, mounted fresh per `sessionId` by its `key`ed parent. */
function PublicLiveSessionForSession({
  sessionId,
}: PublicLiveSessionForSessionProps): ReactElement {
  const { store, phase, resync } = useSessionStream(sessionId, PUBLIC_ENDPOINTS);
  // A SIGNED-IN participant lands on this same public view (route /live/:id):
  // their account unlocks the self-check-in control + the YourTurnIndicator. An
  // account-less viewer resolves to `null` and stays strictly read-only.
  const { account } = useCurrentAccount();
  // Lost the server only: the participant page hears no Emergency alert.
  const alerts = useSessionAlerts({ store, accountId: null, viewerRole: null });

  const transport = useStore(store, (s) => s.connection);
  const session = useStore(store, (s) => s.session);
  const meta = useStore(store, (s) => s.meta);
  const pending = useStore(store, (s) => s.pending);
  const nextCheckInId = useStore(store, (s) => s.next.checkInId);
  const closed = session.lifecycle === "closed";
  // The public stream strips `clientEventId` from every echo, so the store can
  // never reconcile the viewer's own pending check-in by id. The server forces
  // a self check-in's callsign to the account's own, and Check in is offered
  // only while the viewer has no row, so a folded SELF row with the pending
  // callsign is that echo, whether it came live, by catch-up or by a seed. A
  // staff row for the same callsign is net control's, not the echo.
  useLayoutEffect(() => {
    const settled = [...pending.values()].filter(
      (entry) =>
        entry.source === "self" &&
        session.roster.some(
          (row) => row.source === "self" && row.callsign.toUpperCase() === entry.callsign.toUpperCase(),
        ),
    );
    for (const entry of settled) {
      store.getState().removePending(entry.clientEventId);
    }
  }, [store, pending, session.roster]);
  // Memoize on the stable roster/pending/cursor refs — a selector returning a
  // fresh array would loop useSyncExternalStore. buildRoster is now called WITH
  // the worked-station cursor so the public roster renders the
  // coral working treatment.
  const roster = useMemo(
    () =>
      buildRoster(
        session.roster,
        pending,
        undefined,
        undefined,
        undefined,
        closed ? null : session.workingCheckInId,
        // The public page resolves the label the same way the
        // console does, against the same `connections` the public snapshot
        // already carries.
        session.connections,
      ),
    [session.roster, pending, session.workingCheckInId, session.connections, closed],
  );
  // An account-less viewer sees net-paused too — the stalled
  // control status is public radio data, derived from the folded controlState.
  const connection = displayedConnection(transport, session.controlState);
  // The self-check-in write is a
  // roster mutation, so it freezes while stalled exactly like the console's
  // Change frequency… and magic-bar check-ins — UX only, the server 409s `session-paused`
  // regardless.
  const stalled = session.controlState === "stalled";

  const ownCallsign = account?.callsign ?? null;
  // The server names the next station; this page only asks whether that row is
  // the viewer's own, by callsign, which the redacted roster still carries.
  const nextEntry = session.roster.find((e) => e.checkInId === nextCheckInId);
  const yourTurnCheckInId =
    !closed &&
    nextEntry !== undefined &&
    ownCallsign !== null &&
    nextEntry.callsign.toUpperCase() === ownCallsign.toUpperCase()
      ? nextEntry.checkInId
      : null;
  // The viewer's OWN folded entry (callsign match), for the self toggle/checkout.
  const ownEntry =
    ownCallsign === null
      ? undefined
      : session.roster.find((e) => e.callsign.toUpperCase() === ownCallsign.toUpperCase());
  const ownCheckIn: OwnCheckIn | null =
    ownEntry === undefined
      ? null
      : { checkInId: ownEntry.checkInId, staying: ownEntry.staying, version: ownEntry.version };
  // The server lets a participant edit or check out only an entry they added
  // themselves (`owns_check_in`); a row net control typed for their callsign
  // 403s, so it gets a pointer to net control instead of dead buttons.
  const enteredByNetControl = ownEntry !== undefined && ownEntry.source !== "self";

  // Ticks the session-header "Elapsed" stat once a second; a closed net's Duration is fixed, so
  // nothing ticks once closed.
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    if (closed) {
      return undefined;
    }
    const tick = window.setInterval(() => setNow(new Date()), 1000);
    return () => window.clearInterval(tick);
  }, [closed]);

  // Said once on the move from live to closed, never for a net that loads closed. After it the
  // regions say nothing more: transport news about a net that is over is noise.
  const [closedLine, setClosedLine] = useState<ChannelLine>(SILENT_LINE);
  // Empties an alert already standing when the net is found closed. One per mount: the region
  // skips a line object it has written before, so a shared one would clear only the first page.
  const [clearedAlert] = useState<ChannelLine>(() => ({ text: "", seq: 1 }));
  const closedHeadingRef = useRef<HTMLHeadingElement>(null);
  const lifecycleRef = useRef(session.lifecycle);
  useLayoutEffect(() => {
    const was = lifecycleRef.current;
    lifecycleRef.current = session.lifecycle;
    if (was !== "live" || session.lifecycle !== "closed") {
      return;
    }
    setClosedLine({ text: PUBLIC_CLOSED_LINE, seq: 1 });
    // The closing commit has removed the footer, and a removed control drops focus to <body>
    // with no blur: focus moves only from there, wherever else it was it stays.
    if (document.activeElement === document.body) {
      closedHeadingRef.current?.focus();
    }
  }, [session.lifecycle]);

  // The first two children of every phase's <main>, so React keeps the same
  // nodes from loading on: a region mounted with its message is not heard.
  const alertRegion = <LiveChannelRegion channel={4} line={closed ? clearedAlert : alerts.alert} />;
  const connectionRegion = <LiveChannelRegion channel={3} line={closed ? closedLine : alerts.connection} />;

  if (phase.status === "loading") {
    return (
      <main style={pageStyle}>
        {alertRegion}
        {connectionRegion}
      </main>
    );
  }

  // `signed-out` here means the account-less snapshot resolved to null (a 404):
  // the session does not exist, or its id was never learnable. Render a neutral
  // not-found state — never a sign-in redirect (this view is account-less).
  if (phase.status === "signed-out" || phase.status === "error") {
    return (
      <main style={pageStyle}>
        {alertRegion}
        {connectionRegion}
        <p role="status" style={notFoundStyle}>
          This session isn&rsquo;t available.
        </p>
      </main>
    );
  }

  const definitionTitle = meta?.definition.title ?? "Live session";
  // See `LiveSessionPage`: band/mode live on the connection set
  // now, and the one connection presenter renders it.
  const wayIn = sessionWaysIn(session.connections);
  const rfWay = rfConnection(session.connections);
  const bandCategoryLabel =
    meta === null
      ? "Nets"
      : `${rfWay?.band ?? "Internet"} · ${meta.definition.netCategory}`;

  return (
    <main style={pageStyle}>
      {alertRegion}
      {connectionRegion}
      <Breadcrumb
        items={[
          { label: "Nets", href: "/" },
          { label: bandCategoryLabel },
          { label: definitionTitle },
        ]}
      />
      <Panel style={panelStyle}>
        <div style={sessionHeaderStyle} data-session-header data-lifecycle={session.lifecycle}>
        <div>
          <div style={eyebrowStyle}>
            {closed
              ? PUBLIC_CLOSED_EYEBROW
              : session.lifecycle === "live"
                ? "Live net · you're watching"
                : "Net session"}
          </div>
          {closed ? (
            <h2 ref={closedHeadingRef} id={PUBLIC_CLOSED_HEADING_ID} tabIndex={-1} style={titleStyle}>
              {definitionTitle}
            </h2>
          ) : (
            <h2 style={titleStyle}>{definitionTitle}</h2>
          )}
          {meta !== null && (
            <div style={freqStyle}>
              <span className="mono" style={{ fontSize: tokens.typography.callsign.fontSize, fontWeight: 800 }}>
                {wayIn}
              </span>
            </div>
          )}
        </div>
        <div style={headerRightStyle}>
          {closed ? (
            <span style={closedTagStyle} data-closed-tag>
              Closed
            </span>
          ) : (
            <ConnectionStatus connection={connection} />
          )}
          <div style={statPairStyle}>
            {closed && (
              <span>
                Duration{" "}
                <b className="mono" style={{ color: "var(--text)" }} data-stat="duration">
                  {formatDurationHm(durationSeconds(session.startedAt, session.closedAt))}
                </b>
              </span>
            )}
            {!closed && session.startedAt !== null && (
              <span>
                Elapsed{" "}
                <b className="mono" style={{ color: "var(--text)" }} data-stat="elapsed">
                  {formatElapsedHms(session.startedAt, now)}
                </b>
              </span>
            )}
            <span>
              Checked in <b style={{ color: "var(--text)" }} data-stat="checked-in">{session.roster.length}</b>
            </span>
          </div>
        </div>
      </div>

      <div style={panelBodyStyle}>
      {/* Silent: channels 3 and 4 speak these. net-paused is a control
          render, not a transport resync trigger. */}
      {!closed && <ReplayingState connection={transport} onResync={resync} />}

      {/* Wrapped in ResponsiveList: wide roster content scrolls
          inside this container on a narrow desktop window, never the page
          body. */}
      <ResponsiveList>
        {/* Observer density: position + station + source +
            precedence + heard. The head strip mirrors the row flags below it, so
            adding the precedence cell to the rows adds its label here in the same
            change. The REPORT column is still the operator console's —
            it is not one of the four fields that moved. */}
        {roster.length > 0 && <RosterColumnHeads showPosition showBadge showPrecedence />}
        <ul style={listStyle} aria-label="Roster">
          {roster.map((entry, index) => (
            <RosterEntry
              key={entry.key}
              entry={entry}
              showSourceBadge
              showWorking
              // Staying, precedence and the traffic count
              // reach EVERY observer — this page renders identically whether
              // `account` resolved to a signed-in participant or to `null`, and
              // nothing here branches on it. The account-less viewer is the
              // intended reach, not an edge case to hedge against.
              showStaying
              showPrecedence
              position={index + 1}
              yourTurn={entry.key === yourTurnCheckInId}
            />
          ))}
        </ul>
      </ResponsiveList>
      </div>

      {/* The self-check-in footer bar (design handoff `2a`) — renders for EVERY
          viewer, signed-in or not: `SelfCheckInControl`'s own
          `selfCheckInGate` handles a `null` account by routing to `/sign-in`
          with `returnTo` — an account-less viewer taps "Check in" and is
          routed to sign in and returned to this action, never gaining a write
          directly (no write affordance actually SUCCEEDS for
          an account-less viewer, since the gate intercepts the click before
          any API call is made). Gating this behind `account !== null` would
          make that signed-out routing branch unreachable in production.
          Hidden while stalled — a roster mutation the server refuses
          regardless. */}
      {!stalled && !closed && (
        <div style={selfCheckInBarStyle} data-self-check-in-bar>
          {ownCheckIn !== null && (
            <span style={selfCheckInTextStyle}>
              You&rsquo;re checked in as{" "}
              <span className="mono" style={{ color: "var(--text)", fontWeight: 800 }}>
                {ownCallsign}
              </span>
              .{" "}
              {enteredByNetControl
                ? "Net control checked you in — ask them to change it."
                : "Toggle staying, or check out anytime."}
            </span>
          )}
          {!enteredByNetControl && (
            <div style={{ marginLeft: "auto" }}>
              <SelfCheckInControl
                sessionId={sessionId}
                store={store}
                account={account}
                ownCheckIn={ownCheckIn}
              />
            </div>
          )}
        </div>
      )}
      </Panel>
    </main>
  );
}

function durationSeconds(startedAt: string | null, closedAt: string | null): number {
  if (startedAt === null || closedAt === null) {
    return 0;
  }
  return Math.max(0, Math.round((new Date(closedAt).getTime() - new Date(startedAt).getTime()) / 1000));
}
