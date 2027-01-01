// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.

// The magic bar's action registry: who may run each action, its chained
// stages, and the one server call it makes.

import type { StoreApi } from "zustand/vanilla";

import { connectionLabel, isRfKind } from "../nets/connectionPresentation";
import type { NetConnection } from "../nets/netsApi";
import { normalizedCallsignSegments, isCallsignShaped } from "./callsignMatch";
import { ROLE_NAMES, canViewerDo } from "./capabilities";
import type { ViewerCapability, ViewerRole } from "./capabilities";
import {
  changeFrequency,
  claimControl,
  closeSession,
  getSession,
  grantRole,
  handOffControl,
  moderateCheckIn,
  removeCheckIn,
  reorderRoster,
  revokeRole,
  setRosterOrderMode,
  updateCheckIn,
} from "./sessionApi";
import type { GrantableRole, RoleGrant } from "./sessionApi";
import type { MoveIntent } from "./rosterArrangement";
import type { DisplayRosterEntry, RosterView, SessionStore } from "./sessionStore";
import { sendRetryingStale } from "./staleRetry";
import type { EnrichmentSource, Precedence, RosterOrderMode } from "./sessionWire";
import { sendableVia } from "./ViaPicker";

/** Every action the bar knows, in the spine table's order. */
export type ActionId =
  | "check-in"
  | "go-to"
  | "take-check-ins-on"
  | "set-working"
  | "set-precedence"
  | "add-traffic"
  | "correct-field"
  | "remove-check-in"
  | "change-frequency"
  | "take-control"
  | "close-net"
  | "hand-off"
  | "grant-role"
  | "revoke-role"
  | "remove-station"
  | "block-station"
  | "move-station"
  | "reorder-by-precedence"
  | "sink-worked"
  | "show-call-order"
  | "net-note";

/** The detail-modal fields Correct a field… can open at. */
export type CorrectableField =
  | "callsign"
  | "name"
  | "location"
  | "grid"
  | "relayed-by"
  | "report"
  | "traffic"
  | "notes"
  | "public-note";

/** What one chained stage asks for. */
export type StageKind =
  | "station"
  | "idle-station"
  | "self-station"
  | "precedence"
  | "traffic-count"
  | "field"
  | "confirm"
  | "connection-or-none"
  | "tunable-connection"
  | "frequency"
  | "handoff-target"
  | "grantee"
  | "grantable-role"
  | "granted-operator"
  | "movable-station"
  | "move-anchor"
  | "group-neighbour";

/** A chosen stage value. */
export type StageValue =
  | { readonly kind: "station"; readonly entry: DisplayRosterEntry }
  | { readonly kind: "precedence"; readonly precedence: Precedence }
  | { readonly kind: "count"; readonly count: number }
  | { readonly kind: "field"; readonly field: CorrectableField }
  | { readonly kind: "confirm" }
  | { readonly kind: "connection"; readonly connection: NetConnection | null }
  | { readonly kind: "unlisted-via"; readonly text: string }
  | { readonly kind: "callsign"; readonly callsign: string }
  | { readonly kind: "frequency"; readonly mhz: string }
  | { readonly kind: "account"; readonly accountId: string; readonly callsign: string }
  | { readonly kind: "role"; readonly role: GrantableRole }
  | { readonly kind: "anchor"; readonly anchor: "top" | "bottom" | "before" | "after" };

/** One option offered at a stage. */
export interface StageOption {
  readonly id: string;
  readonly label: string;
  readonly value: StageValue;
}

/** One registry entry. */
export interface ActionSpec {
  readonly id: ActionId;
  readonly label: string;
  readonly capability: ViewerCapability;
  /** A server write: inert while out of sync (`OFFERED_WHILE_STALLED` governs a stall). */
  readonly write: boolean;
  readonly stages: readonly StageKind[];
  /** The chain is complete before every stage is chosen when this says so. */
  readonly completeAfter?: (chosen: readonly StageValue[]) => boolean;
}

/** One NetControl-tier account the active NCS may hand off to. */
export interface HandoffTarget {
  readonly accountId: string;
  readonly callsign: string;
}

