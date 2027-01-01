// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { messageForProblemType } from "../../errors/problemMessages";
import { CheckInDetailModal, LOGGED_BY_LABEL } from "./CheckInDetailModal";
import type { CheckInDetailModalDeps } from "./CheckInDetailModal";
import { ProblemError } from "../auth/authApi";
import { createSessionStore } from "./sessionStore";
import type { DisplayRosterEntry } from "./sessionStore";
import type { RosterEntryBody, SessionSummaryBody, WireEvent } from "./sessionWire";
import { expectNoAxeViolations } from "../../test/axe";

// A session carries its ways IN, not one frequency. The fixtures
// below reach the net on one HF connection unless a test says otherwise.
function hfWay(plannedFrequencyHz = 14_230_000) {
  return {
    id: "00000000-0000-0000-0000-000000001604",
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


/**
 * Detail-modal tests. Behavior-first: they
 * assert the lock acquire/heartbeat/release calls, the `updateCheckIn`/
 * `removeCheckIn` payloads (incl. `expectedVersion`), the store re-seed, the Esc/
 * Cancel close, the focus trap, and the 409 problem mapping — never copy beyond
 * the holder callsign an operator must read.
 */

const uuid = (n: number): string =>
  `00000000-0000-0000-0000-${n.toString(16).padStart(12, "0")}`;

function entry(overrides: Partial<DisplayRosterEntry> = {}): DisplayRosterEntry {
  return {
    key: uuid(42),
    callsign: "W1AW",
    optimistic: false,
    addedAt: "2026-07-16T00:00:00Z",
    addedBy: uuid(200),
    source: "staff",
    signalReport: null,
    staying: "in-and-out",
    name: null,
    location: null,
    grid: null,
    precedence: "routine",
    traffic: null,
    notes: null,
    publicNote: null,
    via: null,
    viaLabel: null,
    relayedBy: null,
    working: false,
    outcome: null,
    version: 3,
    corrections: [],
    lockedBy: null,
    ...overrides,
  };
}

/** A store seeded with the session's frozen connection set — what the way-in
 * editor resolves its options against. */
function seededStore() {
  const store = createSessionStore();
  store.getState().seedFromSnapshot(summary());
  return store;
}

function summary(): SessionSummaryBody {
  return {
    id: uuid(1),
    definitionId: uuid(7),
    definitionVersion: 3,
    lifecycle: "live",
    connections: [hfWay(14_250_000)],
    startedAt: "t",
    closedAt: null,
    durationSeconds: null,
    latestSeq: 4,
    participantCount: 1,
    workingCheckInId: null,
    netNote: null,
    controlState: "active",
    roster: [],
    definition: {
      title: "Sunday Traffic Net",
      connections: [hfWay()],
      netCategory: "traffic",
      netType: "open",
    },
  };
}

function makeDeps(overrides: Partial<CheckInDetailModalDeps> = {}): Required<CheckInDetailModalDeps> {
  return {
    acquireLock: vi.fn().mockResolvedValue({ holderCallsign: "W1AW", expiresAt: "t" }),
    releaseLock: vi.fn().mockResolvedValue(undefined),
    updateCheckIn: vi.fn().mockResolvedValue(summary()),
    removeCheckIn: vi.fn().mockResolvedValue(summary()),
    getSession: vi.fn().mockResolvedValue(summary()),
    // A no-op heartbeat scheduler by default; tests that exercise it override.
    scheduleHeartbeat: vi.fn().mockReturnValue(() => {}),
    ...overrides,
  };
}

/** The owner-wire row for `entry()`'s check-in, as a snapshot carries it. */
function rosterRow(overrides: Record<string, unknown> = {}): RosterEntryBody {
  return {
    checkInId: uuid(42),
    callsign: "W1AW",
    addedAt: "2026-07-16T00:00:00Z",
    addedBy: uuid(200),
    source: "staff",
    staying: "in-and-out",
    precedence: "routine",
    worked: false,
    outcome: "none",
    attempts: 0,
    outcomeHistory: [],
    version: 3,
    corrections: [],
    ...overrides,
  } as RosterEntryBody;
}

/** A store holding the modal's own row (and any others) at version 3. */
function storeWith(rows: readonly RosterEntryBody[]) {
  const store = createSessionStore();
  store.getState().seedFromSnapshot({ ...summary(), roster: rows });
  return store;
}

/** A server-minted enrichment delta for `checkInId`, folded live. */
function enrichedEvent(seq: number, checkInId: string, fills: Record<string, string>): WireEvent {
  return { seq, kind: "checkin.enriched", at: "2026-07-16T00:01:00Z", payload: { checkInId, ...fills } };
}

/** The options object the first `updateCheckIn` call was handed. */
function sentOptions(deps: CheckInDetailModalDeps): Record<string, unknown> {
  return vi.mocked(deps.updateCheckIn as NonNullable<typeof deps.updateCheckIn>).mock
    .calls[0][2] as unknown as Record<string, unknown>;
}

const setModalWidth = (width: number): void => {
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: width,
  });
};

afterEach(() => {
  setModalWidth(1024);
});

