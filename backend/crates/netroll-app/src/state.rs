// SPDX-License-Identifier: RPL-1.5
// Copyright (C) 2026 Nick Booth, N1CCK. See LICENSE.
//! The composition root's state: one struct per subject, every field in exactly one.

use std::sync::Arc;

use axum::extract::FromRef;
use netroll_adapters::crypto::EnvelopeCipher;
use netroll_adapters::egress::SsrfSafeEgress;
use netroll_adapters::lookup::hamcall::HamcallLookupProvider;
use netroll_adapters::lookup::qrz::QrzLookupProvider;
use netroll_domain::egress::Egress;
use netroll_domain::ports::delivery::DeliveryJobStore;
use netroll_domain::ports::identity::{
    AccountStore, ConsentStore, EmailChangeStore, MagicLinkStore, SignInSessionStore,
};
use netroll_domain::ports::live::{
    NetSessionStore, RosterMemoryStore, SessionEventStore, SessionRoleStore, SessionWriteStore,
};
use netroll_domain::ports::lookup::QrzCredentialStore;
use netroll_domain::ports::moderation::{AbuseReportStore, AdminSearchStore, AuditLogStore};
use netroll_domain::ports::nets::{
    DeliveryConfigStore, DiscoveryStore, FavoriteStore, NetDefinitionStore, ScheduleStore,
};
use netroll_domain::ports::storage::HealthStore;
use netroll_domain::ports::{AvatarStore, Clock, CredentialCipher, LookupProvider, Mailer};

use crate::clock::SystemClock;
use crate::delivery::DeliveryService;
use crate::enrichment::Enricher;
use crate::http::net_sessions::SessionReader;
use crate::http::{avatar, bounds, client_ip};
use crate::lookup::{LookupCache, LookupService};
use crate::post_commit::PostCommit;
use crate::rate_limit::{
    AbuseReportRateLimiter, EmailChangeRateLimiter, EmailRateLimiter, FavoriteRateLimiter,
    FavoritesReadRateLimiter, LookupRateLimiter, MagicLinkAggregateLimiter, MagicLinkShareLimiter,
    NetCreationRateLimiter, SelfCheckInRateLimiter, SessionStartRateLimiter,
};
use crate::use_cases::add_check_in::AddCheckIn;
use crate::use_cases::edit_check_in::EditCheckIn;
use crate::use_cases::owner_socket::OwnerSocket;
use crate::use_cases::session_access::SessionAccess;

/// The egress [`AppState::new`] starts with: it refuses every send, so an
/// instance that never installs the SSRF-safe client makes no outbound call at
/// all. A callbook lookup then reads as unavailable and a webhook leg fails,
/// rather than a process reaching the internet because nobody said otherwise;
/// every test harness inherits that silence unless it installs a fake.
struct UninstalledEgress;

impl Egress for UninstalledEgress {
    fn send<'a>(
        &'a self,
        _req: netroll_domain::egress::EgressRequest,
    ) -> netroll_domain::ports::BoxFuture<
        'a,
        Result<netroll_domain::egress::EgressResponse, netroll_domain::egress::EgressError>,
    > {
        Box::pin(async {
            Err(netroll_domain::egress::EgressError::Transport(
                "no outbound client installed".into(),
            ))
        })
    }
}

/// Accounts, sign-in, consent, and who is an admin.
#[derive(Clone)]
pub struct IdentityState {
    /// Accounts + auth methods storage.
    pub accounts: Arc<dyn AccountStore + Send + Sync>,
    /// Magic-link token storage.
    pub magic_links: Arc<dyn MagicLinkStore + Send + Sync>,
    /// Email-change confirmation token storage.
    pub email_changes: Arc<dyn EmailChangeStore + Send + Sync>,
    /// Session storage.
    pub sessions: Arc<dyn SignInSessionStore + Send + Sync>,
    /// Versioned consent storage.
    pub consents: Arc<dyn ConsentStore + Send + Sync>,
    /// Per-email magic-link limiter.
    pub email_limiter: Arc<EmailRateLimiter>,
    /// Per-account email-change limiter: bounds how much of the shared
    /// instance-wide send budget ONE account can spend by rotating `new_email`
    /// targets. Checked before the per-address and instance-wide checks.
    pub email_change_limiter: Arc<EmailChangeRateLimiter>,
    /// Instance-wide magic-link send cap. It bounds total sign-in mail, which
    /// the per-address `email_limiter` structurally cannot: that budget is
    /// independent per address, so a harvested address list drives unbounded
    /// mail through the relay. Both are in force, per-address first. A denial
    /// here is a silent uniform 202, never a 429.
    ///
    /// Despite the name, not magic-link-exclusive: `request_email_change` draws
    /// the same bucket, so the bound covers both endpoints. On-close summary
    /// mail never draws it: that has its own pool, `summary_mail_limiter`.
    pub magic_link_aggregate_limiter: Arc<MagicLinkAggregateLimiter>,
    /// SECOND-TIER budget, drawn on only once `magic_link_aggregate_limiter` is
    /// exhausted. It keeps returning users signing in under a saturating
    /// campaign while leaving TOTAL mail bounded by general + reserve, which an
    /// unbounded exemption would not.
    ///
    /// Who may fall back differs per caller: `create_magic_link` requires the
    /// address to be in `known_addresses`; `request_email_change` requires only
    /// an authenticated caller, because the address it mails is not one the
    /// caller has proven control of and gating on the target's membership would
    /// leak the target's account status.
    pub magic_link_reserve_limiter: Arc<MagicLinkAggregateLimiter>,
    /// One client address's share of the general pool on `create_magic_link`,
    /// so one source cannot spend first-time sign-in for everyone.
    pub magic_link_client_share_limiter: Arc<MagicLinkShareLimiter>,
    /// One account's share of the general pool on `request_email_change`. A
    /// separate instance from the client share, so the two keyspaces never meet.
    pub magic_link_account_share_limiter: Arc<MagicLinkShareLimiter>,
    /// Addresses that recently completed a sign-in here: on the anonymous
    /// magic-link path, the only ones allowed to fall back to the reserve once
    /// the general pool is spent. Written ONLY by `create_session`, after a
    /// consumed link has proven control of the address and every refusal has
    /// cleared, so an attacker can neither seed nor read it. Never an
    /// account-existence check.
    pub known_addresses: Arc<crate::known_addresses::KnownAddresses>,
    /// Boot-resolved platform-admin email allowlist. Empty means no admins and
    /// an unreachable admin surface, the safe default. A SEPARATE authorization
    /// axis from the per-net `authz::Role` hierarchy.
    pub admin_allowlist: Arc<Vec<String>>,
}

