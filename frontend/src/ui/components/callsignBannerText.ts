// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

/** One form of the callsign banner's sentence, split around its link. */
export interface CallsignBannerForm {
  readonly lead: string;
  readonly link: string;
  readonly tail: string;
}

/** The banner's visible word, which also names its region. */
export const CALLSIGN_BANNER_LABEL = "Warning";

/** The sentence at 640 px and wider. */
export const CALLSIGN_BANNER_LONG: CallsignBannerForm = {
  lead: "No callsign is set in your profile, so many features are unavailable. Visit ",
  link: "your profile",
  tail: " and set a callsign to have full access to NetRoll.",
};

/** The sentence below 640 px. */
export const CALLSIGN_BANNER_SHORT: CallsignBannerForm = {
  lead: "No callsign set. Set one in ",
  link: "your profile",
  tail: ".",
};
