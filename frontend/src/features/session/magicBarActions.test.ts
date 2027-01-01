// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { describe, expect, it, vi } from "vitest";

import { ProblemError } from "../auth/authApi";
import { ROLE_NAMES } from "./capabilities";
import { MAX_VIA_CHARS } from "./ViaPicker";
import {
  goToMissLine,
  PRECEDENCE_LINES,
  chainComplete,
  offeredActions,
  runAction,
  stageOptions,
} from "./magicBarActions";
import { rankStage } from "./magicBarRanking";
import type { ActionApi, StageContext, ViewerContext } from "./magicBarActions";
import { createSessionStore, rosterView, selectRoster } from "./sessionStore";
import type { SessionSummaryBody } from "./sessionWire";

const uuid = (n: number): string =>
  `00000000-0000-0000-0000-${n.toString(16).padStart(12, "0")}`;

function hfWay(id = uuid(0x1604), plannedFrequencyHz: number | null = 14_230_000) {
  return {
    id,
    position: 0,
    kind: "hf",
    plannedFrequencyHz,
    band: "20m",
    mode: "ssb",
    repeaterOffsetHz: null,
    toneMode: null,
    toneValue: null,
    node: null,
    reflector: null,
    network: null,
    talkgroup: null,
    label: null,
    detail: null,
  };
}

function echolinkWay() {
  return {
    ...hfWay(uuid(0x1606), null),
    position: 1,
    kind: "echolink",
    band: null,
    mode: null,
    node: "N1CCK-R",
  };
}

function row(n: number, callsign: string, extra: Record<string, unknown> = {}) {
  return {
    checkInId: uuid(n),
    callsign,
    addedAt: "2026-07-16T00:00:00Z",
    addedBy: uuid(200),
    source: "staff" as const,
    staying: "in-and-out" as const,
    precedence: "routine" as const,
    worked: false,
    outcome: "none" as const,
    attempts: 0,
    outcomeHistory: [],
    version: 3,
    corrections: [],
    ...extra,
  };
}

function summary(overrides: Partial<SessionSummaryBody> = {}): SessionSummaryBody {
  return {
    id: uuid(1),
    definitionId: uuid(7),
    definitionVersion: 3,
    lifecycle: "live",
    connections: [hfWay(), echolinkWay()],
    startedAt: "2026-07-16T00:00:00Z",
    closedAt: null,
    durationSeconds: null,
    latestSeq: 1,
    participantCount: 0,
    workingCheckInId: null,
    netNote: null,
    controlState: "active",
    roster: [row(0x10, "W1AW"), row(0x11, "K2ABC", { source: "self" })],
    definition: {
      title: "Sunday Traffic Net",
      connections: [hfWay()],
      netCategory: "traffic",
      netType: "open",
    },
    ...overrides,
  } as SessionSummaryBody;
}

function viewer(overrides: Partial<ViewerContext>): ViewerContext {
  return {
    viewerRole: "net-control",
    isActiveNcs: true,
    stalled: false,
    rosterOrderMode: "manual",
    hasTunableConnection: true,
    hasHandoffTarget: true,
    ...overrides,
  };
}

const ids = (v: ViewerContext): string[] => offeredActions(v).map((action) => action.id);

const LOGGER_SET = [
  "check-in",
  "go-to",
  "take-check-ins-on",
  "set-precedence",
  "add-traffic",
  "correct-field",
  "remove-check-in",
];

// Set working… sits after the stamp in the spine's table, ahead of the Logger
// corrections, so the NCS list is not the Logger list with a tail appended.
const ncsHead = (): string[] => [
  ...LOGGER_SET.slice(0, 3),
  "set-working",
  ...LOGGER_SET.slice(3),
];

const NCS_TAIL = [
  "change-frequency",
  "close-net",
  "hand-off",
  "grant-role",
  "revoke-role",
  "remove-station",
  "block-station",
  "move-station",
  "reorder-by-precedence",
];

describe("offeredActions (each role's exact set)", () => {
  it("offers a Relay check in, go to and its own stamp", () => {
    expect(ids(viewer({ viewerRole: "relay", isActiveNcs: false }))).toEqual([
      "check-in",
      "go-to",
      "take-check-ins-on",
    ]);
  });

  it("adds a Logger's corrections and the net note", () => {
    expect(ids(viewer({ viewerRole: "logger", isActiveNcs: false }))).toEqual([
      ...LOGGER_SET,
      "net-note",
    ]);
  });

  it("gives the active NCS every session action, offering the order mode not in force", () => {
    expect(ids(viewer({}))).toEqual([...ncsHead(), ...NCS_TAIL, "sink-worked", "net-note"]);
    expect(ids(viewer({ rosterOrderMode: "worked-sink" }))).toEqual([
      ...ncsHead(),
      ...NCS_TAIL,
      "show-call-order",
      "net-note",
    ]);
  });

  it("offers Hand off NCS only to the active NCS", () => {
    expect(ids(viewer({ isActiveNcs: false }))).not.toContain("hand-off");
    expect(ids(viewer({ viewerRole: "owner", isActiveNcs: false }))).not.toContain("hand-off");
    expect(ids(viewer({ viewerRole: "owner" }))).toEqual([
      ...ncsHead(),
      ...NCS_TAIL,
      "sink-worked",
      "net-note",
    ]);
  });

  it("offers while stalled only what the server accepts while stalled, Take control among it", () => {
    expect(ids(viewer({ stalled: true }))).toEqual([
      "go-to",
      "take-control",
      "close-net",
      "grant-role",
      "revoke-role",
    ]);
    expect(ids(viewer({ viewerRole: "logger", isActiveNcs: false, stalled: true }))).toEqual([
      "go-to",
      "take-control",
    ]);
    expect(ids(viewer({ viewerRole: "relay", isActiveNcs: false, stalled: true }))).toEqual(["go-to"]);
  });

  it("never offers Take control while the net is not stalled", () => {
    for (const viewerRole of ["owner", "net-control", "logger", "relay"] as const) {
      expect(ids(viewer({ viewerRole }))).not.toContain("take-control");
    }
  });

  it("does not offer Change frequency… with nothing to retune, nor Hand off NCS… with nobody to take it", () => {
    expect(ids(viewer({ hasTunableConnection: false }))).not.toContain("change-frequency");
    expect(ids(viewer({ hasHandoffTarget: false }))).not.toContain("hand-off");
    // Revoke role… stays: its stage says when there is no grant.
    expect(ids(viewer({ hasHandoffTarget: false }))).toContain("revoke-role");
  });

  it("offers nothing to a viewer with no role", () => {
    expect(ids(viewer({ viewerRole: null }))).toEqual([]);
    expect(ids(viewer({ viewerRole: "participant" }))).toEqual([]);
  });
});

