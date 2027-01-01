// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useState } from "react";
import type { CSSProperties, ReactElement } from "react";
import { useNavigate, useParams } from "react-router";

import { messageForProblem } from "../../errors/problemMessages";
import { Breadcrumb } from "../../ui/components/Breadcrumb";
import { Panel } from "../../ui/components/Panel";
import { tokens } from "../../ui/tokens/tokens";
import type { Account } from "../auth/authApi";
import { fetchCurrentAccount } from "../auth/authApi";
import { StartNetControl } from "../session/StartNetControl";
import { DefinitionFields } from "./DefinitionFields";
import { DeliveryPanel } from "./DeliveryPanel";
import { OwnersPanel } from "./OwnersPanel";
import { SchedulePanel } from "./SchedulePanel";
import { VisibilityPicker } from "./VisibilityPicker";
import { rfRow } from "./connectionRows";
import { sentenceCase } from "./netEnums";
import {
  controlStyle,
  errorStyle,
  fieldStyle,
  labelStyle,
  primaryButtonStyle,
} from "./netFormStyles";
import { netPermalink } from "./netPermalink";
import { netFormDestination } from "./netsGate";
import { cadenceSummary } from "./scheduleForm";
import { useNetDefinitionForm } from "./useNetDefinitionForm";
import { useNetSchedule } from "./useNetSchedule";

const pageStyle: CSSProperties = {
  maxWidth: "1040px",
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

// ---- Design-handoff (3a) layout chrome: card body, two-column form + rail ----

const panelStyle: CSSProperties = {
  padding: "var(--space-5)",
  marginBottom: "var(--space-5)",
};

const columnsStyle: CSSProperties = {
  display: "flex",
  flexWrap: "wrap",
  gap: "var(--space-6)",
  alignItems: "flex-start",
};

const formColumnStyle: CSSProperties = {
  flex: "1 1 480px",
  minWidth: 0,
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-5)",
};

const railStyle: CSSProperties = {
  flex: "0 1 300px",
  minWidth: "260px",
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-4)",
  position: "sticky",
  top: "var(--space-6)",
};

const railCardStyle: CSSProperties = {
  background: "var(--surface-2)",
  border: "1px solid var(--border)",
  borderRadius: "var(--rounded-lg)",
  padding: "var(--space-4)",
};

const railHeadingStyle: CSSProperties = {
  ...labelStyle,
  marginBottom: "var(--space-3)",
};

const summaryBodyStyle: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-2)",
  fontSize: tokens.typography.meta.fontSize,
};

const summaryRowStyle: CSSProperties = {
  display: "flex",
  justifyContent: "space-between",
  gap: "var(--space-2)",
};

const summaryValueStyle: CSSProperties = { color: "var(--text)" };

const actionStackStyle: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-2)",
};

const startSessionCaptionStyle: CSSProperties = {
  ...labelStyle,
  marginBottom: "var(--space-1)",
};

const cancelButtonStyle: CSSProperties = {
  background: "transparent",
  border: "none",
  color: "var(--text-muted)",
  padding: "var(--space-1)",
  fontWeight: 700,
  fontSize: tokens.typography.meta.fontSize,
  fontFamily: "inherit",
  cursor: "pointer",
};

/**
 * Create/edit surface for a net definition. One component serves
 * both `/nets/new` (create) and `/nets/:id/edit` (edit, prefilled). Gated on
 * consent + callsign (net creation is the first callsign-gated action) —
 * a signed-out/unconsented/callsign-less visitor is redirected. The server's
 * field-level `detail` is what surfaces a specific validation message.
 *
 * Layout follows the design handoff's "3a" spec: a bordered card holding a
 * fieldset-grouped form (Identity/Operating/Geography/Schedule/Owners) beside
 * a sticky rail (visibility radio-cards, a live summary, and the Save/Cancel
 * action stack) — real product surface not shown in the mock (delivery
 * config, share link, reveal-once secret, occurrences) stays intact below.
 */
