// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useState } from "react";
import type { CSSProperties, ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import { useAuthRequest } from "../auth/useAuthRequest";
import { requestEmailChange } from "./emailChangeApi";
import {
  dividedSectionStyle,
  errorStyle,
  eyebrowStyle,
  hintStyle,
  primaryButtonStyle,
  rowStyle,
  secondaryButtonStyle,
} from "./profileStyles";

// Email is prose identity — plain sans, unlike the mono callsign display.
const currentEmailStyle: CSSProperties = {
  margin: "0 0 var(--space-3)",
};

// An address is prose, not radio data — sans, unlike the callsign input
// (mono stays the one heritage nod, reserved for callsigns). Used directly
// inside a ROW container — the `flex` basis is a WIDTH there, correctly
// sharing the row with a button.
const profileInputStyle: CSSProperties = {
  flex: "1 1 160px",
  maxWidth: "520px",
  padding: "var(--space-2) var(--space-3)",
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
};

/** The address in use, and a request to change it. */
export function EmailSection({ email }: { email: string }): ReactElement {
  // Email-change section: its own request instance, independent of the
  // callsign and profile saves. The success payload is the normalized
  // address we mailed, so the link-sent state can name it without a stale
  // closure over the input.
  const [emailInput, setEmailInput] = useState("");
  const {
    state: emailState,
    run: runEmailChange,
    reset: resetEmail,
  } = useAuthRequest(async () => {
    const target = emailInput.trim().toLowerCase();
    await requestEmailChange(target);
    return target;
  });

  return (
    <section style={dividedSectionStyle}>
      <h2 style={eyebrowStyle}>Email</h2>
      {/* Email is prose identity, not radio data — sans-serif, never mono
          (mono is rationed to callsigns/frequencies, DESIGN.md). */}
      <p style={currentEmailStyle}>{email}</p>
      {emailState.status === "success" ? (
        <>
          <p style={hintStyle}>
            We sent a confirmation link to {emailState.data}. Your email
            stays {email} until you confirm.
          </p>
          <button
            type="button"
            onClick={() => resetEmail()}
            style={secondaryButtonStyle}
          >
            Use a different address
          </button>
        </>
      ) : (
        <>
          <div style={rowStyle}>
            <input
              type="email"
              aria-label="New email"
              value={emailInput}
              onChange={(event) => setEmailInput(event.target.value)}
              disabled={emailState.status === "loading"}
              style={profileInputStyle}
            />
            <button
              type="button"
              onClick={() => void runEmailChange()}
              disabled={emailState.status === "loading"}
              style={primaryButtonStyle}
            >
              Send confirmation link
            </button>
          </div>
          {emailState.status === "error" && (
            <p role="alert" style={errorStyle}>
              {messageForProblem(emailState.problem)}
            </p>
          )}
        </>
      )}
    </section>
  );
}