describe("CheckInDetailModal", () => {
  it("bounds its segmented toggles in the control border that clears 3:1, not the hairline", () => {
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={() => {}} deps={makeDeps()} />,
    );
    for (const name of [/staying/i, /precedence/i]) {
      const group = screen.getByRole("radiogroup", { name });
      const segments = within(group).getAllByRole("radio")[0].parentElement;
      expect(segments?.getAttribute("style")).toMatch(/border[^;]*var\(--control-border\)/);
    }
  });

  it("opens at the callsign by default and at a named field when asked", () => {
    const { unmount } = render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={() => {}} deps={makeDeps()} />,
    );
    expect(document.activeElement).toBe(screen.getByLabelText(/callsign/i));
    unmount();

    for (const [field, label] of [
      ["grid", /^grid$/i],
      ["relayed-by", /relayed by/i],
      ["traffic", /traffic count/i],
      ["public-note", /public note/i],
    ] as const) {
      const view = render(
        <CheckInDetailModal
          sessionId={uuid(1)}
          entry={entry()}
          store={createSessionStore()}
          onClose={() => {}}
          deps={makeDeps()}
          initialField={field}
        />,
      );
      expect(document.activeElement).toBe(screen.getByLabelText(label));
      view.unmount();
    }
  });

  it("finds the requested field inside its own dialog, not elsewhere on the page", () => {
    render(
      <div>
        <input aria-label="Decoy" data-field="grid" />
        <CheckInDetailModal
          sessionId={uuid(1)}
          entry={entry()}
          store={createSessionStore()}
          onClose={() => {}}
          deps={makeDeps()}
          initialField="grid"
        />
      </div>,
    );
    expect(document.activeElement).toBe(within(screen.getByRole("dialog")).getByLabelText(/^grid$/i));
  });

  it("acquires the soft-lock when it opens", async () => {
    const deps = makeDeps();
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={() => {}} deps={deps} />,
    );
    await waitFor(() => expect(deps.acquireLock).toHaveBeenCalledWith(uuid(1), uuid(42)));
  });

  it("Save commits the full field set with expectedVersion, re-seeds the store, and closes", async () => {
    const deps = makeDeps();
    const store = createSessionStore();
    const onClose = vi.fn();
    const seed = vi.spyOn(store.getState(), "seedFromSnapshot");
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={store} onClose={onClose} deps={deps} />,
    );

    await userEvent.clear(screen.getByLabelText(/callsign/i));
    await userEvent.type(screen.getByLabelText(/callsign/i), "W1AX");
    await userEvent.type(screen.getByLabelText(/name/i), "Maria");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(deps.updateCheckIn).toHaveBeenCalledWith(uuid(1), uuid(42), {
        callsign: "W1AX",
        name: "Maria",
        location: "",
        grid: "",
        // An emptied report/traffic is sent as an explicit `null`,
        // never dropped. The server now reads an ABSENT key as "keep what is
        // stored", so omitting these would turn a deliberate clear into a no-op.
        signalReport: null,
        staying: "in-and-out",
        precedence: "routine",
        traffic: null,
        notes: "",
        // The SPLIT field. Both notes ride the same save, with the
        // same PUT-replace empty-string-clears contract.
        publicNote: "",
        expectedVersion: 3,
      }),
    );
    expect(seed).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("Save carries the selected precedence and typed traffic count", async () => {
    const deps = makeDeps();
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={() => {}} deps={deps} />,
    );

    await userEvent.click(screen.getByRole("radio", { name: "Emergency" }));
    await userEvent.type(screen.getByLabelText(/traffic count/i), "3");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(deps.updateCheckIn).toHaveBeenCalledWith(
        uuid(1),
        uuid(42),
        expect.objectContaining({ precedence: "emergency", traffic: 3 }),
      ),
    );
  });

  it("emptying a previously-set report and traffic clears them rather than leaving them alone", async () => {
    // The regression contract from the client side: after the server started
    // reading an absent key as "keep", the modal is the only thing that can
    // distinguish "the operator wiped this box" from "this UI never asked about
    // this field". A deliberate clear must reach the wire as an explicit null.
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ signalReport: "599", traffic: 3 })}
        store={createSessionStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );

    await userEvent.clear(screen.getByLabelText(/signal report/i));
    await userEvent.clear(screen.getByLabelText(/traffic count/i));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(deps.updateCheckIn).toHaveBeenCalledWith(
        uuid(1),
        uuid(42),
        expect.objectContaining({ signalReport: null, traffic: null }),
      ),
    );
  });

  it("seeds the STAFF note textarea and carries the edited note into updateCheckIn", async () => {
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ notes: "prior note" })}
        store={createSessionStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );
    // The box an operator already knows is now labelled as the
    // PRIVATE one — everything they wrote before this story is still in it, and
    // the label is how they learn that without reading a changelog.
    const notesField = screen.getByLabelText(/staff note/i) as HTMLTextAreaElement;
    expect(notesField.value).toBe("prior note");
    await userEvent.clear(notesField);
    await userEvent.type(notesField, "handling traffic");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(deps.updateCheckIn).toHaveBeenCalledWith(
        uuid(1),
        uuid(42),
        expect.objectContaining({ notes: "handling traffic" }),
      ),
    );
  });

  it("seeds the PUBLIC note in its own field and carries it into updateCheckIn", async () => {
    // Two fields, two audiences, one save path. Editing the public one
    // must not disturb the staff one — that independence is the whole point of
    // splitting the field rather than widening its visibility.
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ notes: "prior staff note", publicNote: "prior public note" })}
        store={createSessionStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );
    const publicField = screen.getByLabelText(/public note/i) as HTMLTextAreaElement;
    expect(publicField.value).toBe("prior public note");
    await userEvent.clear(publicField);
    await userEvent.type(publicField, "relaying for W1BBB");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(deps.updateCheckIn).toHaveBeenCalledWith(
        uuid(1),
        uuid(42),
        expect.objectContaining({
          publicNote: "relaying for W1BBB",
          notes: "prior staff note",
        }),
      ),
    );
  });

  it("seeds the precedence selector from the entry", async () => {
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ precedence: "priority", traffic: 5 })}
        store={createSessionStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );
    expect(screen.getByRole("radio", { name: "Priority" }).getAttribute("aria-checked")).toBe(
      "true",
    );
    expect((screen.getByLabelText(/traffic count/i) as HTMLInputElement).value).toBe("5");
  });

  it("Esc cancels without a write and releases the lock", async () => {
    const deps = makeDeps();
    const onClose = vi.fn();
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={onClose} deps={deps} />,
    );
    await waitFor(() => expect(deps.acquireLock).toHaveBeenCalled());

    await userEvent.keyboard("{Escape}");

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(deps.updateCheckIn).not.toHaveBeenCalled();
    // The mount cleanup releases the lease best-effort.
    await waitFor(() => expect(deps.releaseLock).toHaveBeenCalledWith(uuid(1), uuid(42)));
  });

  it("Cancel closes without a write", async () => {
    const deps = makeDeps();
    const onClose = vi.fn();
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={onClose} deps={deps} />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(deps.updateCheckIn).not.toHaveBeenCalled();
  });

  it("Remove tombstones the entry with expectedVersion, re-seeds, and closes", async () => {
    const deps = makeDeps();
    const store = createSessionStore();
    const onClose = vi.fn();
    const seed = vi.spyOn(store.getState(), "seedFromSnapshot");
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={store} onClose={onClose} deps={deps} />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(deps.removeCheckIn).toHaveBeenCalledWith(uuid(1), uuid(42), 3));
    expect(seed).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("surfaces the stale-version 409 as a mapped message and does NOT close", async () => {
    const deps = makeDeps({
      updateCheckIn: vi
        .fn()
        .mockRejectedValue(new ProblemError({ type: "/errors/stale-version", status: 409 })),
    });
    const onClose = vi.fn();
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={onClose} deps={deps} />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());
    expect(onClose).not.toHaveBeenCalled();
  });

  it("shows the holder's callsign and disables Save/Remove when the lock is held on open", async () => {
    const deps = makeDeps({
      acquireLock: vi
        .fn()
        .mockRejectedValue(new ProblemError({ type: "/errors/lock-held", status: 409, detail: "W2BCD" })),
    });
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={() => {}} deps={deps} />,
    );
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent("W2BCD is editing this entry."),
    );
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Remove" })).toBeDisabled();
    // Cancel must stay available so the operator can back out.
    expect(screen.getByRole("button", { name: "Cancel" })).not.toBeDisabled();
  });

  it("surfaces a heartbeat renewal's lock-held 409 (lease lost mid-edit) and disables Save/Remove", async () => {
    const heartbeats: Array<() => void> = [];
    const deps = makeDeps({
      scheduleHeartbeat: vi.fn().mockImplementation((fn: () => void) => {
        heartbeats.push(fn);
        return () => {};
      }),
    });
    // The first acquireLock (on open) succeeds; the second (the heartbeat
    // renewal) loses the lease to another operator.
    deps.acquireLock = vi
      .fn()
      .mockResolvedValueOnce({ holderCallsign: "W1AW", expiresAt: "t" })
      .mockRejectedValueOnce(
        new ProblemError({ type: "/errors/lock-held", status: 409, detail: "W2BCD" }),
      );
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={() => {}} deps={deps} />,
    );
    await waitFor(() => expect(deps.acquireLock).toHaveBeenCalledTimes(1));
    expect(screen.getByRole("button", { name: "Save" })).not.toBeDisabled();

    heartbeats[0]?.();

    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent("W2BCD is editing this entry."),
    );
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Remove" })).toBeDisabled();
  });

  describe("a renewal that succeeds after a lock problem", () => {
    /** The modal's own alerts, not the channel-4 region a console may mount inside it. */
    const ownAlerts = (): HTMLElement[] =>
      screen.queryAllByRole("alert").filter((el) => !el.hasAttribute("data-channel"));

    function heartbeatRig(acquire: ReturnType<typeof vi.fn>, extra: Partial<CheckInDetailModalDeps> = {}) {
      const heartbeats: Array<() => void> = [];
      const deps = makeDeps({
        ...extra,
        acquireLock: acquire as unknown as CheckInDetailModalDeps["acquireLock"],
        scheduleHeartbeat: vi.fn().mockImplementation((fn: () => void) => {
          heartbeats.push(fn);
          return () => {};
        }),
      });
      render(
        <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={() => {}} deps={deps} />,
      );
      const beat = async (calls: number): Promise<void> => {
        heartbeats[0]?.();
        await waitFor(() => expect(acquire).toHaveBeenCalledTimes(calls));
      };
      return { deps, beat };
    }

    it("clears a timed-out renewal's alert once the next renewal succeeds", async () => {
      const acquire = vi
        .fn()
        .mockResolvedValueOnce({ holderCallsign: "W1AW", expiresAt: "t" })
        .mockRejectedValueOnce(new ProblemError({ type: "/errors/request-timeout", status: 0 }))
        .mockResolvedValue({ holderCallsign: "W1AW", expiresAt: "t" });
      const { beat } = heartbeatRig(acquire);
      await waitFor(() => expect(acquire).toHaveBeenCalledTimes(1));
      await beat(2);
      await waitFor(() => expect(ownAlerts()).toHaveLength(1));

      await beat(3);

      await waitFor(() => expect(ownAlerts()).toHaveLength(0));
      expect(screen.getByRole("button", { name: "Save" })).not.toBeDisabled();
    });

    it("lifts a renewal's lock-held hold once a later renewal wins the lease back", async () => {
      const acquire = vi
        .fn()
        .mockResolvedValueOnce({ holderCallsign: "W1AW", expiresAt: "t" })
        .mockRejectedValueOnce(new ProblemError({ type: "/errors/lock-held", status: 409, detail: "W2BCD" }))
        .mockResolvedValue({ holderCallsign: "W1AW", expiresAt: "t" });
      const { beat } = heartbeatRig(acquire);
      await waitFor(() => expect(acquire).toHaveBeenCalledTimes(1));
      await beat(2);
      await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeDisabled());

      await beat(3);

      await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).not.toBeDisabled());
      expect(screen.getByRole("button", { name: "Remove" })).not.toBeDisabled();
      expect(ownAlerts()).toHaveLength(0);
    });

    it("lifts the opening acquire's lock-held hold once a renewal wins the lease", async () => {
      const acquire = vi
        .fn()
        .mockRejectedValueOnce(new ProblemError({ type: "/errors/lock-held", status: 409, detail: "W2BCD" }))
        .mockResolvedValue({ holderCallsign: "W1AW", expiresAt: "t" });
      const { beat } = heartbeatRig(acquire);
      await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeDisabled());

      await beat(2);

      await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).not.toBeDisabled());
      expect(ownAlerts()).toHaveLength(0);
    });

    it("keeps a save's error standing through a later successful renewal", async () => {
      const acquire = vi.fn().mockResolvedValue({ holderCallsign: "W1AW", expiresAt: "t" });
      const { beat } = heartbeatRig(acquire, {
        updateCheckIn: vi.fn().mockRejectedValue(new ProblemError({ type: "/errors/validation", status: 422 })),
      });
      await waitFor(() => expect(acquire).toHaveBeenCalledTimes(1));
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      await waitFor(() => expect(ownAlerts()).toHaveLength(1));

      await beat(2);

      expect(ownAlerts()).toHaveLength(1);
    });

    it("keeps a save's error that took a renewal's alert's place through the next successful renewal", async () => {
      const acquire = vi
        .fn()
        .mockResolvedValueOnce({ holderCallsign: "W1AW", expiresAt: "t" })
        .mockRejectedValueOnce(new ProblemError({ type: "/errors/request-timeout", status: 0 }))
        .mockResolvedValue({ holderCallsign: "W1AW", expiresAt: "t" });
      const updateCheckIn = vi.fn().mockRejectedValue(new ProblemError({ type: "/errors/validation", status: 422 }));
      const { beat } = heartbeatRig(acquire, { updateCheckIn });
      await waitFor(() => expect(acquire).toHaveBeenCalledTimes(1));
      await beat(2);
      await waitFor(() => expect(ownAlerts()).toHaveLength(1));
      fireEvent.click(screen.getByRole("button", { name: "Save" }));
      await waitFor(() => expect(ownAlerts()[0]?.textContent).toContain(messageForProblemType("/errors/validation")));

      await beat(3);

      expect(ownAlerts()).toHaveLength(1);
    });

    it("keeps a remove's error standing through a later successful renewal", async () => {
      const acquire = vi.fn().mockResolvedValue({ holderCallsign: "W1AW", expiresAt: "t" });
      const { beat } = heartbeatRig(acquire, {
        removeCheckIn: vi.fn().mockRejectedValue(new ProblemError({ type: "/errors/forbidden", status: 403 })),
      });
      await waitFor(() => expect(acquire).toHaveBeenCalledTimes(1));
      fireEvent.click(screen.getByRole("button", { name: "Remove" }));
      await waitFor(() => expect(ownAlerts()).toHaveLength(1));

      await beat(2);

      expect(ownAlerts()).toHaveLength(1);
    });
  });

  it("collapses the field grid to a single column at/below 560px", () => {
    setModalWidth(560);
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={() => {}} deps={makeDeps()} />,
    );
    const body = screen.getByTestId("checkin-modal-body");
    expect(body).toHaveAttribute("data-columns", "one");
    expect(body).toHaveStyle({ gridTemplateColumns: "1fr" });
  });

  it("lays the field grid out in two columns above 560px", () => {
    setModalWidth(900);
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={() => {}} deps={makeDeps()} />,
    );
    const body = screen.getByTestId("checkin-modal-body");
    expect(body).toHaveAttribute("data-columns", "two");
    expect(body).toHaveStyle({ gridTemplateColumns: "repeat(2, 1fr)" });
  });

  it("renews the lease on the heartbeat while open", async () => {
    const heartbeats: Array<() => void> = [];
    const deps = makeDeps({
      scheduleHeartbeat: vi.fn().mockImplementation((fn: () => void) => {
        heartbeats.push(fn);
        return () => {};
      }),
    });
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={() => {}} deps={deps} />,
    );
    await waitFor(() => expect(deps.acquireLock).toHaveBeenCalledTimes(1));
    // Firing the heartbeat re-acquires (renews) the lease.
    heartbeats[0]?.();
    await waitFor(() => expect(deps.acquireLock).toHaveBeenCalledTimes(2));
  });

  it("is a labelled modal dialog with the fields for editing", () => {
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ signalReport: "599", name: "Maria" })}
        store={createSessionStore()}
        onClose={() => {}}
        deps={makeDeps()}
      />,
    );
    const dialog = screen.getByRole("dialog");
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(screen.getByLabelText(/callsign/i)).toHaveValue("W1AW");
    expect(screen.getByLabelText(/name/i)).toHaveValue("Maria");
  });

  it("seeds the grid input from the entry and sends the typed grid on Save", async () => {
    // A full round trip through the modal's own state. Asserted on
    // the `updateCheckIn` CALL ARGUMENT, never on rendered copy.
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ grid: "FN31" })}
        store={createSessionStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );
    const input = screen.getByLabelText(/^grid$/i);
    expect(input).toHaveValue("FN31");

    await userEvent.clear(input);
    await userEvent.type(input, "FN42");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(deps.updateCheckIn).toHaveBeenCalledWith(
        uuid(1),
        uuid(42),
        expect.objectContaining({ grid: "FN42" }),
      ),
    );
  });

  it("clears the grid by sending an empty string, not undefined (PUT-replace)", async () => {
    // The server treats an omitted key as "clear" too, but sending "" is the
    // deliberate house convention shared with name/location/notes — and it is
    // exactly why `parse_edit_grid` needs its blank-after-trim arm.
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ grid: "FN31" })}
        store={createSessionStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );
    await userEvent.clear(screen.getByLabelText(/^grid$/i));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(deps.updateCheckIn).toHaveBeenCalledWith(
        uuid(1),
        uuid(42),
        expect.objectContaining({ grid: "" }),
      ),
    );
  });

  it("has no WCAG 2.1 AA violations", async () => {
    const { container } = render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={() => {}} deps={makeDeps()} />,
    );
    await expectNoAxeViolations(container);
  });

  it("prefers the server's problem detail over the slug-map fallback", async () => {
    // One of forty-two surfaces. `/errors/lock-held` is the one
    // slug this modal must NOT order that way — see the holder-callsign test
    // above, which is the regression guard for the composition's relocation.
    const detail = "the field-naming answer the server sent";
    const deps = makeDeps({
      updateCheckIn: vi
        .fn()
        .mockRejectedValue(
          new ProblemError({ type: "/errors/stale-version", status: 409, detail }),
        ),
    });
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry()}
        store={createSessionStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );

    await userEvent.click(screen.getByRole("button", { name: "Save" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(detail);
    expect(alert).not.toHaveTextContent(
      messageForProblemType("/errors/stale-version"),
    );
  });


  it("renders the way in as a LABEL, never as the id it is keyed by", async () => {
    // This used to pin "always omitted", because the modal had no editor and
    // sending `via: null` on every unrelated save would clear a recorded way in
    // — the field-wipe defect, one field over. That hazard is REAL and has not
    // gone away; it is now guarded by the tri-state below, whose untouched arm
    // makes the same assertion. What survives here is the other half: the label
    // reaches the operator and the UUID does not.
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({
          via: { kind: "connection", connectionId: hfWay().id },
          viaLabel: "HF — 14.230 MHz",
        })}
        store={seededStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );

    // 14.250, not the 14.230 the ROW carries: the editor resolves against the
    // session's connection set as it stands now, so a mid-net QSY re-labels
    // what the operator is looking at rather than showing a frozen string.
    expect(screen.getByText("HF — 14.250 MHz")).toBeTruthy();
    expect(document.body.textContent).not.toContain(hfWay().id);
  });
});