/// Net definitions and what hangs off them: schedules, delivery settings, favorites, discovery.
#[derive(Clone)]
pub struct NetsState {
    /// Net-definition storage.
    pub net_definitions: Arc<dyn NetDefinitionStore + Send + Sync>,
    /// Net schedule + planned-occurrence storage.
    pub schedules: Arc<dyn ScheduleStore + Send + Sync>,
    /// Per-net delivery-config storage: email/webhook targets and the HMAC secret.
    pub delivery_configs: Arc<dyn DeliveryConfigStore + Send + Sync>,
    /// Public discovery read model.
    pub discovery: Arc<dyn DiscoveryStore + Send + Sync>,
    /// Per-account favorites storage — the "My Nets" bookmark list.
    pub favorites: Arc<dyn FavoriteStore + Send + Sync>,
    /// Per-account favorite-write limiter.
    pub favorite_limiter: Arc<FavoriteRateLimiter>,
    /// Per-account favorites-read limiter: a SEPARATE bucket from
    /// `favorite_limiter`, so a read never spends the write budget.
    pub favorites_read_limiter: Arc<FavoritesReadRateLimiter>,
    /// Per-account net-creation limiter; a denial is a 429 + `Retry-After`.
    pub net_creation_limiter: Arc<NetCreationRateLimiter>,
    /// Boot-resolved cap on active (non-archived) nets one account may own
    /// (`MAX_NETS_PER_USER`, default 7).
    pub max_nets_per_user: usize,
    /// Boot-resolved cap on owners per net (`MAX_OWNERS_PER_NET`, default 5).
    pub max_owners_per_net: usize,
}

/// Running sessions: their storage, sockets, locks and presence.
#[derive(Clone)]
pub struct LiveState {
    /// Net-session snapshot/projection storage.
    pub net_sessions: Arc<dyn NetSessionStore + Send + Sync>,
    /// The writes to a live session's roster, cursor, notes and frequency. The
    /// same repository as `net_sessions`, behind its second port.
    pub session_writes: Arc<dyn SessionWriteStore + Send + Sync>,
    /// Per-net session role-grant storage: the object-level authorization seam.
    pub net_session_roles: Arc<dyn SessionRoleStore + Send + Sync>,
    /// Append-only session event log.
    pub session_events: Arc<dyn SessionEventStore + Send + Sync>,
    /// Per-net-definition roster-memory projection: the prefill read model the
    /// check-in autofill reads while a callsign is being typed.
    pub roster_memory: Arc<dyn RosterMemoryStore + Send + Sync>,
    /// Participant self-check-in write limiter. Account-keyed, NOT IP-keyed, so
    /// NAT'd participants keep independent buckets; the staff `LogCheckIn` path
    /// is UNGOVERNED.
    pub self_check_in_limiter: Arc<SelfCheckInRateLimiter>,
    /// Per-account session-start limiter; a denial is a 429 + `Retry-After`.
    /// Every close mails the summary recipients, so this bounds how often one
    /// account can make the instance send that mail.
    pub session_start_limiter: Arc<SessionStartRateLimiter>,
    /// Per-session broadcast fan-out for the live WS transport. Writers
    /// `publish` strictly post-commit; WS tasks `subscribe`. The seam a
    /// multi-process deployment swaps for Valkey.
    pub hub: Arc<crate::ws::hub::SessionHub>,
    /// Advisory editing-lease store the detail modal acquires, renews and
    /// releases over HTTP. In-memory only: never persisted, never on the wire.
    pub session_locks: Arc<crate::ws::locks::SessionLocks>,
    /// Heartbeat store fed by every open console for its own account. The presence
    /// monitor reads the active NCS's to detect stalls. Never persisted, never on the
    /// wire.
    pub session_presence: Arc<crate::ws::presence::SessionPresence>,
    /// WS keepalive-Ping and owner-authorization-recheck cadence. A field rather
    /// than a `const` so tests can shrink it and prove the periodic
    /// re-authorization eviction without a real 30-second wait.
    pub ws_keepalive_interval: std::time::Duration,
    /// The live-socket cap both WebSocket upgrades draw on.
    pub socket_cap: Arc<crate::ws::cap::SocketCap>,
    /// Test-only sink for commit→WS-send propagation samples. `None` in
    /// production, where the measurement point emits via `tracing`; a
    /// per-live-send `Option` check is the only production cost.
    pub ws_latency_sink: Option<Arc<std::sync::Mutex<Vec<std::time::Duration>>>>,
    /// Test-only sink for each enrichment task's terminal outcome. `None` in
    /// production, where the outcome goes to `tracing`; a per-task `Option`
    /// check is the only production cost.
    pub enrichment_sink: Option<crate::enrichment::EnrichmentSink>,
    /// Test-only wait before each commit's publish. `None` in production.
    pub commit_publish_delay: Option<std::time::Duration>,
    /// Test-only: every commit's publish panics. `false` in production.
    pub commit_publish_panics: bool,
}

