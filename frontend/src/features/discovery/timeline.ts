// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { KIND_LABELS } from "../nets/connectionPresentation";
import type { ConnectionKind } from "../nets/connectionPresentation";
import type { DiscoveryFilters, DiscoveryNet } from "./discoveryApi";

/** The Discovery Timeline's time windows, in display order. */
export type SectionId = "onAir" | "nextHour" | "laterToday" | "tomorrow" | "thisWeek";

/** The orders a visitor can pick for rows inside each section. */
export type SortKey = "time" | "name" | "category" | "type";

/** Every sort key, in the order the Sort control offers them. */
export const SORT_KEYS: readonly SortKey[] = ["time", "name", "category", "type"];

/** One net placed on the timeline, and whether its session is live now. */
export interface TimelineEntry {
  readonly net: DiscoveryNet;
  readonly live: boolean;
}

/** One time window of the timeline and the nets that start in it. */
export interface TimelineSection {
  readonly id: SectionId;
  readonly label: string;
  readonly entries: readonly TimelineEntry[];
}

/** The viewer's zone and locale; omitted fields fall back to the browser's. */
export interface ViewerClock {
  readonly timeZone?: string;
  readonly locale?: string;
}

const MINUTE_MS = 60_000;
const HOUR_MS = 60 * MINUTE_MS;
const LAST_DAY = 7;

const SECTION_LABELS: Readonly<Record<SectionId, string>> = {
  onAir: "On the air",
  nextHour: "Next hour",
  laterToday: "Later today",
  tomorrow: "Tomorrow",
  thisWeek: "This week",
};

const SECTION_ORDER: readonly SectionId[] = ["onAir", "nextHour", "laterToday", "tomorrow", "thisWeek"];

/** Calendar date (y, m, d) of an instant in a zone, as a UTC-midnight epoch so
 * two of them subtract to a whole number of days. */
function calendarDay(instant: Date, timeZone: string | undefined): number {
  const parts = new Intl.DateTimeFormat("en-US", {
    timeZone,
    year: "numeric",
    month: "numeric",
    day: "numeric",
  }).formatToParts(instant);
  const field = (type: string): number => Number(parts.find((p) => p.type === type)?.value);
  return Date.UTC(field("year"), field("month") - 1, field("day"));
}

function daysBetween(from: Date, to: Date, timeZone: string | undefined): number {
  return Math.round((calendarDay(to, timeZone) - calendarDay(from, timeZone)) / (24 * HOUR_MS));
}

function upcomingSection(start: Date, now: Date, timeZone: string | undefined): SectionId | null {
  const gap = start.getTime() - now.getTime();
  if (gap < 0) {
    // Past its start but not started: hidden until the session goes live.
    return null;
  }
  if (gap <= HOUR_MS) {
    return "nextHour";
  }
  const days = daysBetween(now, start, timeZone);
  if (days === 0) {
    return "laterToday";
  }
  if (days === 1) {
    return "tomorrow";
  }
  return days <= LAST_DAY ? "thisWeek" : null;
}

/**
 * Places live and upcoming nets into the five Timeline sections, in the
 * viewer's local time. Every live net is On the air; an upcoming net sits in
 * the first window that contains its start, is hidden once its start passes
 * without a session, and is dropped beyond day 7. All five sections are
 * always returned, in order, so empty windows can say so.
 */
export function buildTimeline(
  activeNow: readonly DiscoveryNet[],
  upcoming: readonly DiscoveryNet[],
  now: Date,
  clock: ViewerClock = {},
): TimelineSection[] {
  const buckets = new Map<SectionId, TimelineEntry[]>(SECTION_ORDER.map((id) => [id, []]));
  const liveOccurrences = new Set(activeNow.map((net) => net.occurrenceId));

  for (const net of activeNow) {
    buckets.get("onAir")?.push({ net, live: true });
  }
  for (const net of upcoming) {
    if (liveOccurrences.has(net.occurrenceId)) {
      continue;
    }
    const section = upcomingSection(new Date(net.scheduledStartAt), now, clock.timeZone);
    if (section !== null) {
      buckets.get(section)?.push({ net, live: false });
    }
  }

  return SECTION_ORDER.map((id) => ({ id, label: SECTION_LABELS[id], entries: buckets.get(id) ?? [] }));
}

function duration(ms: number): string {
  const totalMinutes = Math.floor(ms / MINUTE_MS);
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  if (hours === 0) {
    return `${minutes} min`;
  }
  return minutes === 0 ? `${hours} hr` : `${hours} hr ${minutes} min`;
}

function clockTime(instant: Date, locale: string | undefined, timeZone: string | undefined): string {
  return new Intl.DateTimeFormat(locale, { timeZone, hour: "numeric", minute: "2-digit" }).format(instant);
}

function weekday(instant: Date, timeZone: string | undefined): string {
  return new Intl.DateTimeFormat("en-US", { timeZone, weekday: "short" }).format(instant);
}

function utcClock(instant: Date): string {
  const pad = (n: number): string => String(n).padStart(2, "0");
  return `${pad(instant.getUTCHours())}:${pad(instant.getUTCMinutes())}Z`;
}

const SORT_FIELD: Readonly<Record<Exclude<SortKey, "time">, (net: DiscoveryNet) => string>> = {
  name: (net) => net.title,
  category: (net) => net.netCategory,
  type: (net) => net.netType,
};