describe("CheckInDetailModal — a row that changes under the open form", () => {
  it("Save sends the version the form was seeded from, not the live prop, and a refusal re-bases", async () => {
    // The prop moves on every fold; the base moves only when the form
    // re-bases. A save pinned to the prop would pass the server's check and
    // wipe a fill the operator never saw; pinned to the seed, it is refused
    // and the refusal brings the fill in.
    const refreshed: SessionSummaryBody = {
      ...summary(),
      latestSeq: 6,
      roster: [rosterRow({ version: 5, location: "Scottsdale, AZ" })],
    };
    const deps = makeDeps({
      updateCheckIn: vi
        .fn()
        .mockRejectedValueOnce(new ProblemError({ type: "/errors/stale-version", status: 409 }))
        .mockResolvedValue(summary()),
      getSession: vi.fn().mockResolvedValue(refreshed),
    });
    const store = storeWith([rosterRow()]);
    const view = render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry({ version: 3 })} store={store} onClose={() => {}} deps={deps} />,
    );
    view.rerender(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ version: 5, location: "Scottsdale, AZ" })}
        store={store}
        onClose={() => {}}
        deps={deps}
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalledTimes(1));
    expect(sentOptions(deps).expectedVersion).toBe(3);
    expect(sentOptions(deps).location).toBe("");

    await waitFor(() => expect(screen.getByLabelText(/^location$/i)).toHaveValue("Scottsdale, AZ"));
    expect(screen.getByRole("alert")).toBeInTheDocument();
    expect(deps.updateCheckIn).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalledTimes(2));
    const again = vi.mocked(deps.updateCheckIn).mock.calls[1][2] as unknown as Record<string, unknown>;
    expect(again.expectedVersion).toBe(5);
    expect(again.location).toBe("Scottsdale, AZ");
  });

  it("re-seeds the untouched fields and moves the base when its own row changes, keeping typed text, with no alert", async () => {
    const deps = makeDeps();
    const store = storeWith([rosterRow()]);
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={store} onClose={() => {}} deps={deps} />,
    );
    await userEvent.type(screen.getByLabelText(/^name$/i), "Maria");

    act(() => {
      store.getState().applyEvent(enrichedEvent(5, uuid(42), { location: "Scottsdale, AZ", grid: "DM32af" }));
    });

    expect(screen.getByLabelText(/^name$/i)).toHaveValue("Maria");
    expect(screen.getByLabelText(/^location$/i)).toHaveValue("Scottsdale, AZ");
    expect(screen.getByLabelText(/^grid$/i)).toHaveValue("DM32af");
    expect(screen.queryByRole("alert")).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalledTimes(1));
    const sent = sentOptions(deps);
    expect(sent.expectedVersion).toBe(4);
    expect(sent.name).toBe("Maria");
    expect(sent.location).toBe("Scottsdale, AZ");
  });

  it("alerts when a fold changes a field the operator typed into, keeping the typed text and moving the base", async () => {
    // The base moves with the fold, so the next Save would pass the server's
    // check over a value the operator never saw: the alert is what tells them.
    const deps = makeDeps();
    const store = storeWith([rosterRow()]);
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={store} onClose={() => {}} deps={deps} />,
    );
    await userEvent.type(screen.getByLabelText(/^name$/i), "Maria");

    act(() => {
      store.getState().applyEvent(enrichedEvent(5, uuid(42), { name: "Fred Lloyd", location: "Scottsdale, AZ" }));
    });

    expect(screen.getByRole("alert")).toBeInTheDocument();
    expect(screen.getByLabelText(/^name$/i)).toHaveValue("Maria");
    expect(screen.getByLabelText(/^location$/i)).toHaveValue("Scottsdale, AZ");
    expect(deps.updateCheckIn).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalledTimes(1));
    expect(sentOptions(deps).expectedVersion).toBe(4);
    expect(sentOptions(deps).name).toBe("Maria");
  });

  it("does not rewind the store to a refetched snapshot older than what the socket folded", async () => {
    const older: SessionSummaryBody = { ...summary(), latestSeq: 4, roster: [rosterRow()] };
    const deps = makeDeps({
      updateCheckIn: vi
        .fn()
        .mockRejectedValue(new ProblemError({ type: "/errors/stale-version", status: 409 })),
      getSession: vi.fn().mockResolvedValue(older),
    });
    const store = storeWith([rosterRow()]);
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={store} onClose={() => {}} deps={deps} />,
    );
    act(() => {
      store.getState().applyEvent(enrichedEvent(5, uuid(42), { location: "Scottsdale, AZ" }));
    });
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.getSession).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());

    expect(store.getState().session.lastSeq).toBe(5);
    expect(screen.getByLabelText(/^location$/i)).toHaveValue("Scottsdale, AZ");
  });

  it("claims no refresh when the refetch after a stale-version 409 fails", async () => {
    const deps = makeDeps({
      updateCheckIn: vi
        .fn()
        .mockRejectedValue(new ProblemError({ type: "/errors/stale-version", status: 409 })),
      getSession: vi.fn().mockRejectedValue(new Error("offline")),
    });
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={storeWith([rosterRow()])} onClose={() => {}} deps={deps} />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.getSession).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());
    expect(screen.getByRole("alert").textContent).toBe(
      messageForProblemType("/errors/stale-version"),
    );
  });

  it("drops the refresh note from a later, unrelated refusal", async () => {
    const refreshed: SessionSummaryBody = {
      ...summary(),
      latestSeq: 5,
      roster: [rosterRow({ version: 4 })],
    };
    const deps = makeDeps({
      updateCheckIn: vi
        .fn()
        .mockRejectedValueOnce(new ProblemError({ type: "/errors/stale-version", status: 409 }))
        .mockRejectedValue(new ProblemError({ type: "/errors/callsign-invalid", status: 400 })),
      getSession: vi.fn().mockResolvedValue(refreshed),
    });
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={storeWith([rosterRow()])} onClose={() => {}} deps={deps} />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());
    expect(screen.getByRole("alert").textContent).not.toBe(
      messageForProblemType("/errors/stale-version"),
    );

    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalledTimes(2));
    await waitFor(() =>
      expect(screen.getByRole("alert").textContent).toBe(
        messageForProblemType("/errors/callsign-invalid"),
      ),
    );
  });

  it("leaves the form and the base alone when a different row changes", async () => {
    const deps = makeDeps();
    const other = rosterRow({ checkInId: uuid(43), callsign: "K2ABC" });
    const store = storeWith([rosterRow(), other]);
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={store} onClose={() => {}} deps={deps} />,
    );
    act(() => {
      store.getState().applyEvent(enrichedEvent(5, uuid(43), { location: "Elsewhere" }));
    });
    expect(screen.getByLabelText(/^location$/i)).toHaveValue("");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalledTimes(1));
    expect(sentOptions(deps).expectedVersion).toBe(3);
  });

  it("on a stale-version 409 refetches, reseeds, re-bases, alerts, stays open and sends no second PUT", async () => {
    const refreshed: SessionSummaryBody = {
      ...summary(),
      latestSeq: 5,
      roster: [rosterRow({ version: 4, location: "Scottsdale, AZ", grid: "DM32af" })],
    };
    const deps = makeDeps({
      updateCheckIn: vi
        .fn()
        .mockRejectedValue(new ProblemError({ type: "/errors/stale-version", status: 409 })),
      getSession: vi.fn().mockResolvedValue(refreshed),
    });
    const store = storeWith([rosterRow()]);
    const seed = vi.spyOn(store.getState(), "seedFromSnapshot");
    const onClose = vi.fn();
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={store} onClose={onClose} deps={deps} />,
    );
    await userEvent.type(screen.getByLabelText(/^name$/i), "Maria");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(deps.getSession).toHaveBeenCalledWith(uuid(1)));
    await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());
    expect(seed).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText(/^location$/i)).toHaveValue("Scottsdale, AZ");
    expect(screen.getByLabelText(/^name$/i)).toHaveValue("Maria");
    expect(onClose).not.toHaveBeenCalled();
    expect(deps.updateCheckIn).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Save" })).not.toBeDisabled();

    // The operator reviews and saves again: the re-based version goes out.
    vi.mocked(deps.updateCheckIn).mockResolvedValue(summary());
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalledTimes(2));
    const again = vi.mocked(deps.updateCheckIn).mock.calls[1][2] as unknown as Record<string, unknown>;
    expect(again.expectedVersion).toBe(4);
    expect(again.location).toBe("Scottsdale, AZ");
  });

  it("keeps a typed field as typed even when the server now holds the same value, and still alerts on the 409", async () => {
    const refreshed: SessionSummaryBody = {
      ...summary(),
      latestSeq: 5,
      roster: [rosterRow({ version: 4, name: "Fred" })],
    };
    const deps = makeDeps({
      updateCheckIn: vi
        .fn()
        .mockRejectedValueOnce(new ProblemError({ type: "/errors/stale-version", status: 409 }))
        .mockResolvedValue(summary()),
      getSession: vi.fn().mockResolvedValue(refreshed),
    });
    const store = storeWith([rosterRow()]);
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={store} onClose={() => {}} deps={deps} />,
    );
    await userEvent.type(screen.getByLabelText(/^name$/i), "Fred");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());
    expect(screen.getByLabelText(/^name$/i)).toHaveValue("Fred");

    await userEvent.clear(screen.getByLabelText(/^name$/i));
    await userEvent.type(screen.getByLabelText(/^name$/i), "Frederick");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalledTimes(2));
    const again = vi.mocked(deps.updateCheckIn).mock.calls[1][2] as unknown as Record<string, unknown>;
    expect(again.name).toBe("Frederick");
    expect(again.expectedVersion).toBe(4);
  });

  it("refetches nothing on a failure that is not a stale version", async () => {
    const deps = makeDeps({
      updateCheckIn: vi
        .fn()
        .mockRejectedValue(new ProblemError({ type: "/errors/callsign-invalid", status: 400 })),
    });
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={storeWith([rosterRow()])} onClose={() => {}} deps={deps} />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());
    expect(deps.getSession).not.toHaveBeenCalled();
  });
});

