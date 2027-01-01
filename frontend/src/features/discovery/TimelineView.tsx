// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties, FocusEvent, KeyboardEvent, ReactElement } from "react";

import { messageForProblem } from "../../errors/problemMessages";
import { ProblemError } from "../auth/authApi";

import { visuallyHiddenStyle } from "../../ui/a11y/visuallyHidden";
import { FavoriteToggle } from "../../ui/components/FavoriteToggle";
import { tokens } from "../../ui/tokens/tokens";
import { connectionSummaryLines } from "../nets/connectionPresentation";
import type { NetConnection } from "../nets/netsApi";
import { netPermalink } from "../nets/netPermalink";
import type { DiscoveryFilters } from "./discoveryApi";
import { describeFilters, railParts } from "./timeline";
import "./timeline.css";
import type { SectionId, SortKey, TimelineEntry, TimelineSection, ViewerClock } from "./timeline";

/** Inputs to the Discovery Timeline: already-bucketed sections plus the
 * viewer's clock, sign-in state and favorites. */
export interface TimelineViewProps {
  readonly sections: readonly TimelineSection[];
  readonly filters: DiscoveryFilters;
  readonly now: Date;
  readonly clock: ViewerClock;
  readonly signedIn: boolean;
  readonly favoritedIds: ReadonlySet<string>;
  readonly onToggleFavorite: (netId: string, next: boolean) => Promise<void>;
  readonly truncated: { readonly activeNow: boolean; readonly upcoming: boolean };
  readonly onAnnounce: (message: string) => void;
  /** The active sort; the timeline spine implies time order, so it draws only under "time". */
  readonly sortKey: SortKey;
}

const WINDOW_PHRASE: Readonly<Record<SectionId, string>> = {
  onAir: "",
  nextHour: "in the next hour",
  laterToday: "later today",
  tomorrow: "tomorrow",
  thisWeek: "this week",
};

/** Joins names as a spoken list: "a and b", "a, b and c". */
function spokenList(items: readonly string[], conjunction: string): string {
  if (items.length < 2) {
    return items.join("");
  }
  return `${items.slice(0, -1).join(", ")} ${conjunction} ${items[items.length - 1]}`;
}

/** A section shown on its own, or a run of adjacent empty upcoming windows
 * merged under one heading. */
type SectionGroup =
  | { readonly kind: "single"; readonly section: TimelineSection }
  | { readonly kind: "merged"; readonly sections: readonly TimelineSection[] };

/**
 * Merges runs of two or more adjacent empty upcoming windows. On the air never
 * merges, and neither does a window of a cut collection: it is not empty.
 */
function groupSections(sections: readonly TimelineSection[], truncated: TimelineViewProps["truncated"]): SectionGroup[] {
  const groups: SectionGroup[] = [];
  let run: TimelineSection[] = [];
  const flush = (): void => {
    if (run.length === 1) {
      groups.push({ kind: "single", section: run[0] });
    } else if (run.length > 1) {
      groups.push({ kind: "merged", sections: run });
    }
    run = [];
  };
  for (const section of sections) {
    const mergeable = section.id !== "onAir" && section.entries.length === 0 && !isCut(section, truncated);
    if (mergeable) {
      run.push(section);
    } else {
      flush();
      groups.push({ kind: "single", section });
    }
  }
  flush();
  return groups;
}

// Layout lives in timeline.css (it needs media queries); this only keeps a
// focused row clear of the stuck section heading above it.
const rowStyle: CSSProperties = { scrollMarginTop: "48px" };

const starCellStyle: CSSProperties = { paddingTop: "var(--space-3)", paddingRight: "var(--space-2)" };

// Colour and underline are left to `.net-title-link` (index.css): an inline
// value would outrank the stylesheet and kill its hover and touch styling.
const titleStyle: CSSProperties = { fontWeight: 700 };

const connectionsStyle: CSSProperties = {
  display: "flex",
  flexWrap: "wrap",
  gap: "0 var(--space-3)",
  color: "var(--text-muted)",
  fontSize: tokens.typography.meta.fontSize,
};

