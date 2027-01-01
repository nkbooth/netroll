// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useId, useRef, useState } from "react";
import type { CSSProperties, ReactElement, ReactNode, RefObject } from "react";

import { visuallyHiddenStyle } from "../../ui/a11y/visuallyHidden";
import { tokens } from "../../ui/tokens/tokens";
import { CONNECTION_KINDS, KIND_LABELS } from "../nets/connectionPresentation";
import { BANDS, CATEGORIES, MODES, NET_TYPES } from "../nets/netEnums";
import type { DiscoveryFilters } from "./discoveryApi";
import { SORT_KEYS } from "./timeline";

/** Inputs to the Discovery filter bar. `phone` folds the less-used filters
 * behind an inline disclosure. */
export interface DiscoveryFilterBarProps {
  readonly filters: DiscoveryFilters;
  readonly onChange: (key: keyof DiscoveryFilters, value: string) => void;
  readonly onClear: () => void;
  readonly phone: boolean;
  /** Lets the page's `/` shortcut focus Search. */
  readonly searchRef?: RefObject<HTMLInputElement | null>;
  /** ≥1024px: a stacked left column with visible group names. */
  readonly column: boolean;
  /** "Skip to results": hands focus to the results' current cell. */
  readonly onSkipToResults: () => void;
  /** Notices about the URL (ignored keys, an unsupported sort), shown in the bar. */
  readonly notices?: ReactNode;
  /** Shown at the foot of the column (the keycap legend). */
  readonly footer?: ReactNode;
}

type FilterKey = Exclude<keyof DiscoveryFilters, "sort">;

/** The filters a phone keeps behind the disclosure, and so counts on it. */
const DISCLOSED_KEYS: readonly FilterKey[] = ["kind", "country", "state", "grid", "category", "type"];

const SORT_LABELS: Readonly<Record<string, string>> = {
  time: "Time",
  name: "Name",
  category: "Category",
  type: "Type",
};

const barStyle: CSSProperties = {
  display: "flex",
  flexWrap: "wrap",
  alignItems: "flex-end",
  gap: "var(--space-3) var(--space-6)",
  padding: "var(--space-3) 0",
};

const groupStyle: CSSProperties = {
  display: "flex",
  flexWrap: "wrap",
  alignItems: "flex-end",
  gap: "var(--space-2)",
};

const fieldStyle: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-1)",
};

const labelStyle: CSSProperties = {
  color: "var(--text-muted)",
  fontSize: tokens.typography.label.fontSize,
  fontWeight: tokens.typography.label.fontWeight,
};

const controlStyle: CSSProperties = {
  minHeight: "36px",
  padding: "var(--space-1) var(--space-2)",
  background: "var(--surface)",
  color: "var(--text)",
  border: "1px solid var(--control-border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
};

const buttonStyle: CSSProperties = {
  ...controlStyle,
  cursor: "pointer",
};

const ghostButtonStyle: CSSProperties = {
  ...buttonStyle,
  background: "transparent",
};

// Trimmed, because the request drops a blank-but-spaced value: counting it here
// would show a filter as active that narrows nothing.
const isSet = (value: string | undefined): boolean => value !== undefined && value.trim() !== "";

interface FieldProps {
  readonly label: string;
  readonly filterKey: keyof DiscoveryFilters;
  readonly filters: DiscoveryFilters;
  readonly onChange: DiscoveryFilterBarProps["onChange"];
  readonly options?: readonly string[];
  readonly optionLabels?: Readonly<Record<string, string>>;
  readonly anyLabel?: string;
  readonly inputRef?: RefObject<HTMLInputElement | null>;
}

function Field({ label, filterKey, filters, onChange, options, optionLabels, anyLabel = "Any", inputRef }: FieldProps): ReactElement {
  const id = useId();
  const value = filters[filterKey] ?? "";
  return (
    <div style={fieldStyle}>
      <label htmlFor={id} style={labelStyle}>
        {label}
      </label>
      {options === undefined ? (
        <input
          id={id}
          ref={inputRef}
          type="text"
          value={value}
          onChange={(event) => onChange(filterKey, event.target.value)}
          style={controlStyle}
        />
      ) : (
        <select id={id} value={value} onChange={(event) => onChange(filterKey, event.target.value)} style={controlStyle}>
          {anyLabel !== "" && <option value="">{anyLabel}</option>}
          {options.map((option) => (
            <option key={option} value={option}>
              {optionLabels?.[option] ?? option}
            </option>
          ))}
        </select>
      )}
    </div>
  );
}

