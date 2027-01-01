// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! Net definitions and what hangs off them: schedules, delivery settings,
//! favorites and the public listing.

use uuid::Uuid;

use crate::admin::PageCursor;
use crate::audit::AuditEntry;
use crate::net::NetDefinition;
use crate::net::connection::NetConnectionSet;
use crate::net::delivery::DeliveryConfigFields;
use crate::net::discovery::DiscoveryQuery;
use crate::net::enums::{NetCategory, NetType};
use crate::net::schedule::{NetOccurrence, Schedule};
use crate::net::validation::NetDefinitionFields;
use crate::ports::storage::{Page, StorageFuture};

/// Net definitions, their connections and their owners.
pub trait NetDefinitionStore {
    /// Creates a net with its connections and one owner, as one write with the
    /// audit row [`net_created`](crate::audit::net_created) builds for that
    /// owner.
    fn create_audited<'a>(
        &'a self,
        fields: &'a NetDefinitionFields,
        connections: &'a NetConnectionSet,
        owner_account_id: Uuid,
        link_token: &'a str,
        now_millis: u64,
    ) -> StorageFuture<'a, NetDefinition>;

    /// Looks up a net and its owners by id.
    fn find_by_id(&self, id: Uuid) -> StorageFuture<'_, Option<NetDefinition>>;

    /// Looks up a net of any visibility by its permalink token.
    fn find_by_link_token<'a>(&'a self, token: &'a str)
    -> StorageFuture<'a, Option<NetDefinition>>;

    /// One page of the active nets the account owns, newest first.
    fn list_owned_page(
        &self,
        account_id: Uuid,
        limit: usize,
        cursor: Option<PageCursor>,
    ) -> StorageFuture<'_, Page<NetDefinition>>;

    /// Replaces the net's own fields, as one write with `audit`; the last write
    /// wins. Owners and connections are left alone. A missing net is a
    /// not-found error.
    fn update_audited<'a>(
        &'a self,
        id: Uuid,
        fields: &'a NetDefinitionFields,
        now_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'a, NetDefinition>;

    /// Replaces the connection list if `expected_version` is still current, as
    /// one write with `audit`. `None` means no net has that id at that version,
    /// so it had moved on or the net is gone: nothing was saved and no row was
    /// written. A net deleted between that write and the read that follows it is
    /// a not-found error.
    fn update_connections_audited<'a>(
        &'a self,
        id: Uuid,
        expected_version: i32,
        connections: &'a NetConnectionSet,
        now_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'a, Option<NetDefinition>>;

    /// How many active nets the account owns; an archived net frees its slot.
    fn count_active_owned_nets(&self, account_id: Uuid) -> StorageFuture<'_, i64>;

    /// The id and title of every active net the account owns, by title.
    fn owned_active_definitions(&self, account_id: Uuid) -> StorageFuture<'_, Vec<(Uuid, String)>>;

    /// Adds a co-owner unless the net already has `max_owners`. A repeat costs
    /// no slot. Concurrent adds cannot pass the cap.
    fn add_owner(
        &self,
        net_definition_id: Uuid,
        account_id: Uuid,
        now_millis: u64,
        max_owners: usize,
    ) -> StorageFuture<'_, AddOwnerOutcome>;

    /// Removes an owner, but never the last one, also when two removals race.
    fn remove_owner(
        &self,
        net_definition_id: Uuid,
        account_id: Uuid,
    ) -> StorageFuture<'_, RemoveOwnerOutcome>;

    /// Every owner of the net with their callsign, in a stable order.
    fn owners_with_callsign(
        &self,
        net_definition_id: Uuid,
    ) -> StorageFuture<'_, Vec<(Uuid, Option<String>)>>;

    /// Archives every active net that has no owner left. Returns how many.
    fn archive_ownerless(&self, now_millis: u64) -> StorageFuture<'_, u64>;

    /// Archives the net, as one write with `audit`. Returns whether this call
    /// archived it; a repeat is `false` and writes no row.
    fn archive_audited(
        &self,
        id: Uuid,
        now_millis: u64,
        audit: Option<AuditEntry>,
    ) -> StorageFuture<'_, bool>;
}