const metaStyle: CSSProperties = {
  color: "var(--text-muted)",
  fontSize: tokens.typography.meta.fontSize,
};

const railMetaStyle: CSSProperties = metaStyle;

const railDayStyle: CSSProperties = {
  color: "var(--text-muted)",
  fontSize: tokens.typography.label.fontSize,
  fontWeight: tokens.typography.label.fontWeight,
};

const railLiveStyle: CSSProperties = { color: "var(--live-text)", fontWeight: 700 };

const railLiveMetaStyle: CSSProperties = { ...metaStyle, color: "var(--live-text)" };

/** A connection line with its numbers (frequency, node) in mono, full ink, and
 * its words (units, band, mode, kind) muted. */
function ConnectionText({ line }: { readonly line: string }): ReactElement {
  return (
    <>
      {line.split(/(\s+)/).map((token, index) =>
        // Bare numbers only: "40m" is a band, a word, not a frequency.
        /^[−+-]?\d+(\.\d+)?$/.test(token) ? (
          <span key={index} className="mono" style={{ color: "var(--text)" }}>
            {token}
          </span>
        ) : (
          <span key={index}>{token}</span>
        ),
      )}
    </>
  );
}

function orderedConnections(connections: readonly NetConnection[], matchedId: string | null): NetConnection[] {
  const matched = connections.find((connection) => connection.id === matchedId);
  return matched === undefined ? [...connections] : [matched, ...connections.filter((c) => c !== matched)];
}

// The upcoming collection feeds every section except On the air.
const fromUpcoming = (id: SectionId): boolean => id !== "onAir";

function isCut(section: TimelineSection, truncated: TimelineViewProps["truncated"]): boolean {
  return fromUpcoming(section.id) ? truncated.upcoming : truncated.activeNow;
}

function emptyLine(section: TimelineSection, phrase: string | null): string {
  if (section.id === "onAir") {
    return phrase === null ? "Nothing is live right now." : `Nothing live ${phrase} right now.`;
  }
  return phrase === null
    ? `Nothing ${WINDOW_PHRASE[section.id]}.`
    : `Nothing ${phrase} ${WINDOW_PHRASE[section.id]}.`;
}

function truncationNote(section: TimelineSection, truncated: TimelineViewProps["truncated"]): string | null {
  if (section.id === "onAir" && truncated.activeNow) {
    // No remedy: the live cut is made before filtering, so narrowing cannot
    // reveal a net past it.
    return "More nets live than shown.";
  }
  if (section.id === "thisWeek" && truncated.upcoming) {
    return "More nets this week than shown — narrow the filters.";
  }
  return null;
}

/**
 * A visually hidden pause, so joined name parts never run together. The
 * leading space sits outside the hidden span: accessible-name computation
 * trims spaces at element edges, which ran "6:22 PM" into "local".
 */
function Pause({ text = "," }: { readonly text?: string }): ReactElement {
  return (
    <>
      {text.startsWith(" ") ? " " : ""}
      <span style={visuallyHiddenStyle}>{text.trim()}</span>
    </>
  );
}

/** Splits "7:30 PM" into digits and day period, so the period can drop under
 * the digits on a phone. A 24-hour clock has no period. */
function ClockText({ clock }: { readonly clock: string }): ReactElement {
  const match = /^(\S+)\s+(\S+)$/.exec(clock);
  if (match === null) {
    return <>{clock}</>;
  }
  return (
    <>
      {match[1]} <span className="discovery-rail-period">{match[2]}</span>
    </>
  );
}