/// Callbook lookups and the credentials they use.
#[derive(Clone)]
pub struct LookupState {
    /// Per-account QRZ credential storage: opaque sealed bytes only, so the
    /// plaintext never reaches this repo.
    pub qrz_credentials: Arc<dyn QrzCredentialStore + Send + Sync>,
    /// Envelope-encryption cipher for QRZ credentials, built once from the
    /// config-resolved KEK. The default is fail-closed: with no KEK every
    /// `seal`/`open` returns `KekUnavailable`, so an instance still boots and
    /// serves every non-QRZ route while the QRZ endpoints answer 503.
    pub credential_cipher: Arc<dyn CredentialCipher + Send + Sync>,
    /// Per-account callbook-lookup limiter, so a scripted flood cannot hammer
    /// the upstream providers or the shared egress client. Over-threshold
    /// degrades to no lookup, never a 429.
    pub lookup_limiter: Arc<LookupRateLimiter>,
    /// In-process TTL cache for callbook lookups, shared process-wide so a
    /// repeat lookup of the same callsign costs no second upstream call.
    pub lookup_cache: Arc<LookupCache>,
    /// Persisted QRZ callbook-lookup adapter, built ONCE so its session-key
    /// cache survives across [`AppState::lookup_service`] calls. Rebuilding it per
    /// call forces a fresh QRZ login on every lookup.
    pub qrz_lookup_provider: Arc<dyn LookupProvider + Send + Sync>,
    /// Persisted hamcall.dev adapter. Stateless, but stored beside
    /// `qrz_lookup_provider` so both are rebuilt together when the egress is swapped.
    pub hamcall_lookup_provider: Arc<dyn LookupProvider + Send + Sync>,
}

/// What leaves the instance: mail, webhooks and the on-close queue.
#[derive(Clone)]
pub struct DeliveryState {
    /// Durable on-close delivery legs: the debt `close()` records in its own
    /// transaction and the sweeper pays off.
    pub delivery_jobs: Arc<dyn DeliveryJobStore + Send + Sync>,
    /// Outbound mail port.
    pub mailer: Arc<dyn Mailer + Send + Sync>,
    /// SSRF-safe outbound HTTP client. It re-resolves and re-pins the target IP
    /// AT DELIVERY TIME, which is the real SSRF control; the config-time
    /// `validate_egress_url` is necessary but not sufficient. A trait object so
    /// tests can supply a capturing fake.
    pub egress: Arc<dyn Egress + Send + Sync>,
    /// Bounds concurrent in-flight on-close deliveries. Built ONCE here and
    /// threaded into every [`crate::delivery::DeliveryService`] this state hands
    /// out, so the bound is process-wide rather than reset per instance.
    pub delivery_concurrency: Arc<tokio::sync::Semaphore>,
    /// Instance-wide budget for on-close summary mail, one cell per recipient
    /// per close; a retry draws nothing.
    /// A separate pool from the two magic-link ones, so summaries never compete
    /// with sign-in. Every [`AppState::delivery_service`] clone shares it, so
    /// operator close, auto-close and the sweeper draw on one bucket.
    pub summary_mail_limiter: Arc<MagicLinkAggregateLimiter>,
}

