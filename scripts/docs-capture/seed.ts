// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
// Seeds an empty database through the public API: the owner and four placeholder operators,
// each signed in by magic link with a cookie saved for the captures, and the nets the how-to
// guides show. Writes the ids to the seed record. run.sh runs it once per stack.
import { BASE_URL, MAILPIT_URL, saveCookie, writeSeed } from "./lib/capture.ts";

const TERMS_VERSION = "2026-07-15";
// The auth routes share a per-IP quota of ten, one back every six seconds.
const AUTH_QUOTA_PAUSE_MS = 8_000;

type Connection = Record<string, string | number>;
interface Profile {
  displayName: string;
  location: string;
  grid?: string;
}
interface Schedule {
  kind: "recurring";
  timezone: string;
  frequency: "weekly";
  weekday: string;
  timeOfDay: string;
}

/** A signed-in API client: one account's session cookie. */
class Client {
  cookie: string | null = null;

  async call(method: string, path: string, body?: unknown): Promise<unknown> {
    const headers: Record<string, string> = {};
    if (body !== undefined) {
      headers["Content-Type"] = "application/json";
    }
    if (this.cookie !== null) {
      headers.Cookie = this.cookie;
    }
    const res = await fetch(BASE_URL + path, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const setCookie = res.headers.get("set-cookie");
    if (setCookie !== null) {
      this.cookie = setCookie.split(";")[0];
    }
    const text = await res.text();
    if (!res.ok) {
      throw new Error(`${method} ${path} -> ${res.status}: ${text}`);
    }
    return text === "" ? null : (JSON.parse(text) as unknown);
  }
}

const HF_40M: Connection = { kind: "hf", plannedFrequencyHz: 7_230_000, band: "40m", mode: "ssb" };
const HF_80M: Connection = { kind: "hf", plannedFrequencyHz: 3_950_000, band: "80m", mode: "ssb" };
const REPEATER_2M: Connection = {
  kind: "repeater", plannedFrequencyHz: 146_940_000, band: "2m", mode: "fm",
  repeaterOffsetHz: -600_000, toneMode: "ctcss", toneValue: "100.0",
};

async function latestToken(email: string): Promise<string> {
  for (let attempt = 0; attempt < 20; attempt += 1) {
    const search = await fetch(`${MAILPIT_URL}/api/v1/search?query=to:${encodeURIComponent(email)}&limit=1`);
    const { messages } = (await search.json()) as { messages: Array<{ ID: string }> };
    if (messages[0] !== undefined) {
      const message = await fetch(`${MAILPIT_URL}/api/v1/message/${messages[0].ID}`);
      const { Text } = (await message.json()) as { Text: string };
      const match = /token=([A-Za-z0-9_-]+)/.exec(Text);
      if (match === null) {
        throw new Error(`the mail to ${email} carries no token`);
      }
      return match[1];
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  throw new Error(`no mail for ${email}`);
}

async function account(email: string, callsign: string, profile?: Profile): Promise<Client> {
  const client = new Client();
  await client.call("POST", "/api/magic-links", { email });
  await client.call("POST", "/api/sessions", { token: await latestToken(email) });
  await client.call("POST", "/api/consents", { termsVersion: TERMS_VERSION });
  await client.call("PUT", "/api/accounts/me/callsign", { callsign });
  if (profile !== undefined) {
    await client.call("PUT", "/api/accounts/me/profile", profile);
  }
  if (client.cookie === null) {
    throw new Error(`sign-in for ${callsign} set no cookie`);
  }
  saveCookie(callsign.toLowerCase(), client.cookie);
  await new Promise((resolve) => setTimeout(resolve, AUTH_QUOTA_PAUSE_MS));
  return client;
}

async function net(
  owner: Client,
  body: Record<string, unknown>,
  schedule?: Schedule,
): Promise<string> {
  const created = (await owner.call("POST", "/api/net-definitions", body)) as { id: string };
  if (schedule !== undefined) {
    await owner.call("PUT", `/api/net-definitions/${created.id}/schedule`, schedule);
  }
  return created.id;
}

function weekly(weekday: string, timeOfDay: string): Schedule {
  return { kind: "recurring", timezone: "America/New_York", frequency: "weekly", weekday, timeOfDay };
}

// The owner is the maintainer's own callsign, as the published guides show it. Every other
// account is a 0-district placeholder: a real callsign would pull real callbook data.
const owner = await account("owner@example.com", "N1CCK");
await account("kb0xxx@example.com", "KB0XXX", { displayName: "Morgan", location: "Bristol, CT", grid: "FN31" });
await account("w0xxx@example.com", "W0XXX", { displayName: "Sam", location: "New Haven, CT" });
await account("ka0xxx@example.com", "KA0XXX", { displayName: "Robin", location: "Mystic, CT" });
await account("k0xxx@example.com", "K0XXX", { displayName: "Pat", location: "Hartford, CT" });

const nutmeg = await net(owner, {
  title: "Nutmeg Evening Traffic Net", connections: [HF_80M, REPEATER_2M], netCategory: "traffic",
  netType: "roll-call", country: "USA", state: "CT",
  description: "Nightly traffic net for Connecticut. Formal traffic first, then a round of comments.",
});
const sunday = await net(owner, {
  title: "Sunday Morning 40m Net", connections: [{ ...HF_40M, plannedFrequencyHz: 7_255_000 }],
  netCategory: "club", netType: "roll-call", country: "USA", state: "NY",
}, weekly("sunday", "09:00"));
// The net the create-a-net guide builds; seeded directly so later guides do not depend on it.
const valley = await net(owner, {
  title: "Valley Wednesday Net", connections: [HF_40M, { kind: "echolink", node: "99998" }],
  netCategory: "club", netType: "roll-call", country: "USA", state: "CT", grid: "FN31",
  expectedDuration: "60",
  description: "Weekly club net for the river valley. Check-ins, announcements, then a round of comments.",
}, weekly("wednesday", "19:30"));

// Summaries go only to a net's staff, and a role on any session counts, so KB0XXX logs one short
// session of Valley and the delivery guide can mail Morgan. No delivery is configured yet, so the
// close mails nothing.
const staffing = (await owner.call("POST", "/api/net-sessions", { definitionId: valley })) as { id: string };
await owner.call("POST", `/api/net-sessions/${staffing.id}/roles`, { callsign: "KB0XXX", role: "logger" });
await owner.call("POST", `/api/net-sessions/${staffing.id}/close`);

writeSeed({ nutmeg, sunday, valley });
console.log(`SEEDED nutmeg=${nutmeg} sunday=${sunday} valley=${valley}`);
