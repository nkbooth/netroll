// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useId } from "react";
import type { CSSProperties, MouseEvent, ReactElement } from "react";
import { Link, useLocation } from "react-router";

import type { Account } from "../../features/auth/authApi";
import { BREAKPOINT_DESKTOP } from "../layout/responsive";
import { useViewportWidth } from "../layout/useViewportWidth";
import { tokens } from "../tokens/tokens";
import { CALLSIGN_BANNER_LABEL, CALLSIGN_BANNER_LONG, CALLSIGN_BANNER_SHORT } from "./callsignBannerText";

const PROFILE_PATH = "/profile";
const CALLSIGN_FIELD_ID = "callsign";

// `--warn` is the dark `warn` and the light `warn-light` per theme, so one
// mix gives DESIGN.md's 5% wash in both.
const sectionStyle: CSSProperties = {
  background: "color-mix(in srgb, var(--warn) 5%, transparent)",
  borderBottom: "1px solid var(--border)",
  color: "var(--text)",
  padding: "var(--space-3) var(--space-page-x)",
  fontSize: tokens.typography.body.fontSize,
  lineHeight: tokens.typography.body.lineHeight,
};

const rowStyle: CSSProperties = {
  maxWidth: "1200px",
  margin: "0 auto",
  display: "flex",
  alignItems: "baseline",
  gap: "var(--space-2)",
};

const glyphStyle: CSSProperties = { color: "var(--warn)", flex: "none" };
const sentenceStyle: CSSProperties = { margin: 0, overflowWrap: "anywhere" };
const labelStyle: CSSProperties = { fontWeight: 700 };
const linkStyle: CSSProperties = { color: "var(--text)", textDecoration: "underline" };

/**
 * The app shell's caution for a signed-in account with no callsign: static,
 * not dismissible and with no live role, so it is read where it sits rather
 * than announced. On Profile its link takes focus to the callsign field. It
 * waits for consent: until then Profile only sends the account back to the gate.
 */
export function CallsignBanner({ account }: { readonly account: Account | null }): ReactElement | null {
  const labelId = useId();
  const width = useViewportWidth();
  const { pathname } = useLocation();

  if (account === null || account.callsign !== null || account.consentRequired) {
    return null;
  }

  const form = width >= BREAKPOINT_DESKTOP ? CALLSIGN_BANNER_LONG : CALLSIGN_BANNER_SHORT;
  // The router matches Profile with a trailing slash and in any case.
  const onProfile = pathname.replace(/\/$/, "").toLowerCase() === PROFILE_PATH;
  // Fragment navigation does not move focus, and a repeat activation changes
  // nothing the browser would react to, so the field is focused by hand.
  const focusField = (event: MouseEvent<HTMLAnchorElement>): void => {
    // A modified click opens the link elsewhere; this tab's focus stays put.
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) {
      return;
    }
    document.getElementById(CALLSIGN_FIELD_ID)?.focus();
  };

  return (
    <section aria-labelledby={labelId} style={sectionStyle}>
      <div style={rowStyle}>
        <span aria-hidden="true" style={glyphStyle}>
          ⚠
        </span>
        <p style={sentenceStyle}>
          {/* The colon is bold with the word but outside the id, so the
              region's name stays the bare word. */}
          <span style={labelStyle}>
            <span id={labelId}>{CALLSIGN_BANNER_LABEL}</span>:
          </span>{" "}
          {form.lead}
          <Link
            to={onProfile ? `${PROFILE_PATH}#${CALLSIGN_FIELD_ID}` : PROFILE_PATH}
            onClick={onProfile ? focusField : undefined}
            style={linkStyle}
          >
            {form.link}
          </Link>
          {form.tail}
        </p>
      </div>
    </section>
  );
}