/// Abuse reports, admin search and the audit log.
#[derive(Clone)]
pub struct ModerationState {
    /// Public abuse-report storage: the queue an admin actions.
    pub abuse_reports: Arc<dyn AbuseReportStore + Send + Sync>,
    /// Bounded object search behind the admin dashboard.
    pub admin_search: Arc<dyn AdminSearchStore + Send + Sync>,
    /// Append-only audit log: actor, action, target and timestamp, PII- and
    /// secret-free.
    pub audit_log: Arc<dyn AuditLogStore + Send + Sync>,
    /// Abuse-report submission limiter. IP-keyed, because the reporter may have
    /// no account; a denial is a 429 + `Retry-After`.
    pub abuse_report_limiter: Arc<AbuseReportRateLimiter>,
}

/// What the whole process shares: clock, shutdown, bounds and instance settings.
#[derive(Clone)]
pub struct RuntimeState {
    /// The database half of `GET /healthz`.
    pub health: Arc<dyn HealthStore + Send + Sync>,
    /// Injected time source.
    pub clock: Arc<dyn Clock + Send + Sync>,
    /// Base URL emailed links point at (no trailing slash).
    pub public_base_url: String,
    /// Boot-resolved `TRUSTED_PROXIES`: whose forwarded headers every IP-keyed
    /// limiter believes. Unset by default.
    pub trusted_proxies: Arc<client_ip::TrustedProxies>,
    /// The honeypot and timing gate on signup and net creation. Disabled, a
    /// no-op that admits everything, unless `BOT_MITIGATION_SECRET` is set.
    pub bot_mitigation: Arc<crate::bot_mitigation::BotMitigation>,
    /// How long one request may run before it answers 503. A field rather than
    /// a `const` so a test can prove the bound without a 30-second wait.
    pub request_timeout: std::time::Duration,
    /// Blob storage for uploaded avatars. The default is FAIL-CLOSED: an
    /// instance that never installs a store still boots and serves everything
    /// else, with avatar upload answering 503 rather than pretending to save.
    pub avatar_store: Arc<dyn AvatarStore + Send + Sync>,
    /// Public instance settings served by `GET /api/app-config`. All-unset by
    /// default, so a self-hoster gets no analytics and no donation link unless
    /// they opt in. Nothing secret may be added: it ships to every visitor.
    pub app_config: Arc<crate::config::AppConfig>,
    /// The process's shutdown handle: cancelled once by `main` on a stop
    /// signal, watched by every WebSocket task and delivery attempt, and waited
    /// on by the drain. `AppState::new` makes a fresh one, so a test's state is
    /// never cancelled by another's.
    pub shutdown: crate::shutdown::Shutdown,
}

/// Everything the server is put together from. Handlers take the sub-states and
/// services they use, never this.
#[derive(Clone)]
pub struct AppState {
    /// Accounts, sign-in, consent, and who is an admin.
    pub identity: IdentityState,
    /// Net definitions and what hangs off them: schedules, delivery settings, favorites, discovery.
    pub nets: NetsState,
    /// Running sessions: their storage, sockets, locks and presence.
    pub live: LiveState,
    /// Callbook lookups and the credentials they use.
    pub lookup: LookupState,
    /// What leaves the instance: mail, webhooks and the on-close queue.
    pub delivery: DeliveryState,
    /// Abuse reports, admin search and the audit log.
    pub moderation: ModerationState,
    /// What the whole process shares: clock, shutdown, bounds and instance settings.
    pub runtime: RuntimeState,
}

