// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
import type { NetDefinition, NetDefinitionFields } from "./netsApi";

/** The SCALAR fields of a definition — what the create body carries beside its
 * connection list and what the scalar `PUT` sends. No connection fact lives
 * here: frequency, band, mode, offset, tone, node and reflector
 * are each one connection's, held in `connectionRows`. */
export type FormState = {
  title: string;
  description: string;
  country: string;
  state: string;
  grid: string;
  netCategory: string;
  netType: string;
  expectedDuration: string;
  visibility: string;
};

/** What the create form starts from. */
export const EMPTY_FORM: FormState = {
  title: "",
  description: "",
  country: "",
  state: "",
  grid: "",
  netCategory: "traffic",
  netType: "open",
  expectedDuration: "",
  visibility: "listed",
};

/** Fills the scalar form from a loaded definition; its connections seed
 * `connectionRows` separately. */
export function fromDefinition(def: NetDefinition): FormState {
  return {
    title: def.title,
    description: def.description ?? "",
    country: def.country ?? "",
    state: def.state ?? "",
    grid: def.grid ?? "",
    netCategory: def.netCategory,
    netType: def.netType,
    expectedDuration:
      def.expectedDurationMinutes === null
        ? ""
        : String(def.expectedDurationMinutes),
    visibility: def.visibility,
  };
}

/** The scalar request body. The form keys are exactly the wire field names, and
 * the server treats an empty optional as "not set", so it is the whole form. */
export const toFields = (form: FormState): NetDefinitionFields => ({ ...form });