function contextFrom(store = seeded(), extra: Partial<StageContext> = {}): StageContext {
  const stations = selectRoster(store.getState());
  const session = store.getState().session;
  const view = rosterView(stations, session.workingCheckInId, session.rosterOrderMode, session.lifecycle);
  return {
    stations,
    groups: { waiting: view.waiting.filter((entry) => !entry.working), worked: view.worked },
    chosen: [],
    connections: store.getState().session.connections,
    handoffTargets: [],
    grants: [],
    ...extra,
  };
}

function seeded(overrides: Partial<SessionSummaryBody> = {}) {
  const store = createSessionStore();
  store.getState().seedFromSnapshot(summary(overrides));
  return store;
}

describe("stageOptions", () => {
  it("offers the roster's settled rows as stations, never a pending row", () => {
    const store = seeded();
    store.getState().addPending("pending-1", "N0NEW");
    const options = stageOptions("station", contextFrom(store), "");
    expect(options.map((o) => o.label)).toEqual(["W1AW", "K2ABC"]);
  });

  it("ranks stations by what is typed", () => {
    const options = stageOptions("station", contextFrom(), "k2");
    expect(rankStage("k2", options).results.map((r) => r.option.label)).toEqual(["K2ABC"]);
    expect(rankStage("w9", options).results).toEqual([]);
  });

  it("offers every settled station but the working one to set working", () => {
    const store = seeded({ workingCheckInId: uuid(0x10) });
    store.getState().addPending("pending-1", "N0NEW");
    expect(stageOptions("idle-station", contextFrom(store), "").map((o) => o.label)).toEqual([
      "K2ABC",
    ]);
  });

  it("offers only self-sourced stations to block", () => {
    expect(stageOptions("self-station", contextFrom(), "").map((o) => o.label)).toEqual([
      "K2ABC",
    ]);
  });

  it("offers the three precedences", () => {
    expect(
      stageOptions("precedence", contextFrom(), "").map((o) =>
        o.value.kind === "precedence" ? o.value.precedence : null,
      ),
    ).toEqual(["routine", "priority", "emergency"]);
  });

  it("turns a typed whole number into a traffic count, and nothing else", () => {
    expect(stageOptions("traffic-count", contextFrom(), "3").map((o) => o.value)).toEqual([
      { kind: "count", count: 3 },
    ]);
    expect(stageOptions("traffic-count", contextFrom(), "x")).toEqual([]);
    expect(stageOptions("traffic-count", contextFrom(), "-1")).toEqual([]);
  });

  it("offers every connection and None as a way in", () => {
    const options = stageOptions("connection-or-none", contextFrom(), "");
    expect(
      options.map((o) => (o.value.kind === "connection" ? (o.value.connection?.id ?? null) : "?")),
    ).toEqual([uuid(0x1604), uuid(0x1606), null]);
  });

  it("offers typed text naming no listed connection as a free-text way in, within the server's bound", () => {
    const unlisted = (typed: string) =>
      stageOptions("connection-or-none", contextFrom(), typed)
        .map((o) => o.value)
        .filter((value) => value.kind === "unlisted-via");
    expect(unlisted("  Mobile 2 ")).toEqual([{ kind: "unlisted-via", text: "Mobile 2" }]);
    expect(unlisted("x".repeat(MAX_VIA_CHARS))).toHaveLength(1);
    expect(unlisted("x".repeat(MAX_VIA_CHARS + 1))).toEqual([]);
    expect(unlisted("Mobile\t2")).toEqual([]);
    expect(unlisted("Mobile\u202E2")).toEqual([]);
    expect(unlisted("")).toEqual([]);
    expect(unlisted("none")).toEqual([]);
    expect(unlisted("echolink — n1cck-r")).toEqual([]);
  });

  it("offers a grant to the roster's stations and to a callsign the roster does not hold", () => {
    const values = (typed: string) => stageOptions("grantee", contextFrom(), typed).map((o) => o.value);
    expect(values("").map((value) => (value.kind === "station" ? value.entry.callsign : value.kind))).toEqual([
      "W1AW",
      "K2ABC",
    ]);
    expect(values(" kb1vtr ").filter((value) => value.kind === "callsign")).toEqual([
      { kind: "callsign", callsign: "KB1VTR" },
    ]);
    expect(values("w1aw").filter((value) => value.kind === "callsign")).toEqual([]);
    expect(values("kb1").filter((value) => value.kind === "callsign")).toEqual([]);
    // Typed in full, the off-roster grant is the one the ranking leaves.
    expect(rankStage("kb1vtr", stageOptions("grantee", contextFrom(), "kb1vtr")).results.map((r) => r.option.value)).toEqual([
      { kind: "callsign", callsign: "KB1VTR" },
    ]);
  });

  it("finds a grant by its role as well as its callsign", () => {
    const context = contextFrom(seeded(), {
      grants: [
        { accountId: uuid(0x51), callsign: "KC1LOG", role: "logger", grantedBy: null, grantedAt: "t" },
        { accountId: uuid(0x52), callsign: "KC1REL", role: "relay", grantedBy: null, grantedAt: "t" },
      ],
    });
    const found = (typed: string) =>
      rankStage(typed, stageOptions("granted-operator", context, typed)).results.map((r) =>
        r.option.value.kind === "account" ? r.option.value.accountId : null,
      );
    expect(found("logger")).toEqual([uuid(0x51)]);
    expect(found("relay")).toEqual([uuid(0x52)]);
  });

  it("offers only connections with a frequency to retune", () => {
    const options = stageOptions("tunable-connection", contextFrom(), "");
    expect(
      options.map((o) => (o.value.kind === "connection" ? o.value.connection?.id : "?")),
    ).toEqual([uuid(0x1604)]);
  });

  it("turns a typed decimal into a frequency, and nothing else", () => {
    expect(stageOptions("frequency", contextFrom(), "14.250").map((o) => o.value)).toEqual([
      { kind: "frequency", mhz: "14.250" },
    ]);
    expect(stageOptions("frequency", contextFrom(), "fast")).toEqual([]);
  });

  it("draws hand-off targets and granted operators from what it is given", () => {
    const context = contextFrom(seeded(), {
      handoffTargets: [{ accountId: uuid(0x50), callsign: "N1NCS" }],
      grants: [
        {
          accountId: uuid(0x51),
          callsign: "KC1LOG",
          role: "logger",
          grantedBy: null,
          grantedAt: "t",
        },
      ],
    });
    expect(stageOptions("handoff-target", context, "").map((o) => o.value)).toEqual([
      { kind: "account", accountId: uuid(0x50), callsign: "N1NCS" },
    ]);
    expect(stageOptions("granted-operator", context, "").map((o) => o.value)).toEqual([
      { kind: "account", accountId: uuid(0x51), callsign: "KC1LOG" },
    ]);
  });

  it("offers Relay and Logger to grant", () => {
    expect(stageOptions("grantable-role", contextFrom(), "").map((o) => o.value)).toEqual([
      { kind: "role", role: "relay" },
      { kind: "role", role: "logger" },
    ]);
  });
});

