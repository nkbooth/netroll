// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { CSSProperties, ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import { tokens } from "../../ui/tokens/tokens";
import type { CheckInHistory } from "./useCheckInHistory";
import {
  dividedSectionStyle,
  errorStyle,
  eyebrowStyle,
  hintStyle,
  secondaryButtonStyle,
} from "./profileStyles";

const checkInRowStyle: CSSProperties = {
  display: "flex",
  justifyContent: "space-between",
  gap: "var(--space-3)",
  alignItems: "center",
  padding: "var(--space-3) 0",
  borderTop: "1px solid var(--border)",
};

const checkInNetStyle: CSSProperties = {
  fontSize: tokens.typography.body.fontSize,
  fontWeight: 700,
};

const checkInMetaStyle: CSSProperties = {
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
};

const checkInBandStyle: CSSProperties = {
  fontFamily: tokens.typography.mono.fontFamily,
  letterSpacing: tokens.typography.mono.letterSpacing,
  color: "var(--freq-text)",
};

const checkInDateStyle: CSSProperties = {
  fontFamily: tokens.typography.mono.fontFamily,
  letterSpacing: tokens.typography.mono.letterSpacing,
  fontSize: tokens.typography.meta.fontSize,
  textAlign: "right",
};

const loadMoreRowStyle: CSSProperties = {
  marginTop: "var(--space-3)",
};

/**
 * Renders a wire instant for the history row. The server sends RFC 3339 (the
 * wire convention); the reader's own locale decides how a date looks.
 */
function formatCheckInDate(iso: string): string {
  const parsed = new Date(iso);
  return Number.isNaN(parsed.getTime()) ? iso : parsed.toLocaleDateString();
}

/** The account's own recent check-ins, one page at a time. */
export function RecentCheckInsSection({ history }: { history: CheckInHistory }): ReactElement {
  const { state, pagingProblem, pageLoading, loadMore } = history;

  return (
    <section style={dividedSectionStyle}>
      <h2 style={eyebrowStyle}>Recent check-ins</h2>
      {state.status === "loading" && (
        <p style={hintStyle}>Loading your recent check-ins&hellip;</p>
      )}
      {state.status === "error" && (
        <p role="alert" style={errorStyle}>
          {messageForProblem(state.problem)}
        </p>
      )}
      {state.status === "success" &&
        (state.rows.length === 0 ? (
          <p style={hintStyle}>No check-ins yet.</p>
        ) : (
          <>
            <ul style={{ listStyle: "none", margin: 0, padding: 0 }}>
              {state.rows.map((entry, index) => (
                // Keyed by list position, NOT by `netSessionId`: the same
                // account can hold two self check-ins in one session (a
                // moderator removes one — which this history still shows,
                // since it folds no `checkin.removed` — and the
                // participant re-checks-in), so the session id is not
                // unique here. The wire item deliberately carries no
                // per-check-in id to key on. The index is stable because
                // `rows` is strictly append-only: the first page sets it
                // and "Load more" concatenates onto the end, so an
                // existing row never changes position.
                <li key={index} style={checkInRowStyle}>
                  <div>
                    <div style={checkInNetStyle}>{entry.netTitle}</div>
                    <div style={checkInMetaStyle}>{entry.callsign}</div>
                  </div>
                  {/*
                    `band` and `mode` can both be `null`. Rendering them
                    unconditionally left an empty chip beside a bare
                    separator — punctuation with nothing to separate.
                  */}
                  <div style={checkInMetaStyle}>
                    {entry.band !== null && (
                      <span className="mono" style={checkInBandStyle}>
                        {entry.band}
                      </span>
                    )}
                    {entry.band !== null && entry.mode !== null && " · "}
                    {entry.mode}
                    {/*
                      Band and mode are THIS check-in's
                      way in, not the net's first connection's. A way in
                      reached by name rather than by tuning — an EchoLink
                      node, a talkgroup, a reflector — has neither, and
                      the way in itself is what the row has to say. The
                      separator only appears when there is something on
                      its left to separate.
                    */}
                    {entry.via !== null && (
                      <>
                        {(entry.band !== null || entry.mode !== null) && " · "}
                        <span data-via>{entry.via}</span>
                      </>
                    )}
                  </div>
                  <span className="mono" style={checkInDateStyle}>
                    {formatCheckInDate(entry.checkedInAt)}
                  </span>
                </li>
              ))}
            </ul>
            {(pagingProblem !== undefined ||
              state.nextCursor !== null) && (
              <div style={loadMoreRowStyle}>
                {pagingProblem !== undefined && (
                  <p
                    role="alert"
                    style={{
                      ...errorStyle,
                      marginBottom: "var(--space-2)",
                    }}
                  >
                    {messageForProblem(pagingProblem)}
                  </p>
                )}
                {state.nextCursor !== null && (
                  <button
                    type="button"
                    onClick={() => void loadMore()}
                    disabled={pageLoading}
                    style={secondaryButtonStyle}
                  >
                    Load more
                  </button>
                )}
              </div>
            )}
          </>
        ))}
    </section>
  );
}
