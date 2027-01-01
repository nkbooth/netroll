// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useState } from "react";
import type { CSSProperties, ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import { tokens } from "../../ui/tokens/tokens";
import { signOutGeneration } from "../auth/accountStore";
import { ProblemError } from "../auth/authApi";
import type { Account, Problem } from "../auth/authApi";
import { removeAvatar, uploadAvatar } from "./profileApi";
import type { ProfileForm } from "./useProfileForm";
import {
  errorStyle,
  fieldCaptionStyle,
  fieldWrapStyle,
  hintStyle,
  primaryButtonStyle,
  rowStyle,
  secondaryButtonStyle,
  stackedFieldInputStyle,
} from "./profileStyles";

/** Image types the picker offers, matching what the server's byte-sniffing
 * accepts — an OS dialog that offers a PDF only to have it refused is a worse
 * experience than not offering it. */
const AVATAR_ACCEPT = "image/png,image/jpeg,image/webp,image/gif";

/** Path prefix of avatars this instance stores itself (mirrors the backend's
 * `netroll_domain::avatar::AVATAR_PATH_PREFIX`). */
const STORED_AVATAR_PREFIX = "/avatars/";

// Identity header band: the page puts it before the divided sections, its own
// border-bottom standing in for the first section's divider.
const headerBandStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: "var(--space-4)",
  flexWrap: "wrap",
  padding: "var(--space-5)",
  borderBottom: "1px solid var(--border)",
  // The tonal header band every framed surface opens with; the panel clips it
  // flush to the rounded corners.
  background: "var(--head-grad)",
};

const avatarSize = "64px";

const avatarImageStyle: CSSProperties = {
  width: avatarSize,
  height: avatarSize,
  borderRadius: "var(--rounded-xl)",
  objectFit: "cover",
  flex: "0 0 auto",
};

// Gradient tile shown in place of a real avatar image — accent-tinted so it
// still reads as "this account" even with no photo set.
const avatarTileStyle: CSSProperties = {
  width: avatarSize,
  height: avatarSize,
  borderRadius: "var(--rounded-xl)",
  background: "linear-gradient(135deg, var(--accent-deep), var(--accent))",
  color: "var(--on-accent)",
  display: "inline-flex",
  alignItems: "center",
  justifyContent: "center",
  fontSize: tokens.typography.sessionTitle.fontSizePhone,
  fontWeight: tokens.typography.wordmark.fontWeight,
  flex: "0 0 auto",
};

const identityNameRowStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: "var(--space-3)",
  flexWrap: "wrap",
};

const identityNameStyle: CSSProperties = {
  fontSize: tokens.typography.sessionTitle.fontSize,
  fontWeight: tokens.typography.sessionTitle.fontWeight,
  letterSpacing: tokens.typography.sessionTitle.letterSpacing,
};

const identityCallsignChipStyle: CSSProperties = {
  fontFamily: tokens.typography.mono.fontFamily,
  letterSpacing: tokens.typography.mono.letterSpacing,
  fontSize: tokens.typography.body.fontSize,
  fontWeight: tokens.typography.wordmark.fontWeight,
  color: "var(--accent-ink)",
  background: "var(--self-fill)",
  border: "1px solid var(--self-border)",
  borderRadius: "var(--rounded-sm)",
  padding: "var(--space-1) var(--space-3)",
};

const metaLineStyle: CSSProperties = {
  fontSize: tokens.typography.meta.fontSize,
  color: "var(--text-muted)",
  marginTop: "var(--space-1)",
};

const gridMetaStyle: CSSProperties = {
  fontFamily: tokens.typography.mono.fontFamily,
  letterSpacing: tokens.typography.mono.letterSpacing,
};

const identityMainStyle: CSSProperties = {
  flex: "1 1 180px",
  minWidth: "160px",
};

/**
 * Derives a 1-2 character initials tile label from the account's display
 * name, falling back to the callsign, then to a bare "?" placeholder — used
 * by the avatar-fallback tile.
 */
function initialsFor(
  displayName: string | null,
  callsign: string | null,
): string {
  const source = displayName?.trim() || callsign?.trim() || "";
  if (source === "") {
    return "?";
  }
  const words = source.split(/\s+/).filter(Boolean);
  if (words.length === 1) {
    return words[0].slice(0, 2).toUpperCase();
  }
  return (words[0][0] + words[words.length - 1][0]).toUpperCase();
}

