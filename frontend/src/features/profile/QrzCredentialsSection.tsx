// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useState } from "react";
import type { CSSProperties, ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import { tokens } from "../../ui/tokens/tokens";
import { useAuthRequest } from "../auth/useAuthRequest";
import { clearQrzCredentials, setQrzCredentials } from "./qrzCredentialsApi";
import {
  dividedSectionStyle,
  errorStyle,
  eyebrowStyle,
  fieldCaptionStyle,
  fieldWrapStyle,
  primaryButtonStyle,
  rowStyle,
  secondaryButtonStyle,
  stackedFieldInputStyle,
} from "./profileStyles";

// The write-only notice, in a bordered, accent-tinted box.
const infoCalloutStyle: CSSProperties = {
  background: "color-mix(in srgb, var(--accent) 6%, var(--surface-2))",
  border: "1px solid var(--border)",
  borderLeft: "4px solid var(--accent)",
  borderRadius: "var(--rounded-lg)",
  padding: "var(--space-3) var(--space-4)",
  // Muted ink on the accent wash measured 4.46:1 in the dark theme, under AA.
  color: "var(--text)",
  fontSize: tokens.typography.body.fontSize,
  lineHeight: tokens.typography.sans.lineHeight,
};

/** QRZ lookup credentials, written and cleared but never read back. `onCredentialsSet` must be stable. */
export function QrzCredentialsSection({
  credentialsSet,
  onCredentialsSet,
}: {
  credentialsSet: boolean;
  onCredentialsSet: (credentialsSet: boolean) => void;
}): ReactElement {
  // QRZ credentials: write-only. The callsign + password are POSTed to be
  // sealed server-side; the password is NEVER fetched or prefilled — the
  // account carries only `qrzCredentialsSet`. On success the page flips that
  // boolean and we wipe the inputs (no secret lingers in component state).
  const [qrzCallsignInput, setQrzCallsignInput] = useState("");
  const [qrzPasswordInput, setQrzPasswordInput] = useState("");
  const { state: qrzSetState, run: runQrzSet } = useAuthRequest(async () => {
    await setQrzCredentials(qrzCallsignInput.trim(), qrzPasswordInput);
  });
  const { state: qrzClearState, run: runQrzClear } =
    useAuthRequest(clearQrzCredentials);

  useEffect(() => {
    if (qrzSetState.status === "success") {
      onCredentialsSet(true);
      setQrzCallsignInput("");
      setQrzPasswordInput("");
    }
  }, [qrzSetState, onCredentialsSet]);

  useEffect(() => {
    if (qrzClearState.status === "success") {
      onCredentialsSet(false);
    }
  }, [qrzClearState, onCredentialsSet]);

  return (
    <section style={dividedSectionStyle}>
      <h2 style={eyebrowStyle}>QRZ lookup credentials</h2>
      <div style={infoCalloutStyle}>
        {credentialsSet ? (
          <>
            QRZ credentials are set. Stored{" "}
            <strong style={{ color: "var(--text)" }}>write-only</strong>{" "}
            and used only to autofill names during your nets — we never
            display them back; re-enter to change.
          </>
        ) : (
          <>
            No QRZ credentials set. Stored{" "}
            <strong style={{ color: "var(--text)" }}>write-only</strong>{" "}
            and used only to autofill names during your nets — add them
            to enable callbook lookups.
          </>
        )}
      </div>
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          gap: "var(--space-3)",
          marginTop: "var(--space-3)",
          marginBottom: "var(--space-3)",
        }}
      >
        <label style={fieldWrapStyle}>
          <span style={fieldCaptionStyle}>QRZ callsign</span>
          <input
            type="text"
            value={qrzCallsignInput}
            onChange={(event) => setQrzCallsignInput(event.target.value)}
            disabled={qrzSetState.status === "loading"}
            autoComplete="username"
            style={stackedFieldInputStyle}
          />
        </label>
        {/* Write-only: never prefilled, never fetched — the stored
            password cannot be read back by anyone, including Profile. */}
        <label style={fieldWrapStyle}>
          <span style={fieldCaptionStyle}>QRZ password</span>
          <input
            type="password"
            value={qrzPasswordInput}
            onChange={(event) => setQrzPasswordInput(event.target.value)}
            disabled={qrzSetState.status === "loading"}
            autoComplete="new-password"
            style={stackedFieldInputStyle}
          />
        </label>
      </div>
      <div style={rowStyle}>
        <button
          type="button"
          onClick={() => void runQrzSet()}
          disabled={qrzSetState.status === "loading"}
          style={primaryButtonStyle}
        >
          {credentialsSet
            ? "Replace credentials"
            : "Save credentials"}
        </button>
        {credentialsSet && (
          <button
            type="button"
            onClick={() => void runQrzClear()}
            disabled={qrzClearState.status === "loading"}
            style={secondaryButtonStyle}
          >
            Clear
          </button>
        )}
      </div>
      {qrzSetState.status === "error" && (
        <p role="alert" style={errorStyle}>
          {messageForProblem(qrzSetState.problem)}
        </p>
      )}
      {qrzClearState.status === "error" && (
        <p role="alert" style={errorStyle}>
          {messageForProblem(qrzClearState.problem)}
        </p>
      )}
    </section>
  );
}