/** Orders a section's rows by the chosen key, ties broken by start time. */
export function sortWithinSection(entries: readonly TimelineEntry[], key: SortKey): TimelineEntry[] {
  const byTime = (a: TimelineEntry, b: TimelineEntry): number =>
    Date.parse(a.net.scheduledStartAt) - Date.parse(b.net.scheduledStartAt) ||
    a.net.occurrenceId.localeCompare(b.net.occurrenceId);
  if (key === "time") {
    return [...entries].sort(byTime);
  }
  const field = SORT_FIELD[key];
  return [...entries].sort((a, b) => field(a.net).localeCompare(field(b.net)) || byTime(a, b));
}

/** The active filters, summarized for headings and phrased for empty states. */
export interface FilterDescription {
  /** Space-joined, for section headings: "2m FM CT". */
  readonly summary: string;
  /** Dot-joined, for the breadcrumb and page title: "2m · FM · CT". */
  readonly crumb: string;
  /** For empty-state sentences: "on 2m FM in CT". */
  readonly phrase: string;
}

/**
 * Summarizes the active filters for section headings ("2m FM CT") and phrases
 * them for an empty On the air ("on 2m FM in CT"). Radio data keeps its case;
 * a connection kind is named in words. Null when no filter is set.
 */
export function describeFilters(filters: DiscoveryFilters): FilterDescription | null {
  const kindLabel =
    filters.kind === undefined ? undefined : (KIND_LABELS[filters.kind as ConnectionKind] ?? filters.kind);
  const present = (values: readonly (string | undefined)[]): string =>
    values.filter((value): value is string => value !== undefined && value !== "").join(" ");
  const connection = present([filters.band, filters.mode, kindLabel]);
  const other = present([filters.q === undefined ? undefined : `"${filters.q}"`, filters.category, filters.type]);
  const place = present([filters.grid, filters.state, filters.country]);
  const summary = present([connection, other, place]);
  const crumbParts = [
    filters.band,
    filters.mode,
    kindLabel,
    filters.q === undefined ? undefined : `"${filters.q}"`,
    filters.category,
    filters.type,
    filters.grid,
    filters.state,
    filters.country,
  ].filter((value): value is string => value !== undefined && value !== "");
  if (summary === "") {
    return null;
  }
  const phrase = present([
    connection === "" ? undefined : `on ${connection}`,
    other === "" ? undefined : `matching ${other}`,
    place === "" ? undefined : `in ${place}`,
  ]);
  return { summary, crumb: crumbParts.join(" · "), phrase };
}

const ANNOUNCED_AS: Readonly<Record<SectionId, string>> = {
  onAir: "on the air",
  nextHour: "next hour",
  laterToday: "later today",
  tomorrow: "tomorrow",
  thisWeek: "this week",
};

/**
 * The status-region sentence after a filter or sort change settles: the total
 * and every window's count, zeros included, so a listener hears the whole
 * shape. When nothing matches it names the filters instead. A cut window is
 * named too: the live list is cut before it is filtered, so "0 on the air"
 * under a cut does not mean no live net matches.
 */
export function announcementFor(
  sections: readonly TimelineSection[],
  filters: DiscoveryFilters,
  truncated: { readonly activeNow: boolean; readonly upcoming: boolean },
): string {
  const total = sections.reduce((sum, section) => sum + section.entries.length, 0);
  const description = describeFilters(filters);
  if (total === 0 && description !== null && !truncated.activeNow && !truncated.upcoming) {
    return `No nets match ${description.summary}`;
  }
  const counts = sections.map((section) => `${section.entries.length} ${ANNOUNCED_AS[section.id]}`).join(", ");
  const cutWindows = [truncated.activeNow && ANNOUNCED_AS.onAir, truncated.upcoming && ANNOUNCED_AS.thisWeek].filter(Boolean);
  const suffix = cutWindows.length > 0 ? `; more ${cutWindows.join(" and ")} than shown` : "";
  return `${total} nets: ${counts}${suffix}`;
}

/** The time rail's lines for one row: a live net's elapsed time, or an
 * upcoming net's local clock, UTC clock (with its own weekday when the UTC day
 * differs) and, today only, the relative time; a weekday leads beyond today. */
export type RailParts =
  | { readonly kind: "live"; readonly elapsed: string }
  | {
      readonly kind: "upcoming";
      readonly day: string | null;
      readonly clock: string;
      readonly utc: string;
      readonly utcDay: string | null;
      readonly relative: string | null;
    };

/** Splits a row's start into the time rail's lines; see {@link RailParts}. */
export function railParts(net: DiscoveryNet, live: boolean, now: Date, clock: ViewerClock = {}): RailParts {
  const start = new Date(net.scheduledStartAt);
  if (live) {
    // Stand-in: the discovery read carries no actual session start, so elapsed
    // time runs from the scheduled start until the API exposes the real one.
    return { kind: "live", elapsed: `${duration(Math.max(0, now.getTime() - start.getTime()))} in` };
  }
  const today = daysBetween(now, start, clock.timeZone) === 0;
  const utcDiffers = calendarDay(start, "UTC") !== calendarDay(start, clock.timeZone);
  return {
    kind: "upcoming",
    day: today ? null : weekday(start, clock.timeZone),
    clock: clockTime(start, clock.locale, clock.timeZone),
    utc: utcClock(start).slice(0, -1),
    utcDay: utcDiffers ? weekday(start, "UTC") : null,
    // Clamped: a row held in its window while focus is in the results can
    // outlive its start before it is re-bucketed.
    relative: today ? `in ${duration(Math.max(0, start.getTime() - now.getTime()))}` : null,
  };
}
