// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import type { ProfileForm } from "./useProfileForm";
import {
  errorStyle,
  eyebrowStyle,
  fieldCaptionStyle,
  fieldWrapStyle,
  primaryButtonStyle,
  stackedFieldInputStyle,
} from "./profileStyles";

/** Display name, location and grid square. */
export function DisplayLocationSection({ form }: { form: ProfileForm }): ReactElement {
  const profileFields: ReadonlyArray<{
    label: string;
    value: string;
    set: (value: string) => void;
  }> = [
    { label: "Display name", value: form.displayName, set: form.setDisplayName },
    { label: "Location", value: form.location, set: form.setLocation },
    { label: "Grid square", value: form.grid, set: form.setGrid },
  ];

  return (
    <section>
      <h2 style={eyebrowStyle}>Display &amp; location</h2>
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          gap: "var(--space-3)",
          marginBottom: "var(--space-3)",
        }}
      >
        {profileFields.map((field) => (
          <label key={field.label} style={fieldWrapStyle}>
            <span style={fieldCaptionStyle}>{field.label}</span>
            <input
              type="text"
              value={field.value}
              onChange={(event) => field.set(event.target.value)}
              disabled={form.state.status === "loading"}
              style={stackedFieldInputStyle}
            />
          </label>
        ))}
      </div>
      <button
        type="button"
        onClick={() => void form.save()}
        disabled={form.state.status === "loading"}
        style={primaryButtonStyle}
      >
        Save profile
      </button>
      {form.state.status === "error" && (
        <p role="alert" style={errorStyle}>
          {messageForProblem(form.state.problem)}
        </p>
      )}
    </section>
  );
}
