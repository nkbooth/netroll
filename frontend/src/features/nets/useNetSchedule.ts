// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import { useEffect, useRef, useState } from "react";

import type { Problem } from "../auth/authApi";
import { ProblemError } from "../auth/authApi";
import {
  clearNetSchedule,
  getNetOccurrences,
  getNetSchedule,
  setNetSchedule,
  type Occurrence,
} from "./netsApi";
import { PANEL_LOADED, PANEL_LOADING, failedLoad, type PanelLoad } from "./panelLoad";
import {
  fromSchedule,
  scheduleDefaults,
  toSchedule,
  type ScheduleFormState,
} from "./scheduleForm";

/** What the Schedule panel edits and the rail's Cadence describes. */
export type NetSchedule = {
  schedule: ScheduleFormState;
  hasRule: boolean;
  load: PanelLoad;
  occurrences: Occurrence[];
  busy: boolean;
  error: Problem | undefined | null;
  setField: (key: keyof ScheduleFormState) => (value: string) => void;
  save: () => void;
  clear: () => void;
  retry: () => void;
};

/** One net's schedule: its load, unsaved draft and writes. Reads nothing while `id` is undefined. */
export function useNetSchedule(id: string | undefined): NetSchedule {
  const [schedule, setSchedule] = useState<ScheduleFormState>(scheduleDefaults);
  // A rule is stored, or the owner has changed a schedule control since the
  // load or the last Clear: only then does the rail describe a cadence.
  const [scheduleHasRule, setScheduleHasRule] = useState(false);
  // Whether the stored rule has been read (or confirmed absent). The panel is
  // a FULL REPLACE, so submitting it unless `loaded` would overwrite the real
  // rule with these defaults — after a failed read too. A failed read offers
  // Try again instead, so a blip still cannot lock an owner out of their own
  // schedule.
  const [scheduleLoad, setScheduleLoad] = useState<PanelLoad>(PANEL_LOADING);
  // Bumped by every schedule read; an answer is applied only while it still
  // names the latest one. A retry outlives the load effect's cleanup, so the
  // effect's `cancelled` flag cannot drop its answer after an id change.
  const scheduleRequest = useRef(0);
  // A write's answer belongs to the net and the load it started under. Every
  // schedule write and every schedule read takes the next number, and an
  // answer (success, refusal or the busy reset) is applied only while its
  // write still holds the latest one, so it never lands on another net.
  const scheduleWrite = useRef(0);
  const [occurrences, setOccurrences] = useState<Occurrence[]>([]);
  const [scheduleBusy, setScheduleBusy] = useState(false);
  const [scheduleError, setScheduleError] = useState<Problem | undefined | null>(
    null,
  );

  // Reads the STORED schedule rule into the panel.
  //
  // Hydration is seeded from `scheduleDefaults()`, NOT from the current
  // state, and a `204` resets to those defaults rather than leaving what is
  // already there. The edit route registers one element for `nets/:id/edit`
  // with no `key` (`router.tsx`), so React reuses the page's instance
  // across an id change and this state survives it. Carrying the previous net's
  // rule into a net that has none would hand the owner a savable panel
  // describing a DIFFERENT net — and the PUT is a full replace, so one click
  // would write net A's schedule onto net B. So the load must not depend on
  // prior state at all.
  //
  // Everything the panel shows is cleared as the read STARTS, not only when it
  // answers: the controls stay editable while a read is out or has failed, so
  // the previous net's rule left in them is a draft of the wrong net, and its
  // save refusal an alert about the wrong net. A write still in flight is
  // disowned too, which frees the buttons its busy state held.
  const loadSchedule = (netId: string): void => {
    scheduleRequest.current += 1;
    const request = scheduleRequest.current;
    scheduleWrite.current += 1;
    setScheduleBusy(false);
    setScheduleLoad(PANEL_LOADING);
    setScheduleHasRule(false);
    setSchedule(scheduleDefaults());
    setScheduleError(null);
    getNetSchedule(netId)
      .then((stored) => {
        if (request !== scheduleRequest.current) {
          return;
        }
        setSchedule(
          stored === null
            ? scheduleDefaults()
            : fromSchedule(stored, scheduleDefaults()),
        );
        setScheduleHasRule(stored !== null);
        setScheduleLoad(PANEL_LOADED);
      })
      .catch((error: unknown) => {
        if (request === scheduleRequest.current) {
          setScheduleLoad(failedLoad(error));
        }
      });
  };

  useEffect(() => {
    if (id === undefined) {
      return;
    }
    let cancelled = false;
    // Best effort: a failure here just leaves the list empty. Unlike the rule
    // it needs no load guard: the list is display-only, no request body is
    // built from it, and each schedule write replaces it.
    getNetOccurrences(id)
      .then((list) => {
        if (!cancelled) {
          setOccurrences(list);
        }
      })
      .catch(() => {});
    loadSchedule(id);
    return () => {
      cancelled = true;
    };
    // `loadSchedule` is re-created every render and reads only setters and
    // refs; listing it would re-run every load on every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id]);

  const setSchedField = (key: keyof ScheduleFormState) => (value: string) => {
    setScheduleHasRule(true);
    setSchedule((prev) => ({ ...prev, [key]: value }));
  };

  // Save/clear the schedule (edit mode only), reloading occurrences on success.
  // A refusal (e.g. /errors/schedule-invalid) surfaces via the mapped alert.
  const handleSaveSchedule = () =>
    void (async () => {
      if (id === undefined) {
        return;
      }
      scheduleWrite.current += 1;
      const write = scheduleWrite.current;
      setScheduleError(null);
      setScheduleBusy(true);
      try {
        const list = await setNetSchedule(id, toSchedule(schedule));
        if (write === scheduleWrite.current) {
          setOccurrences(list);
          // The starting values, saved untouched, are a stored rule too.
          setScheduleHasRule(true);
        }
      } catch (error: unknown) {
        if (write === scheduleWrite.current) {
          setScheduleError(
            error instanceof ProblemError ? error.problem : undefined,
          );
        }
      } finally {
        if (write === scheduleWrite.current) {
          setScheduleBusy(false);
        }
      }
    })();

  const handleClearSchedule = () =>
    void (async () => {
      if (id === undefined) {
        return;
      }
      scheduleWrite.current += 1;
      const write = scheduleWrite.current;
      setScheduleError(null);
      setScheduleBusy(true);
      try {
        await clearNetSchedule(id);
        if (write === scheduleWrite.current) {
          setOccurrences([]);
          setScheduleHasRule(false);
        }
      } catch (error: unknown) {
        if (write === scheduleWrite.current) {
          setScheduleError(
            error instanceof ProblemError ? error.problem : undefined,
          );
        }
      } finally {
        if (write === scheduleWrite.current) {
          setScheduleBusy(false);
        }
      }
    })();

  return {
    schedule,
    hasRule: scheduleHasRule,
    load: scheduleLoad,
    occurrences,
    busy: scheduleBusy,
    error: scheduleError,
    setField: setSchedField,
    save: handleSaveSchedule,
    clear: handleClearSchedule,
    retry: () => {
      if (id !== undefined) {
        loadSchedule(id);
      }
    },
  };
}