impl AppState {
    /// Wires the repos over one pool with the system clock.
    pub fn new(
        pool: sqlx::PgPool,
        mailer: Arc<dyn Mailer + Send + Sync>,
        public_base_url: String,
    ) -> Self {
        use netroll_adapters::pg::abuse_reports::AbuseReportRepo;
        use netroll_adapters::pg::accounts::AccountRepo;
        use netroll_adapters::pg::admin_search::AdminSearchRepo;
        use netroll_adapters::pg::audit_log::AuditLogRepo;
        use netroll_adapters::pg::consents::ConsentRepo;
        use netroll_adapters::pg::delivery_configs::DeliveryConfigRepo;
        use netroll_adapters::pg::delivery_jobs::DeliveryJobRepo;
        use netroll_adapters::pg::discovery::DiscoveryRepo;
        use netroll_adapters::pg::email_changes::EmailChangeRepo;
        use netroll_adapters::pg::favorites::FavoritesRepo;
        use netroll_adapters::pg::health::HealthRepo;
        use netroll_adapters::pg::magic_links::MagicLinkRepo;
        use netroll_adapters::pg::net_definitions::NetDefinitionRepo;
        use netroll_adapters::pg::net_session_roles::NetSessionRoleRepo;
        use netroll_adapters::pg::net_sessions::NetSessionRepo;
        use netroll_adapters::pg::qrz_credentials::QrzCredentialRepo;
        use netroll_adapters::pg::roster_memory::RosterMemoryRepo;
        use netroll_adapters::pg::schedules::ScheduleRepo;
        use netroll_adapters::pg::session_events::SessionEventLog;
        use netroll_adapters::pg::sessions::SessionRepo;

        let clock: Arc<dyn Clock + Send + Sync> = Arc::new(SystemClock);
        // Fail-closed, like the avatar store: nothing leaves this process
        // until `for_production` installs the SSRF-safe client.
        let egress: Arc<dyn Egress + Send + Sync> = Arc::new(UninstalledEgress);
        let qrz_lookup_provider: Arc<dyn LookupProvider + Send + Sync> =
            Arc::new(QrzLookupProvider::new(egress.clone()));
        let hamcall_lookup_provider: Arc<dyn LookupProvider + Send + Sync> =
            Arc::new(HamcallLookupProvider::new(egress.clone()));
        let net_sessions = NetSessionRepo::new(pool.clone());
        Self {
            identity: IdentityState {
                accounts: Arc::new(AccountRepo::new(pool.clone())),
                magic_links: Arc::new(MagicLinkRepo::new(pool.clone())),
                email_changes: Arc::new(EmailChangeRepo::new(pool.clone())),
                sessions: Arc::new(SessionRepo::new(pool.clone())),
                consents: Arc::new(ConsentRepo::new(pool.clone())),
                email_limiter: Arc::new(EmailRateLimiter::default()),
                email_change_limiter: Arc::new(EmailChangeRateLimiter::default()),
                // Mirrors the config resolver's fallback, so the default has one source.
                magic_link_aggregate_limiter: Arc::new(MagicLinkAggregateLimiter::default()),
                // A SEPARATE bucket from the general pool above.
                magic_link_reserve_limiter: Arc::new(MagicLinkAggregateLimiter::reserve_default()),
                magic_link_client_share_limiter: Arc::new(MagicLinkShareLimiter::default()),
                magic_link_account_share_limiter: Arc::new(MagicLinkShareLimiter::default()),
                known_addresses: Arc::new(crate::known_addresses::KnownAddresses::new()),
                // No admins configured: the admin surface is unreachable until
                // `main` installs the allowlist.
                admin_allowlist: Arc::new(Vec::new()),
            },
            nets: NetsState {
                net_definitions: Arc::new(NetDefinitionRepo::new(pool.clone())),
                schedules: Arc::new(ScheduleRepo::new(pool.clone())),
                delivery_configs: Arc::new(DeliveryConfigRepo::new(pool.clone())),
                discovery: Arc::new(DiscoveryRepo::new(pool.clone())),
                favorites: Arc::new(FavoritesRepo::new(pool.clone())),
                favorite_limiter: Arc::new(FavoriteRateLimiter::default()),
                favorites_read_limiter: Arc::new(FavoritesReadRateLimiter::default()),
                net_creation_limiter: Arc::new(NetCreationRateLimiter::default()),
                // Mirror the config resolver's fallbacks, so each default has one source.
                max_nets_per_user: crate::config::resolve_max_nets_per_user(None)
                    .expect("None resolves to the default cap"),
                max_owners_per_net: crate::config::resolve_max_owners_per_net(None)
                    .expect("None resolves to the default cap"),
            },
            live: LiveState {
                net_sessions: Arc::new(net_sessions.clone()),
                session_writes: Arc::new(net_sessions),
                net_session_roles: Arc::new(NetSessionRoleRepo::new(pool.clone())),
                roster_memory: Arc::new(RosterMemoryRepo::new(pool.clone())),
                session_events: Arc::new(SessionEventLog::new(pool.clone())),
                self_check_in_limiter: Arc::new(SelfCheckInRateLimiter::default()),
                session_start_limiter: Arc::new(SessionStartRateLimiter::default()),
                hub: Arc::new(crate::ws::hub::SessionHub::new()),
                session_locks: Arc::new(crate::ws::locks::SessionLocks::new()),
                session_presence: Arc::new(crate::ws::presence::SessionPresence::new()),
                ws_keepalive_interval: std::time::Duration::from_secs(30),
                socket_cap: Arc::new(crate::ws::cap::SocketCap::default()),
                ws_latency_sink: None,
                enrichment_sink: None,
                commit_publish_delay: None,
                commit_publish_panics: false,
            },
            lookup: LookupState {
                qrz_credentials: Arc::new(QrzCredentialRepo::new(pool.clone())),
                qrz_lookup_provider,
                hamcall_lookup_provider,
                // Fail-closed: with no KEK, seal/open return `KekUnavailable`.
                credential_cipher: Arc::new(EnvelopeCipher::new(None)),
                lookup_cache: Arc::new(LookupCache::new(clock.clone())),
                lookup_limiter: Arc::new(LookupRateLimiter::default()),
            },
            delivery: DeliveryState {
                delivery_jobs: Arc::new(DeliveryJobRepo::new(pool.clone())),
                mailer,
                egress,
                delivery_concurrency: Arc::new(tokio::sync::Semaphore::new(
                    crate::delivery::MAX_CONCURRENT_DELIVERIES,
                )),
                summary_mail_limiter: Arc::new(MagicLinkAggregateLimiter::summary_default()),
            },
            moderation: ModerationState {
                abuse_reports: Arc::new(AbuseReportRepo::new(pool.clone())),
                admin_search: Arc::new(AdminSearchRepo::new(pool.clone())),
                audit_log: Arc::new(AuditLogRepo::new(pool.clone())),
                abuse_report_limiter: Arc::new(AbuseReportRateLimiter::default()),
            },
            runtime: RuntimeState {
                health: Arc::new(HealthRepo::new(pool)),
                clock,
                public_base_url,
                trusted_proxies: Arc::new(client_ip::TrustedProxies::unset()),
                // Fail-closed: boot, serve, and refuse the one feature whose
                // dependency is missing.
                avatar_store: Arc::new(avatar::UnavailableAvatarStore),
                // All integrations off until `main` installs the resolved settings.
                app_config: Arc::new(crate::config::AppConfig::default()),
                // Disabled: signup and net creation admit everything until a
                // secret is configured.
                bot_mitigation: Arc::new(crate::bot_mitigation::BotMitigation::disabled()),
                request_timeout: bounds::REQUEST_TIMEOUT,
                shutdown: crate::shutdown::Shutdown::new(),
            },
        }
    }

