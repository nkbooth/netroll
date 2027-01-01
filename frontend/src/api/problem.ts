// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
/** RFC 9457 problems: their wire shape, and the error every failed API call throws. */

/** Wire shape of an RFC 9457 problem response. */
export interface Problem {
  type: string;
  title?: string;
  status: number;
  detail?: string;
  /** RFC 9457 extension member: which entry of a submitted connection list was
   * refused, zero-based, as this client numbered it. Absent on
   * every problem that is not about one connection — including a refusal about
   * the connection SET, which belongs at the list head rather than on a row. */
  connectionIndex?: number;
  /** RFC 9457 extension member: every submitted delivery address that may not
   * receive the net's summary, normalized (trimmed, ASCII-lowercased). Present
   * only on `/errors/delivery-recipient-not-staff`. */
  refusedEmails?: string[];
}

/** A failed API call, carrying the parsed problem for slug-based mapping. */
export class ProblemError extends Error {
  readonly problem: Problem;

  constructor(problem: Problem) {
    super(problem.title ?? problem.type);
    this.name = "ProblemError";
    this.problem = problem;
  }
}

/** Parses a failed response's problem+json and throws it as `ProblemError`. */
export async function throwProblem(response: Response): Promise<never> {
  let problem: Problem;
  try {
    problem = (await response.json()) as Problem;
  } catch {
    problem = { type: "/errors/unknown", status: response.status };
  }
  throw new ProblemError(problem);
}
