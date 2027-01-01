// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useState } from "react";
import { useNavigate } from "react-router";

import { messageForProblem } from "../../errors/problemMessages";
import type { Account, Problem } from "../auth/authApi";
import { ProblemError } from "../auth/authApi";
import { useAuthRequest, type AuthRequestState } from "../auth/useAuthRequest";
import { fetchFormToken, withBotMitigation } from "../botMitigation/botMitigation";
import {
  connectionToRow,
  firstRowRefusal,
  newConnectionRow,
  rowToInput,
  type ConnectionRow,
  type RowError,
} from "./connectionRows";
import { EMPTY_FORM, fromDefinition, toFields, type FormState } from "./definitionForm";
import {
  createNetDefinition,
  getNetDefinition,
  setNetConnections,
  updateNetDefinition,
  type NetDefinition,
  type Owner,
} from "./netsApi";
import { netFormDestination } from "./netsGate";

/** What the definition's fieldsets, the rail and the page's own chrome read and change. */
export type NetDefinitionForm = {
  form: FormState;
  setField: (key: keyof FormState) => (value: string) => void;
  version: number | null;
  linkToken: string | null;
  owners: Owner[];
  setOwners: (owners: Owner[]) => void;
  loadError: { problem?: Problem } | null;
  connectionRows: ConnectionRow[];
  connectionRowError: RowError | null;
  changeConnections: (next: ConnectionRow[]) => void;
  honeypot: string;
  setHoneypot: (value: string) => void;
  state: AuthRequestState<NetDefinition>;
  busy: boolean;
  saveBlocked: boolean;
  save: () => void;
};