    fn session_access(&self) -> SessionAccess {
        SessionAccess {
            net_sessions: self.live.net_sessions.clone(),
            net_session_roles: self.live.net_session_roles.clone(),
            net_definitions: self.nets.net_definitions.clone(),
        }
    }

    /// Builds the publisher every committed write goes through. Arc and pool
    /// clones only.
    pub fn commit_publisher(&self) -> crate::ws::publisher::CommitPublisher {
        crate::ws::publisher::CommitPublisher::new(
            self.live.hub.clone(),
            self.live.session_events.clone(),
        )
        .with_delay_for_tests(self.live.commit_publish_delay)
        .with_panic_for_tests(self.live.commit_publish_panics)
    }

    /// Builds the shared on-close deliverer. Arc clones only. BOTH close paths
    /// build it from here, so there is one definition and an injected fake
    /// flows straight through.
    pub fn delivery_service(&self) -> crate::delivery::DeliveryService {
        crate::delivery::DeliveryService::new(
            self.live.net_sessions.clone(),
            self.live.session_events.clone(),
            self.nets.delivery_configs.clone(),
            self.delivery.delivery_jobs.clone(),
            self.identity.accounts.clone(),
            self.delivery.mailer.clone(),
            self.delivery.egress.clone(),
            self.runtime.clock.clone(),
            self.runtime.public_base_url.clone(),
            self.delivery.delivery_concurrency.clone(),
            self.delivery.summary_mail_limiter.clone(),
            self.runtime.shutdown.clone(),
        )
    }

    /// Builds the callbook [`LookupService`] over the persisted QRZ and hamcall
    /// adapters, both sharing ONE outbound client, plus the credential store,
    /// cipher, result cache and rate limiter. Arc clones only: the providers are
    /// built once and stored, because the QRZ session-key cache must survive
    /// across calls for session reuse to mean anything.
    pub fn lookup_service(&self) -> LookupService {
        LookupService::new(
            self.lookup.qrz_lookup_provider.clone(),
            self.lookup.hamcall_lookup_provider.clone(),
            self.lookup.qrz_credentials.clone(),
            self.lookup.credential_cipher.clone(),
            self.lookup.lookup_cache.clone(),
            self.lookup.lookup_limiter.clone(),
        )
    }

    /// The state `main` serves from: [`AppState::new`] with the SSRF-safe
    /// outbound client installed in place of the fail-closed default.
    pub fn for_production(
        pool: sqlx::PgPool,
        mailer: Arc<dyn Mailer + Send + Sync>,
        public_base_url: String,
    ) -> Result<Self, netroll_domain::egress::EgressError> {
        // Pure construction, no DNS or socket: a failure is a TLS/runtime fault
        // that must abort boot.
        let egress = SsrfSafeEgress::new()?;
        Ok(Self::new(pool, mailer, public_base_url).with_egress(Arc::new(egress)))
    }

    /// Installs the outbound HTTP client every webhook and callbook call goes
    /// through: [`AppState::for_production`] installs the SSRF-safe client, a
    /// test a scripted fake.
    /// Also rebuilds the lookup providers over it — otherwise the client is
    /// installed but unused, because the persisted providers still hold the
    /// fail-closed one `new` starts with.
    pub fn with_egress(mut self, egress: Arc<dyn Egress + Send + Sync>) -> Self {
        self.lookup.qrz_lookup_provider = Arc::new(QrzLookupProvider::new(egress.clone()));
        self.lookup.hamcall_lookup_provider = Arc::new(HamcallLookupProvider::new(egress.clone()));
        self.delivery.egress = egress;
        self
    }

    /// Installs the QRZ credential cipher built from the config-resolved KEK. A
    /// production wiring seam, not only a test one: the KEK comes from config,
    /// so the cipher is installed after `new` rather than constructed inline.
    pub fn with_credential_cipher(
        mut self,
        cipher: Arc<dyn CredentialCipher + Send + Sync>,
    ) -> Self {
        self.lookup.credential_cipher = cipher;
        self
    }