/** Who is looking, for deciding which actions to offer. */
export interface ViewerContext {
  readonly viewerRole: ViewerRole | null;
  readonly isActiveNcs: boolean;
  readonly stalled: boolean;
  readonly rosterOrderMode: RosterOrderMode;
  /** Some connection has a frequency to retune. */
  readonly hasTunableConnection: boolean;
  /** The console knows someone the active NCS could hand off to. */
  readonly hasHandoffTarget: boolean;
}

const REGISTRY: readonly ActionSpec[] = [
  { id: "check-in", label: "Check in", capability: "log-check-in", write: true, stages: [] },
  { id: "go-to", label: "Go to", capability: "log-check-in", write: false, stages: [] },
  // The stamp never leaves the browser, so it is no write and works out of
  // sync; it governs check-ins, which a stalled net suspends, so it is not
  // offered while stalled (`OFFERED_WHILE_STALLED`).
  {
    id: "take-check-ins-on",
    label: "Take check-ins on…",
    capability: "log-check-in",
    write: false,
    stages: ["connection-or-none"],
  },
  {
    id: "set-working",
    label: "Set working…",
    capability: "set-worked-station",
    write: true,
    stages: ["idle-station"],
  },
  {
    id: "set-precedence",
    label: "Set precedence…",
    capability: "edit-check-in",
    write: true,
    stages: ["station", "precedence"],
  },
  {
    id: "add-traffic",
    label: "Add traffic…",
    capability: "edit-check-in",
    write: true,
    stages: ["station", "traffic-count"],
  },
  {
    id: "correct-field",
    label: "Correct a field…",
    capability: "edit-check-in",
    write: true,
    stages: ["station", "field"],
  },
  {
    id: "remove-check-in",
    label: "Remove check-in…",
    capability: "edit-check-in",
    write: true,
    stages: ["station", "confirm"],
  },
  {
    id: "change-frequency",
    label: "Change frequency…",
    capability: "run-session",
    write: true,
    stages: ["tunable-connection", "frequency"],
  },
  { id: "take-control", label: "Take control", capability: "claim-control", write: true, stages: [] },
  { id: "close-net", label: "Close net…", capability: "run-session", write: true, stages: [] },
  {
    id: "hand-off",
    label: "Hand off NCS…",
    capability: "run-session",
    write: true,
    stages: ["handoff-target", "confirm"],
  },
  {
    id: "grant-role",
    label: "Grant role…",
    capability: "manage-roles",
    write: true,
    stages: ["grantee", "grantable-role"],
  },
  {
    id: "revoke-role",
    label: "Revoke role…",
    capability: "manage-roles",
    write: true,
    stages: ["granted-operator"],
  },
  {
    id: "remove-station",
    label: "Remove station…",
    capability: "moderate",
    write: true,
    stages: ["station", "confirm"],
  },
  {
    id: "block-station",
    label: "Block station…",
    capability: "moderate",
    write: true,
    stages: ["self-station", "confirm"],
  },
  {
    id: "move-station",
    label: "Move station…",
    capability: "reorder-roster",
    write: true,
    stages: ["movable-station", "move-anchor", "group-neighbour"],
    // To top and To bottom need no neighbour.
    completeAfter: (chosen) =>
      chosen.some((stage) => stage.kind === "anchor" && (stage.anchor === "top" || stage.anchor === "bottom")),
  },
  {
    id: "reorder-by-precedence",
    label: "Reorder by precedence",
    capability: "reorder-roster",
    write: true,
    stages: [],
  },
  {
    id: "sink-worked",
    label: "Sink worked stations",
    capability: "set-roster-order-mode",
    write: true,
    stages: [],
  },
  {
    id: "show-call-order",
    label: "Show call order",
    capability: "set-roster-order-mode",
    write: true,
    stages: [],
  },
  // Opens the console's net-note dialog rather than calling the server here.
  { id: "net-note", label: "Net note…", capability: "annotate-session", write: true, stages: [] },
];