describe("CheckInDetailModal — editing the way in", () => {
  /** Saves and returns the options object `updateCheckIn` was handed. */
  async function saveAndReadOptions(
    deps: CheckInDetailModalDeps,
  ): Promise<Record<string, unknown>> {
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalledTimes(1));
    return vi.mocked(deps.updateCheckIn as NonNullable<typeof deps.updateCheckIn>).mock
      .calls[0][2] as unknown as Record<string, unknown>;
  }

  it("OMITS `via` when the operator did not touch it — an unrelated save clears nothing", async () => {
    // The hazard pin was guarding, kept as the untouched arm: an
    // absent key means "keep the stored value", and sending `null` here on
    // every save would erase a way in nobody was editing.
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({
          via: { kind: "connection", connectionId: hfWay().id },
          viaLabel: "HF — 14.250 MHz",
        })}
        store={seededStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );

    // A change to a DIFFERENT field, to prove the omission is about `via` and
    // not about the save being a no-op.
    await userEvent.type(screen.getByLabelText("Name"), "Maria");

    const sent = await saveAndReadOptions(deps);
    expect(Object.hasOwn(sent, "via")).toBe(false);
    expect(sent.name).toBe("Maria");
  });

  it("sends an explicit `null` when the operator CLEARS a recorded way in", async () => {
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({
          via: { kind: "connection", connectionId: hfWay().id },
          viaLabel: "HF — 14.250 MHz",
        })}
        store={seededStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );

    await userEvent.click(screen.getByRole("radio", { name: /not recorded/i }));

    const sent = await saveAndReadOptions(deps);
    expect(Object.hasOwn(sent, "via")).toBe(true);
    expect(sent.via).toBeNull();
  });

  it("sends the new VALUE when the operator changes the way in", async () => {
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry()}
        store={seededStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );

    await userEvent.click(screen.getByRole("radio", { name: "HF — 14.250 MHz" }));

    const sent = await saveAndReadOptions(deps);
    expect(sent.via).toEqual({ kind: "connection", connectionId: hfWay().id });
  });

  it("sends free text through the ORDINARY edit path — no correction event", async () => {
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry()}
        store={seededStore()}
        onClose={() => {}}
        deps={deps}
      />,
    );

    await userEvent.click(screen.getByRole("radio", { name: /other/i }));
    await userEvent.type(screen.getByRole("textbox", { name: /way in/i }), "Bob's hotspot");

    const sent = await saveAndReadOptions(deps);
    expect(sent.via).toEqual({ kind: "unlisted", text: "Bob's hotspot" });
    expect(sent.expectedVersion).toBe(3);
  });

  it("has no WCAG 2.1 AA violations with the way-in editor mounted", async () => {
    const { container } = render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({
          via: { kind: "connection", connectionId: hfWay().id },
          viaLabel: "HF — 14.250 MHz",
        })}
        store={seededStore()}
        onClose={() => {}}
        deps={makeDeps()}
      />,
    );
    await expectNoAxeViolations(container);
  });
});

