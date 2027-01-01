// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { ReactElement } from "react";

import { ConnectionListEditor } from "./ConnectionListEditor";
import { SegmentedControl } from "./SegmentedControl";
import type { FormState } from "./definitionForm";
import { CATEGORIES, NET_TYPES, sentenceCase } from "./netEnums";
import {
  controlStyle,
  fieldStyle,
  fieldsetStyle,
  gridStyle,
  labelStyle,
  legendStyle,
} from "./netFormStyles";
import type { NetDefinitionForm } from "./useNetDefinitionForm";

/** The definition's own fieldsets: Identity, Operating, Ways to reach this net and Geography. */
export function DefinitionFields({
  form,
  setField: set,
  busy,
  connectionRows,
  connectionRowError,
  changeConnections,
}: Pick<
  NetDefinitionForm,
  "form" | "setField" | "busy" | "connectionRows" | "connectionRowError" | "changeConnections"
>): ReactElement {
  const textField = (label: string, key: keyof FormState) => (
    <label style={fieldStyle}>
      <span style={labelStyle}>{label}</span>
      <input
        type="text"
        aria-label={label}
        value={form[key]}
        onChange={(event) => set(key)(event.target.value)}
        disabled={busy}
        style={controlStyle}
      />
    </label>
  );

  /** A multi-line field for prose (the net's description): same chrome as
   * `textField`, but tall enough to read what you are typing. */
  const textAreaField = (label: string, key: keyof FormState, rows = 4) => (
    <label style={{ ...fieldStyle, flexBasis: "100%" }}>
      <span style={labelStyle}>{label}</span>
      <textarea
        aria-label={label}
        rows={rows}
        value={form[key]}
        onChange={(event) => set(key)(event.target.value)}
        disabled={busy}
        style={{ ...controlStyle, resize: "vertical", minHeight: "88px" }}
      />
    </label>
  );

  const selectField = (
    label: string,
    key: keyof FormState,
    options: string[],
    includeBlank = false,
  ) => (
    <label style={fieldStyle}>
      <span style={labelStyle}>{label}</span>
      <select
        aria-label={label}
        value={form[key]}
        onChange={(event) => set(key)(event.target.value)}
        disabled={busy}
        style={controlStyle}
      >
        {includeBlank && <option value="">—</option>}
        {options.map((option) => (
          <option key={option} value={option}>
            {option}
          </option>
        ))}
      </select>
    </label>
  );

  return (
    <>
      <fieldset style={fieldsetStyle}>
        <legend style={legendStyle}>Identity</legend>
        {textField("Title", "title")}
        {textAreaField("Description", "description")}
        <div style={gridStyle}>
          {selectField("Category", "netCategory", CATEGORIES)}
          <div style={fieldStyle}>
            <span style={labelStyle}>Type</span>
            <SegmentedControl
              legend="Type"
              value={form.netType}
              onChange={set("netType")}
              options={NET_TYPES.map((value) => ({
                value,
                label: sentenceCase(value),
              }))}
              disabled={busy}
            />
          </div>
        </div>
      </fieldset>

      <fieldset style={fieldsetStyle}>
        <legend style={legendStyle}>Operating</legend>
        {textField("Expected duration (minutes)", "expectedDuration")}
      </fieldset>

      {/* Frequency, band, mode and the repeater details are each ONE
          connection's facts, so they are typed per connection here — on
          create as on edit. A second, flat place to type
          them would be a second source of truth for the same fact. */}
      <fieldset style={fieldsetStyle}>
        <legend style={legendStyle}>Ways to reach this net</legend>
        <ConnectionListEditor
          rows={connectionRows}
          onChange={changeConnections}
          disabled={busy}
          rowError={connectionRowError}
        />
      </fieldset>

      <fieldset style={fieldsetStyle}>
        <legend style={legendStyle}>Geography</legend>
        <div style={gridStyle}>
          {textField("Country", "country")}
          {textField("State", "state")}
          {textField("Grid square", "grid")}
        </div>
      </fieldset>
    </>
  );
}