/**
 * What a stalled net still takes: the server refuses roster and frequency
 * writes and a hand-off while stalled, but not a claim, a close or a role
 * change.
 */
const OFFERED_WHILE_STALLED: ReadonlySet<ActionId> = new Set([
  "go-to",
  "take-control",
  "close-net",
  "grant-role",
  "revoke-role",
]);

/** Whether an action is offered to this viewer right now. */
function isOffered(action: ActionSpec, viewer: ViewerContext): boolean {
  if (!canViewerDo(viewer.viewerRole, action.capability)) {
    return false;
  }
  if (viewer.stalled && !OFFERED_WHILE_STALLED.has(action.id)) {
    return false;
  }
  switch (action.id) {
    case "take-control":
      return viewer.stalled;
    case "change-frequency":
      return viewer.hasTunableConnection;
    case "hand-off":
      return viewer.isActiveNcs && viewer.hasHandoffTarget;
    case "sink-worked":
      return viewer.rosterOrderMode !== "worked-sink";
    case "show-call-order":
      return viewer.rosterOrderMode === "worked-sink";
    default:
      return true;
  }
}

/**
 * The actions this viewer may run, in the spine table's order. UX only: every
 * call is still refused server-side when the role lacks it.
 */
export function offeredActions(viewer: ViewerContext): readonly ActionSpec[] {
  return REGISTRY.filter((action) => isOffered(action, viewer));
}

/** What stage options are drawn from. */
export interface StageContext {
  readonly stations: readonly DisplayRosterEntry[];
  /** The roster's groups as the grid draws them, the working station left out. */
  readonly groups: RosterView<DisplayRosterEntry>;
  /** What the chain has chosen so far. */
  readonly chosen: readonly StageValue[];
  readonly connections: readonly NetConnection[];
  readonly handoffTargets: readonly HandoffTarget[];
  readonly grants: readonly RoleGrant[];
  /** Who is choosing: what Grant role… may offer depends on it. */
  readonly viewerRole?: ViewerRole | null;
}

const PRECEDENCES: readonly { readonly precedence: Precedence; readonly label: string }[] = [
  { precedence: "routine", label: "Routine" },
  { precedence: "priority", label: "Priority" },
  { precedence: "emergency", label: "Emergency" },
];

const FIELDS: readonly { readonly field: CorrectableField; readonly label: string }[] = [
  { field: "callsign", label: "Callsign" },
  { field: "name", label: "Name" },
  { field: "location", label: "Location" },
  { field: "grid", label: "Grid" },
  { field: "relayed-by", label: "Relayed by" },
  { field: "report", label: "Report" },
  { field: "traffic", label: "Traffic" },
  { field: "notes", label: "Staff note" },
  { field: "public-note", label: "Public note" },
];

const ANCHORS: readonly { readonly anchor: "top" | "bottom" | "before" | "after"; readonly label: string }[] = [
  { anchor: "top", label: "To top" },
  { anchor: "bottom", label: "To bottom" },
  { anchor: "before", label: "Before…" },
  { anchor: "after", label: "After…" },
];

// The chosen station's own group, less itself: a move never crosses groups. A
// station in neither (set working, or gone, since it was chosen) has no neighbours.
function groupNeighbours(context: StageContext): readonly DisplayRosterEntry[] {
  const moving = context.chosen.find((stage) => stage.kind === "station");
  if (moving?.kind !== "station") {
    return [];
  }
  const { waiting, worked } = context.groups;
  const group = [waiting, worked].find((entries) => entries.some((entry) => entry.key === moving.entry.key));
  return (group ?? []).filter((entry) => entry.key !== moving.entry.key && !entry.optimistic);
}

/** A traffic count: a whole number the server's bound decides on. */
const COUNT_PATTERN = /^\d{1,4}$/;
/** A decimal MHz value; the server parses and bounds it. */
const MHZ_PATTERN = /^\d{1,5}(\.\d{1,6})?$/;

