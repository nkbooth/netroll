// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useCallback, useEffect, useRef, useState } from "react";
import type { CSSProperties, ReactElement } from "react";
import { useSearchParams } from "react-router";

import { messageForProblem } from "../../errors/problemMessages";
import type { Problem } from "../auth/authApi";
import { ProblemError } from "../auth/authApi";
import { useCurrentAccount } from "../auth/useCurrentAccount";
import { useKeyboardShortcuts } from "../../ui/a11y/keyboardShortcuts";
import { useLiveAnnouncer } from "../../ui/a11y/LiveRegion";
import { Breadcrumb } from "../../ui/components/Breadcrumb";
import { useLayout } from "../../ui/layout/ResponsiveList";
import { tokens } from "../../ui/tokens/tokens";
import { favoriteNet, fetchFavoriteMembership, unfavoriteNet } from "../nets/favoritesApi";
import {
  FILTER_KEYS,
  discoverySearchParams,
  filtersFromSearchParams,
  getDiscovery,
} from "./discoveryApi";
import { DiscoveryFilterBar } from "./DiscoveryFilterBar";
import { DiscoveryKeyLegend } from "./DiscoveryKeyLegend";
import "./timeline.css";
import { TimelineView } from "./TimelineView";
import {
  announcementFor,
  buildTimeline,
  describeFilters,
  sortWithinSection,
  SORT_KEYS,
} from "./timeline";
import type { SortKey } from "./timeline";
import type {
  DiscoveryFilters,
  DiscoveryResponse,
} from "./discoveryApi";


/** Delay (ms) between the last filter change and the re-fetch it triggers.
 * The discovery endpoint is PUBLIC, carries no rate limiter, and its free-text
 * `q` filter is an unindexed SQL substring scan — firing a request per
 * keystroke would needlessly multiply that scan's cost for every visitor
 * typing a search term. The initial mount load is NOT debounced: the page
 * must start loading immediately. */
const FILTER_DEBOUNCE_MS = 300;

/** How often relative times and section membership refresh. */
const CLOCK_TICK_MS = 60_000;

/** The echo key carrying the sort the server could NOT honour. */
const SORT_UNAVAILABLE_KEY = "sortUnavailable";

/** The echo key naming the collections the server CUT; each is stated at the
 * section it affects. */
const TRUNCATED_KEY = "truncated";

/** The wire names the server uses for the two collections in `truncated`. */
const ACTIVE_NOW_COLLECTION = "activeNow";
const UPCOMING_COLLECTION = "upcoming";


type LoadState =
  | { status: "loading" }
  | { status: "success"; data: DiscoveryResponse; filters: DiscoveryFilters }
  | { status: "error"; problem?: Problem };

const pageStyle: CSSProperties = {
  maxWidth: "1200px",
  margin: "0 auto",
  padding: "var(--space-6) var(--space-page-x)",
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-5)",
  fontSize: tokens.typography.body.fontSize,
  lineHeight: tokens.typography.body.lineHeight,
};

// ── Shared bits ─────────────────────────────────────────────────────────────


const metaStyle: CSSProperties = {
  color: "var(--text-muted)",
  fontSize: tokens.typography.meta.fontSize,
};

const bodyPadStyle: CSSProperties = {
  padding: "var(--space-4) var(--space-row-x)",
};

const errorStyle: CSSProperties = {
  color: "var(--warn)",
};

const secondaryButtonStyle: CSSProperties = {
  padding: "var(--space-2) var(--space-3)",
  background: "var(--surface-2)",
  color: "var(--text)",
  border: "1px solid var(--border)",
  borderRadius: "var(--rounded-md)",
  font: "inherit",
  cursor: "pointer",
  marginTop: "var(--space-3)",
};

// ── Filter toolbar ──────────────────────────────────────────────────────────



const noticeStyle: CSSProperties = {
  ...metaStyle,
  margin: 0,
  display: "flex",
  flexDirection: "column",
  gap: "var(--space-1)",
};

