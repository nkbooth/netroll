// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/**
 * Client half of the honeypot + timing bot mitigation. A protected form fetches a signed,
 * timestamped token when it renders and sends it, with an always-empty honeypot field, on submit;
 * the server verifies both. With mitigation disabled the server's token is `null` and none is sent.
 */

import { requestJsonOrNull } from "../../api/client";

/** Bot-mitigation fields attached to a protected form submission. */
export interface BotMitigationFields {
  /**
   * The honeypot value the form holds — empty for a human, filled by a bot.
   * Named `hpField` rather than something like `website`/`url`, which some
   * password managers/privacy extensions autofill into hidden inputs
   * regardless of visibility because the name matches a known profile field.
   */
  hpField: string;
  /** The signed form token; omitted when mitigation is disabled. */
  formToken?: string;
}

/** One attempt at `GET /api/form-tokens`. `ok: false` covers a network
 * failure, a timeout and a non-2xx response — the caller may retry any of them. */
type FormTokenAttempt =
  | { ok: true; token: string | null }
  | { ok: false };

async function attemptFetchFormToken(): Promise<FormTokenAttempt> {
  try {
    const body = await requestJsonOrNull<{ formToken: string | null }>("/api/form-tokens", "refused");
    return body === null ? { ok: false } : { ok: true, token: body.formToken ?? null };
  } catch {
    return { ok: false };
  }
}

// Fail-open asymmetry, deliberately kept: the SERVER treats an absent token as
// unconditionally a bot and drops the submission with a success-shaped response.
// So a failed token read on an instance with mitigation ENABLED silently loses a
// genuine submission. The single retry below narrows that window without
// server-side state, and a resubmit usually heals a transient failure.

/**
 * Fetches a form token, or `null` when mitigation is disabled on the instance
 * or the read failed twice. Fail-open by design: it never rejects.
 *
 * Retries ONCE on a failure (network error, timeout, non-2xx), so a blip does
 * not masquerade as "mitigation disabled". A form that holds Submit for the
 * token therefore waits for at most two bounds. Does NOT retry a well-formed
 * `{ formToken: null }` response — that is mitigation genuinely being off.
 */
export async function fetchFormToken(): Promise<string | null> {
  const first = await attemptFetchFormToken();
  if (first.ok) {
    return first.token;
  }
  const second = await attemptFetchFormToken();
  return second.ok ? second.token : null;
}

/**
 * Merges the bot-mitigation fields into a request body: the honeypot value the
 * form currently holds, plus the token when one was issued. Pure — the single
 * place the wire shape is assembled, so both call sites and their tests agree.
 */
export function withBotMitigation<T extends object>(
  body: T,
  formToken: string | null,
  honeypot: string,
): T & BotMitigationFields {
  return {
    ...body,
    hpField: honeypot,
    ...(formToken !== null ? { formToken } : {}),
  };
}
