// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useId, useRef, useState } from "react";
import type { ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import type { Problem } from "../auth/authApi";
import { ProblemError } from "../auth/authApi";
import { PanelLoadFailure } from "./PanelLoadFailure";
import {
  controlStyle,
  errorStyle,
  fieldStyle,
  labelStyle,
  panelPendingStyle,
  primaryButtonStyle,
  secondaryButtonStyle,
} from "./netFormStyles";
import { clearDeliveryConfig, getDeliveryConfig, setDeliveryConfig } from "./netsApi";
import { PANEL_LOADED, PANEL_LOADING, failedLoad, type PanelLoad } from "./panelLoad";

/** The server's identity comparison: trimmed, ASCII letters lowercased. Not
 * `toLowerCase`, which also folds non-ASCII letters the server leaves alone.
 * Trimmed because an email input strips only ASCII whitespace from its value,
 * so a pasted non-breaking space stays in the row while the save sends, and
 * the server names, the trimmed address. */
function normalizeEmail(value: string): string {
  return value.trim().replace(/[A-Z]/g, (letter) => letter.toLowerCase());
}

/** The addresses a delivery save was refused for, normalized, or none. */
function refusedRecipients(problem: Problem | undefined | null): ReadonlySet<string> {
  if (problem?.type !== "/errors/delivery-recipient-not-staff") {
    return new Set();
  }
  return new Set(problem.refusedEmails ?? []);
}

/** One net's delivery targets: their load, the unsaved draft and their writes. */
export function DeliveryPanel({ id }: { id: string }): ReactElement {
  const [deliveryEmails, setDeliveryEmails] = useState<string[]>([]);
  const [webhookUrl, setWebhookUrl] = useState("");
  // The Discord channel webhook. Held and rendered exactly like
  // `webhookUrl` — same visibility, no masking, no write-only flag — because two
  // adjacent URL fields with different read semantics is how the next author
  // gets one of them wrong.
  const [discordWebhookUrl, setDiscordWebhookUrl] = useState("");
  const [webhookSecretSet, setWebhookSecretSet] = useState(false);
  // The reveal-once minted secret — non-null only immediately after a save that
  // minted one, so the owner can copy it. Never re-fetched.
  const [revealedSecret, setRevealedSecret] = useState<string | null>(null);
  const [deliveryBusy, setDeliveryBusy] = useState(false);
  const [deliveryError, setDeliveryError] = useState<Problem | undefined | null>(
    null,
  );
  // The delivery PUT is a full replace built from the fields above, so a save
  // over a panel that never loaded erases every stored target, and a cleared
  // generic webhook also drops its signing secret, which is never shown again.
  // Only `loaded` may write.
  const [deliveryLoad, setDeliveryLoad] = useState<PanelLoad>(PANEL_LOADING);
  // The same latest-read-wins guard as `scheduleRequest` in `useNetSchedule`.
  const deliveryRequest = useRef(0);
  // The same latest-write-wins guard as `scheduleWrite` there. Here a late
  // answer could also show one net's one-time signing secret on another.
  const deliveryWrite = useRef(0);
  const deliveryErrorId = useId();

  // Reads the delivery config into the panel. The plaintext secret is never in
  // this read — only whether one is set. Everything the panel shows is cleared
  // first, for the same reused-instance reason as `loadSchedule` in
  // `useNetSchedule`: net A's targets left on screen while net B's read is
  // pending or failed would be savable onto B.
  const loadDelivery = (netId: string): void => {
    deliveryRequest.current += 1;
    const request = deliveryRequest.current;
    deliveryWrite.current += 1;
    setDeliveryBusy(false);
    setDeliveryLoad(PANEL_LOADING);
    setDeliveryEmails([]);
    setWebhookUrl("");
    setDiscordWebhookUrl("");
    setWebhookSecretSet(false);
    setRevealedSecret(null);
    setDeliveryError(null);
    getDeliveryConfig(netId)
      .then((config) => {
        if (request !== deliveryRequest.current) {
          return;
        }
        setDeliveryEmails(config.emails);
        setWebhookUrl(config.webhookUrl ?? "");
        setDiscordWebhookUrl(config.discordWebhookUrl ?? "");
        setWebhookSecretSet(config.webhookSecretSet);
        setDeliveryLoad(PANEL_LOADED);
      })
      .catch((error: unknown) => {
        if (request === deliveryRequest.current) {
          setDeliveryLoad(failedLoad(error));
        }
      });
  };

  useEffect(() => {
    loadDelivery(id);
    // `loadDelivery` is re-created every render and reads only setters and
    // refs; listing it would re-run the load on every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id]);

  // One email input per entry;
  // add/remove mutate the list. A saved webhook that mints a secret surfaces
  // the reveal-once panel; a config-time refusal surfaces via the mapped alert.
  const setEmailAt = (index: number) => (value: string) =>
    setDeliveryEmails((prev) => prev.map((e, i) => (i === index ? value : e)));
  const addEmail = () => setDeliveryEmails((prev) => [...prev, ""]);
  const removeEmailAt = (index: number) =>
    setDeliveryEmails((prev) => prev.filter((_, i) => i !== index));

  const refusedEmails = refusedRecipients(deliveryError);

  const handleSaveDelivery = () =>
    void (async () => {
      deliveryWrite.current += 1;
      const write = deliveryWrite.current;
      setDeliveryError(null);
      setRevealedSecret(null);
      setDeliveryBusy(true);
      try {
        const trimmedUrl = webhookUrl.trim();
        const trimmedDiscordUrl = discordWebhookUrl.trim();
        const result = await setDeliveryConfig(id, {
          emails: deliveryEmails.map((e) => e.trim()).filter((e) => e !== ""),
          webhookUrl: trimmedUrl === "" ? null : trimmedUrl,
          discordWebhookUrl:
            trimmedDiscordUrl === "" ? null : trimmedDiscordUrl,
        });
        if (write === deliveryWrite.current) {
          setDeliveryEmails(result.emails);
          setWebhookUrl(result.webhookUrl ?? "");
          setDiscordWebhookUrl(result.discordWebhookUrl ?? "");
          setWebhookSecretSet(result.webhookSecretSet);
          // Present ONLY when this save minted a fresh secret — reveal it once.
          if (result.webhookSecret !== undefined) {
            setRevealedSecret(result.webhookSecret);
          }
        }
      } catch (error: unknown) {
        if (write === deliveryWrite.current) {
          setDeliveryError(
            error instanceof ProblemError ? error.problem : undefined,
          );
        }
      } finally {
        if (write === deliveryWrite.current) {
          setDeliveryBusy(false);
        }
      }
    })();

  const handleClearDelivery = () =>
    void (async () => {
      deliveryWrite.current += 1;
      const write = deliveryWrite.current;
      setDeliveryError(null);
      setRevealedSecret(null);
      setDeliveryBusy(true);
      try {
        await clearDeliveryConfig(id);
        if (write === deliveryWrite.current) {
          setDeliveryEmails([]);
          setWebhookUrl("");
          setDiscordWebhookUrl("");
          setWebhookSecretSet(false);
        }
      } catch (error: unknown) {
        if (write === deliveryWrite.current) {
          setDeliveryError(
            error instanceof ProblemError ? error.problem : undefined,
          );
        }
      } finally {
        if (write === deliveryWrite.current) {
          setDeliveryBusy(false);
        }
      }
    })();

  return (
    <section style={{ marginBottom: "var(--space-4)" }}>
      <h2 style={{ ...labelStyle, marginBottom: "var(--space-2)" }}>
        Delivery
      </h2>
      <p style={{ ...labelStyle, marginBottom: "var(--space-2)" }}>
        When a session of this net closes, its summary is delivered to these
        targets. Emails go only to the net&apos;s owners and to accounts
        holding net control, logger or relay on any of its sessions, past ones
        included, at the address they sign in with. Leave them all empty for no
        delivery.
      </p>
      <div style={{ marginBottom: "var(--space-3)" }}>
        <span style={labelStyle}>Delivery emails</span>
        <ul style={{ listStyle: "none", padding: 0, margin: "var(--space-1) 0 0" }}>
          {deliveryEmails.map((email, index) => {
            // Keyed on the value, not the row, so a mark follows its
            // address when a row above it is removed.
            const refused = refusedEmails.has(normalizeEmail(email));
            return (
            <li
              key={index}
              style={{
                display: "flex",
                gap: "var(--space-2)",
                alignItems: "center",
                marginBottom: "var(--space-1)",
              }}
            >
              <input
                type="email"
                aria-label={`Delivery email ${index + 1}`}
                aria-invalid={refused ? true : undefined}
                aria-describedby={refused ? deliveryErrorId : undefined}
                value={email}
                onChange={(event) => setEmailAt(index)(event.target.value)}
                disabled={deliveryBusy}
                style={{ ...controlStyle, flex: "1 1 240px" }}
              />
              <button
                type="button"
                aria-label={`Remove delivery email ${index + 1}`}
                onClick={() => removeEmailAt(index)}
                disabled={deliveryBusy}
                style={secondaryButtonStyle}
              >
                Remove
              </button>
            </li>
            );
          })}
        </ul>
        <button
          type="button"
          onClick={addEmail}
          disabled={deliveryBusy}
          style={{ ...secondaryButtonStyle, marginTop: "var(--space-1)" }}
        >
          Add email
        </button>
      </div>
      <label style={{ ...fieldStyle, marginBottom: "var(--space-2)" }}>
        <span style={labelStyle}>Webhook URL</span>
        <input
          type="url"
          aria-label="Webhook URL"
          value={webhookUrl}
          onChange={(event) => setWebhookUrl(event.target.value)}
          disabled={deliveryBusy}
          style={controlStyle}
        />
      </label>
      <label style={{ ...fieldStyle, marginBottom: "var(--space-2)" }}>
        <span style={labelStyle}>Discord webhook URL</span>
        <input
          type="url"
          aria-label="Discord webhook URL"
          value={discordWebhookUrl}
          onChange={(event) => setDiscordWebhookUrl(event.target.value)}
          disabled={deliveryBusy}
          style={controlStyle}
        />
      </label>
      <p style={{ ...labelStyle, marginBottom: "var(--space-2)" }}>
        A Discord webhook URL is a credential — treat it like a password.
        Anyone who has it can post to that channel. If it leaks, delete the
        webhook in Discord and create a new one. NetRoll posts a short
        announcement with a link back to the session, never the roster.
      </p>
      <p style={{ ...labelStyle, marginBottom: "var(--space-2)" }}>
        A webhook URL is checked for obvious problems when you save, but that
        is not a guarantee: it is re-checked against safety rules at the
        moment each summary is actually sent, and delivery can still be
        refused then.
      </p>
      {webhookSecretSet && revealedSecret === null && (
        <p data-testid="webhook-secret-set" style={labelStyle}>
          A webhook signing secret is set for this net.
        </p>
      )}
      {revealedSecret !== null && (
        <div
          data-testid="webhook-secret-reveal"
          style={{
            border: "1px solid var(--border)",
            borderRadius: "var(--rounded-md)",
            padding: "var(--space-3)",
            marginBottom: "var(--space-2)",
          }}
        >
          <p style={labelStyle}>
            Copy this webhook signing secret now — it is shown only once and
            cannot be retrieved again. Use it to verify the signature on
            delivered payloads.
          </p>
          <div style={{ display: "flex", gap: "var(--space-2)" }}>
            <input
              type="text"
              readOnly
              aria-label="Webhook signing secret"
              value={revealedSecret}
              style={{ ...controlStyle, flex: "1 1 240px" }}
            />
            <button
              type="button"
              aria-label="Copy webhook signing secret"
              onClick={() => {
                void navigator.clipboard?.writeText(revealedSecret);
              }}
              style={secondaryButtonStyle}
            >
              Copy
            </button>
          </div>
        </div>
      )}
      <div style={{ display: "flex", gap: "var(--space-2)" }}>
        <button
          type="button"
          onClick={handleSaveDelivery}
          disabled={deliveryBusy || deliveryLoad.status !== "loaded"}
          style={primaryButtonStyle}
        >
          Save delivery
        </button>
        <button
          type="button"
          onClick={handleClearDelivery}
          disabled={deliveryBusy || deliveryLoad.status !== "loaded"}
          style={secondaryButtonStyle}
        >
          Clear delivery
        </button>
      </div>
      {deliveryLoad.status === "loading" && (
        <p role="status" style={panelPendingStyle}>
          Loading this net's delivery targets…
        </p>
      )}
      {deliveryLoad.status === "failed" && (
        <PanelLoadFailure
          problem={deliveryLoad.problem}
          onRetry={() => loadDelivery(id)}
        />
      )}
      {deliveryError !== null && (
        <p id={deliveryErrorId} role="alert" style={errorStyle}>
          {messageForProblem(deliveryError)}
        </p>
      )}
    </section>
  );
}