const appliedListStyle: CSSProperties = {
  display: "flex",
  gap: "var(--space-2)",
  listStyle: "none",
  margin: 0,
  padding: 0,
  flexWrap: "wrap",
};

const appliedItemStyle: CSSProperties = {
  ...metaStyle,
  background: "var(--surface-2)",
  border: "1px solid var(--border)",
  borderRadius: "var(--rounded-sm)",
  padding: "0 var(--space-2)",
};


/**
 * The nets whose star is on screen for `data`: every live and upcoming row.
 * Deduplicated, because one definition can be live now and scheduled again later.
 */
function starredNetIds(data: DiscoveryResponse): string[] {
  return [...new Set([...data.activeNow, ...data.upcoming].map((item) => item.id))];
}

/**
 * The public discovery landing (app root): the filter controls beside the
 * Discovery Timeline, live nets first. A
 * public, account-less read through `getDiscovery`: it needs no session.
 * Fetch lifecycle is loading → success/empty → error+retry. It refetches when
 * the tab regains focus or visibility, and on no timer.
 */
export function DiscoveryPage(): ReactElement {
  // The filter set is shareable, so it lives in the URL. Seeded from
  // it with a LAZY initialiser rather than an effect — an effect would fire a
  // second request, and the very first `load(filters)` below has to already
  // carry what the link asked for.
  const [searchParams, setSearchParams] = useSearchParams();
  const [filters, setFilters] = useState<DiscoveryFilters>(() =>
    filtersFromSearchParams(searchParams),
  );
  const [state, setState] = useState<LoadState>({ status: "loading" });
  // Freshness: the clock ticks once a minute so relative times stay true.
  // Rows re-bucket on the tick only while focus is outside the results, so a
  // timer never moves the row a keyboard or screen-reader user is on.
  const [now, setNow] = useState(() => new Date());
  const [bucketNow, setBucketNow] = useState(now);
  const [resultsFocused, setResultsFocused] = useState(false);
  const resultsRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const timer = setInterval(() => setNow(new Date()), CLOCK_TICK_MS);
    return () => clearInterval(timer);
  }, []);
  useEffect(() => {
    // Asked of the DOM as well as the blur flag: switching windows blurs with
    // the row still active, and an unmounted row never fires blur at all.
    const focusInResults = resultsRef.current?.contains(document.activeElement) ?? false;
    if (!focusInResults) {
      setBucketNow(now);
    }
  }, [now, resultsFocused]);
  const announce = useLiveAnnouncer();
  const searchRef = useRef<HTMLInputElement>(null);
  const [shortcutsEnabled] = useKeyboardShortcuts();

  // `/` focuses Search from anywhere outside a field (WCAG 2.1.4: off with the
  // Keyboard shortcuts setting). Only Ctrl/Alt/Meta disqualify the key, never
  // Shift, which some layouts need to type `/`.
  useEffect(() => {
    if (!shortcutsEnabled) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key !== "/" || event.ctrlKey || event.altKey || event.metaKey) {
        return;
      }
      const target = event.target as HTMLElement | null;
      if (target?.closest("input, textarea, select, [contenteditable='true']") != null) {
        return;
      }
      if ((window.getSelection()?.toString() ?? "") !== "") {
        return;
      }
      event.preventDefault();
      searchRef.current?.focus();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [shortcutsEnabled]);
  const { mode: layoutMode, density: layoutDensity } = useLayout();

  // Favoriting is an authenticated action everywhere else in the app
  // (PublicNetPage, MyNetsPage) — the discovery landing follows the same
  // convention: the star only appears once signed in, seeded from the
  // account's real favorites rather than assumed unfavorited.
  const { account } = useCurrentAccount();
  const [favoritedIds, setFavoritedIds] = useState<Set<string>>(new Set());
  // The nets whose star the viewer toggled while a membership read was in
  // flight. That read describes the server as it stood when it BEGAN, so for
  // these ids the confirmed toggle is the newer fact and the answer must not
  // put the star back; every other id on the page still takes the answer.
  // `cancelled` cannot do this — it covers unmount and a changed dependency,
  // and a toggle is neither.
  const toggledDuringReconcile = useRef<Set<string>>(new Set());

  useEffect(() => {
    if (account === null) {
      setFavoritedIds(new Set());
      return;
    }
    if (state.status !== "success") {
      return;
    }
    // Asked about the nets on THIS page, not the account's whole collection:
    // one request whatever the favorite count, on every load of the list.
    const asked = starredNetIds(state.data);
    let cancelled = false;
    toggledDuringReconcile.current = new Set();
    fetchFavoriteMembership(asked)
      .then((favorited) => {
        if (cancelled) {
          return;
        }
        const toggled = toggledDuringReconcile.current;
        setFavoritedIds((prev) => {
          const updated = new Set(prev);
          for (const id of asked) {
            if (toggled.has(id)) {
              continue;
            }
            if (favorited.has(id)) {
              updated.add(id);
            } else {
              updated.delete(id);
            }
          }
          return updated;
        });
      })
      .catch(() => {
        // Leave the stars as they are; nothing to reconcile with.
      });
    return () => {
      cancelled = true;
    };
  }, [account, state]);

  const toggleFavorite =
    (netId: string) =>
    async (next: boolean): Promise<void> => {
      if (next) {
        await favoriteNet(netId);
      } else {
        await unfavoriteNet(netId);
      }
      // Reflect only after the server confirms the write — and outrank any
      // membership answer still in flight, which predates it.
      toggledDuringReconcile.current.add(netId);
      setFavoritedIds((prev) => {
        const updated = new Set(prev);
        if (next) {
          updated.add(netId);
        } else {
          updated.delete(netId);
        }
        return updated;
      });
    };

  // Both URL effects below read the current render's values through this ref
  // instead of naming them as dependencies. That is the only reason the two can
  // coexist: the debounce must not re-arm when the URL changes (it would fire a
  // second request for a state already loaded), and the resync must not re-run
  // when `filters` changes (it would overwrite keystrokes with the pre-debounce
  // URL — the search box appearing to clear itself while you type).
  const latest = useRef({ filters, searchParams });
  latest.current = { filters, searchParams };

  // The canonical query string the page believes the address bar already shows.
  // React Router commits a navigation inside a transition, so the page's OWN
  // push reaches `searchParams` one or more renders late — by which time the
  // viewer may already have changed another filter. Without this, that late
  // arrival looks exactly like a back-navigation to the resync below and
  // overwrites the newer edit. Updated on both sides of the sync, so a genuine
  // forward-navigation back to a previously-pushed state is still honoured.
  const syncedQuery = useRef(
    discoverySearchParams(filtersFromSearchParams(searchParams)).toString(),
  );

  // Set by a filter or sort change; the settled result is then announced.
  const announceNextResult = useRef(false);

  // Every request takes a ticket and only the newest one's answer lands, so a
  // slower earlier answer (a superseded filter, a focus refresh) can neither
  // relabel the page with old filters nor be announced as the newest result.
  const latestRequest = useRef(0);
  const [refreshing, setRefreshing] = useState(false);
  const request = useCallback((f: DiscoveryFilters) => {
    const ticket = ++latestRequest.current;
    getDiscovery(f)
      .then((data) => {
        if (ticket === latestRequest.current) {
          setRefreshing(false);
          setState({ status: "success", data, filters: f });
        }
      })
      .catch((error: unknown) => {
        if (ticket !== latestRequest.current) {
          return;
        }
        // The error has its own message; a later background answer must not
        // be read out as this change's result.
        announceNextResult.current = false;
        setRefreshing(false);
        setState({
          status: "error",
          problem: error instanceof ProblemError ? error.problem : undefined,
        });
      });
  }, []);

  const load = useCallback(
    (f: DiscoveryFilters) => {
      setState({ status: "loading" });
      request(f);
    },
    [request],
  );

  // Load immediately on mount; debounce every subsequent filter-driven
  // re-fetch (never a polling timer — still user-driven, just coalesced) so
  // a burst of filter/text-input changes settles into ONE request instead of
  // one per keystroke (see `FILTER_DEBOUNCE_MS`).
  const isFirstRender = useRef(true);
  useEffect(() => {
    if (isFirstRender.current) {
      isFirstRender.current = false;
      load(filters);
      return;
    }
    const timer = setTimeout(() => {
      // The URL changes at the same moment the request does: one settled
      // change, one history entry, one fetch. Both sides of the comparison are
      // CANONICAL — comparing against `searchParams.toString()` raw would read
      // a differently-ordered arrival URL, or one carrying an `fbclid`, as a
      // change and push an entry that silently strips the viewer's link.
      const next = discoverySearchParams(filters).toString();
      const current = discoverySearchParams(
        filtersFromSearchParams(latest.current.searchParams),
      ).toString();
      if (next !== current) {
        syncedQuery.current = next;
        // `setSearchParams` is captured from the render that armed this timer,
        // and is deliberately NOT a dependency: it is `useCallback`'d on
        // `searchParams`, so naming it would re-arm the timer on the page's own
        // push and fire a second request. Safe to capture stale because a string
        // argument never reads the previous params.
        setSearchParams(next);
      }
      announceNextResult.current = true;
      load(filters);
    }, FILTER_DEBOUNCE_MS);
    return () => clearTimeout(timer);
    // `setSearchParams` is omitted deliberately and must stay omitted: it is
    // `useCallback`'d on `searchParams`, so listing it re-arms this timer on the
    // page's own push and fires a second request for a state already loaded.
    // Pinned by the call-count assertion in the history test.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [filters, load]);

  // Back/forward: the URL moved without the controls moving. Re-seed `filters`
  // from it, which re-arms the debounce above and re-REQUESTS the popped state
  // rather than only re-painting it. `searchParams` is memoised on
  // `location.search`, so this runs on URL changes only, not on every render.
  useEffect(() => {
    const fromUrl = filtersFromSearchParams(searchParams);
    const canonical = discoverySearchParams(fromUrl).toString();
    if (canonical === syncedQuery.current) {
      return;
    }
    syncedQuery.current = canonical;
    if (canonical !== discoverySearchParams(latest.current.filters).toString()) {
      setFilters(fromUrl);
    }
  }, [searchParams]);

  const set = (key: keyof DiscoveryFilters) => (value: string) =>
    setFilters((prev) => ({ ...prev, [key]: value }));

  // The server's echo of what it applied. Only two of its facts are shown:
  // a sort it could not honour and the collections it cut.
  //
  // Read defensively even though the interface makes `applied` required: this
  // value is unvalidated network JSON, and a `TypeError` here is thrown during
  // render, which takes the whole route down through the error boundary. An
  // absent echo degrades to "no statement", never to a blank page.
  const applied = state.status === "success" ? state.data.applied : undefined;

  // The sort the server could not honour, stated beside the controls.
  const sortUnavailable =
    applied === null ||
    typeof applied !== "object" ||
    Array.isArray(applied) ||
    typeof applied[SORT_UNAVAILABLE_KEY] !== "string" ||
    applied[SORT_UNAVAILABLE_KEY] === ""
      ? undefined
      : applied[SORT_UNAVAILABLE_KEY];

  // The collections the server CUT. Derived with the same posture as `sortUnavailable`
  // — the value is unvalidated network JSON, and anything but an array of
  // strings is NO statement rather than a render throw. An absent key is the
  // server's positive statement that nothing was cut; nothing here defaults
  // it, because there is nothing to default.
  const truncatedValue =
    applied === null || typeof applied !== "object" || Array.isArray(applied)
      ? undefined
      : applied[TRUNCATED_KEY];
  const truncatedCollections: readonly string[] =
    Array.isArray(truncatedValue) &&
    truncatedValue.every((c): c is string => typeof c === "string")
      ? truncatedValue
      : [];
  // A name this client does not recognise is deliberately silent, and the
  // reason is structural rather than an exception to the unknown-key rule
  // stated for `appliedEntries` above. That rule
  // works because the applied list is FLAT — an unknown key is appended to it
  // and labelled by itself. A truncation statement is POSITIONAL: it belongs
  // beside the section whose collection it describes, and an unrecognised
  // collection has no section to sit beside. Matching is case-sensitive against
  // the wire literals; the client does not normalise a vocabulary it does not
  // own.
  const activeNowTruncated = truncatedCollections.includes(ACTIVE_NOW_COLLECTION);
  const upcomingTruncated = truncatedCollections.includes(UPCOMING_COLLECTION);

  // The echo is a POSITIVE statement and structurally cannot name a key it
  // never saw — `?bnad=40m` and no `bnad` produce identical echoes. The page can
  // answer that, because it has a closed vocabulary the server does not: the
  // difference is taken against `FILTER_KEYS` and NEVER against `applied`.
  // Diffing against the echo would report `?band=` — a known key, blank,
  // correctly absent — as unhonoured when the page asked for nothing. Read from
  // the live `searchParams`, so it disappears by construction the moment the
  // viewer edits a filter and the page rewrites the URL.
  const ignoredParamKeys = [
    ...new Set(
      [...searchParams.keys()].filter(
        (key) => !(FILTER_KEYS as readonly string[]).includes(key),
      ),
    ),
  ];

  // The filters the last load used, so a section's rows (filtered by the
  // server for that request) and its heading's summary describe the same
  // request. Round-tripped through the URL serialiser so a filter set back to
  // blank ("Any", a cleared search, `?band=`) is no filter here either, as it
  // already is on the wire.
  const loadedFilters = filtersFromSearchParams(
    discoverySearchParams(state.status === "success" ? state.filters : filters),
  );
  const description = describeFilters(loadedFilters);
  const pageTitle = description === null ? null : `${description.crumb} nets — NetRoll`;
  useEffect(() => {
    if (pageTitle === null) {
      return;
    }
    const previous = document.title;
    document.title = pageTitle;
    return () => {
      document.title = previous;
    };
  }, [pageTitle]);

  const sortKey: SortKey = (SORT_KEYS as readonly string[]).includes(loadedFilters.sort ?? "")
    ? (loadedFilters.sort as SortKey)
    : "time";
  const sections =
    state.status === "success"
      ? buildTimeline(
          state.data.activeNow,
          state.data.upcoming,
          bucketNow,
        ).map((section) => ({ ...section, entries: sortWithinSection(section.entries, sortKey) }))
      : [];

  // A refetch when the tab regains focus or visibility: no skeleton, the stale
  // rows stay until the answer settles, and nothing is announced.
  const loadedRef = useRef(loadedFilters);
  loadedRef.current = loadedFilters;
  useEffect(() => {
    const refresh = (): void => {
      if (document.visibilityState === "hidden") {
        return;
      }
      // A woken tab's interval may not have fired for a while.
      setNow(new Date());
      setRefreshing(true);
      request(loadedRef.current);
    };
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, [request]);

  const announcement =
    state.status === "success"
      ? announcementFor(sections, loadedFilters, { activeNow: activeNowTruncated, upcoming: upcomingTruncated })
      : null;
  useEffect(() => {
    if (announcement !== null && announceNextResult.current) {
      announceNextResult.current = false;
      announce(announcement);
    }
  }, [announcement, announce]);

  const wide = layoutDensity === "compact";
  const phone = layoutMode === "stacked-card";
  const legend = (
    <DiscoveryKeyLegend
      shortcutsEnabled={shortcutsEnabled}
      signedIn={account !== null}
      keycaps={!phone}
    />
  );

  // Notices about the link itself: a sort the server could not honour and URL
  // keys this page does not use. They live in the filter landmark, beside the
  // controls they describe.
  const notices = (
    <>
      {/* No `aria-label` on the statement itself — one would REPLACE the
       * sentence for a screen reader and drop the very token it names. */}
      {sortUnavailable !== undefined && (
        <p data-testid="sort-unavailable" data-sort-unavailable={sortUnavailable} style={noticeStyle}>
          “{sortUnavailable}” is no longer offered — a net can be on several.
          Showing soonest first.
        </p>
      )}
      {ignoredParamKeys.length > 0 && (
        <div style={noticeStyle}>
          <span>Not used by this page</span>
          <ul
            aria-label="Parameters in this link that this page does not use"
            data-testid="ignored-params"
            style={appliedListStyle}
          >
            {ignoredParamKeys.map((key) => (
              <li key={key} data-testid={`ignored-${key}`} data-ignored-key={key} style={appliedItemStyle}>
                {key}
              </li>
            ))}
          </ul>
        </div>
      )}
    </>
  );

  const filterBar = (
    <DiscoveryFilterBar
      filters={filters}
      onChange={(key, value) => set(key)(value)}
      onClear={() => setFilters((prev) => (prev.sort === undefined ? {} : { sort: prev.sort }))}
      phone={phone}
      searchRef={searchRef}
      column={wide}
      onSkipToResults={() =>
        // No grid while loading, after an error or when every window is empty;
        // the results container then takes focus so the skip still lands.
        (resultsRef.current?.querySelector<HTMLElement>('[role="grid"] [tabindex="0"]') ?? resultsRef.current)?.focus()
      }
      notices={notices}
      footer={legend}
    />
  );

  const results = (
    <div
      id="discovery-results"
      ref={resultsRef}
      tabIndex={-1}
      aria-busy={state.status === "loading" || refreshing ? true : undefined}
    >
      {state.status === "loading" && (
        <div style={bodyPadStyle}>
          <p role="status" style={{ ...metaStyle, margin: 0 }}>
            Loading nets…
          </p>
        </div>
      )}
      {state.status === "error" && (
        <div style={bodyPadStyle}>
          <p role="alert" style={{ ...errorStyle, margin: 0 }}>
            {messageForProblem(state.problem)}
          </p>
          <button type="button" onClick={() => load(filters)} style={secondaryButtonStyle}>
            Try again
          </button>
        </div>
      )}
      {state.status === "success" && (
        <div
          onFocus={() => setResultsFocused(true)}
          onBlur={(event) => {
            if (!event.currentTarget.contains(event.relatedTarget)) {
              setResultsFocused(false);
            }
          }}
        >
          <TimelineView
            sections={sections}
            filters={loadedFilters}
            now={now}
            clock={{}}
            signedIn={account !== null}
            favoritedIds={favoritedIds}
            onToggleFavorite={(netId, next) => toggleFavorite(netId)(next)}
            truncated={{ activeNow: activeNowTruncated, upcoming: upcomingTruncated }}
            onAnnounce={announce}
            sortKey={sortKey}
          />
        </div>
      )}
    </div>
  );

  return (
    <div style={pageStyle}>
      <div className="discovery-crumb-row">
        <Breadcrumb
          items={
            description === null
              ? [{ label: "Nets" }]
              : [{ label: "Nets", href: "/" }, { label: description.crumb }]
          }
        />
        {/* One legend instance, placed in the DOM for the active breakpoint:
            the column's foot when wide, beside the breadcrumb below that. A
            phone keeps only the Keyboard shortcuts box, because `/` stays live
            for a hardware keyboard and must keep its off switch (WCAG 2.1.4). */}
        {!wide && legend}
      </div>
      {wide ? (
        <div className="discovery-columns">
          {filterBar}
          {results}
        </div>
      ) : (
        <>
          {filterBar}
          {results}
        </>
      )}
    </div>
  );
}