/** The connections Change frequency… can retune: RF, with a planned frequency. */
export function tunableConnections(connections: readonly NetConnection[]): readonly NetConnection[] {
  return connections.filter((connection) => isRfKind(connection.kind) && connection.plannedFrequencyHz !== null);
}

/** A station as a chosen stage, as a move handle hands it to Move station…. */
export function stationOption(entry: DisplayRosterEntry): StageOption {
  return { id: entry.key, label: entry.callsign, value: { kind: "station", entry } };
}

/** A connection as a chosen stage, as a frequency pill hands it to Change frequency…. */
export function connectionOption(connection: NetConnection): StageOption {
  return {
    id: connection.id,
    label: connectionLabel(connection),
    value: { kind: "connection", connection },
  };
}

function accountOption(accountId: string, callsign: string, label = callsign): StageOption {
  return { id: accountId, label, value: { kind: "account", accountId, callsign } };
}

/** Typed free text as a way in, when it names no listed connection and the server would take it. */
function unlistedViaOptions(typed: string, connections: readonly NetConnection[]): readonly StageOption[] {
  const lowered = typed.toLowerCase();
  const namesListed =
    lowered === "none" || connections.some((connection) => connectionLabel(connection).toLowerCase() === lowered);
  const via = namesListed ? undefined : sendableVia({ kind: "unlisted", text: typed }, []);
  if (via?.kind !== "unlisted") {
    return [];
  }
  return [{ id: "unlisted", label: `Other: ${via.text}`, value: { kind: "unlisted-via", text: via.text } }];
}

/** A typed callsign the roster does not hold, as a grant target the server resolves. */
function offRosterGrantee(typed: string, stations: readonly DisplayRosterEntry[]): readonly StageOption[] {
  if (!isCallsignShaped(typed)) {
    return [];
  }
  const callsign = typed.toUpperCase();
  const typedKey = normalizedCallsignSegments(callsign).join("/");
  const onRoster = stations.some((entry) => normalizedCallsignSegments(entry.callsign).join("/") === typedKey);
  return onRoster
    ? []
    : [{ id: `grant-to-${callsign}`, label: `Grant to ${callsign}`, value: { kind: "callsign", callsign } }];
}

/**
 * The options one stage offers. List stages return every option and leave the
 * ranking to `rankStage`; the two typed stages (count, MHz) turn the typed text
 * into their single option, or none. Pending rows are never targets: they have
 * no check-in id or version for the server to act on yet.
 */
export function stageOptions(
  kind: StageKind,
  context: StageContext,
  query: string,
): readonly StageOption[] {
  const typed = query.trim();
  const settled = context.stations.filter((entry) => !entry.optimistic);
  switch (kind) {
    case "station":
      return settled.map(stationOption);
    case "idle-station":
      // The working station is already in the strip; setting it again is a no-op.
      return settled.filter((entry) => !entry.working).map(stationOption);
    case "self-station":
      return settled.filter((entry) => entry.source === "self").map(stationOption);
    case "precedence":
      return PRECEDENCES.map(({ precedence, label }) => ({
        id: precedence,
        label,
        value: { kind: "precedence", precedence },
      }));
    case "traffic-count":
      return COUNT_PATTERN.test(typed)
        ? [{ id: typed, label: typed, value: { kind: "count", count: Number(typed) } }]
        : [];
    case "field":
      return FIELDS.map(({ field, label }) => ({ id: field, label, value: { kind: "field", field } }));
    case "confirm":
      return [{ id: "confirm", label: "Confirm", value: { kind: "confirm" } }];
    case "connection-or-none":
      return [
        ...context.connections.map(connectionOption),
        { id: "none", label: "None", value: { kind: "connection", connection: null } },
        ...unlistedViaOptions(typed, context.connections),
      ];
    case "tunable-connection":
      return tunableConnections(context.connections).map(connectionOption);
    case "frequency":
      return MHZ_PATTERN.test(typed)
        ? [{ id: typed, label: `${typed} MHz`, value: { kind: "frequency", mhz: typed } }]
        : [];
    case "handoff-target":
      return context.handoffTargets.map((target) => accountOption(target.accountId, target.callsign));
    case "granted-operator":
      // The role is in the name, so the grants can be read, and found, by it.
      // Only an Owner outranks net control, so only an Owner is offered its grants.
      return context.grants
        .filter((grant) => grant.role !== "net-control" || context.viewerRole === "owner")
        .map((grant) => {
          const callsign = grant.callsign ?? grant.accountId;
          return accountOption(grant.accountId, callsign, `${callsign}, ${ROLE_NAMES[grant.role]}`);
        });
    case "grantee":
      return [...settled.map(stationOption), ...offRosterGrantee(typed, settled)];
    case "movable-station":
      return [...context.groups.waiting, ...context.groups.worked]
        .filter((entry) => !entry.optimistic)
        .map(stationOption);
    case "move-anchor": {
      // Before… and After… would open a stage with nothing in it.
      const lone = groupNeighbours(context).length === 0;
      return ANCHORS.filter(({ anchor }) => !lone || anchor === "top" || anchor === "bottom").map(
        ({ anchor, label }) => ({ id: anchor, label, value: { kind: "anchor", anchor } }),
      );
    }
    case "group-neighbour":
      return groupNeighbours(context).map(stationOption);
    case "grantable-role":
      return [
        { id: "relay", label: "Relay", value: { kind: "role", role: "relay" } },
        { id: "logger", label: "Logger", value: { kind: "role", role: "logger" } },
        // The server lets only a strictly higher rank grant a role, so only an Owner may make NCS.
        ...(context.viewerRole === "owner"
          ? [{ id: "net-control", label: "Net control", value: { kind: "role", role: "net-control" } } as const]
          : []),
      ];
  }
}