/// Each net's schedule and the occurrences planned from it.
pub trait ScheduleStore {
    /// Replaces the net's schedule and re-plans its future occurrences, as one
    /// write. Past occurrences are kept, and a repeat adds none.
    fn set_schedule<'a>(
        &'a self,
        definition_id: Uuid,
        schedule: &'a Schedule,
        now_millis: u64,
    ) -> StorageFuture<'a, ()>;

    /// The net's schedule, or `None` when it has none.
    fn get_schedule(&self, definition_id: Uuid) -> StorageFuture<'_, Option<Schedule>>;

    /// Deletes the net's schedule and its future occurrences. Past ones are
    /// kept.
    fn clear_schedule(&self, definition_id: Uuid, now_millis: u64) -> StorageFuture<'_, ()>;

    /// Plans every active recurring net's occurrences up to `horizon_millis`
    /// past `now_millis`. Returns how many were added; a repeat adds none.
    fn spawn_due_occurrences(&self, now_millis: u64, horizon_millis: u64)
    -> StorageFuture<'_, u64>;

    /// The net's occurrences after `now_millis`, soonest first.
    fn upcoming_for_definition(
        &self,
        definition_id: Uuid,
        now_millis: u64,
    ) -> StorageFuture<'_, Vec<NetOccurrence>>;
}

/// Where each net's closing summary is sent.
pub trait DeliveryConfigStore {
    /// The net's delivery settings, or `None` when it has none. They say
    /// whether a webhook secret is set and never carry it.
    fn get(&self, definition_id: Uuid) -> StorageFuture<'_, Option<DeliveryConfig>>;

    /// Replaces the net's delivery settings. `minted_secret` is used only when
    /// a webhook is set for the first time, and the outcome then returns it;
    /// later edits keep the stored secret, and clearing the webhook clears it.
    fn set<'a>(
        &'a self,
        definition_id: Uuid,
        fields: &'a DeliveryConfigFields,
        minted_secret: Option<&'a str>,
        now_millis: u64,
    ) -> StorageFuture<'a, SetOutcome>;

    /// Deletes the net's delivery settings. A net that has none is left as it
    /// is.
    fn clear(&self, definition_id: Uuid) -> StorageFuture<'_, ()>;

    /// The webhook URL and its secret, read together so they belong to the same
    /// save. `None` when no webhook is set; the inner `None` is a stored
    /// webhook with no secret, which the caller must not invent.
    fn webhook_target(
        &self,
        definition_id: Uuid,
    ) -> StorageFuture<'_, Option<(String, Option<String>)>>;

    /// The addresses the summary goes to now. Read at send time, so an address
    /// removed since the close is not mailed.
    fn delivery_emails(&self, definition_id: Uuid) -> StorageFuture<'_, Vec<String>>;

    /// The emails that may receive the net's summary: every verified, active
    /// account that owns the net or was granted net control, logger or relay on
    /// any of its sessions.
    fn eligible_recipients(&self, definition_id: Uuid) -> StorageFuture<'_, Vec<String>>;

    /// The Discord webhook URL as it is now, or `None`. Read at send time, for
    /// the reason [`Self::delivery_emails`] is.
    fn discord_target(&self, definition_id: Uuid) -> StorageFuture<'_, Option<String>>;
}

/// The nets each account has favorited.
pub trait FavoriteStore {
    /// Favorites a net. A repeat keeps the first favorite's time.
    fn add(
        &self,
        account_id: Uuid,
        net_definition_id: Uuid,
        now_millis: u64,
    ) -> StorageFuture<'_, ()>;

    /// Removes a favorite. One that is not there is not an error.
    fn remove(&self, account_id: Uuid, net_definition_id: Uuid) -> StorageFuture<'_, ()>;

    /// Every net the account has favorited, archived ones too, newest first.
    /// Unbounded, because the personal-data export must be complete.
    fn list_for_account(&self, account_id: Uuid) -> StorageFuture<'_, Vec<FavoriteRow>>;

    /// One page of [`Self::list_for_account`], in the same order.
    fn list_for_account_page(
        &self,
        account_id: Uuid,
        limit: usize,
        cursor: Option<PageCursor>,
    ) -> StorageFuture<'_, Page<FavoriteRow>>;

    /// Which of `net_definition_ids` the account has favorited, in id order.
    fn membership<'a>(
        &'a self,
        account_id: Uuid,
        net_definition_ids: &'a [Uuid],
    ) -> StorageFuture<'a, Vec<Uuid>>;
}

/// The public listing of nets. No row carries an owner's id.
pub trait DiscoveryStore {
    /// Future occurrences of listed, active nets that match `query`, at most
    /// `limit`, and whether more matched.
    fn list_discovery_upcoming<'a>(
        &'a self,
        query: &'a DiscoveryQuery,
        now_millis: u64,
        limit: i64,
    ) -> StorageFuture<'a, BoundedRows>;

    /// Live sessions of listed, active nets, oldest first, with the connections
    /// and frequencies each runs on now. The cut to `limit` comes before the
    /// filter, so a short or empty answer can still say more exist. A session
    /// whose log can no longer be read is left out.
    fn list_active_now<'a>(
        &'a self,
        query: &'a DiscoveryQuery,
        limit: i64,
    ) -> StorageFuture<'a, BoundedRows>;
}

