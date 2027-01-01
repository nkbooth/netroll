// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useState } from "react";
import type { CSSProperties, ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import { tokens } from "../../ui/tokens/tokens";
import type { Problem } from "../auth/authApi";
import { ProblemError } from "../auth/authApi";
import { controlStyle, errorStyle, fieldsetStyle, legendStyle } from "./netFormStyles";
import { addNetOwner, getNetDefinition, removeNetOwner, type Owner } from "./netsApi";

const chipRowStyle: CSSProperties = {
  listStyle: "none",
  padding: 0,
  margin: 0,
  display: "flex",
  flexWrap: "wrap",
  gap: "var(--space-2)",
  alignItems: "center",
};

const chipStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-2)",
  background: "var(--surface-2)",
  border: "1px solid var(--border)",
  borderRadius: "var(--rounded-md)",
  padding: "var(--space-1) var(--space-3)",
  fontSize: tokens.typography.meta.fontSize,
};

const youBadgeStyle: CSSProperties = {
  fontSize: tokens.typography.label.fontSize,
  fontWeight: 800,
  color: "var(--accent-ink)",
  background: "var(--self-fill)",
  border: "1px solid var(--self-border)",
  borderRadius: "5px",
  padding: "1px 6px",
};

const removeChipButtonStyle: CSSProperties = {
  background: "transparent",
  border: "none",
  color: "var(--text-muted)",
  cursor: "pointer",
  fontWeight: 700,
  fontSize: tokens.typography.body.fontSize,
  lineHeight: 1,
  padding: 0,
};

const addOwnerRowStyle: CSSProperties = {
  display: "flex",
  gap: "var(--space-2)",
  alignItems: "center",
};

const addOwnerButtonStyle: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: "var(--space-1)",
  background: "transparent",
  border: "1px dashed var(--border)",
  color: "var(--accent-ink)",
  borderRadius: "var(--rounded-md)",
  padding: "var(--space-2) var(--space-3)",
  fontSize: tokens.typography.meta.fontSize,
  fontWeight: 700,
  fontFamily: "inherit",
  cursor: "pointer",
};

/** The edit form's Owners fieldset. The list arrives with the definition, so its hook holds it. */
export function OwnersPanel({
  id,
  selfId,
  owners,
  onOwners,
}: {
  id: string;
  selfId: string | undefined;
  owners: Owner[];
  onOwners: (owners: Owner[]) => void;
}): ReactElement {
  const [addCallsign, setAddCallsign] = useState("");
  const [ownerBusy, setOwnerBusy] = useState(false);
  // An owner add/remove failure (e.g. /errors/last-owner) — surfaced via the
  // mapped alert message, never a hardcoded string.
  const [ownerError, setOwnerError] = useState<Problem | undefined | null>(
    null,
  );

  // Adding and removing both reload the owner set on success; a refusal
  // (e.g. /errors/last-owner) surfaces via the mapped alert.
  const reloadOwners = async () => {
    const def = await getNetDefinition(id);
    onOwners(def.owners);
  };

  const runOwnerOp = async (op: () => Promise<unknown>) => {
    setOwnerError(null);
    setOwnerBusy(true);
    try {
      await op();
      await reloadOwners();
    } catch (error: unknown) {
      setOwnerError(error instanceof ProblemError ? error.problem : undefined);
    } finally {
      setOwnerBusy(false);
    }
  };

  const handleAddOwner = () =>
    void runOwnerOp(async () => {
      await addNetOwner(id, addCallsign);
      setAddCallsign("");
    });

  const handleRemoveOwner = (accountId: string) =>
    void runOwnerOp(() => removeNetOwner(id, accountId));

  return (
    <fieldset style={fieldsetStyle}>
      <legend style={legendStyle}>Owners</legend>
      <ul style={chipRowStyle}>
        {owners.map((owner) => {
          const label = owner.callsign ?? owner.accountId;
          const isSelf = owner.accountId === selfId;
          return (
            <li key={owner.accountId} style={chipStyle}>
              <span className="mono">{label}</span>
              {isSelf && <span style={youBadgeStyle}>You</span>}
              <button
                type="button"
                aria-label={`Remove ${label}`}
                onClick={() => handleRemoveOwner(owner.accountId)}
                disabled={ownerBusy}
                style={removeChipButtonStyle}
              >
                ×
              </button>
            </li>
          );
        })}
      </ul>
      <div style={addOwnerRowStyle}>
        <input
          type="text"
          aria-label="Add co-owner by callsign"
          value={addCallsign}
          onChange={(event) => setAddCallsign(event.target.value)}
          disabled={ownerBusy}
          style={controlStyle}
        />
        <button
          type="button"
          onClick={handleAddOwner}
          disabled={ownerBusy}
          style={addOwnerButtonStyle}
        >
          + Add owner
        </button>
      </div>
      {ownerError !== null && (
        <p role="alert" style={errorStyle}>
          {messageForProblem(ownerError)}
        </p>
      )}
    </fieldset>
  );
}