/** The server calls the registry makes; injectable for tests. */
export interface ActionApi {
  readonly updateCheckIn: typeof updateCheckIn;
  readonly removeCheckIn: typeof removeCheckIn;
  readonly moderateCheckIn: typeof moderateCheckIn;
  readonly changeFrequency: typeof changeFrequency;
  readonly closeSession: typeof closeSession;
  readonly handOffControl: typeof handOffControl;
  readonly grantRole: typeof grantRole;
  readonly revokeRole: typeof revokeRole;
  readonly reorderRoster: typeof reorderRoster;
  readonly setRosterOrderMode: typeof setRosterOrderMode;
  readonly claimControl: typeof claimControl;
  /** The owner summary a stale-version retry folds before sending again. */
  readonly getSession: typeof getSession;
}

/** The real calls. */
export const DEFAULT_ACTION_API: ActionApi = {
  updateCheckIn,
  removeCheckIn,
  moderateCheckIn,
  changeFrequency,
  closeSession,
  handOffControl,
  grantRole,
  revokeRole,
  reorderRoster,
  setRosterOrderMode,
  claimControl,
  getSession,
};

/** What running an action may touch beyond the server. */
export interface RunDeps {
  readonly sessionId: string;
  readonly store: StoreApi<SessionStore>;
  readonly api: ActionApi;
  readonly onCorrectField: (key: string, field: CorrectableField) => void;
  /**
   * The console's roll call, which Set working… goes through (one action in
   * flight). It reports its own result, accepted or refused, on channel 1.
   */
  readonly setWorking?: (checkInId: string) => boolean;
  /** The console's arrangement, which Move station… hands its move to; it reports the move. */
  readonly moveStation?: (intent: MoveIntent) => void;
}

/** Whether a chain has chosen enough to run. */
export function chainComplete(action: ActionSpec, chosen: readonly StageValue[]): boolean {
  return chosen.length >= action.stages.length || (action.completeAfter?.(chosen) ?? false);
}

/** What the Check in result appends to name where a found lookup's answer came from. */
export const LOOKUP_SOURCE_PHRASES: Readonly<Record<EnrichmentSource, string>> = {
  qrz: ", from QRZ",
  hamcall: ", from hamcall",
  profile: ", from their profile",
  "roster-memory": ", from an earlier check-in",
};

/** Channel 1 when Go to's station has left the roster by the time it runs. */
export function goToMissLine(callsign: string): string {
  return `${callsign} is no longer on the roster.`;
}