describe("Grant role… and net control", () => {
  const roles = (viewerRole: StageContext["viewerRole"]) =>
    stageOptions("grantable-role", contextFrom(seeded(), { viewerRole }), "").map((o) => o.value);

  it("offers an Owner Net control beside Relay and Logger", () => {
    expect(roles("owner")).toEqual(
      expect.arrayContaining([
        { kind: "role", role: "relay" },
        { kind: "role", role: "logger" },
        { kind: "role", role: "net-control" },
      ]),
    );
    expect(roles("owner")).toHaveLength(3);
  });

  it("never offers an NCS Net control: the server lets only a higher rank grant it", () => {
    expect(roles("net-control")).toEqual([
      { kind: "role", role: "relay" },
      { kind: "role", role: "logger" },
    ]);
  });

  const revocable = (viewerRole: StageContext["viewerRole"]) =>
    stageOptions(
      "granted-operator",
      contextFrom(seeded(), {
        viewerRole,
        grants: [
          { accountId: uuid(0x52), callsign: "N1NCS", role: "net-control", grantedBy: null, grantedAt: "t" },
          { accountId: uuid(0x51), callsign: "KC1LOG", role: "logger", grantedBy: null, grantedAt: "t" },
          { accountId: uuid(0x53), callsign: "KD1REL", role: "relay", grantedBy: null, grantedAt: "t" },
        ],
      }),
      "",
    ).map((o) => o.value);

  it("lists a net-control grant in an Owner's Revoke role… beside the others", () => {
    expect(revocable("owner")).toEqual([
      { kind: "account", accountId: uuid(0x52), callsign: "N1NCS" },
      { kind: "account", accountId: uuid(0x51), callsign: "KC1LOG" },
      { kind: "account", accountId: uuid(0x53), callsign: "KD1REL" },
    ]);
  });

  it("leaves a net-control grant out of an NCS's Revoke role…: the server lets only a higher rank revoke it", () => {
    expect(revocable("net-control")).toEqual([
      { kind: "account", accountId: uuid(0x51), callsign: "KC1LOG" },
      { kind: "account", accountId: uuid(0x53), callsign: "KD1REL" },
    ]);
  });

  it("grants Net control with its wire token", async () => {
    const { api, deps } = harness();
    await runAction("grant-role", [{ kind: "callsign", callsign: "KB1VTR" }, { kind: "role", role: "net-control" }], deps);
    expect(api.grantRole).toHaveBeenCalledWith("abc", { callsign: "KB1VTR", role: "net-control" });
  });

  it("names the granted role by its role name, never its wire token", async () => {
    const { deps } = harness();
    for (const role of ["relay", "logger", "net-control"] as const) {
      const line = await runAction("grant-role", [{ kind: "callsign", callsign: "KB1VTR" }, { kind: "role", role }], deps);
      expect(line).toContain(ROLE_NAMES[role]);
      expect(line).not.toContain(role);
    }
  });
});