function Group({
  name,
  children,
  showName,
  inColumn,
}: {
  readonly name: string;
  readonly children: ReactNode;
  readonly showName: boolean;
  readonly inColumn: boolean;
}): ReactElement {
  const id = useId();
  // In the column the stylesheet lays groups out as a grid; an inline flex
  // style here would outrank it.
  return (
    <div role="group" aria-labelledby={id} className="discovery-filter-group" style={inColumn ? undefined : groupStyle}>
      <span id={id} className={showName ? "discovery-group-name" : undefined} style={showName ? undefined : visuallyHiddenStyle}>
        {name}
      </span>
      {children}
    </div>
  );
}

/**
 * The Discovery filter bar: a "Filter nets" search landmark holding Search,
 * then Connection, Place and Kind-of-net groups, then Sort and Clear filters,
 * after a "Skip to results" link. Every control has a visible label. At
 * ≥1024px it is a stacked left column with visible group names and the
 * legend at its foot; below that a wrapping bar; on a phone Search, Band and
 * Mode stay out and the rest sit behind an inline "Filters (n)" disclosure.
 */
export function DiscoveryFilterBar({
  filters,
  onChange,
  onClear,
  phone,
  searchRef: outerRef,
  column,
  onSkipToResults,
  notices,
  footer,
}: DiscoveryFilterBarProps): ReactElement {
  const ownRef = useRef<HTMLInputElement>(null);
  const searchRef = outerRef ?? ownRef;
  const disclosureId = useId();
  const [expanded, setExpanded] = useState(false);
  const field = (label: string, key: keyof DiscoveryFilters, extra: Partial<FieldProps> = {}): ReactElement => (
    <Field label={label} filterKey={key} filters={filters} onChange={onChange} {...extra} />
  );

  const anyFilterSet = (Object.keys(filters) as (keyof DiscoveryFilters)[]).some(
    (key) => key !== "sort" && isSet(filters[key]),
  );
  const disclosedCount = DISCLOSED_KEYS.filter((key) => isSet(filters[key])).length;

  const clear = (): void => {
    onClear();
    searchRef.current?.focus();
  };

  const skip = (
    <a
      href="#discovery-results"
      className="discovery-skip"
      onClick={(event) => {
        event.preventDefault();
        onSkipToResults();
      }}
    >
      Skip to results
    </a>
  );
  // The text group (Search alone) never shows a name.
  const search = (
    <Group name="Text" showName={false} inColumn={column}>
      {field("Search", "q", { inputRef: searchRef })}
    </Group>
  );
  const kind = field("Connection kind", "kind", { options: CONNECTION_KINDS, optionLabels: KIND_LABELS });
  const place = (
    <Group name="Place" showName={column} inColumn={column}>
      {field("Country", "country")}
      {field("State", "state")}
      {field("Grid", "grid")}
    </Group>
  );
  const kindOfNet = (
    <Group name="Kind of net" showName={column} inColumn={column}>
      {field("Category", "category", { options: CATEGORIES })}
      {field("Net type", "type", { options: NET_TYPES })}
    </Group>
  );
  const sortAndClear = (
    <>
      {field("Sort", "sort", { options: SORT_KEYS, optionLabels: SORT_LABELS, anyLabel: "" })}
      {anyFilterSet && (
        <button type="button" onClick={clear} style={ghostButtonStyle}>
          Clear filters
        </button>
      )}
    </>
  );

  if (!phone) {
    return (
      <div
        role="search"
        aria-label="Filter nets"
        className={column ? "discovery-filter-column" : undefined}
        style={column ? undefined : barStyle}
      >
        {skip}
        {search}
        <Group name="Connection" showName={column} inColumn={column}>
          {field("Band", "band", { options: BANDS })}
          {field("Mode", "mode", { options: MODES })}
          {kind}
        </Group>
        {place}
        {kindOfNet}
        {sortAndClear}
        {notices}
        {column && footer}
      </div>
    );
  }

  return (
    <div role="search" aria-label="Filter nets" style={barStyle}>
      {skip}
      {search}
      <Group name="Connection" showName={false} inColumn={false}>
        {field("Band", "band", { options: BANDS })}
        {field("Mode", "mode", { options: MODES })}
      </Group>
      <button
        type="button"
        aria-expanded={expanded}
        aria-controls={disclosureId}
        aria-label={disclosedCount > 0 ? `Filters, ${disclosedCount} active` : "Filters"}
        onClick={() => setExpanded((open) => !open)}
        style={buttonStyle}
      >
        {disclosedCount > 0 ? `Filters (${disclosedCount})` : "Filters"}
      </button>
      {/* Kept mounted while closed, so a set filter inside keeps narrowing the list. */}
      <div id={disclosureId} hidden={!expanded} style={expanded ? barStyle : undefined}>
        {kind}
        {place}
        {kindOfNet}
        {sortAndClear}
      </div>
      {/* Outside the disclosure: a notice about the link must not wait for a tap. */}
      {notices}
    </div>
  );
}
