// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useState } from "react";
import type { CSSProperties, ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import { tokens } from "../../ui/tokens/tokens";
import { useAuthRequest } from "../auth/useAuthRequest";
import { deleteAccount } from "./accountDeletionApi";
import {
  dividedSectionStyle,
  errorStyle,
  rowStyle,
  secondaryButtonStyle,
} from "./profileStyles";

// Danger zone: a persistent red/--sync-tinted card — the 15-minute
// undo copy is always visible, not just after the first Delete click.
const dangerZoneCardStyle: CSSProperties = {
  display: "flex",
  gap: "var(--space-3)",
  alignItems: "center",
  flexWrap: "wrap",
  padding: "var(--space-4)",
  border: "1px solid var(--sync-border)",
  background: "var(--sync-fill)",
  borderRadius: "var(--rounded-lg)",
};

const dangerZoneTitleStyle: CSSProperties = {
  fontSize: tokens.typography.body.fontSize,
  fontWeight: 700,
  color: "var(--sync-text)",
};

const dangerZoneDescriptionStyle: CSSProperties = {
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
  marginTop: "var(--space-1)",
};

const dangerButtonStyle: CSSProperties = {
  padding: "var(--space-2) var(--space-4)",
  background: "transparent",
  color: "var(--sync-text)",
  border: "1px solid var(--sync-border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  fontWeight: 700,
  cursor: "pointer",
};

// The confirm step is filled --sync-solid — the strongest destructive
// affordance, matching the red-tinted danger zone it lives in.
const confirmDeleteButtonStyle: CSSProperties = {
  padding: "var(--space-2) var(--space-4)",
  background: "var(--sync-solid)",
  color: "var(--on-accent)",
  border: "none",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  fontWeight: 700,
  cursor: "pointer",
};

/** The danger zone: a two-step account deletion. */
export function DeleteAccountSection({ onDeleted }: { onDeleted: () => void }): ReactElement {
  // Account self-deletion: its own request instance and a local two-step
  // confirm guard so a single click can never destroy the account.
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const { state: deleteState, run: runDelete } = useAuthRequest(deleteAccount);

  useEffect(() => {
    if (deleteState.status === "success") {
      onDeleted();
    }
  }, [deleteState, onDeleted]);

  return (
    <section style={dividedSectionStyle}>
      <div style={dangerZoneCardStyle}>
        <div style={{ flex: "1 1 200px" }}>
          <div style={dangerZoneTitleStyle}>Delete account</div>
          <div style={dangerZoneDescriptionStyle}>
            Removes your profile and future access. You have 15 minutes
            to sign back in and cancel it.
          </div>
        </div>
        {confirmingDelete ? (
          <div style={rowStyle}>
            <button
              type="button"
              onClick={() => void runDelete()}
              disabled={deleteState.status === "loading"}
              style={confirmDeleteButtonStyle}
            >
              Confirm deletion
            </button>
            <button
              type="button"
              onClick={() => setConfirmingDelete(false)}
              style={secondaryButtonStyle}
            >
              Keep my account
            </button>
          </div>
        ) : (
          <button
            type="button"
            onClick={() => setConfirmingDelete(true)}
            style={dangerButtonStyle}
          >
            Delete account
          </button>
        )}
      </div>
      {deleteState.status === "error" && (
        <p role="alert" style={errorStyle}>
          {messageForProblem(deleteState.problem)}
        </p>
      )}
    </section>
  );
}