/// Outcome of [`NetDefinitionStore::remove_owner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveOwnerOutcome {
    /// `account_id` was removed from the owner set.
    Removed,
    /// Removing `account_id` would have left the net with zero owners — the
    /// delete never ran.
    WouldOrphan,
    /// `account_id` was not a member of the owner set — nothing to remove.
    NotAMember,
}

/// Outcome of [`NetDefinitionStore::add_owner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddOwnerOutcome {
    /// `account_id` is now an owner — either freshly inserted, or already an
    /// owner (an idempotent re-add adds no row and is NEVER cap-refused).
    Added,
    /// The net already sits at the configured owner cap and `account_id` is not
    /// already an owner — no row was inserted.
    AtCap,
}

/// Rolling look-ahead window recurring occurrences are materialized into (60
/// days). A judgment call — long enough for useful discovery look-ahead,
/// short enough to bound row volume; tune here or lift into `config.rs` if it
/// needs to be instance-tunable. `ON CONFLICT DO NOTHING` is what makes a
/// rolling, repeatedly-materialized window safe.
pub const MATERIALIZATION_HORIZON_MILLIS: u64 = 60 * 24 * 60 * 60 * 1000;

/// The HTTP-facing read model of a net's delivery config. The plaintext
/// webhook secret is DELIBERATELY absent — only a boolean that one is set
/// reaches a client (the write-only-secret posture). Delivery fetches the
/// plaintext through [`DeliveryConfigStore::webhook_target`], never here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryConfig {
    /// The normalized delivery addresses (possibly empty — "delivery off").
    pub emails: Vec<String>,
    /// The configured webhook URL, or `None`.
    pub webhook_url: Option<String>,
    /// Whether a webhook HMAC secret is stored — never the secret itself.
    pub webhook_secret_set: bool,
    /// The configured Discord channel-webhook URL, or `None`.
    ///
    /// Present in this read model exactly like `webhook_url` and unlike
    /// `webhook_secret`: it mirrors `webhook_url` exactly, because two adjacent
    /// URL fields with different read semantics is how the next author gets one
    /// of them wrong. The owner supplied it and only
    /// the owner can read it back.
    pub discord_webhook_url: Option<String>,
}

/// The outcome of a [`DeliveryConfigStore::set`]: the plaintext secret IFF a
/// fresh one was minted on THIS call, so the handler can reveal it exactly once.
/// `None` when no webhook is configured or a secret already existed
/// (re-saving a URL never re-reveals).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetOutcome {
    /// The freshly minted secret to reveal once, or `None`.
    pub minted_secret: Option<String>,
}

/// One favorited net in the "My Nets" read model: the definition's display
/// fields, its connection set, and the `favorited_at` instant. By construction it carries NO owner
/// id or `visibility` column (structural redaction), but it DOES carry
/// `link_token` (the return-link the favoriter needs) and `archived_at_millis`
/// (the archived indicator).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FavoriteRow {
    /// The favorited definition's id.
    pub id: Uuid,
    /// Net title.
    pub title: String,
    /// Free-text description, or `None`.
    pub description: Option<String>,
    /// Every way to reach this net, in the owner's order. The
    /// favorites card and the personal-data export used to carry the
    /// definition's flat `band`/`mode`, which went stale the moment a net
    /// dropped its last RF way; they now carry the same connection set every
    /// other net projection does.
    pub connections: NetConnectionSet,
    /// Country, or `None`.
    pub country: Option<String>,
    /// State/province, or `None`.
    pub state: Option<String>,
    /// Canonical Maidenhead grid, or `None`.
    pub grid: Option<String>,
    /// Net category.
    pub net_category: NetCategory,
    /// Net type.
    pub net_type: NetType,
    /// Expected duration in minutes, or `None`.
    pub expected_duration_minutes: Option<i32>,
    /// The permalink token — returned to the favoriter to build the
    /// `/nets/t/{token}` return link (safe: account-scoped).
    pub link_token: String,
    /// Archival instant in epoch millis, or `None` for an active net — the
    /// archived indicator.
    pub archived_at_millis: Option<u64>,
    /// When the account favorited this net, epoch millis.
    pub favorited_at_millis: u64,
}