function fakeApi(result: SessionSummaryBody): { [K in keyof ActionApi]: ReturnType<typeof vi.fn> } {
  return {
    updateCheckIn: vi.fn().mockResolvedValue(result),
    removeCheckIn: vi.fn().mockResolvedValue(result),
    moderateCheckIn: vi.fn().mockResolvedValue(result),
    changeFrequency: vi.fn().mockResolvedValue(result),
    closeSession: vi.fn().mockResolvedValue(result),
    handOffControl: vi.fn().mockResolvedValue(result),
    grantRole: vi.fn().mockResolvedValue({ accountId: uuid(0x60), role: "relay" }),
    revokeRole: vi.fn().mockResolvedValue(undefined),
    reorderRoster: vi.fn().mockResolvedValue(result),
    setRosterOrderMode: vi.fn().mockResolvedValue(result),
    claimControl: vi.fn().mockResolvedValue(result),
    getSession: vi.fn().mockResolvedValue(null),
  };
}

function harness() {
  const store = seeded();
  const updated = summary({
    latestSeq: 9,
    roster: [row(0x10, "W1AW", { precedence: "priority" }), row(0x11, "K2ABC")],
  });
  const api = fakeApi(updated);
  const onCorrectField = vi.fn();
  const deps = { sessionId: "abc", store, api: api as unknown as ActionApi, onCorrectField };
  const [w1aw, k2abc] = selectRoster(store.getState());
  return { store, api, onCorrectField, deps, w1aw, k2abc };
}

describe("runAction (one call per action, only the changed key)", () => {
  it("hands Set working… to the console's roll call and reports nothing itself", async () => {
    const { deps, k2abc } = harness();
    const setWorking = vi.fn();
    const line = await runAction("set-working", [{ kind: "station", entry: k2abc! }], {
      ...deps,
      setWorking,
    });
    expect(setWorking).toHaveBeenCalledWith(uuid(0x11));
    expect(line).toBeNull();
  });

  it("sets precedence with the callsign, the precedence and the version only, and seeds the result", async () => {
    const { api, deps, w1aw, store } = harness();
    await runAction(
      "set-precedence",
      [{ kind: "station", entry: w1aw }, { kind: "precedence", precedence: "priority" }],
      deps,
    );
    expect(api.updateCheckIn).toHaveBeenCalledWith("abc", uuid(0x10), {
      callsign: "W1AW",
      precedence: "priority",
      expectedVersion: 3,
    });
    expect(store.getState().session.roster[0]?.precedence).toBe("priority");
  });

  it("adds traffic with the count only", async () => {
    const { api, deps, w1aw } = harness();
    await runAction("add-traffic", [{ kind: "station", entry: w1aw }, { kind: "count", count: 2 }], deps);
    expect(api.updateCheckIn).toHaveBeenCalledWith("abc", uuid(0x10), {
      callsign: "W1AW",
      traffic: 2,
      expectedVersion: 3,
    });
  });

  it("opens the detail modal at the chosen field and calls nothing", async () => {
    const { api, deps, onCorrectField, w1aw } = harness();
    await runAction("correct-field", [{ kind: "station", entry: w1aw }, { kind: "field", field: "grid" }], deps);
    expect(onCorrectField).toHaveBeenCalledWith(uuid(0x10), "grid");
    expect(api.updateCheckIn).not.toHaveBeenCalled();
  });

  it("removes a check-in at its version", async () => {
    const { api, deps, w1aw } = harness();
    await runAction("remove-check-in", [{ kind: "station", entry: w1aw }, { kind: "confirm" }], deps);
    expect(api.removeCheckIn).toHaveBeenCalledWith("abc", uuid(0x10), 3);
  });

  it("removes and blocks through moderation", async () => {
    const { api, deps, w1aw, k2abc } = harness();
    await runAction("remove-station", [{ kind: "station", entry: w1aw }, { kind: "confirm" }], deps);
    await runAction("block-station", [{ kind: "station", entry: k2abc }, { kind: "confirm" }], deps);
    expect(api.moderateCheckIn).toHaveBeenNthCalledWith(1, "abc", uuid(0x10), {
      block: false,
      expectedVersion: 3,
    });
    expect(api.moderateCheckIn).toHaveBeenNthCalledWith(2, "abc", uuid(0x11), {
      block: true,
      expectedVersion: 3,
    });
  });

  it("retunes the chosen connection", async () => {
    const { api, deps, store } = harness();
    const hf = store.getState().session.connections[0]!;
    await runAction(
      "change-frequency",
      [{ kind: "connection", connection: hf }, { kind: "frequency", mhz: "14.250" }],
      deps,
    );
    expect(api.changeFrequency).toHaveBeenCalledWith("abc", uuid(0x1604), "14.250");
  });

  it("closes the net, hands off, grants and revokes", async () => {
    const { api, deps, w1aw } = harness();
    await runAction("close-net", [], deps);
    await runAction("hand-off", [{ kind: "account", accountId: uuid(0x50), callsign: "N1NCS" }, { kind: "confirm" }], deps);
    await runAction("grant-role", [{ kind: "station", entry: w1aw }, { kind: "role", role: "logger" }], deps);
    await runAction("revoke-role", [{ kind: "account", accountId: uuid(0x51), callsign: "KC1LOG" }], deps);
    expect(api.closeSession).toHaveBeenCalledWith("abc");
    expect(api.handOffControl).toHaveBeenCalledWith("abc", uuid(0x50));
    expect(api.grantRole).toHaveBeenCalledWith("abc", { callsign: "W1AW", role: "logger" });
    expect(api.revokeRole).toHaveBeenCalledWith("abc", uuid(0x51));
  });

  it("grants a role to a callsign the roster does not hold", async () => {
    const { api, deps } = harness();
    await runAction("grant-role", [{ kind: "callsign", callsign: "KB1VTR" }, { kind: "role", role: "relay" }], deps);
    expect(api.grantRole).toHaveBeenCalledWith("abc", { callsign: "KB1VTR", role: "relay" });
  });

  it("takes control and seeds the result", async () => {
    const { api, deps, store } = harness();
    await runAction("take-control", [], deps);
    expect(api.claimControl).toHaveBeenCalledWith("abc");
    expect(store.getState().session.lastSeq).toBe(9);
  });

  it("reorders and switches the order mode each way", async () => {
    const { api, deps } = harness();
    await runAction("reorder-by-precedence", [], deps);
    await runAction("sink-worked", [], deps);
    await runAction("show-call-order", [], deps);
    expect(api.reorderRoster).toHaveBeenCalledWith("abc");
    expect(api.setRosterOrderMode).toHaveBeenNthCalledWith(1, "abc", "worked-sink");
    expect(api.setRosterOrderMode).toHaveBeenNthCalledWith(2, "abc", "manual");
  });

  it("sets the operator's way-in stamp, or clears it, without a server call", async () => {
    const { deps, store } = harness();
    const echolink = store.getState().session.connections[1]!;
    await runAction("take-check-ins-on", [{ kind: "connection", connection: echolink }], deps);
    expect(store.getState().viaStamp).toEqual({ kind: "connection", connectionId: uuid(0x1606) });
    await runAction("take-check-ins-on", [{ kind: "connection", connection: null }], deps);
    expect(store.getState().viaStamp).toBeNull();
    await runAction("take-check-ins-on", [{ kind: "unlisted-via", text: "Mobile 2" }], deps);
    expect(store.getState().viaStamp).toEqual({ kind: "unlisted", text: "Mobile 2" });
  });

  it("lets a refused call reject and changes nothing locally", async () => {
    const { api, deps, w1aw, store } = harness();
    const refusal = new ProblemError({ type: "/errors/stale-version", status: 409 });
    api.updateCheckIn.mockRejectedValue(refusal);
    const before = store.getState().session;
    await expect(
      runAction(
        "set-precedence",
        [{ kind: "station", entry: w1aw }, { kind: "precedence", precedence: "emergency" }],
        deps,
      ),
    ).rejects.toBe(refusal);
    expect(store.getState().session).toBe(before);
  });
});