function Rail({ entry, now, clock, id }: { entry: TimelineEntry; now: Date; clock: ViewerClock; id: string }): ReactElement {
  const parts = railParts(entry.net, entry.live, now, clock);
  // Each line is a block element: accessible-name computation puts a space
  // between blocks, so the lines never run together when read as the name.
  return (
    <div id={id} className="discovery-rail">
      {parts.kind === "live" ? (
        <>
          <div style={railLiveStyle}>
            <span className="discovery-rail-live-dot" aria-hidden="true" />
            Live
            <Pause />
          </div>
          <div style={railLiveMetaStyle}>
            <time dateTime={entry.net.scheduledStartAt}>{parts.elapsed}</time>
          </div>
        </>
      ) : (
        <>
          {parts.day !== null && (
            <div style={railDayStyle}>
              {parts.day}
              <Pause />
            </div>
          )}
          <div className="mono discovery-rail-clock">
            <time dateTime={entry.net.scheduledStartAt}>
              <ClockText clock={parts.clock} />
            </time>
            <Pause text=" local," />
          </div>
          <div className="mono" style={railMetaStyle}>
            {parts.utcDay === null ? "" : `${parts.utcDay} `}
            {parts.utc}
            <span aria-hidden="true">Z</span>
            <Pause text=" UTC," />
          </div>
          {parts.relative !== null && <div style={railMetaStyle}>{parts.relative}</div>}
        </>
      )}
    </div>
  );
}

/** Which cell of a row holds the roving focus: the title link or the star. */
type Cell = 0 | 1;

interface RowProps {
  readonly entry: TimelineEntry;
  readonly props: TimelineViewProps;
  /** The cell that is in the tab order, or null when another row is current. */
  readonly currentCell: Cell | null;
  readonly register: (cell: Cell, element: HTMLElement | null) => void;
}

function DiscoveryRow({ entry, props, currentCell, register }: RowProps): ReactElement {
  const { net, live } = entry;
  const rowId = `discovery-${net.occurrenceId}`;
  const matchedId = net.matchedConnectionId;
  const connections = orderedConnections(net.connections, matchedId);
  const href = live ? `/live/${encodeURIComponent(net.occurrenceId)}` : netPermalink(net.linkToken);

  const meta = [net.netCategory, net.netType, net.state ?? net.country].filter(
    (part): part is string => part !== null && part !== "",
  );

  return (
    <div role="row" className="discovery-row" data-live={String(live)} style={rowStyle}>
      <div role="gridcell" className="discovery-title-cell">
        <Rail entry={entry} now={props.now} clock={props.clock} id={`${rowId}-rail`} />
        <div className="discovery-content">
          <a
            id={`${rowId}-title`}
            href={href}
            className="net-title-link"
            style={titleStyle}
            data-row={net.occurrenceId}
            data-cell={0}
            tabIndex={currentCell === 0 ? 0 : -1}
            ref={(element) => register(0, element)}
            aria-labelledby={`${rowId}-title-text ${rowId}-rail`}
            aria-describedby={`${rowId}-conn ${rowId}-meta`}
          >
            <span id={`${rowId}-title-text`}>
              {net.title}
              <Pause />
            </span>
          </a>
          <span id={`${rowId}-conn`} style={connectionsStyle}>
            {connections.map((connection) => (
              <span key={connection.id} data-testid="connection-line">
                {connection.id === matchedId && (
                  <>
                    <span aria-hidden="true">▸ </span>
                    <span style={visuallyHiddenStyle}>matches filter: </span>
                  </>
                )}
                <ConnectionText line={connectionSummaryLines([connection])[0]} />
                <Pause />
              </span>
            ))}
          </span>
          <span id={`${rowId}-meta`} style={metaStyle}>
            {meta.map((part, index) => (
              <span key={part}>
                {index > 0 && <span aria-hidden="true"> · </span>}
                {part}
                <Pause text={index === meta.length - 1 ? "." : ","} />
              </span>
            ))}
          </span>
        </div>
      </div>
      {props.signedIn && (
        <div role="gridcell" data-row={net.occurrenceId} data-cell={1} style={starCellStyle}>
          <FavoriteToggle
            favorited={props.favoritedIds.has(net.id)}
            onToggle={(next) => props.onToggleFavorite(net.id, next)}
            label={`Favorite ${net.title}`}
            tabIndex={currentCell === 1 ? 0 : -1}
            buttonRef={(element) => register(1, element)}
          />
        </div>
      )}
    </div>
  );
}

