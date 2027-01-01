// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { CSSProperties, ReactElement, ReactNode } from "react";

import { describeConnection, identifyingFact, viaLabel } from "../nets/connectionPresentation";
import type { ViaWire } from "../nets/connectionPresentation";
import type { NetConnection } from "../nets/netsApi";
import { tokens } from "../../ui/tokens/tokens";
import { ConnectionStatus } from "./ConnectionStatus";
import type { ConnectionStatusProps } from "./ConnectionStatus";
import { tunableConnections } from "./magicBarActions";

/**
 * The live console's session header: one line holding the title, the
 * connection status, a frequency pill per connection, the way-in stamp and the
 * Session menu. It wraps item by item where the line runs out.
 */

/** Props. */
export interface SessionHeaderProps {
  readonly title: string;
  readonly connectionState: ConnectionStatusProps["connection"];
  readonly connections: readonly NetConnection[];
  readonly viaStamp: ViaWire | null;
  /** Change frequency… is offered to the viewer now, so a tunable pill is a button. */
  readonly canRetune: boolean;
  /** A pill was pressed; `returnFocus` puts focus back on it. */
  readonly onRetune: (connection: NetConnection, returnFocus: () => void) => void;
  /** The Session menu, the line's last item. */
  readonly menu: ReactNode;
}

/** What the stamp says when nothing is stamped: check-ins then record no way in. */
const NOT_STAMPED = "Not stamped — records no way in";

const lineStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  flexWrap: "wrap",
  gap: "var(--space-2) var(--space-3)",
  padding: "var(--space-4) var(--space-row-x)",
  background: "var(--head-grad)",
  borderBottom: "1px solid var(--border)",
};

const titleStyle: CSSProperties = {
  margin: 0,
  fontSize: tokens.typography.sessionTitle.fontSize,
  fontWeight: tokens.typography.sessionTitle.fontWeight,
  letterSpacing: tokens.typography.sessionTitle.letterSpacing,
  lineHeight: tokens.typography.sessionTitle.lineHeight,
};

const pillStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-1)",
  minHeight: "32px",
  color: "var(--freq-text)",
  background: "var(--freq-fill)",
  border: "1px solid var(--freq-border)",
  borderRadius: "var(--rounded-freq)",
  padding: "var(--space-1) var(--space-3)",
  font: "inherit",
  fontSize: "14px",
};

const pillButtonStyle: CSSProperties = { ...pillStyle, cursor: "pointer" };

const freqValueStyle: CSSProperties = { fontWeight: 800 };

const stampStyle: CSSProperties = {
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
};

const stampSetStyle: CSSProperties = { ...stampStyle, color: "var(--text)", fontWeight: 700 };

// The trigger keeps the line's right edge, so the menu opens inside the page.
const menuSlotStyle: CSSProperties = { marginLeft: "auto" };

function FrequencyPill({
  connection,
  tunable,
  onRetune,
}: {
  readonly connection: NetConnection;
  readonly tunable: boolean;
  readonly onRetune: SessionHeaderProps["onRetune"];
}): ReactElement {
  const kind = describeConnection(connection).kindLabel;
  const detail = identifyingFact(connection);
  const content = (
    <>
      {kind}
      {detail !== null && (
        <span className="mono" style={freqValueStyle}>
          {detail}
        </span>
      )}
    </>
  );
  const data = {
    "data-freq-pill": connection.id,
    "data-frequency-hz": connection.plannedFrequencyHz === null ? undefined : String(connection.plannedFrequencyHz),
  };
  if (!tunable) {
    return (
      <span style={pillStyle} {...data}>
        {content}
      </span>
    );
  }
  return (
    <button
      type="button"
      style={pillButtonStyle}
      aria-label={`Change frequency, ${kind}${detail === null ? "" : `, ${detail}`}`}
      onClick={(event) => {
        const pill = event.currentTarget;
        onRetune(connection, () => {
          if (pill.isConnected) {
            pill.focus();
          }
        });
      }}
      {...data}
    >
      {content}
    </button>
  );
}

/** The live console's session header. */
export function SessionHeader({
  title,
  connectionState,
  connections,
  viaStamp,
  canRetune,
  onRetune,
  menu,
}: SessionHeaderProps): ReactElement {
  const tunable = new Set(canRetune ? tunableConnections(connections).map((connection) => connection.id) : []);
  const stamped = viaLabel(viaStamp, connections);
  return (
    <div style={lineStyle} data-session-header>
      <h1 style={titleStyle}>{title}</h1>
      <ConnectionStatus connection={connectionState} />
      {connections.map((connection) => (
        <FrequencyPill
          key={connection.id}
          connection={connection}
          tunable={tunable.has(connection.id)}
          onRetune={onRetune}
        />
      ))}
      {/* Plain text, not a live region: Take check-ins on… confirms on channel 1. */}
      <span data-via-stamp={stamped === null ? "none" : "set"} style={stamped === null ? stampStyle : stampSetStyle}>
        {stamped === null ? NOT_STAMPED : `Taking check-ins on ${stamped}`}
      </span>
      <div style={menuSlotStyle}>{menu}</div>
    </div>
  );
}