/** Which of Reorder by precedence's three answers the server gave. */
export type PrecedenceOutcome = "cleared" | "ordered" | "already";

/** Channel 1 for each answer. */
export const PRECEDENCE_LINES: Readonly<Record<PrecedenceOutcome, string>> = {
  cleared: "Ordered by precedence. Your arrangement is cleared.",
  ordered: "Ordered by precedence.",
  already: "Already in precedence order.",
};

function chosenStation(chosen: readonly StageValue[]): DisplayRosterEntry {
  const value = chosen.find((stage) => stage.kind === "station");
  if (value?.kind !== "station") {
    throw new Error("magic bar: the action needs a station");
  }
  return value.entry;
}

function chosenOf<K extends StageValue["kind"]>(
  chosen: readonly StageValue[],
  kind: K,
): Extract<StageValue, { readonly kind: K }> {
  const value = chosen.find((stage) => stage.kind === kind);
  if (value === undefined) {
    throw new Error(`magic bar: the action needs a ${kind}`);
  }
  return value as Extract<StageValue, { readonly kind: K }>;
}

function moveIntentOf(chosen: readonly StageValue[]): MoveIntent {
  const [moving, neighbour] = chosen.filter((stage) => stage.kind === "station");
  const { anchor } = chosenOf(chosen, "anchor");
  if (moving?.kind !== "station") {
    throw new Error("magic bar: Move station… needs a station");
  }
  if (anchor === "top" || anchor === "bottom") {
    return { key: moving.entry.key, anchor: { kind: anchor } };
  }
  if (neighbour?.kind !== "station") {
    throw new Error("magic bar: Move station… needs a neighbour");
  }
  return { key: moving.entry.key, anchor: { kind: anchor, key: neighbour.entry.key } };
}

// An unchanged order token is the server's no-op (already sorted); otherwise the
// answer turns on whether there was an arrangement for the reorder to replace.
function precedenceOutcome(
  before: { readonly orderSeq: number; readonly arranged: boolean },
  after: { readonly orderSeq: number },
): PrecedenceOutcome {
  if (after.orderSeq === before.orderSeq) {
    return "already";
  }
  return before.arranged ? "cleared" : "ordered";
}

/**
 * Runs one action with its chosen stages and returns its decision-status line, or `null` when the
 * console reports the result itself (Set working… through the roll call, Move station… through the
 * arrangement). A summary the server returns is seeded at once unless the socket has already
 * folded past it, as the strip's Close net does; a refusal rejects with the server's
 * `ProblemError` and changes nothing here. Station edits send only the changed key with
 * `callsign` and the version: an omitted key keeps the stored value, so a bar edit cannot wipe
 * another field.
 */
