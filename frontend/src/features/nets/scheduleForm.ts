// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { sentenceCase } from "./netEnums";
import type { Schedule } from "./netsApi";

/** The wire's schedule kinds, in the order the panel offers them. */
export const SCHEDULE_KINDS = ["one-off", "recurring"];
/** The wire's frequencies of a recurring rule. */
export const FREQUENCIES = ["daily", "weekly", "monthly"];
/** The wire's weekday tokens. */
export const WEEKDAYS = [
  "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday",
];

/** The browser's IANA timezone, the sensible default for a new schedule. */
const browserTimezone = (): string =>
  Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";

/** The timezone options for the schedule select — the full IANA list when the
 * runtime exposes it, else just the browser's own zone. */
export function timezoneOptions(): string[] {
  const supported =
    typeof Intl.supportedValuesOf === "function"
      ? Intl.supportedValuesOf("timeZone")
      : [];
  const tz = browserTimezone();
  return supported.length > 0
    ? supported
    : Array.from(new Set([tz, "UTC"]));
}

/** The IANA offset (in ms, UTC minus `timeZone`'s wall clock — negative for
 * zones behind UTC) that applies at the instant `at`, computed from `Intl`
 * only (no date library). */
function offsetMillisAt(at: Date, timeZone: string): number {
  const parts = new Intl.DateTimeFormat("en-US", {
    timeZone,
    hourCycle: "h23",
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  }).formatToParts(at);
  const get = (type: string): number =>
    Number(parts.find((p) => p.type === type)?.value ?? "0");
  // Reading midnight-hour "24" back as "00" the next day (some locales/tz
  // combinations render the last instant of a day as 24:00).
  const hour = get("hour") % 24;
  const wallAsUtc = Date.UTC(
    get("year"),
    get("month") - 1,
    get("day"),
    hour,
    get("minute"),
    get("second"),
  );
  return wallAsUtc - at.getTime();
}

/** Converts a `datetime-local` input's wall-clock value
 * ("YYYY-MM-DDTHH:MM[:SS]"), interpreted as local time IN `timeZone`, to an
 * RFC 3339 UTC instant string. `datetime-local` never carries an offset —
 * this is the one place that wall-clock-in-a-chosen-zone gets resolved to an
 * absolute instant before it reaches the wire, whose storage contract is a
 * UTC instant. Uses only `Intl` (no date library): a first-guess instant
 * from reading the wall-clock literally as UTC, corrected by the target
 * zone's offset, resolved a second time in case the guess crossed a DST
 * boundary relative to the actual instant. */
function zonedDateTimeToUtcRfc3339(localValue: string, timeZone: string): string {
  if (!localValue) {
    return "";
  }
  const naiveUtcGuess = new Date(
    localValue.length === 16 ? `${localValue}:00Z` : `${localValue}Z`,
  );
  if (Number.isNaN(naiveUtcGuess.getTime())) {
    return localValue;
  }
  const firstPass = new Date(
    naiveUtcGuess.getTime() - offsetMillisAt(naiveUtcGuess, timeZone),
  );
  const resolved = new Date(
    naiveUtcGuess.getTime() - offsetMillisAt(firstPass, timeZone),
  );
  return resolved.toISOString();
}

/** The inverse of [`zonedDateTimeToUtcRfc3339`]: renders an absolute UTC
 * instant as the `datetime-local` wall-clock value ("YYYY-MM-DDTHH:MM") it has
 * IN `timeZone`. Needed to hydrate the one-off control, whose stored form is a
 * UTC instant while its input is zone-local wall clock — without this the
 * panel would show the owner a different clock time than they set. */
function utcRfc3339ToZonedDateTime(iso: string, timeZone: string): string {
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) {
    return "";
  }
  const wall = new Date(at.getTime() + offsetMillisAt(at, timeZone));
  return wall.toISOString().slice(0, 16);
}

/** The schedule draft: every control's value, whichever kind is chosen. */
export type ScheduleFormState = {
  kind: string;
  timezone: string;
  oneOffStartAt: string;
  frequency: string;
  timeOfDay: string;
  weekday: string;
  dayOfMonth: string;
};