/** The header band: who this account is, and the avatar's own upload, removal and URL. */
export function IdentityHeader({
  account,
  form,
  onAccount,
}: {
  account: Account;
  form: ProfileForm;
  onAccount: (account: Account) => void;
}): ReactElement {
  // The custom-avatar URL that failed to load, if any — when it matches the
  // account's current avatarUrl we fall back to the initials tile. Tracking
  // the failed URL (not a bare boolean) both prevents an error loop and lets
  // a later valid avatar recover.
  const [failedAvatarSrc, setFailedAvatarSrc] = useState<string | null>(null);
  // The avatar-URL editing capability lives behind "Change avatar" rather
  // than dominating the identity header.
  const [editingAvatar, setEditingAvatar] = useState(false);
  // Upload/remove are their own in-flight + error state, separate from the
  // profile PUT: a refused image must not read as "saving your profile failed".
  const [avatarBusy, setAvatarBusy] = useState(false);
  const [avatarProblem, setAvatarProblem] = useState<Problem | undefined>();

  /** True when the account's avatar is a file THIS instance stores (as opposed
   * to an externally-hosted URL) — the only case "Remove avatar" applies to. */
  const hasStoredAvatar = (account.avatarUrl ?? "").startsWith(
    STORED_AVATAR_PREFIX,
  );

  /** Uploads a picked file, reflecting the server's account body on success.
   * The previous avatar stays on screen if the image is refused. */
  const onUploadAvatar = async (file: File): Promise<void> => {
    setAvatarBusy(true);
    setAvatarProblem(undefined);
    // An avatar answer outlives Profile, so it alone needs the guard: one that
    // began before a sign-out must not put that account back in the header.
    // Load and the saves publish from mounted effects, which the sign-out's
    // navigation away has already unmounted.
    const generation = signOutGeneration();
    try {
      const updated = await uploadAvatar(file);
      if (signOutGeneration() !== generation) {
        return;
      }
      onAccount(updated);
      form.prefill(updated);
      // A previously-failed avatar src must not keep forcing the initials
      // tile once a new image is in effect.
      setFailedAvatarSrc(null);
    } catch (error: unknown) {
      setAvatarProblem(
        error instanceof ProblemError ? error.problem : undefined,
      );
    } finally {
      setAvatarBusy(false);
    }
  };

  /** Removes the stored avatar, falling back to the Gravatar. */
  const onRemoveAvatar = async (): Promise<void> => {
    setAvatarBusy(true);
    setAvatarProblem(undefined);
    const generation = signOutGeneration();
    try {
      const updated = await removeAvatar();
      if (signOutGeneration() !== generation) {
        return;
      }
      onAccount(updated);
      form.prefill(updated);
      setFailedAvatarSrc(null);
    } catch (error: unknown) {
      setAvatarProblem(
        error instanceof ProblemError ? error.problem : undefined,
      );
    } finally {
      setAvatarBusy(false);
    }
  };

  const showAvatarImage =
    account.avatarUrl !== null && failedAvatarSrc !== account.avatarUrl;
  const initials = initialsFor(account.displayName, account.callsign);

  const hasMetaLine = Boolean(account.location) || Boolean(account.grid);

  return (
    <div style={headerBandStyle} data-identity-band>
      {showAvatarImage ? (
        // referrerPolicy avoids leaking Profile's URL to whatever host
        // serves the custom avatar image.
        <img
          src={account.avatarUrl as string}
          onError={() => setFailedAvatarSrc(account.avatarUrl)}
          alt="Your avatar"
          referrerPolicy="no-referrer"
          style={avatarImageStyle}
        />
      ) : (
        // Decorative — the name right beside it already announces the
        // account, so the tile itself carries no accessible name.
        <span aria-hidden="true" style={avatarTileStyle}>
          {initials}
        </span>
      )}
      <div style={identityMainStyle}>
        <div style={identityNameRowStyle}>
          <span style={identityNameStyle}>
            {account.displayName ?? "Unnamed operator"}
          </span>
          {account.callsign !== null && (
            <span className="mono" style={identityCallsignChipStyle}>
              {account.callsign}
            </span>
          )}
        </div>
        {hasMetaLine && (
          <div style={metaLineStyle}>
            {account.location}
            {account.location && account.grid && " · "}
            {account.grid && (
              <span style={gridMetaStyle}>{account.grid}</span>
            )}
            {/* No "joined <date>" segment: Account carries no
                createdAt/joinedAt field. */}
          </div>
        )}
      </div>
      <button
        type="button"
        onClick={() => setEditingAvatar((value) => !value)}
        style={secondaryButtonStyle}
      >
        Change avatar
      </button>
      {editingAvatar && (
        <div style={{ flexBasis: "100%" }}>
          {/* Uploading a file is the primary path — a native picker, which
              is what "change avatar" means to everyone. `accept` keeps the
              OS dialog from offering files the server will refuse. */}
          <label style={fieldWrapStyle}>
            <span style={fieldCaptionStyle}>Choose an image</span>
            <input
              type="file"
              accept={AVATAR_ACCEPT}
              onChange={(event) => {
                const file = event.target.files?.[0];
                // Reset the input so re-picking the SAME file after a
                // failure still fires a change event.
                event.target.value = "";
                if (file) {
                  void onUploadAvatar(file);
                }
              }}
              disabled={avatarBusy}
              style={stackedFieldInputStyle}
            />
            <span style={hintStyle}>
              PNG, JPEG, WebP, or GIF, up to 1&nbsp;MB.
            </span>
          </label>

          {avatarProblem !== undefined && (
            <p role="alert" style={errorStyle}>
              {messageForProblem(avatarProblem)}
            </p>
          )}

          {/* Only offered when there is a file of ours to remove — an
              externally-hosted URL is cleared through the URL field. */}
          {hasStoredAvatar && (
            <button
              type="button"
              onClick={() => void onRemoveAvatar()}
              disabled={avatarBusy}
              style={{ ...secondaryButtonStyle, marginTop: "var(--space-3)" }}
            >
              Remove avatar
            </button>
          )}

          {/* The URL field stays for an externally-hosted image (the
              original capability); uploading simply supersedes it. */}
          <div style={{ ...rowStyle, marginTop: "var(--space-4)" }}>
            <label style={fieldWrapStyle}>
              <span style={fieldCaptionStyle}>Or link an image URL</span>
              <input
                type="text"
                aria-label="Avatar URL"
                value={form.avatarUrl}
                onChange={(event) => form.setAvatarUrl(event.target.value)}
                disabled={form.state.status === "loading"}
                style={stackedFieldInputStyle}
              />
            </label>
            <button
              type="button"
              onClick={() => void form.save()}
              disabled={form.state.status === "loading"}
              style={primaryButtonStyle}
            >
              Save avatar
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