describe("Move station…", () => {
  const W = 0x10;
  const K = 0x11;
  const N = 0x12;
  const X = 0x13;
  // W1AW working, N0XXX worked: under worked-sink the groups are [K2ABC, N3NNN] and [N0XXX].
  const sinkStore = () => {
    const store = seeded({
      rosterOrderMode: "worked-sink",
      workingCheckInId: uuid(W),
      roster: [
        row(W, "W1AW"),
        row(X, "N0XXX", { worked: true, outcome: "worked", attempts: 1 }),
        row(K, "K2ABC"),
        row(N, "N3NNN"),
      ],
    } as Partial<SessionSummaryBody>);
    store.getState().addPending("pending-1", "N0NEW");
    return store;
  };
  const labels = (options: readonly { readonly label: string }[]) => options.map((option) => option.label);
  const entryOf = (store: ReturnType<typeof seeded>, n: number) =>
    selectRoster(store.getState()).find((entry) => entry.key === uuid(n))!;

  it("is offered to net control and the owner, never to a Logger or a Relay, nor while paused", () => {
    expect(ids(viewer({}))).toContain("move-station");
    expect(ids(viewer({ viewerRole: "owner", isActiveNcs: false }))).toContain("move-station");
    expect(ids(viewer({ viewerRole: "logger", isActiveNcs: false }))).not.toContain("move-station");
    expect(ids(viewer({ viewerRole: "relay", isActiveNcs: false }))).not.toContain("move-station");
    expect(ids(viewer({ stalled: true }))).not.toContain("move-station");
  });

  it("offers the stations the grid draws, in both groups, never the working station or a pending row", () => {
    expect(labels(stageOptions("movable-station", contextFrom(sinkStore()), ""))).toEqual([
      "K2ABC",
      "N3NNN",
      "N0XXX",
    ]);
  });

  it("offers the four anchors to a station with a neighbour in its group", () => {
    const store = sinkStore();
    const chosen = [{ kind: "station", entry: entryOf(store, K) }] as const;
    expect(stageOptions("move-anchor", contextFrom(store, { chosen }), "").map((option) => option.value)).toEqual([
      { kind: "anchor", anchor: "top" },
      { kind: "anchor", anchor: "bottom" },
      { kind: "anchor", anchor: "before" },
      { kind: "anchor", anchor: "after" },
    ]);
  });

  it("offers no Before… or After… to a station alone in its group: there is no neighbour to choose", () => {
    const store = sinkStore();
    const chosen = [{ kind: "station", entry: entryOf(store, X) }] as const;
    expect(stageOptions("move-anchor", contextFrom(store, { chosen }), "").map((option) => option.value)).toEqual([
      { kind: "anchor", anchor: "top" },
      { kind: "anchor", anchor: "bottom" },
    ]);
  });

  it("offers no neighbour for a station that is in neither group any more", () => {
    const store = sinkStore();
    const working = { kind: "station", entry: entryOf(store, W) } as const;
    const chosen = [working, { kind: "anchor", anchor: "before" }] as const;
    expect(labels(stageOptions("group-neighbour", contextFrom(store, { chosen }), ""))).toEqual([]);
  });

  it("offers as neighbours the chosen station's own group, less itself", () => {
    const store = sinkStore();
    const moving = (n: number) =>
      contextFrom(store, { chosen: [{ kind: "station", entry: entryOf(store, n) }, { kind: "anchor", anchor: "before" }] });
    expect(labels(stageOptions("group-neighbour", moving(K), ""))).toEqual(["N3NNN"]);
    // Alone in its group: nothing to land beside.
    expect(labels(stageOptions("group-neighbour", moving(X), ""))).toEqual([]);
  });

  it("is complete after To top or To bottom, and goes on to a neighbour after Before… or After…", () => {
    const spec = offeredActions(viewer({})).find((action) => action.id === "move-station")!;
    const store = seeded();
    const station = { kind: "station", entry: entryOf(store, W) } as const;
    expect(chainComplete(spec, [station])).toBe(false);
    expect(chainComplete(spec, [station, { kind: "anchor", anchor: "top" }])).toBe(true);
    expect(chainComplete(spec, [station, { kind: "anchor", anchor: "bottom" }])).toBe(true);
    expect(chainComplete(spec, [station, { kind: "anchor", anchor: "before" }])).toBe(false);
    expect(chainComplete(spec, [station, { kind: "anchor", anchor: "after" }])).toBe(false);
    expect(
      chainComplete(spec, [station, { kind: "anchor", anchor: "after" }, { kind: "station", entry: entryOf(store, K) }]),
    ).toBe(true);
  });

  it("hands the station and its anchor to the console's arrangement and reports nothing itself", async () => {
    const { deps, w1aw, k2abc } = harness();
    const moveStation = vi.fn();
    const top = await runAction("move-station", [{ kind: "station", entry: w1aw! }, { kind: "anchor", anchor: "bottom" }], {
      ...deps,
      moveStation,
    });
    await runAction(
      "move-station",
      [{ kind: "station", entry: k2abc! }, { kind: "anchor", anchor: "before" }, { kind: "station", entry: w1aw! }],
      { ...deps, moveStation },
    );
    expect(top).toBeNull();
    expect(moveStation.mock.calls).toEqual([
      [{ key: uuid(0x10), anchor: { kind: "bottom" } }],
      [{ key: uuid(0x11), anchor: { kind: "before", key: uuid(0x10) } }],
    ]);
  });
});