describe("CheckInDetailModal — correcting the relaying station", () => {
  it("OMITS relayedBy from the PUT when the operator never touched it", async () => {
    // The tri-state: omitted means KEEP. Sending `null` on every
    // unrelated save would erase a relaying station the operator never opened
    // the field for.
    const deps = makeDeps();
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry({ relayedBy: "W3REL" })} store={seededStore()} onClose={() => {}} deps={deps} />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalled());
    const body = vi.mocked(deps.updateCheckIn).mock.calls[0]?.[2] as unknown as Record<string, unknown>;
    expect(Object.hasOwn(body, "relayedBy")).toBe(false);
  });

  it("sends the typed callsign when the operator sets one", async () => {
    const deps = makeDeps();
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={seededStore()} onClose={() => {}} deps={deps} />,
    );
    await userEvent.type(screen.getByLabelText(/relayed by/i), "W3REL");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalled());
    const body = vi.mocked(deps.updateCheckIn).mock.calls[0]?.[2] as unknown as Record<string, unknown>;
    expect(body.relayedBy).toBe("W3REL");
  });

  it("sends an explicit null when the operator empties one that was set", async () => {
    // This is the exception-path surface where a mis-entry gets removed, so a
    // cleared field must reach the server as a CLEAR and not as an omission.
    const deps = makeDeps();
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry({ relayedBy: "W3REL" })} store={seededStore()} onClose={() => {}} deps={deps} />,
    );
    await userEvent.clear(screen.getByLabelText(/relayed by/i));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalled());
    const body = vi.mocked(deps.updateCheckIn).mock.calls[0]?.[2] as unknown as Record<string, unknown>;
    expect(body.relayedBy).toBeNull();
  });

  it("prefills the field from the entry so an untouched save cannot rewrite it", () => {
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry({ relayedBy: "W3REL" })} store={seededStore()} onClose={() => {}} deps={makeDeps()} />,
    );
    expect((screen.getByLabelText(/relayed by/i) as HTMLInputElement).value).toBe("W3REL");
  });
});