/**
 * The current row, tracked by id: kept while it survives a re-render, else the
 * nearest following row that still exists, else the last row.
 */
function resolveCurrent(id: string | null, ids: readonly string[], previous: readonly string[]): string | null {
  if (ids.length === 0) {
    return null;
  }
  if (id === null || ids.includes(id)) {
    return id ?? ids[0];
  }
  const following = previous.slice(previous.indexOf(id) + 1).find((candidate) => ids.includes(candidate));
  return following ?? ids[ids.length - 1];
}

/**
 * The Discovery Timeline: five time-window sections, each an `<h2>` that
 * carries its count (and the filter summary while filters are on) over one
 * results grid. Empty windows say so in one line; a cut collection says so at
 * the section it affects.
 */
export function TimelineView(props: TimelineViewProps): ReactElement {
  const description = describeFilters(props.filters);
  const entries = props.sections.flatMap((section) => section.entries);
  const ids = entries.map((entry) => entry.net.occurrenceId);
  const [cursor, setCursor] = useState<{ readonly id: string | null; readonly cell: Cell }>({ id: null, cell: 0 });
  const previousIds = useRef<readonly string[]>(ids);
  const currentId = resolveCurrent(cursor.id, ids, previousIds.current);
  const currentCell: Cell = props.signedIn ? cursor.cell : 0;
  const elements = useRef(new Map<string, [HTMLElement | null, HTMLElement | null]>());
  const listRef = useRef<HTMLDivElement>(null);
  const favoritesInFlight = useRef(new Set<string>());
  // Read before this render's commit replaces any rows: a focused row that is
  // removed, or remounted in another section's grid, takes DOM focus to <body>.
  const focusWasInside = useRef(false);
  focusWasInside.current = listRef.current?.contains(document.activeElement) ?? false;

  useEffect(() => {
    previousIds.current = ids;
  });

  useLayoutEffect(() => {
    if (!focusWasInside.current || currentId === null || listRef.current?.contains(document.activeElement)) {
      return;
    }
    elements.current.get(currentId)?.[currentCell]?.focus();
  });

  useEffect(() => {
    if (cursor.id !== null && currentId !== cursor.id) {
      // The current row left the list; hold on to its successor from now on.
      setCursor((previous) => ({ ...previous, id: currentId }));
    }
  }, [cursor.id, currentId]);

  const register = (id: string) => (cell: Cell, element: HTMLElement | null) => {
    const pair = elements.current.get(id) ?? [null, null];
    pair[cell] = element;
    elements.current.set(id, pair);
  };

  const moveTo = (id: string | undefined, cell: Cell): void => {
    if (id === undefined) {
      return;
    }
    const target: Cell = props.signedIn ? cell : 0;
    setCursor({ id, cell: target });
    elements.current.get(id)?.[target]?.focus();
  };

  const toggleFavorite = async (entry: TimelineEntry): Promise<void> => {
    if (!props.signedIn) {
      props.onAnnounce("Sign in to save favorites");
      return;
    }
    // A second press before the first write lands would read the same stale
    // favorite state and repeat the write instead of undoing it.
    if (favoritesInFlight.current.has(entry.net.id)) {
      return;
    }
    favoritesInFlight.current.add(entry.net.id);
    const next = !props.favoritedIds.has(entry.net.id);
    try {
      await props.onToggleFavorite(entry.net.id, next);
      props.onAnnounce(next ? "Added to favorites" : "Removed from favorites");
    } catch (error: unknown) {
      props.onAnnounce(messageForProblem(error instanceof ProblemError ? error.problem : undefined));
    } finally {
      favoritesInFlight.current.delete(entry.net.id);
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>): void => {
    if (!(event.target instanceof Element) || event.target.closest('[role="grid"]') === null) {
      return;
    }
    if (event.altKey || event.metaKey) {
      return;
    }
    const index = currentId === null ? -1 : ids.indexOf(currentId);
    const ctrl = event.ctrlKey;
    const handled = ((): boolean => {
      switch (event.key) {
        case "ArrowDown":
        case "j":
          if (ctrl && event.key === "j") return false;
          moveTo(ids[index + 1], currentCell);
          return true;
        case "ArrowUp":
        case "k":
          if (ctrl && event.key === "k") return false;
          moveTo(ids[index - 1], currentCell);
          return true;
        case "ArrowRight":
          moveTo(currentId ?? undefined, 1);
          return true;
        case "ArrowLeft":
          moveTo(currentId ?? undefined, 0);
          return true;
        case "Home":
          moveTo(ctrl ? ids[0] : (currentId ?? undefined), 0);
          return true;
        case "End":
          moveTo(ctrl ? ids[ids.length - 1] : (currentId ?? undefined), 1);
          return true;
        case "f": {
          const entry = entries[index];
          if (ctrl || entry === undefined) return false;
          void toggleFavorite(entry);
          return true;
        }
        default:
          return false;
      }
    })();
    if (handled) {
      event.preventDefault();
    }
  };

  // A click or Tab into a cell makes it current, so the arrows start there.
  const onFocus = (event: FocusEvent<HTMLDivElement>): void => {
    const cell = event.target.closest<HTMLElement>("[data-row]");
    const id = cell?.dataset.row;
    if (id !== undefined && cell !== null) {
      setCursor({ id, cell: cell.dataset.cell === "1" ? 1 : 0 });
    }
  };

  return (
    <div ref={listRef} className="discovery-list" data-spine={String(props.sortKey === "time")} onKeyDown={onKeyDown} onFocus={onFocus}>
      {groupSections(props.sections, props.truncated).map((group) => {
        if (group.kind === "merged") {
          const labels = group.sections.map((section, index) =>
            index === 0 ? section.label : section.label.toLowerCase(),
          );
          const windows = group.sections.map((section) => WINDOW_PHRASE[section.id]);
          const phrase = description?.phrase;
          return (
            <section key={group.sections.map((section) => section.id).join("-")}>
              <h2
                className="discovery-heading"
                aria-label={`${spokenList(labels, "and")}, 0 nets${description === null ? "" : `, ${description.summary}`}`}
              >
                {group.sections.map((section) => section.label).join(" · ")} · 0
                {description === null ? "" : ` · ${description.summary}`}
              </h2>
              <p className="discovery-empty">
                {`Nothing ${phrase === undefined ? "" : `${phrase} `}${spokenList(windows, "or")}.`}
              </p>
            </section>
          );
        }
        const { section } = group;
        const headingId = `timeline-${section.id}`;
        const note = truncationNote(section, props.truncated);
        const live = section.id === "onAir" ? section.entries.length > 0 : undefined;
        return (
          <section key={section.id}>
            <h2 id={headingId} className="discovery-heading" data-live={live === undefined ? undefined : String(live)}>
              {live === true && <span className="discovery-live-dot" aria-hidden="true" />}
              {section.label} · {section.entries.length}{" "}
              <span style={visuallyHiddenStyle}>nets</span>
              {description === null ? "" : ` · ${description.summary}`}
            </h2>
            {section.entries.length === 0 ? (
              // A cut collection that came back empty is not empty: saying so
              // would contradict the "more than shown" line beside it.
              isCut(section, props.truncated) ? null : (
                <p className="discovery-empty">{emptyLine(section, description?.phrase ?? null)}</p>
              )
            ) : (
              <div role="grid" aria-labelledby={headingId} aria-rowcount={section.entries.length}>
                {section.entries.map((entry) => (
                  <DiscoveryRow
                    key={entry.net.occurrenceId}
                    entry={entry}
                    props={props}
                    currentCell={entry.net.occurrenceId === currentId ? currentCell : null}
                    register={register(entry.net.occurrenceId)}
                  />
                ))}
              </div>
            )}
            {note !== null && <p className="discovery-empty">{note}</p>}
          </section>
        );
      })}
    </div>
  );
}