describe("Reorder by precedence's three answers", () => {
  const answer = async (before: Partial<SessionSummaryBody>, after: Partial<SessionSummaryBody>) => {
    const store = seeded({ latestSeq: 5, ...before } as Partial<SessionSummaryBody>);
    const api = fakeApi(summary({ latestSeq: 6, ...after } as Partial<SessionSummaryBody>));
    return runAction("reorder-by-precedence", [], {
      sessionId: "abc",
      store,
      api: api as unknown as ActionApi,
      onCorrectField: vi.fn(),
    });
  };

  it("says the arrangement is cleared when one was set", async () => {
    expect(
      await answer({ orderSeq: 4, arranged: true } as Partial<SessionSummaryBody>, {
        orderSeq: 6,
        arranged: false,
      } as Partial<SessionSummaryBody>),
    ).toBe(PRECEDENCE_LINES.cleared);
  });

  it("says plainly that it ordered an unarranged roster", async () => {
    expect(
      await answer({ orderSeq: 4, arranged: false } as Partial<SessionSummaryBody>, {
        orderSeq: 6,
        arranged: false,
      } as Partial<SessionSummaryBody>),
    ).toBe(PRECEDENCE_LINES.ordered);
  });

  it("says it was already in order when the server moved nothing", async () => {
    expect(
      await answer({ orderSeq: 4, arranged: false } as Partial<SessionSummaryBody>, {
        orderSeq: 4,
        arranged: false,
      } as Partial<SessionSummaryBody>),
    ).toBe(PRECEDENCE_LINES.already);
  });
});

// The socket keeps folding while the bar's request is in flight, so the response
// can arrive older than the fold; and a check-in this console sent may still be
// waiting for its echo.
describe("runAction's seed against the live fold", () => {
  const folded = (seq: number) => ({
    seq,
    kind: "checkin.added" as const,
    actorId: uuid(200),
    at: "2026-07-16T00:00:05Z",
    payload: { checkInId: uuid(0x20), callsign: "N0NEW" },
  });
  const setPrecedence = (w1aw: ReturnType<typeof harness>["w1aw"]) =>
    [
      { kind: "station" as const, entry: w1aw },
      { kind: "precedence" as const, precedence: "priority" as const },
    ];

  it("leaves a check-in folded after the response was built on the roster", async () => {
    const { deps, w1aw, store } = harness();
    // In socket order: the edit's own echo (the response's seq), then a later check-in.
    store.getState().applyEvent({
      seq: 9,
      kind: "checkin.updated",
      actorId: uuid(200),
      at: "2026-07-16T00:00:04Z",
      payload: { checkInId: uuid(0x10), callsign: "W1AW", staying: "in-and-out", precedence: "priority" },
    });
    store.getState().applyEvent(folded(10));

    await runAction("set-precedence", setPrecedence(w1aw), deps);

    expect(store.getState().session.lastSeq).toBe(10);
    expect(store.getState().session.roster.map((entry) => entry.checkInId)).toContain(uuid(0x20));
    expect(store.getState().session.roster[0]?.precedence).toBe("priority");
  });

  it("keeps this console's pending check-in through a newer response", async () => {
    const { deps, w1aw, store } = harness();
    store.getState().addPending("pending-1", "N0NEW");

    await runAction("set-precedence", setPrecedence(w1aw), deps);

    expect(store.getState().session.lastSeq).toBe(9);
    expect(store.getState().session.roster[0]?.precedence).toBe("priority");
    expect(
      selectRoster(store.getState())
        .filter((row) => row.optimistic)
        .map((row) => row.key),
    ).toEqual(["pending-1"]);
  });
});