// A refused or timed-out Remove must not leave the form busy for good.
describe("CheckInDetailModal — a Remove that is refused", () => {
  it("lets go of the form, so a second Remove sends again", async () => {
    const deps = makeDeps({
      removeCheckIn: vi
        .fn()
        .mockRejectedValueOnce(new ProblemError({ type: "/errors/request-timeout", status: 0 }))
        .mockResolvedValue(summary()),
    });
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={createSessionStore()} onClose={vi.fn()} deps={deps} />,
    );

    await userEvent.click(screen.getByRole("button", { name: "Remove" }));
    await screen.findByRole("alert");
    await userEvent.click(screen.getByRole("button", { name: "Remove" }));

    await waitFor(() => expect(deps.removeCheckIn).toHaveBeenCalledTimes(2));
  });
});

describe("CheckInDetailModal — the Relay's Details sheet", () => {
  const fieldsShown = (): (string | null)[] =>
    [...screen.getByRole("dialog").querySelectorAll("[data-field]")].map((el) => el.getAttribute("data-field"));

  it("offers Staying, Way in and Relayed by alone", () => {
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ source: "self" })}
        store={seededStore()}
        viewerRole="relay"
        onClose={() => {}}
        deps={makeDeps()}
      />,
    );

    expect(new Set(fieldsShown())).toEqual(new Set(["staying", "via", "relayed-by"]));
  });

  it("offers a Relay no act but cancel and save, one fewer than a Logger has", () => {
    const acts = (): HTMLButtonElement[] =>
      [...screen.getByRole("dialog").querySelectorAll<HTMLButtonElement>("button:not([role='radio'])")];
    const logger = render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={seededStore()} viewerRole="logger" onClose={() => {}} deps={makeDeps()} />,
    );
    const loggerActs = acts().length;
    logger.unmount();
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={seededStore()} viewerRole="relay" onClose={() => {}} deps={makeDeps()} />,
    );

    expect(acts().filter((button) => button.type === "submit")).toHaveLength(1);
    expect(acts().filter((button) => button.type !== "submit")).toHaveLength(1);
    expect(acts().length).toBe(loggerActs - 1);
  });

  it("keeps every field for a Logger", () => {
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={seededStore()} viewerRole="logger" onClose={() => {}} deps={makeDeps()} />,
    );

    expect(new Set(fieldsShown())).toEqual(
      new Set([
        "callsign",
        "name",
        "location",
        "grid",
        "via",
        "relayed-by",
        "report",
        "staying",
        "precedence",
        "traffic",
        "notes",
        "public-note",
      ]),
    );
  });

  it("starts the Relay's focus inside the sheet", () => {
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={seededStore()} viewerRole="relay" onClose={() => {}} deps={makeDeps()} />,
    );

    expect(screen.getByRole("dialog").contains(document.activeElement)).toBe(true);
  });

  it("starts the Relay's focus on the sheet's first field in reading order, Way in", async () => {
    const user = userEvent.setup();
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={seededStore()} viewerRole="relay" onClose={() => {}} deps={makeDeps()} />,
    );
    const dialog = screen.getByRole("dialog");
    const first = document.activeElement;

    expect((dialog.querySelector("[data-field='via']") as HTMLElement).contains(first)).toBe(true);
    // Nothing in the sheet comes before it: Shift+Tab wraps to the sheet's last stop.
    const stops = [...dialog.querySelectorAll<HTMLElement>("input, button, textarea, select, [tabindex]")].filter(
      (el) => el.tabIndex >= 0 && !(el as HTMLButtonElement).disabled,
    );
    expect(first).toBe(stops[0]);
    await user.tab({ shift: true });
    expect(document.activeElement).toBe(stops[stops.length - 1]);
  });

  describe("with a way in already recorded", () => {
    const stopsOf = (dialog: HTMLElement): HTMLElement[] =>
      [...dialog.querySelectorAll<HTMLElement>("input, button, textarea, select, [tabindex]")].filter(
        (el) => el.tabIndex >= 0 && !(el as HTMLButtonElement).disabled,
      );
    const renderSheet = (viewerRole: "relay" | "logger"): HTMLElement => {
      render(
        <CheckInDetailModal
          sessionId={uuid(1)}
          entry={entry({ via: { kind: "connection", connectionId: "00000000-0000-0000-0000-000000001604" } })}
          store={seededStore()}
          viewerRole={viewerRole}
          onClose={() => {}}
          deps={makeDeps()}
        />,
      );
      return screen.getByRole("dialog");
    };

    it("starts the Relay's focus on Way in's one tab stop, the chip that is set", () => {
      const dialog = renderSheet("relay");
      const first = document.activeElement as HTMLElement;

      expect((dialog.querySelector("[data-field='via']") as HTMLElement).contains(first)).toBe(true);
      expect(first).toBe(stopsOf(dialog)[0]);
      expect(first.getAttribute("aria-checked")).toBe("true");
    });

    it("keeps Shift+Tab from the Relay sheet's first stop inside the dialog, on its last stop", async () => {
      const user = userEvent.setup();
      const dialog = renderSheet("relay");
      const stops = stopsOf(dialog);
      act(() => stops[0]?.focus());

      await user.tab({ shift: true });

      expect(dialog.contains(document.activeElement)).toBe(true);
      expect(document.activeElement).toBe(stops[stops.length - 1]);
    });

    it("wraps Tab from the Relay sheet's last stop to its first, not to a chip outside the tab order", async () => {
      const user = userEvent.setup();
      const dialog = renderSheet("relay");
      const stops = stopsOf(dialog);
      act(() => stops[stops.length - 1]?.focus());

      await user.tab();

      expect(document.activeElement).toBe(stops[0]);
    });

    it("still wraps the Logger's sheet both ways between its first and last stops", async () => {
      const user = userEvent.setup();
      const dialog = renderSheet("logger");
      const stops = stopsOf(dialog);
      expect(document.activeElement).toBe(stops[0]);

      await user.tab({ shift: true });
      expect(document.activeElement).toBe(stops[stops.length - 1]);
      await user.tab();
      expect(document.activeElement).toBe(stops[0]);
    });

    it("walks the Logger's sheet through every stop and back to the first without leaving the dialog", async () => {
      const user = userEvent.setup();
      const dialog = renderSheet("logger");
      const stops = stopsOf(dialog);

      for (const stop of stops.slice(1)) {
        await user.tab();
        expect(document.activeElement).toBe(stop);
      }
      await user.tab();
      expect(document.activeElement).toBe(stops[0]);
    });
  });

  it("sends only the callsign, Staying and the version when the Relay touched neither Way in nor Relayed by", async () => {
    const user = userEvent.setup();
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ callsign: "K2ABC", signalReport: "57", name: "Bob" })}
        store={seededStore()}
        viewerRole="relay"
        onClose={() => {}}
        deps={deps}
      />,
    );
    const dialog = screen.getByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: /^save$/i }));

    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalledTimes(1));
    const [, , body] = (deps.updateCheckIn as ReturnType<typeof vi.fn>).mock.calls[0] as [string, string, Record<string, unknown>];
    // An absent key keeps the stored value on the server; a sent one would re-stamp it.
    expect(Object.keys(body).sort()).toEqual(["callsign", "expectedVersion", "staying"]);
  });

  it("sends the stored callsign, the three fields and the version, and nothing else", async () => {
    const user = userEvent.setup();
    const deps = makeDeps();
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ callsign: "K2ABC", signalReport: "57", name: "Bob", notes: "kept", via: null, relayedBy: null })}
        store={seededStore()}
        viewerRole="relay"
        onClose={() => {}}
        deps={deps}
      />,
    );
    const dialog = screen.getByRole("dialog");
    await user.click(within(dialog.querySelector("[data-field='staying']") as HTMLElement).getAllByRole("radio")[0] as HTMLElement);
    await user.click(within(dialog.querySelector("[data-field='via']") as HTMLElement).getAllByRole("radio")[1] as HTMLElement);
    await user.type(dialog.querySelector("[data-field='relayed-by']") as HTMLElement, "W9RLY");
    await user.click(within(dialog).getByRole("button", { name: /^save$/i }));

    await waitFor(() => expect(deps.updateCheckIn).toHaveBeenCalledTimes(1));
    const [, checkInId, body] = (deps.updateCheckIn as ReturnType<typeof vi.fn>).mock.calls[0] as [string, string, Record<string, unknown>];
    expect(checkInId).toBe(uuid(42));
    expect(Object.keys(body).sort()).toEqual(["callsign", "expectedVersion", "relayedBy", "staying", "via"]);
    expect(body).toEqual({
      callsign: "K2ABC",
      staying: "staying-for-comments",
      via: { kind: "connection", connectionId: "00000000-0000-0000-0000-000000001604" },
      relayedBy: "W9RLY",
      expectedVersion: 3,
    });
  });

  it("passes axe", async () => {
    render(
      <CheckInDetailModal sessionId={uuid(1)} entry={entry()} store={seededStore()} viewerRole="relay" onClose={() => {}} deps={makeDeps()} />,
    );

    await expectNoAxeViolations(document.body);
  });
});

