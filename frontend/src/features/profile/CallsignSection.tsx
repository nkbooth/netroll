// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties, ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import { announce } from "../../ui/a11y/LiveRegion";
import { tokens } from "../../ui/tokens/tokens";
import type { Account } from "../auth/authApi";
import { useAuthRequest } from "../auth/useAuthRequest";
import { setCallsign } from "./callsignApi";
import { isPlausibleCallsign } from "./callsignCheck";
import { callsignSavedMessage } from "./callsignSavedMessage";
import {
  dividedSectionStyle,
  errorStyle,
  eyebrowStyle,
  hintStyle,
  primaryButtonStyle,
  rowStyle,
  secondaryButtonStyle,
} from "./profileStyles";

// Callsigns are radio data — mono is the one heritage nod (DESIGN.md).
const callsignChipStyle: CSSProperties = {
  fontFamily: tokens.typography.mono.fontFamily,
  letterSpacing: tokens.typography.mono.letterSpacing,
  fontSize: tokens.typography.callsign.fontSize,
  fontWeight: tokens.typography.callsign.fontWeight,
  background: "var(--surface-2)",
  border: "1px solid var(--border)",
  borderRadius: "var(--rounded-md)",
  padding: "var(--space-2) var(--space-4)",
};

const validFormatIndicatorStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-1)",
  fontSize: tokens.typography.meta.fontSize,
  fontWeight: 700,
  color: "var(--staying)",
};

const inputStyle: CSSProperties = {
  flex: "1 1 160px",
  maxWidth: "420px",
  padding: "var(--space-2) var(--space-3)",
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  fontFamily: tokens.typography.mono.fontFamily,
  letterSpacing: tokens.typography.mono.letterSpacing,
  fontSize: tokens.typography.body.fontSize,
};

/** The callsign: shown once set, and the form that sets or changes it. `onAccount` must be stable. */
export function CallsignSection({
  account,
  onAccount,
}: {
  account: Account;
  onAccount: (account: Account) => void;
}): ReactElement {
  // A set callsign defaults to the display chip; edit mode is opt-in via
  // "Change callsign".
  const [editingCallsign, setEditingCallsign] = useState(false);

  const [callsignInput, setCallsignInput] = useState("");
  const { state, run } = useAuthRequest(() => setCallsign(callsignInput));

  // The Save button unmounts under focus when the form closes, so focus is
  // handed to the Change callsign button that replaces it; but only focus
  // that was left behind. A user who moved on while the save was in flight
  // keeps their place.
  const changeCallsignRef = useRef<HTMLButtonElement>(null);
  const callsignSectionRef = useRef<HTMLElement>(null);
  const [focusChangeCallsign, setFocusChangeCallsign] = useState(false);

  // A layout effect, as the profile save's is: when both answers land in one render, this one is
  // applied first and the profile save's account is the one that stays.
  useLayoutEffect(() => {
    if (state.status === "success") {
      onAccount(state.data);
      setCallsignInput("");
      setEditingCallsign(false);
      const focused = document.activeElement;
      if (focused === document.body || callsignSectionRef.current?.contains(focused) === true) {
        setFocusChangeCallsign(true);
      }
      if (state.data.callsign !== null) {
        announce(callsignSavedMessage(state.data.callsign));
      }
    }
  }, [state, onAccount]);

  useEffect(() => {
    if (focusChangeCallsign && changeCallsignRef.current !== null) {
      changeCallsignRef.current.focus();
      setFocusChangeCallsign(false);
    }
  }, [focusChangeCallsign, account]);

  // Fast client-side feedback only (never authoritative — the server's
  // parse_callsign is); an implausible-looking value still submits on Save
  // so the server's specific rejection reason is what the user ultimately
  // sees.
  const trimmedInput = callsignInput.trim();
  const showsPlausibilityHint =
    trimmedInput.length > 0 && !isPlausibleCallsign(trimmedInput);

  // Edit mode is forced open until a callsign exists — there's no display
  // chip to show yet, so "Change callsign" would have nothing to toggle.
  const callsignEditOpen = account.callsign === null || editingCallsign;

  return (
    <section ref={callsignSectionRef} style={dividedSectionStyle}>
      <h2 style={eyebrowStyle}>Callsign</h2>
      {!callsignEditOpen && account.callsign !== null && (
        <div style={rowStyle}>
          <span className="mono" style={callsignChipStyle}>
            {account.callsign}
          </span>
          <span style={validFormatIndicatorStyle}>
            Valid format · self-asserted
          </span>
          <button
            ref={changeCallsignRef}
            type="button"
            onClick={() => setEditingCallsign(true)}
            style={{ ...secondaryButtonStyle, marginLeft: "auto" }}
          >
            Change callsign
          </button>
        </div>
      )}
      {callsignEditOpen && (
        <>
          <div style={rowStyle}>
            <input
              id="callsign"
              type="text"
              aria-label="Callsign"
              value={callsignInput}
              onChange={(event) => setCallsignInput(event.target.value)}
              disabled={state.status === "loading"}
              style={inputStyle}
            />
            <button
              type="button"
              onClick={() => void run()}
              disabled={state.status === "loading"}
              style={primaryButtonStyle}
            >
              Save callsign
            </button>
            {account.callsign !== null && (
              <button
                type="button"
                onClick={() => {
                  setEditingCallsign(false);
                  setCallsignInput("");
                }}
                style={secondaryButtonStyle}
              >
                Cancel
              </button>
            )}
          </div>
          {showsPlausibilityHint && (
            <p style={hintStyle}>
              That doesn&rsquo;t look like a callsign yet.
            </p>
          )}
          {state.status === "error" && (
            <p role="alert" style={errorStyle}>
              {messageForProblem(state.problem)}
            </p>
          )}
        </>
      )}
    </section>
  );
}
