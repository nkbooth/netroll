// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import { absoluteLocalTime } from "../../ui/util/humanizeTime";
import { PanelLoadFailure } from "./PanelLoadFailure";
import { SegmentedControl } from "./SegmentedControl";
import { sentenceCase } from "./netEnums";
import {
  controlStyle,
  errorStyle,
  fieldStyle,
  fieldsetStyle,
  gridStyle,
  labelStyle,
  legendStyle,
  panelPendingStyle,
  primaryButtonStyle,
  secondaryButtonStyle,
} from "./netFormStyles";
import { FREQUENCIES, SCHEDULE_KINDS, WEEKDAYS, timezoneOptions } from "./scheduleForm";
import type { NetSchedule } from "./useNetSchedule";

/** The edit form's Schedule fieldset. The page holds its state: the rail describes the same draft. */
export function SchedulePanel({ state }: { state: NetSchedule }): ReactElement {
  const { schedule, load, occurrences, busy, error, setField, save, clear, retry } = state;
  return (
    <fieldset style={fieldsetStyle}>
      <legend style={legendStyle}>Schedule</legend>
      <div style={fieldStyle}>
        <span style={labelStyle}>Schedule kind</span>
        <SegmentedControl
          legend="Schedule kind"
          value={schedule.kind}
          onChange={setField("kind")}
          options={SCHEDULE_KINDS.map((value) => ({
            value,
            label: sentenceCase(value),
          }))}
          disabled={busy}
        />
      </div>
      <div style={gridStyle}>
        <label style={fieldStyle}>
          <span style={labelStyle}>Timezone</span>
          <select
            aria-label="Timezone"
            value={schedule.timezone}
            onChange={(event) =>
              setField("timezone")(event.target.value)
            }
            disabled={busy}
            style={controlStyle}
          >
            {timezoneOptions().map((tz) => (
              <option key={tz} value={tz}>
                {tz}
              </option>
            ))}
          </select>
        </label>
        {schedule.kind === "one-off" && (
          <label style={fieldStyle}>
            <span style={labelStyle}>Start (local date &amp; time)</span>
            <input
              type="datetime-local"
              aria-label="One-off start"
              value={schedule.oneOffStartAt}
              onChange={(event) =>
                setField("oneOffStartAt")(event.target.value)
              }
              disabled={busy}
              style={controlStyle}
            />
          </label>
        )}
        {schedule.kind === "recurring" && (
          <>
            <label style={fieldStyle}>
              <span style={labelStyle}>Frequency</span>
              <select
                aria-label="Frequency"
                value={schedule.frequency}
                onChange={(event) =>
                  setField("frequency")(event.target.value)
                }
                disabled={busy}
                style={controlStyle}
              >
                {FREQUENCIES.map((option) => (
                  <option key={option} value={option}>
                    {option}
                  </option>
                ))}
              </select>
            </label>
            <label style={fieldStyle}>
              <span style={labelStyle}>Time of day (HH:MM)</span>
              <input
                type="time"
                aria-label="Time of day"
                value={schedule.timeOfDay}
                onChange={(event) =>
                  setField("timeOfDay")(event.target.value)
                }
                disabled={busy}
                style={controlStyle}
              />
            </label>
            {schedule.frequency === "weekly" && (
              <label style={fieldStyle}>
                <span style={labelStyle}>Weekday</span>
                <select
                  aria-label="Weekday"
                  value={schedule.weekday}
                  onChange={(event) =>
                    setField("weekday")(event.target.value)
                  }
                  disabled={busy}
                  style={controlStyle}
                >
                  {WEEKDAYS.map((option) => (
                    <option key={option} value={option}>
                      {option}
                    </option>
                  ))}
                </select>
              </label>
            )}
            {schedule.frequency === "monthly" && (
              <label style={fieldStyle}>
                <span style={labelStyle}>Day of month</span>
                <input
                  type="number"
                  min={1}
                  max={31}
                  aria-label="Day of month"
                  value={schedule.dayOfMonth}
                  onChange={(event) =>
                    setField("dayOfMonth")(event.target.value)
                  }
                  disabled={busy}
                  style={controlStyle}
                />
              </label>
            )}
          </>
        )}
      </div>
      <div style={{ display: "flex", gap: "var(--space-2)" }}>
        <button
          type="button"
          onClick={save}
          disabled={busy || load.status !== "loaded"}
          style={primaryButtonStyle}
        >
          Save schedule
        </button>
        <button
          type="button"
          onClick={clear}
          disabled={busy || load.status !== "loaded"}
          style={secondaryButtonStyle}
        >
          Clear schedule
        </button>
      </div>
      {load.status === "loading" && (
        <p role="status" style={panelPendingStyle}>
          Loading this net's saved schedule…
        </p>
      )}
      {load.status === "failed" && (
        <PanelLoadFailure
          problem={load.problem}
          onRetry={retry}
        />
      )}
      {error !== null && (
        <p role="alert" style={errorStyle}>
          {messageForProblem(error)}
        </p>
      )}
      <h3 style={{ ...labelStyle, margin: 0 }}>
        Upcoming occurrences
      </h3>
      <ul
        aria-label="Upcoming occurrences"
        style={{ listStyle: "none", padding: 0, margin: 0 }}
      >
        {occurrences.map((occ) => (
          <li key={occ.id}>{absoluteLocalTime(occ.scheduledStartAt)}</li>
        ))}
      </ul>
    </fieldset>
  );
}