// A late callbook fill bumps a row's version, so the first commit after an add
// can meet a stale version once. One guarded retry with the folded version; the
// guard is the field being set, which another operator may have moved.
describe("runAction: a stale version is retried once (Set precedence…, Add traffic…)", () => {
  const stale = () => new ProblemError({ type: "/errors/stale-version", status: 409 });

  const commits = [
    {
      id: "set-precedence" as const,
      value: { kind: "precedence" as const, precedence: "priority" as const },
      body: { precedence: "priority" },
      moved: { precedence: "emergency" },
    },
    {
      id: "add-traffic" as const,
      value: { kind: "count" as const, count: 2 },
      body: { traffic: 2 },
      moved: { traffic: 5 },
    },
  ];

  /** The owner summary a refetch returns: newer, with the row's fill landed. */
  function refetched(rowExtra: Record<string, unknown> = {}, rows?: ReturnType<typeof row>[]): SessionSummaryBody {
    return summary({
      latestSeq: 20,
      roster: rows ?? [row(0x10, "W1AW", { version: 4, name: "Hiram", ...rowExtra }), row(0x11, "K2ABC")],
    });
  }

  function retryHarness(getSession: ReturnType<typeof vi.fn>) {
    const store = seeded();
    const api = { ...fakeApi(summary({ latestSeq: 21 })), getSession };
    const deps = { sessionId: "abc", store, api: api as unknown as ActionApi, onCorrectField: vi.fn() };
    const [w1aw] = selectRoster(store.getState());
    return { store, api, deps, w1aw: w1aw! };
  }

  describe.each(commits)("$id", ({ id, value, body, moved }) => {
    it("retries once with the folded version, the same change, and reports success", async () => {
      const h = retryHarness(vi.fn().mockResolvedValue(refetched()));
      h.api.updateCheckIn.mockRejectedValueOnce(stale());

      await expect(runAction(id, [{ kind: "station", entry: h.w1aw }, value], h.deps)).resolves.not.toBeNull();

      expect(h.api.getSession).toHaveBeenCalledWith("abc");
      expect(h.api.updateCheckIn).toHaveBeenCalledTimes(2);
      expect(h.api.updateCheckIn.mock.calls[0]?.[2]).toEqual({ callsign: "W1AW", ...body, expectedVersion: 3 });
      expect(h.api.updateCheckIn.mock.calls[1]?.[2]).toEqual({ callsign: "W1AW", ...body, expectedVersion: 4 });
      expect(h.store.getState().session.lastSeq).toBe(21);
    });

    it("applies nothing on a second 409 and never sends a third", async () => {
      // A second refetch would show a newer version: only a one-retry rule stops here.
      const h = retryHarness(vi.fn().mockResolvedValueOnce(refetched()).mockResolvedValue(refetched({ version: 5 })));
      const second = stale();
      h.api.updateCheckIn.mockRejectedValueOnce(stale()).mockRejectedValueOnce(second);

      await expect(runAction(id, [{ kind: "station", entry: h.w1aw }, value], h.deps)).rejects.toBe(second);
      expect(h.api.updateCheckIn).toHaveBeenCalledTimes(2);
    });

    it("reads the version from the fold, not from a refetch the fold has passed", async () => {
      // The store is at seq 30; the refetched summary (seq 20) is refused by the guarded seed.
      const h = retryHarness(vi.fn().mockResolvedValue(refetched()));
      h.store.getState().seedFromSnapshot(summary({ latestSeq: 30 }));
      const refused = stale();
      h.api.updateCheckIn.mockRejectedValueOnce(refused);

      await expect(runAction(id, [{ kind: "station", entry: h.w1aw }, value], h.deps)).rejects.toBe(refused);
      expect(h.api.updateCheckIn).toHaveBeenCalledTimes(1);
    });

    it("retries with the fold's version when the socket outran the refetch", async () => {
      const h = retryHarness(vi.fn().mockResolvedValue(refetched({ version: 3 })));
      h.store.getState().seedFromSnapshot(
        summary({ latestSeq: 30, roster: [row(0x10, "W1AW", { version: 6, name: "Hiram" }), row(0x11, "K2ABC")] }),
      );
      h.api.updateCheckIn.mockRejectedValueOnce(stale());

      await expect(runAction(id, [{ kind: "station", entry: h.w1aw }, value], h.deps)).resolves.not.toBeNull();
      expect(h.api.updateCheckIn.mock.calls[1]?.[2]).toEqual({ callsign: "W1AW", ...body, expectedVersion: 6 });
    });

    it("does not retry on a signed-out refetch, though the fold already holds a newer version", async () => {
      const h = retryHarness(vi.fn().mockResolvedValue(null));
      h.store.getState().seedFromSnapshot(
        summary({ latestSeq: 30, roster: [row(0x10, "W1AW", { version: 6, name: "Hiram" }), row(0x11, "K2ABC")] }),
      );
      const refused = stale();
      h.api.updateCheckIn.mockRejectedValueOnce(refused);

      await expect(runAction(id, [{ kind: "station", entry: h.w1aw }, value], h.deps)).rejects.toBe(refused);
      expect(h.api.updateCheckIn).toHaveBeenCalledTimes(1);
    });

    it("folds the committed row's version, not another row's", async () => {
      const h = retryHarness(
        vi.fn().mockResolvedValue(
          refetched({}, [row(0x10, "W1AW", { version: 9 }), row(0x11, "K2ABC", { version: 4, name: "Kay" })]),
        ),
      );
      const [, k2abc] = selectRoster(h.store.getState());
      h.api.updateCheckIn.mockRejectedValueOnce(stale());

      await expect(runAction(id, [{ kind: "station", entry: k2abc! }, value], h.deps)).resolves.not.toBeNull();
      expect(h.api.updateCheckIn.mock.calls[1]?.[2]).toEqual({ callsign: "K2ABC", ...body, expectedVersion: 4 });
    });

    it("retries when only another field moved", async () => {
      const other = id === "set-precedence" ? { traffic: 5 } : { precedence: "emergency" };
      const h = retryHarness(vi.fn().mockResolvedValue(refetched(other)));
      h.api.updateCheckIn.mockRejectedValueOnce(stale());

      await expect(runAction(id, [{ kind: "station", entry: h.w1aw }, value], h.deps)).resolves.not.toBeNull();
      expect(h.api.updateCheckIn).toHaveBeenCalledTimes(2);
    });

    it("does not retry when the field moved under the operator", async () => {
      const h = retryHarness(vi.fn().mockResolvedValue(refetched(moved)));
      const refused = stale();
      h.api.updateCheckIn.mockRejectedValueOnce(refused);

      await expect(runAction(id, [{ kind: "station", entry: h.w1aw }, value], h.deps)).rejects.toBe(refused);
      expect(h.api.updateCheckIn).toHaveBeenCalledTimes(1);
    });

    it("does not retry over a callsign corrected under the operator, and keeps the correction", async () => {
      // The update carries the callsign captured at commit: a retry would write the old one back.
      const h = retryHarness(vi.fn().mockResolvedValue(refetched({ callsign: "W1AX" })));
      const refused = stale();
      h.api.updateCheckIn.mockRejectedValueOnce(refused);

      await expect(runAction(id, [{ kind: "station", entry: h.w1aw }, value], h.deps)).rejects.toBe(refused);

      expect(h.api.updateCheckIn).toHaveBeenCalledTimes(1);
      // The refetch folded (seq 20); nothing of the commit did (its answer would be seq 21).
      expect(h.store.getState().session.lastSeq).toBe(20);
      expect(selectRoster(h.store.getState())[0]?.callsign).toBe("W1AX");
    });

    it("rejects with the stale refusal, not the fold's error, when the refetch cannot be folded", async () => {
      const h = retryHarness(vi.fn().mockResolvedValue(refetched()));
      // The socket already folded a newer version: only the failed fold can stop the retry.
      h.store.getState().seedFromSnapshot(
        summary({ latestSeq: 30, roster: [row(0x10, "W1AW", { version: 6, name: "Hiram" }), row(0x11, "K2ABC")] }),
      );
      const unfoldable = new Error("unfoldable summary");
      h.store.setState({
        seedFromSnapshot: () => {
          throw unfoldable;
        },
      });
      const refused = stale();
      h.api.updateCheckIn.mockRejectedValueOnce(refused);
      const logged = vi.spyOn(console, "error").mockImplementation(() => {});

      const rejection: unknown = await runAction(id, [{ kind: "station", entry: h.w1aw }, value], h.deps).then(
        () => null,
        (error: unknown) => error,
      );
      // Read before the restore, which clears the recorded calls.
      const loggedTheFold = logged.mock.calls.some((args) => args.includes(unfoldable));
      logged.mockRestore();

      // The fold's error is not dropped: it goes to the log.
      expect(loggedTheFold).toBe(true);

      expect(rejection).toBeInstanceOf(ProblemError);
      expect((rejection as ProblemError).problem.type).toBe("/errors/stale-version");
      expect(rejection).toBe(refused);
      expect(h.api.getSession).toHaveBeenCalledTimes(1);
      expect(h.api.updateCheckIn).toHaveBeenCalledTimes(1);
    });

    it.each([
      ["the row is gone", () => vi.fn().mockResolvedValue(refetched({}, [row(0x11, "K2ABC")])), stale],
      ["the refetch fails", () => vi.fn().mockRejectedValue(new TypeError("offline")), stale],
      ["the refetch is signed out", () => vi.fn().mockResolvedValue(null), stale],
      ["the folded version is not newer", () => vi.fn().mockResolvedValue(refetched({ version: 3 })), stale],
      [
        "the refusal is a held lock",
        () => vi.fn().mockResolvedValue(refetched()),
        () => new ProblemError({ type: "/errors/lock-held", status: 409 }),
      ],
      [
        "the request timed out",
        () => vi.fn().mockResolvedValue(refetched()),
        () => new ProblemError({ type: "/errors/request-timeout", status: 0 }),
      ],
    ])("does not retry when %s", async (_, getSession, refusal) => {
      const h = retryHarness(getSession());
      const refused = refusal();
      h.api.updateCheckIn.mockRejectedValueOnce(refused);

      await expect(runAction(id, [{ kind: "station", entry: h.w1aw }, value], h.deps)).rejects.toBe(refused);
      expect(h.api.updateCheckIn).toHaveBeenCalledTimes(1);
    });
  });
});

describe("goToMissLine", () => {
  it("names the station that left, so two misses read differently", () => {
    expect(goToMissLine("N1CCK")).toContain("N1CCK");
    expect(goToMissLine("N1CCK")).not.toBe(goToMissLine("W1AW"));
  });
});