/** One net definition: its load, its unsaved draft, and its create or save. */
export function useNetDefinitionForm(
  id: string | undefined,
  account: Account | null | undefined,
): NetDefinitionForm {
  const navigate = useNavigate();
  const [form, setForm] = useState<FormState>(EMPTY_FORM);
  const [version, setVersion] = useState<number | null>(null);
  // The loaded net's stable permalink token — drives the read-only share link
  // shown in edit mode. Null until an edit-mode definition is loaded.
  const [linkToken, setLinkToken] = useState<string | null>(null);
  // The loaded net's owners — drives the edit-mode owner panel.
  const [owners, setOwners] = useState<Owner[]>([]);
  // Set when the initial edit-mode load fails (403/404/network) — surfaced
  // immediately rather than left for the user to discover via a blank form.
  const [loadError, setLoadError] = useState<{ problem?: Problem } | null>(
    null,
  );
  // The connection list — one row per way to reach the net, in
  // the owner's order. In EDIT mode it is seeded from the loaded definition and
  // written back as a full replace, so the array order IS the stored order. In
  // CREATE mode it starts as one blank HF row: a net is born with
  // the ways in its owner declares, and the server refuses a create with none.
  const [connectionRows, setConnectionRows] = useState<ConnectionRow[]>(() =>
    id === undefined ? [newConnectionRow("hf")] : [],
  );
  // Whether THIS net's connections have arrived. The edit route registers one
  // element for `nets/:id/edit` with no `key` (`router.tsx`), so React reuses
  // the page's instance across an id change and this state survives it — and
  // the connections PUT is a FULL REPLACE keyed on ids, so saving net A's rows
  // against net B would replace B's whole list with copies of A's. Same reason
  // `PanelLoad` exists, same shape of fix, and it gates Save rather than
  // only rendering a message. Create has nothing to load.
  const [connectionsLoaded, setConnectionsLoaded] = useState(id === undefined);
  // A refusal the server (or the pre-write gate) attributed to ONE row. While
  // it is set the form head stays clear: a "frequency is required" against a
  // form with three connections is unactionable.
  const [connectionRowError, setConnectionRowError] = useState<RowError | null>(
    null,
  );
  // Bot-mitigation state for the CREATE flow: a form token fetched
  // on mount and an always-empty honeypot a real user never fills. Ignored on
  // edit (no create side effect to protect). `undefined` distinctly means "the
  // mount fetch hasn't resolved yet" (it holds `saveBlocked`), separate
  // from a resolved `null` (mitigation disabled) — a fast submit racing ahead
  // of the mount fetch would otherwise read as a missing token, which the
  // server treats as a bot.
  const [formToken, setFormToken] = useState<string | null | undefined>(
    undefined,
  );
  const [honeypot, setHoneypot] = useState("");
  useEffect(() => {
    if (id === undefined) {
      void fetchFormToken().then(setFormToken);
    }
  }, [id]);
  const formTokenLoading = id === undefined && formToken === undefined;

  // Load the definition being edited once the account is known and allowed
  // through — an owner-scoped GET the server authorizes.
  useEffect(() => {
    if (id === undefined || account === undefined || account === null) {
      return;
    }
    if (netFormDestination(account) !== null) {
      return;
    }
    let cancelled = false;
    setLoadError(null);
    // Cleared BEFORE the fetch, not merged into its result. See
    // `connectionsLoaded` above: the rows carry net A's connection IDS, and
    // `into_identified` treats an id it has never seen as a new connection —
    // so a save in the window between an id change and this GET resolving (or
    // forever, if it fails) would replace net B's list with copies of A's.
    setConnectionsLoaded(false);
    setConnectionRows([]);
    setConnectionRowError(null);
    setVersion(null);
    getNetDefinition(id)
      .then((def) => {
        if (!cancelled) {
          setForm(fromDefinition(def));
          setConnectionRows(def.connections.map(connectionToRow));
          setConnectionsLoaded(true);
          setVersion(def.definitionVersion);
          setLinkToken(def.linkToken);
          setOwners(def.owners);
        }
      })
      .catch((error: unknown) => {
        if (!cancelled) {
          setLoadError({
            problem: error instanceof ProblemError ? error.problem : undefined,
          });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [id, account]);

  /**
   * Folds a freshly read definition back into the form without throwing away
   * what the owner has typed — the recovery half of a lost race on the
   * connection list.
   *
   * Their edits to a connection they already have are kept, IN THEIR ORDER —
   * a reorder is an edit like any other; a connection that appeared under them
   * is appended; one that was deleted under them goes. Adopting the server's
   * list wholesale would discard their work, and keeping only theirs is
   * exactly the full-replace deletion this guards against.
   */
  const reapplyOnto = (fresh: NetDefinition): void => {
    setVersion(fresh.definitionVersion);
    setConnectionRows((local) => {
      const live = new Set(fresh.connections.map((connection) => connection.id));
      // Rows the owner added in this sitting carry no id, so nothing on the
      // server can correspond to them and they survive by definition.
      const kept = local.filter((row) => row.id === null || live.has(row.id));
      const mine = new Set(kept.map((row) => row.id));
      const arrived = fresh.connections
        .filter((connection) => !mine.has(connection.id))
        .map(connectionToRow);
      return [...kept, ...arrived];
    });
    setConnectionRowError(null);
  };

  // A refusal the server pinned to one entry (`connectionIndex`) belongs on
  // that row, not at the form head — on create as on edit, since `POST`
  // refuses a connection through the same problem shape the
  // sub-resource sends. Returns whether the problem was placed.
  const placeConnectionRefusal = (problem: Problem): boolean => {
    if (problem.connectionIndex === undefined) {
      return false;
    }
    setConnectionRowError({
      index: problem.connectionIndex,
      message: messageForProblem(problem),
    });
    return true;
  };

  /**
   * Places a connection-write refusal where the owner can act on it: against
   * the row the server named, or — for a lost race, the `409` the list's
   * compare-and-swap raises — by re-reading and reapplying, so their next save
   * lands without a page reload and without retyping the list. This once also
   * had to cover a save that had half landed (scalar written, list not); a
   * scalar write no longer touches a connection, so there is no half-landed
   * state left to recover from.
   */
  const reconcileConnectionsFailure = async (
    definitionId: string,
    problem: Problem,
  ): Promise<void> => {
    if (placeConnectionRefusal(problem)) {
      return;
    }
    if (problem.status === 409) {
      try {
        reapplyOnto(await getNetDefinition(definitionId));
      } catch {
        // The re-read is a courtesy, not the outcome. Letting its failure
        // escape would replace the conflict the owner must act on with the
        // read's own problem, and the `throw error` below would never run.
      }
    }
  };

  const { state, run, reset } = useAuthRequest<NetDefinition>(async () => {
    const connections = connectionRows.map(rowToInput);
    if (id === undefined) {
      // A net is born with its ways in: the same per-connection shape the edit
      // page writes, in one request.
      try {
        return await createNetDefinition(
          { ...toFields(form), connections },
          withBotMitigation({}, formToken ?? null, honeypot),
        );
      } catch (error: unknown) {
        if (error instanceof ProblemError) {
          placeConnectionRefusal(error.problem);
        }
        throw error;
      }
    }
    // `connectionsLoaded` gates Save and the load sets `version` beside it, so
    // a null here is a programming error rather than a state to recover from.
    if (version === null) {
      throw new Error("the definition version must be loaded before a save");
    }
    // Two sub-resources, each complete on its own. The ORDER stopped being
    // load-bearing: the scalar request carries no connection
    // fact, so it can neither mint a transient RF row nor delete one, and
    // nothing has to run last to clean up after it. The list goes first for a
    // different reason — its compare-and-swap is aimed at the version this
    // form last took from the server, the only one that catches a co-owner's edit
    // made while the page was open (a new connection of theirs, absent from
    // rows loaded before they added it, would otherwise be deleted by an owner
    // doing nothing but fixing a typo in the title). The scalar write stays
    // last-write-wins by design and follows.
    try {
      const list = await setNetConnections(id, version, connections);
      setVersion(list.definitionVersion);
    } catch (error: unknown) {
      if (error instanceof ProblemError) {
        await reconcileConnectionsFailure(id, error.problem);
      }
      throw error;
    }
    return updateNetDefinition(id, toFields(form));
  });

  useEffect(() => {
    if (state.status === "success") {
      const def = state.data;
      if (id === undefined) {
        // Created — go to the edit route for the new id.
        void navigate(`/nets/${def.id}/edit`, { replace: true });
      } else {
        setForm(fromDefinition(def));
        setConnectionRows(def.connections.map(connectionToRow));
        setConnectionsLoaded(true);
        setVersion(def.definitionVersion);
        setLinkToken(def.linkToken);
        setOwners(def.owners);
      }
    }
  }, [state, id, navigate]);

  const set = (key: keyof FormState) => (value: string) =>
    setForm((prev) => ({ ...prev, [key]: value }));

  /**
   * Runs the pre-write gate, then the save. A row the owner has not finished is
   * refused here, against the row, rather than sent to the server to be refused
   * against an index — on create and on edit alike, since both carry the list.
   */
  const handleSave = (): void => {
    setConnectionRowError(null);
    const refusal = firstRowRefusal(connectionRows);
    if (refusal !== null) {
      setConnectionRowError(refusal);
      return;
    }
    void run();
  };

  const changeConnections = (next: ConnectionRow[]): void => {
    setConnectionRows(next);
    // The refusal is attributed to a POSITION, which is all the
    // server can say. Any change to the list makes that
    // position a different connection, so the message goes
    // rather than re-attaching to one it was never about — and
    // the failed attempt it came from goes with it, or the
    // head alert it was suppressing would surface in its place.
    if (connectionRowError !== null) {
      setConnectionRowError(null);
      reset();
    }
  };

  const busy = state.status === "loading";
  // Edit mode cannot save until THIS net's connections have arrived: the write
  // is a full replace, and an empty (or another net's) list is not a statement
  // the owner has made.
  const saveBlocked = busy || formTokenLoading || (id !== undefined && !connectionsLoaded);

  return {
    form,
    setField: set,
    version,
    linkToken,
    owners,
    setOwners,
    loadError,
    connectionRows,
    connectionRowError,
    changeConnections,
    honeypot,
    setHoneypot,
    state,
    busy,
    saveBlocked,
    save: handleSave,
  };
}