/// One upcoming, discoverable occurrence joined with its definition's display
/// fields. Carries the occurrence pointer (`occurrence_id`,
/// `scheduled_start_at_millis`) plus the SAME descriptive field set the public
/// `PublicNetBody` exposes, plus the definition's `link_token` —
/// and, by construction, NO owner id or `visibility` (every row here is
/// `listed`). The HTTP layer maps this directly to the redacted
/// `DiscoveryNetBody`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryUpcomingRow {
    /// The occurrence's UUIDv7 id when sourced from
    /// [`DiscoveryStore::list_discovery_upcoming`] — or the LIVE SESSION's id
    /// when sourced from [`DiscoveryStore::list_active_now`] (a live session
    /// need not have a scheduled occurrence at all). The wire field name
    /// (`occurrenceId`) stays the same either way; the frontend hero's
    /// "Watch live"/"Check in" links just need SOMETHING that resolves via
    /// `/live/:id`, and for an `activeNow` entry that's the session id.
    pub occurrence_id: Uuid,
    /// Absolute planned start (upcoming) or actual start (active now), epoch
    /// millis.
    pub scheduled_start_at_millis: u64,
    /// The definition's id.
    pub definition_id: Uuid,
    /// The definition's monotonic version at read time.
    pub definition_version: i32,
    /// Net title.
    pub title: String,
    /// Free-text description, or `None`.
    pub description: Option<String>,
    /// Country, or `None`.
    pub country: Option<String>,
    /// State/province, or `None`.
    pub state: Option<String>,
    /// Canonical Maidenhead grid, or `None`.
    pub grid: Option<String>,
    /// Net category.
    pub net_category: NetCategory,
    /// Net type.
    pub net_type: NetType,
    /// Expected duration in minutes, or `None`.
    pub expected_duration_minutes: Option<i32>,
    /// The definition's permalink token — the client builds
    /// `/nets/t/{linkToken}` from it. Read from `net_definitions` on BOTH reads,
    /// never from a session snapshot: a token is a property of the definition
    /// and has no frozen-at-start meaning. Serving it here is safe only because
    /// every row on this read model is `listed` — see the module doc.
    pub link_token: String,
    /// Every way this net can be reached, in the owner's order.
    ///
    /// `None` only between `into_row` and the reader that fills it: the
    /// UPCOMING read attaches the definition's set and DROPS a row that has
    /// none (a definition with zero `net_connections` rows is damage, skipped
    /// and logged — the list posture `net_definitions::skip_missing_connections`
    /// documents); the ACTIVE-NOW read fills it
    /// from the session's snapshot and drops a card it cannot read. Neither
    /// reader returns a row with `None`, so a card never renders a net as
    /// reachable by nothing.
    pub connections: Option<NetConnectionSet>,
    /// The connection that satisfied the band, mode or connection-kind filter,
    /// when one was applied — the
    /// lowest-`position` match, and `None` when none of the three was applied.
    ///
    /// Returned by the reader rather than re-derived by the caller: re-deriving
    /// it means hand-writing a twin of the filter predicate, and a twin that
    /// drifts highlights a connection the server did not match on — a confident
    /// wrong answer to the one question the field exists to answer. The UPCOMING
    /// read takes it from SQL; the ACTIVE-NOW read from
    /// [`crate::net::discovery::match_discovery_filters`] on the replayed card, which the shared
    /// parity table holds to the SQL's answer on every row it carries.
    pub matched_connection_id: Option<Uuid>,
}

/// Rows to serve, plus whether the query matched more than the bound admits
///
/// A two-field struct rather than a bare tuple at the call site, and NOT a
/// `Page<T>`: there is no cursor on either discovery read, and returning the
/// paged shape would advertise one.
#[derive(Debug)]
pub struct BoundedRows {
    /// The rows to serve, at most the bound's worth — and possibly FEWER, even
    /// none, when a row inside the served window was dropped in Rust after the
    /// query (see `truncated`).
    pub rows: Vec<DiscoveryUpcomingRow>,
    /// True when the SQL returned more raw rows than the bound. Decided on the
    /// RAW rows, BEFORE any Rust-side skip, so a dropped card can never read
    /// as an exhausted list: split AFTER the skip and one damaged row inside an
    /// exactly-full window lets the probe row be promoted onto the page, the
    /// length reads as the bound, and the answer says COMPLETE while more
    /// matched — the silence this flag exists to remove, re-created by it
    /// (measured, and inherited here).
    pub truncated: bool,
}