describe("CheckInDetailModal — who logged it", () => {
  /** The element carrying the Logged by label, or null when the dialog draws none. */
  const loggedByLine = (): HTMLElement | null => {
    const dialog = screen.getByRole("dialog");
    const label = within(dialog).queryAllByText((_, element) =>
      element !== null && element.children.length === 0 && (element.textContent ?? "").includes(LOGGED_BY_LABEL),
    );
    return label[0]?.parentElement ?? null;
  };

  for (const viewerRole of ["logger", "relay"] as const) {
    it(`names the logging operator on a staff-entered row, for a ${viewerRole}`, () => {
      render(
        <CheckInDetailModal
          sessionId={uuid(1)}
          entry={entry({ source: "staff", addedByCallsign: "K0LOG" })}
          store={seededStore()}
          viewerRole={viewerRole}
          onClose={() => {}}
          deps={makeDeps()}
        />,
      );

      const line = loggedByLine();
      expect(line).not.toBeNull();
      expect(line?.textContent).toContain("K0LOG");
      // The line says what the callsign is, not the callsign alone.
      expect(line?.textContent?.trim()).not.toBe("K0LOG");
      // Read-only: nothing in the line takes input.
      expect(line?.querySelector("input, button, select, textarea")).toBeNull();
    });
  }

  it("draws no Logged by line for a self check-in", () => {
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ source: "self", addedByCallsign: "K0LOG" })}
        store={seededStore()}
        viewerRole="logger"
        onClose={() => {}}
        deps={makeDeps()}
      />,
    );
    expect(loggedByLine()).toBeNull();
    expect(screen.getByRole("dialog").textContent).not.toContain("K0LOG");
  });

  it("draws no Logged by line for a row that carries no addedByCallsign key", () => {
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ source: "staff" })}
        store={seededStore()}
        viewerRole="logger"
        onClose={() => {}}
        deps={makeDeps()}
      />,
    );
    expect(loggedByLine()).toBeNull();
  });

  it("draws no Logged by line when the server named no logger", () => {
    render(
      <CheckInDetailModal
        sessionId={uuid(1)}
        entry={entry({ source: "staff", addedByCallsign: null })}
        store={seededStore()}
        viewerRole="logger"
        onClose={() => {}}
        deps={makeDeps()}
      />,
    );
    expect(loggedByLine()).toBeNull();
  });
});