    /// Installs the boot-resolved resource caps.
    pub fn with_resource_caps(
        mut self,
        max_nets_per_user: usize,
        max_owners_per_net: usize,
    ) -> Self {
        self.nets.max_nets_per_user = max_nets_per_user;
        self.nets.max_owners_per_net = max_owners_per_net;
        self
    }

    /// Installs the boot-resolved instance-wide magic-link send cap. Replaces
    /// the limiter wholesale, resetting any budget already spent; harmless,
    /// because this is a boot-time seam.
    pub fn with_magic_link_aggregate_cap(mut self, sends_per_hour: u32) -> Self {
        self.identity.magic_link_aggregate_limiter =
            Arc::new(MagicLinkAggregateLimiter::per_hour(sends_per_hour));
        self
    }

    /// Installs the boot-resolved proven-control RESERVE budget. The same
    /// wholesale-replacement seam as [`AppState::with_magic_link_aggregate_cap`].
    pub fn with_magic_link_reserve_cap(mut self, sends_per_hour: u32) -> Self {
        self.identity.magic_link_reserve_limiter =
            Arc::new(MagicLinkAggregateLimiter::per_hour(sends_per_hour));
        self
    }

    /// Installs the boot-resolved summary-mail budget. The same
    /// wholesale-replacement seam as [`AppState::with_magic_link_aggregate_cap`];
    /// integration tests pin a small value so the budget is reachable.
    pub fn with_summary_mail_cap(mut self, sends_per_hour: u32) -> Self {
        self.delivery.summary_mail_limiter =
            Arc::new(MagicLinkAggregateLimiter::per_hour(sends_per_hour));
        self
    }

    /// Installs the bot-mitigation control: enabled when a secret is configured,
    /// disabled otherwise.
    pub fn with_bot_mitigation(
        mut self,
        bot_mitigation: crate::bot_mitigation::BotMitigation,
    ) -> Self {
        self.runtime.bot_mitigation = Arc::new(bot_mitigation);
        self
    }

    /// Installs the avatar blob store. `main` passes the filesystem store over
    /// the resolved `AVATAR_DIR`; integration tests pass one over a scratch
    /// directory. Without this the fail-closed default answers 503.
    pub fn with_avatar_store(mut self, store: Arc<dyn AvatarStore + Send + Sync>) -> Self {
        self.runtime.avatar_store = store;
        self
    }

    /// Installs the boot-resolved public instance settings (Plausible/Ko-fi).
    /// Everything here ships to every visitor — never put a secret in it.
    pub fn with_app_config(mut self, app_config: crate::config::AppConfig) -> Self {
        self.runtime.app_config = Arc::new(app_config);
        self
    }

    /// Installs the boot-resolved `TRUSTED_PROXIES` set.
    pub fn with_trusted_proxies(mut self, trusted_proxies: client_ip::TrustedProxies) -> Self {
        self.runtime.trusted_proxies = Arc::new(trusted_proxies);
        self
    }

    /// Installs the boot-resolved platform-admin email allowlist; empty means
    /// no admins.
    pub fn with_admin_allowlist(mut self, admin_allowlist: Vec<String>) -> Self {
        self.identity.admin_allowlist = Arc::new(admin_allowlist);
        self
    }

    /// Test-only override of the WS keepalive cadence, so a test can observe the
    /// owner-authorization re-check without a real 30-second wait. Not
    /// `#[cfg(test)]`-gated because integration tests are a separate crate.
    pub fn with_ws_keepalive_interval_for_tests(mut self, interval: std::time::Duration) -> Self {
        self.live.ws_keepalive_interval = interval;
        self
    }

    /// Test-only override of the request deadline, so a test can watch a
    /// request time out without a real 30-second wait.
    pub fn with_request_timeout_for_tests(mut self, timeout: std::time::Duration) -> Self {
        self.runtime.request_timeout = timeout;
        self
    }

    /// Test-only: makes every commit's publish wait `delay` first, so a test
    /// can let the request deadline pass between a commit and its publish.
    pub fn with_commit_publish_delay_for_tests(mut self, delay: std::time::Duration) -> Self {
        self.live.commit_publish_delay = Some(delay);
        self
    }

    /// Test-only: makes every commit's publish panic, so a test can watch what
    /// a request answers when its post-commit step fails that way.
    pub fn with_commit_publish_panic_for_tests(mut self) -> Self {
        self.live.commit_publish_panics = true;
        self
    }

    /// Test-only: replaces the live-socket cap with one admitting `global`
    /// sockets in all and `per_client` per client, so a test can fill it with
    /// a handful of sockets.
    pub fn with_socket_caps_for_tests(mut self, global: usize, per_client: usize) -> Self {
        self.live.socket_cap = Arc::new(crate::ws::cap::SocketCap::new(global, per_client));
        self
    }

    /// Test-only: captures each commit→WS-send propagation sample so a test can
    /// assert the real-time SLO against the exact server-side latencies.
    pub fn with_ws_latency_sink_for_tests(
        mut self,
        sink: Arc<std::sync::Mutex<Vec<std::time::Duration>>>,
    ) -> Self {
        self.live.ws_latency_sink = Some(sink);
        self
    }