export function NetDefinitionFormPage(): ReactElement {
  const navigate = useNavigate();
  const { id } = useParams();

  // undefined = still loading /me; null = signed out.
  const [account, setAccount] = useState<Account | null | undefined>(undefined);
  const allowed = account !== undefined && netFormDestination(account) === null;
  const definition = useNetDefinitionForm(id, account);
  const schedule = useNetSchedule(allowed ? id : undefined);

  useEffect(() => {
    let cancelled = false;
    fetchCurrentAccount()
      .then((result) => {
        if (!cancelled) {
          setAccount(result);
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
  }, []);

  useEffect(() => {
    if (account === undefined) {
      return;
    }
    const destination = netFormDestination(account);
    if (destination !== null) {
      void navigate(destination, { replace: true });
    }
  }, [account, navigate]);

  if (account === undefined || netFormDestination(account) !== null) {
    // Redirect effect is in flight; render nothing rather than a flash.
    return <main style={pageStyle} />;
  }

  const {
    form,
    setField,
    version,
    linkToken,
    owners,
    setOwners,
    loadError,
    connectionRows,
    connectionRowError,
    changeConnections,
    honeypot,
    setHoneypot,
    state,
    busy,
    saveBlocked,
    save,
  } = definition;
  const creating = id === undefined;

  // Cancel just returns the visitor to wherever they came from (My Nets, a
  // net's edit page, etc.) — there is no unsaved-draft concept to discard.
  const handleCancel = () => navigate(-1);
  const currentPageLabel = creating ? "New net" : "Edit net";

  const summaryRfRow = rfRow(connectionRows);
  const summaryRf = {
    frequency: summaryRfRow?.plannedFrequency ?? null,
    bandMode:
      summaryRfRow === null
        ? null
        : `${summaryRfRow.band} · ${summaryRfRow.mode}`,
  };

  return (
    <main style={pageStyle}>
      <Breadcrumb
        items={[
          { label: "Nets", href: "/" },
          { label: "My Nets", href: "/my-nets" },
          { label: currentPageLabel },
        ]}
      />
      {!creating && version !== null && (
        <p style={labelStyle}>Version {version}</p>
      )}
      {loadError && (
        <p role="alert" style={errorStyle}>
          {messageForProblem(loadError.problem)}
        </p>
      )}

      <Panel style={panelStyle}>
        <div style={columnsStyle}>
          <form
            style={formColumnStyle}
            onSubmit={(event) => event.preventDefault()}
          >
            <h1 style={headingStyle}>{currentPageLabel}</h1>

            <DefinitionFields
              form={form}
              setField={setField}
              busy={busy}
              connectionRows={connectionRows}
              connectionRowError={connectionRowError}
              changeConnections={changeConnections}
            />

            {id !== undefined && <SchedulePanel state={schedule} />}

            {id !== undefined && (
              <OwnersPanel
                id={id}
                selfId={account?.id}
                owners={owners}
                onOwners={setOwners}
              />
            )}

            {creating && (
              <input
                type="text"
                name="hp_field"
                aria-label="Leave this field blank"
                tabIndex={-1}
                autoComplete="off"
                value={honeypot}
                onChange={(event) => setHoneypot(event.target.value)}
                style={{
                  position: "absolute",
                  left: "-9999px",
                  width: "1px",
                  height: "1px",
                  overflow: "hidden",
                }}
              />
            )}
          </form>

          <aside style={railStyle}>
            <div style={railCardStyle}>
              <div style={railHeadingStyle}>Visibility</div>
              <VisibilityPicker
                value={form.visibility}
                onChange={setField("visibility")}
                disabled={busy}
              />
            </div>

            <div style={railCardStyle}>
              <div style={railHeadingStyle}>Summary</div>
              <div role="region" aria-label="Summary" style={summaryBodyStyle}>
                {/* Read off the connection list, never off `form`: an
                    internet-only net has no frequency to summarise, and a
                    frequency shown here must be one of the ways in on the list. */}
                <div style={summaryRowStyle}>
                  <span style={labelStyle}>Frequency</span>
                  <span className="mono" style={summaryValueStyle}>
                    {summaryRf.frequency === null
                      ? "—"
                      : `${summaryRf.frequency} MHz`}
                  </span>
                </div>
                <div style={summaryRowStyle}>
                  <span style={labelStyle}>Band · mode</span>
                  <span style={summaryValueStyle}>
                    {summaryRf.bandMode ?? "—"}
                  </span>
                </div>
                <div style={summaryRowStyle}>
                  <span style={labelStyle}>Type</span>
                  <span style={summaryValueStyle}>
                    {sentenceCase(form.netType)}
                  </span>
                </div>
                <div style={summaryRowStyle}>
                  <span style={labelStyle}>Cadence</span>
                  <span style={summaryValueStyle}>
                    {cadenceSummary(schedule.schedule, creating, schedule.hasRule)}
                  </span>
                </div>
              </div>
            </div>

            <div style={actionStackStyle}>
              <button
                type="button"
                onClick={save}
                disabled={saveBlocked}
                style={primaryButtonStyle}
              >
                {creating ? "Create net" : "Save changes"}
              </button>
              {creating && (
                <p style={startSessionCaptionStyle}>
                  You&apos;ll set the schedule (date/time, recurrence) on the
                  next screen, right after creating.
                </p>
              )}
              {!creating && id !== undefined && (
                <div>
                  <p style={startSessionCaptionStyle}>Start a live session</p>
                  <StartNetControl definitionId={id} />
                </div>
              )}
              <button
                type="button"
                onClick={handleCancel}
                style={cancelButtonStyle}
              >
                Cancel
              </button>
              {state.status === "error" && connectionRowError === null && (
                <p data-testid="save-error" role="alert" style={errorStyle}>
                  {messageForProblem(state.problem)}
                </p>
              )}
            </div>
          </aside>
        </div>
      </Panel>

      {!creating && linkToken !== null && (
        <label style={{ ...fieldStyle, marginBottom: "var(--space-4)" }}>
          <span style={labelStyle}>Share link</span>
          <input
            type="text"
            readOnly
            aria-label="Share link"
            value={`${window.location.origin}${netPermalink(linkToken)}`}
            style={controlStyle}
          />
        </label>
      )}

      {id !== undefined && <DeliveryPanel id={id} />}
    </main>
  );
}