export async function runAction(
  id: ActionId,
  chosen: readonly StageValue[],
  deps: RunDeps,
): Promise<string | null> {
  const { sessionId, store, api } = deps;
  const seed = (summary: Parameters<SessionStore["seedFromSnapshot"]>[0]): void =>
    store.getState().seedFromSnapshot(summary);
  switch (id) {
    case "check-in":
    case "go-to":
    case "net-note":
      throw new Error(`magic bar: ${id} is not a registry call`);
    case "take-check-ins-on": {
      const unlisted = chosen.find((stage) => stage.kind === "unlisted-via");
      if (unlisted !== undefined) {
        store.getState().setViaStamp({ kind: "unlisted", text: unlisted.text });
        return `Taking check-ins on ${unlisted.text}.`;
      }
      const { connection } = chosenOf(chosen, "connection");
      store
        .getState()
        .setViaStamp(connection === null ? null : { kind: "connection", connectionId: connection.id });
      return connection === null
        ? "Taking check-ins on no way in."
        : `Taking check-ins on ${connectionLabel(connection)}.`;
    }
    case "set-working": {
      const entry = chosenStation(chosen);
      if (deps.setWorking === undefined) {
        throw new Error("magic bar: Set working… needs the console's roll call");
      }
      deps.setWorking(entry.key);
      return null;
    }
    case "set-precedence": {
      const entry = chosenStation(chosen);
      const { precedence } = chosenOf(chosen, "precedence");
      seed(
        await sendRetryingStale({
          send: (expectedVersion) =>
            api.updateCheckIn(sessionId, entry.key, { callsign: entry.callsign, precedence, expectedVersion }),
          refetch: () => api.getSession(sessionId),
          store,
          checkInId: entry.key,
          version: entry.version,
          field: "precedence",
          chosenFrom: entry.precedence,
          callsign: entry.callsign,
        }),
      );
      return `${entry.callsign} set to ${precedence}.`;
    }
    case "add-traffic": {
      const entry = chosenStation(chosen);
      const { count } = chosenOf(chosen, "count");
      seed(
        await sendRetryingStale({
          send: (expectedVersion) =>
            api.updateCheckIn(sessionId, entry.key, { callsign: entry.callsign, traffic: count, expectedVersion }),
          refetch: () => api.getSession(sessionId),
          store,
          checkInId: entry.key,
          version: entry.version,
          field: "traffic",
          chosenFrom: entry.traffic,
          callsign: entry.callsign,
        }),
      );
      return `${entry.callsign}: traffic ${count}.`;
    }
    case "correct-field": {
      const entry = chosenStation(chosen);
      deps.onCorrectField(entry.key, chosenOf(chosen, "field").field);
      return `Correcting ${entry.callsign}.`;
    }
    case "remove-check-in": {
      const entry = chosenStation(chosen);
      seed(await api.removeCheckIn(sessionId, entry.key, entry.version));
      return `${entry.callsign} removed.`;
    }
    case "change-frequency": {
      const { connection } = chosenOf(chosen, "connection");
      const { mhz } = chosenOf(chosen, "frequency");
      if (connection === null) {
        throw new Error("magic bar: a frequency change needs a connection");
      }
      seed(await api.changeFrequency(sessionId, connection.id, mhz));
      return `${connectionLabel(connection)} now ${mhz} MHz.`;
    }
    case "take-control":
      seed(await api.claimControl(sessionId));
      return "You have control.";
    case "close-net":
      seed(await api.closeSession(sessionId));
      return "Net closed.";
    case "hand-off": {
      const target = chosenOf(chosen, "account");
      seed(await api.handOffControl(sessionId, target.accountId));
      return `Handed off to ${target.callsign}.`;
    }
    case "grant-role": {
      const typed = chosen.find((stage) => stage.kind === "callsign");
      const callsign = typed === undefined ? chosenStation(chosen).callsign : typed.callsign;
      const { role } = chosenOf(chosen, "role");
      await api.grantRole(sessionId, { callsign, role });
      return `${callsign} is now ${ROLE_NAMES[role]}.`;
    }
    case "revoke-role": {
      const target = chosenOf(chosen, "account");
      await api.revokeRole(sessionId, target.accountId);
      return `${target.callsign}'s role revoked.`;
    }
    case "remove-station":
    case "block-station": {
      const entry = chosenStation(chosen);
      const block = id === "block-station";
      seed(
        await api.moderateCheckIn(sessionId, entry.key, {
          block,
          expectedVersion: entry.version,
        }),
      );
      return block ? `${entry.callsign} removed and blocked.` : `${entry.callsign} removed.`;
    }
    case "move-station": {
      if (deps.moveStation === undefined) {
        throw new Error("magic bar: Move station… needs the console's arrangement");
      }
      deps.moveStation(moveIntentOf(chosen));
      return null;
    }
    case "reorder-by-precedence": {
      const before = store.getState().session;
      seed(await api.reorderRoster(sessionId));
      return PRECEDENCE_LINES[precedenceOutcome(before, store.getState().session)];
    }
    case "sink-worked":
      seed(await api.setRosterOrderMode(sessionId, "worked-sink"));
      return "Worked stations sink.";
    case "show-call-order":
      seed(await api.setRosterOrderMode(sessionId, "manual"));
      return "Showing call order.";
  }
}
