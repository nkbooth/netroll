// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useCallback, useEffect, useRef, useState } from "react";
import type { CSSProperties, ReactElement } from "react";
import { useNavigate } from "react-router";

import { tokens } from "../../ui/tokens/tokens";
import { Panel } from "../../ui/components/Panel";
import type { Account } from "../auth/authApi";
import { publishAccount, useAccount } from "../auth/accountStore";
import { fetchCurrentAccount } from "../auth/authApi";
import { gateDecision } from "../consent/consentGate";
import { CallsignSection } from "./CallsignSection";
import { DataExportSection } from "./DataExportSection";
import { DeleteAccountSection } from "./DeleteAccountSection";
import { DisplayLocationSection } from "./DisplayLocationSection";
import { EmailSection } from "./EmailSection";
import { IdentityHeader } from "./IdentityHeader";
import { QrzCredentialsSection } from "./QrzCredentialsSection";
import { RecentCheckInsSection } from "./RecentCheckInsSection";
import { profileDestination } from "./profileGate";
import { useCheckInHistory } from "./useCheckInHistory";
import { useProfileForm } from "./useProfileForm";

const pageStyle: CSSProperties = {
  // The content measure every other surface shares (DESIGN.md § Layout). The
  // sections' field rows flex-wrap into it, so the page grows columns with the
  // viewport instead of staying a fixed narrow strip beside 1200px pages.
  maxWidth: "1200px",
  margin: "0 auto",
  padding: "var(--space-6) var(--space-page-x)",
  fontSize: tokens.typography.body.fontSize,
  lineHeight: tokens.typography.body.lineHeight,
};

const headingStyle: CSSProperties = {
  fontSize: tokens.typography.sessionTitle.fontSize,
  fontWeight: tokens.typography.sessionTitle.fontWeight,
  letterSpacing: tokens.typography.sessionTitle.letterSpacing,
  margin: "0 0 var(--space-4)",
};

const bodyColumnStyle: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-6)",
  padding: "var(--space-5)",
};

/** Profile surface: loads the account, steers away whoever may not see it, and lays out the sections. */
export function ProfilePage(): ReactElement {
  const navigate = useNavigate();

  // undefined = still loading /me; null = signed out.
  const [account, setAccount] = useState<Account | null | undefined>(
    undefined,
  );

  // The header's Sign out publishes `null`; a Profile still drawn after it
  // would be an editable page for nobody, so it leaves as its own Delete does.
  const known = useAccount();
  const knownRef = useRef(known);
  useEffect(() => {
    const was = knownRef.current;
    knownRef.current = known;
    if (was !== null && was !== undefined && known === null) {
      void navigate("/sign-in", { replace: true });
    }
  }, [known, navigate]);

  const onAccount = useCallback((next: Account): void => {
    setAccount(next);
    publishAccount(next);
  }, []);
  // Not published: the shared store has never followed this flag.
  const onCredentialsSet = useCallback((credentialsSet: boolean): void => {
    setAccount((prev) => (prev ? { ...prev, qrzCredentialsSet: credentialsSet } : prev));
  }, []);
  const onDeleted = useCallback((): void => {
    // The delete revoked every session — the user is signed out
    // everywhere. Clear local state and land on /sign-in, from which a
    // fresh magic link within the window cancels the deletion (undelete).
    setAccount(null);
    publishAccount(null);
    void navigate("/sign-in", { replace: true });
  }, [navigate]);

  const form = useProfileForm(onAccount);
  const { prefill } = form;
  useEffect(() => {
    let cancelled = false;
    fetchCurrentAccount()
      .then((result) => {
        if (!cancelled) {
          setAccount(result);
          publishAccount(result);
          // Prefill alongside the account so the form never renders empty
          // first. Only here, on profile-save success and on an avatar
          // answer — a callsign save's account refresh must not clobber
          // in-progress edits.
          if (result !== null) {
            prefill(result);
          }
        }
      })
      .catch(() => {
        if (!cancelled) {
          setAccount(null);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [prefill]);

  useEffect(() => {
    if (account === undefined) {
      return;
    }
    const destination = profileDestination(gateDecision(account));
    if (destination === "/consent") {
      void navigate(destination, {
        replace: true,
        state: { returnTo: "/profile" },
      });
    } else if (destination !== null) {
      void navigate(destination, { replace: true });
    }
  }, [account, navigate]);

  // Above the early return, so the list loads beside the account and not after it; below the load
  // effect, so the account is asked for first.
  const history = useCheckInHistory();

  if (account === undefined || account === null || account.consentRequired) {
    // Redirect effects are in flight; render nothing rather than a flash.
    return <main style={pageStyle} />;
  }

  return (
    <main style={pageStyle}>
      <h1 style={headingStyle}>Profile</h1>
      <Panel>
        <IdentityHeader account={account} form={form} onAccount={onAccount} />
        <div style={bodyColumnStyle}>
          <DisplayLocationSection form={form} />
          <CallsignSection account={account} onAccount={onAccount} />
          <EmailSection email={account.email} />
          <QrzCredentialsSection
            credentialsSet={account.qrzCredentialsSet}
            onCredentialsSet={onCredentialsSet}
          />
          <RecentCheckInsSection history={history} />
          <DataExportSection />
          <DeleteAccountSection onDeleted={onDeleted} />
        </div>
      </Panel>
    </main>
  );
}