/** The schedule panel's starting values for a net that has none. Also the
 * fallback for fields a stored rule's kind does not carry. */
export function scheduleDefaults(): ScheduleFormState {
  return {
    kind: "recurring",
    timezone: browserTimezone(),
    oneOffStartAt: "",
    frequency: "weekly",
    timeOfDay: "20:00",
    weekday: "tuesday",
    dayOfMonth: "1",
  };
}

/** Builds the wire schedule from the schedule form, sending only the fields
 * the chosen kind/frequency needs (the server validates authoritatively). */
export function toSchedule(s: ScheduleFormState): Schedule {
  if (s.kind === "one-off") {
    return {
      kind: "one-off",
      timezone: s.timezone,
      oneOffStartAt: zonedDateTimeToUtcRfc3339(s.oneOffStartAt, s.timezone),
    };
  }
  return {
    kind: "recurring",
    timezone: s.timezone,
    frequency: s.frequency,
    timeOfDay: s.timeOfDay,
    ...(s.frequency === "weekly" ? { weekday: s.weekday } : {}),
    ...(s.frequency === "monthly" ? { dayOfMonth: s.dayOfMonth } : {}),
  };
}

/** Projects a STORED wire schedule onto the schedule form —
 * the inverse of [`toSchedule`]. Fields the stored kind does not carry keep
 * `defaults`, so switching kind in the UI still lands on sane values rather
 * than blanks; the one-off instant is converted back to wall clock in the
 * net's OWN timezone, not the browser's. */
export function fromSchedule(
  stored: Schedule,
  defaults: ScheduleFormState,
): ScheduleFormState {
  const timezone = stored.timezone || defaults.timezone;
  if (stored.kind === "one-off") {
    return {
      ...defaults,
      kind: "one-off",
      timezone,
      oneOffStartAt:
        stored.oneOffStartAt === undefined
          ? defaults.oneOffStartAt
          : utcRfc3339ToZonedDateTime(stored.oneOffStartAt, timezone),
    };
  }
  return {
    ...defaults,
    kind: "recurring",
    timezone,
    frequency: stored.frequency ?? defaults.frequency,
    timeOfDay: stored.timeOfDay ?? defaults.timeOfDay,
    weekday: stored.weekday ?? defaults.weekday,
    dayOfMonth: stored.dayOfMonth ?? defaults.dayOfMonth,
  };
}

/** The rail's Cadence for an existing net with no stored rule that the owner has not touched. */
export const CADENCE_NOT_SCHEDULED = "Not scheduled";

/** The rail's one-line cadence preview, built from the (possibly unsaved)
 * schedule draft — reads the same `schedule` state the Schedule fieldset
 * edits, so it previews before AND after a save.
 *
 * On the CREATE form the Schedule fieldset doesn't exist yet (the backend's
 * schedule endpoint needs a definition id, so it's edit-only, right after
 * the create form's "Create net" redirects there) — `schedule` state is
 * just its unset defaults, and showing a cadence built from them read as a
 * real, already-configured schedule when nothing has been set at all
 * (real bug: a brand-new net showed "Weekly · Tuesday 20:00" before the user
 * had ever touched a schedule control). `creating` short-circuits that. */
export function cadenceSummary(schedule: ScheduleFormState, creating: boolean, hasRule: boolean): string {
  if (creating) {
    return "Set after creating";
  }
  // The panel's starting values are a starting point, not a rule: an existing
  // net with nothing stored, and nothing changed yet, has no cadence to show.
  if (!hasRule) {
    return CADENCE_NOT_SCHEDULED;
  }
  if (schedule.kind === "one-off") {
    return "One-off";
  }
  const freq = sentenceCase(schedule.frequency);
  if (schedule.frequency === "weekly") {
    return `${freq} · ${sentenceCase(schedule.weekday)} ${schedule.timeOfDay}`;
  }
  if (schedule.frequency === "monthly") {
    return `${freq} · day ${schedule.dayOfMonth} ${schedule.timeOfDay}`;
  }
  return `${freq} · ${schedule.timeOfDay}`;
}
