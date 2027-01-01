// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useCallback, useLayoutEffect, useState } from "react";

import type { Account } from "../auth/authApi";
import { useAuthRequest } from "../auth/useAuthRequest";
import type { AuthRequestState } from "../auth/useAuthRequest";
import { updateProfile } from "./profileApi";

/** The editable profile fields, and the one save that sends all of them. */
export interface ProfileForm {
  readonly displayName: string;
  readonly location: string;
  readonly grid: string;
  readonly avatarUrl: string;
  readonly setDisplayName: (value: string) => void;
  readonly setLocation: (value: string) => void;
  readonly setGrid: (value: string) => void;
  readonly setAvatarUrl: (value: string) => void;
  /** Replaces every draft field with the account's own values. */
  readonly prefill: (loaded: Account) => void;
  readonly state: AuthRequestState<Account>;
  readonly save: () => Promise<void>;
}

/**
 * The profile draft. Two places edit it, the identity header (avatar URL) and Display & location,
 * because the server replaces all four fields in one request. `onAccount` must be stable.
 */
export function useProfileForm(onAccount: (account: Account) => void): ProfileForm {
  const [displayNameInput, setDisplayNameInput] = useState("");
  const [locationInput, setLocationInput] = useState("");
  const [gridInput, setGridInput] = useState("");
  const [avatarUrlInput, setAvatarUrlInput] = useState("");

  const prefillProfileInputs = useCallback((loaded: Account): void => {
    setDisplayNameInput(loaded.displayName ?? "");
    setLocationInput(loaded.location ?? "");
    setGridInput(loaded.grid ?? "");
    setAvatarUrlInput(loaded.avatarUrl ?? "");
  }, []);

  // Blank-after-trim means "clear" — a blanked input does what it says.
  const fieldValue = (input: string): string | null => {
    const trimmed = input.trim();
    return trimmed === "" ? null : trimmed;
  };
  const { state: profileState, run: runProfile } = useAuthRequest(() =>
    updateProfile({
      displayName: fieldValue(displayNameInput),
      location: fieldValue(locationInput),
      grid: fieldValue(gridInput),
      avatarUrl: fieldValue(avatarUrlInput),
    }),
  );

  // A layout effect, because the page's own effects run after its sections'. When this answer lands
  // in one render with a deletion or a QRZ change, it must be applied before theirs, or the header
  // would show the deleted account as signed in, or the page the old QRZ state.
  useLayoutEffect(() => {
    if (profileState.status === "success") {
      onAccount(profileState.data);
      // Re-sync inputs so server normalization (the canonical grid) shows.
      prefillProfileInputs(profileState.data);
    }
  }, [profileState, onAccount, prefillProfileInputs]);

  return {
    displayName: displayNameInput,
    location: locationInput,
    grid: gridInput,
    avatarUrl: avatarUrlInput,
    setDisplayName: setDisplayNameInput,
    setLocation: setLocationInput,
    setGrid: setGridInput,
    setAvatarUrl: setAvatarUrlInput,
    prefill: prefillProfileInputs,
    state: profileState,
    save: runProfile,
  };
}