    /// Test-only: captures each enrichment task's terminal outcome, so a test
    /// can wait for "ran and chose not to" rather than for silence.
    pub fn with_enrichment_sink_for_tests(
        mut self,
        sink: crate::enrichment::EnrichmentSink,
    ) -> Self {
        self.live.enrichment_sink = Some(sink);
        self
    }

    /// Test-only: replaces the callbook limiter, so a test can exhaust it in
    /// one call rather than thirty.
    pub fn with_lookup_limiter_for_tests(mut self, limiter: Arc<LookupRateLimiter>) -> Self {
        self.lookup.lookup_limiter = limiter;
        self
    }

    /// Test-only: replaces the session-start limiter, so a suite that starts
    /// more sessions on one account than the production burst is not throttled.
    pub fn with_session_start_limiter_for_tests(
        mut self,
        limiter: Arc<SessionStartRateLimiter>,
    ) -> Self {
        self.live.session_start_limiter = limiter;
        self
    }

    /// Test-only: replaces both general-pool shares with a burst of `burst`,
    /// so a suite whose sign-ins all arrive without a client address, and so
    /// share one key, is not throttled by a limiter it is not testing.
    pub fn with_magic_link_share_for_tests(mut self, burst: u32) -> Self {
        self.identity.magic_link_client_share_limiter =
            Arc::new(MagicLinkShareLimiter::with_burst_for_tests(burst));
        self.identity.magic_link_account_share_limiter =
            Arc::new(MagicLinkShareLimiter::with_burst_for_tests(burst));
        self
    }
}

impl FromRef<AppState> for IdentityState {
    fn from_ref(state: &AppState) -> Self {
        state.identity.clone()
    }
}

impl FromRef<AppState> for NetsState {
    fn from_ref(state: &AppState) -> Self {
        state.nets.clone()
    }
}

impl FromRef<AppState> for LiveState {
    fn from_ref(state: &AppState) -> Self {
        state.live.clone()
    }
}

impl FromRef<AppState> for LookupState {
    fn from_ref(state: &AppState) -> Self {
        state.lookup.clone()
    }
}

impl FromRef<AppState> for DeliveryState {
    fn from_ref(state: &AppState) -> Self {
        state.delivery.clone()
    }
}

impl FromRef<AppState> for ModerationState {
    fn from_ref(state: &AppState) -> Self {
        state.moderation.clone()
    }
}

impl FromRef<AppState> for RuntimeState {
    fn from_ref(state: &AppState) -> Self {
        state.runtime.clone()
    }
}

impl FromRef<AppState> for DeliveryService {
    fn from_ref(state: &AppState) -> Self {
        state.delivery_service()
    }
}

impl FromRef<AppState> for LookupService {
    fn from_ref(state: &AppState) -> Self {
        state.lookup_service()
    }
}

impl FromRef<AppState> for PostCommit {
    fn from_ref(state: &AppState) -> Self {
        Self::new(state.commit_publisher(), state.runtime.shutdown.clone())
    }
}

impl FromRef<AppState> for SessionReader {
    fn from_ref(state: &AppState) -> Self {
        Self::new(
            state.session_access(),
            state.live.session_events.clone(),
            state.identity.accounts.clone(),
        )
    }
}

impl FromRef<AppState> for AddCheckIn {
    fn from_ref(state: &AppState) -> Self {
        Self {
            access: state.session_access(),
            accounts: state.identity.accounts.clone(),
            session_events: state.live.session_events.clone(),
            session_writes: state.live.session_writes.clone(),
            self_check_in_limiter: state.live.self_check_in_limiter.clone(),
            clock: state.runtime.clock.clone(),
            enricher: Enricher::from_ref(state),
            post_commit: PostCommit::from_ref(state),
        }
    }
}

impl FromRef<AppState> for EditCheckIn {
    fn from_ref(state: &AppState) -> Self {
        Self {
            access: state.session_access(),
            session_events: state.live.session_events.clone(),
            session_writes: state.live.session_writes.clone(),
            session_locks: state.live.session_locks.clone(),
            clock: state.runtime.clock.clone(),
            post_commit: PostCommit::from_ref(state),
        }
    }
}

impl FromRef<AppState> for OwnerSocket {
    fn from_ref(state: &AppState) -> Self {
        Self {
            access: state.session_access(),
            accounts: state.identity.accounts.clone(),
            session_events: state.live.session_events.clone(),
            hub: state.live.hub.clone(),
            session_locks: state.live.session_locks.clone(),
            session_presence: state.live.session_presence.clone(),
            clock: state.runtime.clock.clone(),
        }
    }
}

impl FromRef<AppState> for Enricher {
    fn from_ref(state: &AppState) -> Self {
        Self::new(
            state.identity.accounts.clone(),
            state.live.roster_memory.clone(),
            state.live.session_writes.clone(),
            state.lookup_service(),
            state.commit_publisher(),
            state.runtime.clock.clone(),
            state.live.enrichment_sink.clone(),
        )
    }
}
