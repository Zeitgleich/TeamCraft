//! Entry point: configuration, logging, database, then serve.

use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use rand_core::{OsRng, RngCore};
use secrecy::{ExposeSecret, SecretString};
use teamcraft_db::{Database, DatabaseOptions, DbError, SnowflakeGenerator};
use teamcraft_net::retry::{Jitter, RetryPolicy as RetryPolicyNet};
use teamcraft_ops::metrics::{bind_metrics, spawn_metrics_endpoint, with_http_metrics};
use teamcraft_ops::{DEFAULT_TIMEOUT, probe, probe_target, shutdown_signal};
use teamcraft_proto::{DependencyName, PushProvider};
use teamcraft_server::auth::{
  HttpJwkSource, JwksCache, JwksCacheOptions, Revocations, RoleMapping, TokenValidator, ValidatorOptions,
};
use teamcraft_server::brand::{BrandInputs, BrandStore};
use teamcraft_server::config::{CONFIG_PATH_ENV, Config, DatabaseConfig, WebhooksConfig};
use teamcraft_server::dependencies::{Dependencies, DependencyOptions, TokioClock};
use teamcraft_server::drain::Drain;
use teamcraft_server::error::ApiError;
use teamcraft_server::gateway::{Hub, HubOptions};
use teamcraft_server::health::{self, HealthMonitor, JobSchedule, JobSchedules};
use teamcraft_server::listener::bind_listener;
use teamcraft_server::logging;
use teamcraft_server::meetings::mailer::Mailer;
use teamcraft_server::meetings::{MeetingBackends, MeetingService};
use teamcraft_server::metrics::{BackgroundJob, MetricsConfig, ServerMetrics};
use teamcraft_server::push::crypto::VapidKey;
use teamcraft_server::push::{
  APNS_PRODUCTION_URL, APNS_SANDBOX_URL, ApnsSender, ApnsSettings, FCM_BASE_URL, FCM_CERTIFICATES_URL_PREFIX,
  FcmSender, FcmSettings, GatewayBinding, GatewayClient, GatewaySettings, PushDispatcher, ServiceAccount,
  UnifiedPushSender, Vapid, WebPushSender, load_or_create_gateway_key, parse_gateway_key,
  spawn_retry_workers,
};
use teamcraft_server::rendezvous::RendezvousHub;
use teamcraft_server::router::router;
use teamcraft_server::runtime::mail_status::MailStatus;
use teamcraft_server::runtime::{SettingsCell, Slot, settings_key};
use teamcraft_server::security::RateLimits;
use teamcraft_server::services::calls::{self, CallService};
use teamcraft_server::services::local_accounts::LocalAuth;
use teamcraft_server::services::permission_scheme::{self, SchemeStore};
use teamcraft_server::services::presence::{self, refresh_presence};
use teamcraft_server::services::scheduled_messages;
use teamcraft_server::services::session::{self, PolicyHolder};
use teamcraft_server::services::{
  admin, admin_join_requests, attachments, backgrounds, brand_mail, brands, conversations, email_digest,
  email_reminders, guests, inactivity, key_packages, mail_settings, meeting_guests, meeting_notices, oidc,
  retention, runtime_settings, storage_cleanup, urgent,
};
use teamcraft_server::state::{
  AppState, MeetingMailConfig, OidcSyncSettings, PushSettings, PushTtls, RetryPolicy, Settings,
  SignInSettings,
};
use teamcraft_server::storage::BlobStore;
use tracing::{info, warn};

const SESSION_SWEEP_INTERVAL: Duration = Duration::from_secs(30);
/// How often the server looks for meeting reminders that are due.
const MEETING_NOTICE_PERIOD: Duration = Duration::from_secs(20);
/// How often the server looks for calendar e-mail reminders that are due: a mail is at most this
/// late, and a pass with nothing due is one indexed query.
const EMAIL_REMINDER_PERIOD: Duration = Duration::from_secs(30);
const BACKGROUND_SWEEP_INTERVAL: Duration = Duration::from_secs(600);
/// `[storage].max_attachment_bytes` when there is no storage (attachments are off then anyway).
const DEFAULT_MAX_ATTACHMENT_BYTES: u64 = 100 * 1024 * 1024;
/// Message partitions are created months ahead; checking twice a day is plenty.
const PARTITION_MAINTENANCE_INTERVAL: Duration = Duration::from_secs(12 * 3600);
/// Backoff while the database is unreachable at startup (the shared policy, with jitter, so a
/// fleet restarted together doesn't knock in lock-step).
const STARTUP_RETRY: RetryPolicyNet = RetryPolicyNet::new(Duration::from_secs(1), Duration::from_secs(15));

fn main() -> ExitCode {
  if std::env::args().nth(1).as_deref() == Some("healthcheck") {
    return healthcheck();
  }
  match run() {
    Ok(()) => ExitCode::SUCCESS,
    Err(error) => {
      // Logging may not be initialised yet, so report on stderr directly.
      let _ = writeln!(std::io::stderr(), "teamcraft-server failed: {error:#}");
      ExitCode::FAILURE
    },
  }
}

/// `teamcraft-server healthcheck [--ready]`: probes the running server's `/healthz` (or `/readyz`
/// with `--ready`) on its own listen address. For the container `HEALTHCHECK`; the image has no curl.
fn healthcheck() -> ExitCode {
  let path = if std::env::args().any(|arg| arg == "--ready") {
    "/readyz"
  } else {
    "/healthz"
  };
  let result = Config::load(config_path().as_deref())
    .map_err(anyhow::Error::from)
    .and_then(|config| {
      probe(probe_target(config.server.listen_addr), path, DEFAULT_TIMEOUT).map_err(anyhow::Error::from)
    });
  match result {
    Ok(()) => ExitCode::SUCCESS,
    Err(error) => {
      let _ = writeln!(std::io::stderr(), "unhealthy: {error:#}");
      ExitCode::FAILURE
    },
  }
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
  let mut config = Config::load(config_path().as_deref()).context("loading configuration")?;
  allow_web_connections(&mut config);
  config
    .web
    .validate()
    .map_err(anyhow::Error::msg)
    .context("checking [web]")?;
  config
    .security
    .validate()
    .map_err(anyhow::Error::msg)
    .context("checking [security]")?;
  config
    .oidc
    .validate()
    .map_err(anyhow::Error::msg)
    .context("checking [oidc]")?;
  config
    .limits
    .validate()
    .map_err(anyhow::Error::msg)
    .context("checking [limits]")?;
  config
    .integration
    .validate()
    .map_err(anyhow::Error::msg)
    .context("checking [integration]")?;
  let brands = BrandStore::new(BrandInputs {
    branding: config.branding.clone(),
    config_brands: config.brands.clone(),
    web: config.web.clone(),
    mail: config.mail.clone(),
  })
  .context("checking [branding] and [[brands]]")?;
  let maybe_settings_key =
    settings_key::load(&config.secrets).context("loading the settings key ([secrets])")?;
  logging::init(&config.logging)?;
  if config.mail.smtp.is_some()
    && config
      .meetings
      .as_ref()
      .is_some_and(|meetings| meetings.smtp.is_some())
  {
    warn!(
      "[meetings.smtp] is ignored: all mail goes through [mail.smtp] (or the admin console's mail server)"
    );
  }

  let dependencies = Arc::new(Dependencies::new(
    DependencyOptions::from(&config.dependencies),
    Arc::new(TokioClock),
  ));
  // Listed first in /readyz: it decides readiness.
  dependencies.guard(DependencyName::Database);
  // One deadline for the whole start: a database that comes and goes while the server starts
  // (a failover, a restart) is waited for instead of exiting into a crash loop.
  let startup_deadline = tokio::time::Instant::now() + config.database.startup_wait();
  let database = connect_database(&config.database, startup_deadline)
    .await
    .context("connecting to the database")?;
  with_startup_retries("running migrations", startup_deadline, || async {
    Ok(database.migrate().await?)
  })
  .await?;
  with_startup_retries("creating message partitions", startup_deadline, || async {
    Ok(
      database
        .ensure_partitions(config.server.partitions_ahead_months)
        .await?,
    )
  })
  .await?;

  anyhow::ensure!(
    config.server.worker_id != teamcraft_proto::IMPORT_WORKER,
    "server.worker_id {} is reserved for imported messages",
    teamcraft_proto::IMPORT_WORKER
  );
  // Filled from the admin console's settings or the configuration once the database is read.
  let mailer: Arc<Slot<dyn Mailer>> = Arc::default();
  let maybe_oidc_sync = build_oidc_sync(&config)?;
  let has_oidc_sync = maybe_oidc_sync.is_some();
  let state = AppState {
    database,
    validator: Arc::new(build_validator(&config, &dependencies)?),
    ids: Arc::new(SnowflakeGenerator::new(config.server.worker_id).context("invalid server.worker_id")?),
    push: Arc::new(build_push(&config, &dependencies)?),
    push_tracker: Arc::default(),
    revocations: Arc::new(Revocations::default()),
    hub: Arc::new(Hub::new(HubOptions {
      resume_window: Duration::from_secs(config.gateway.resume_window_secs),
      buffer_events: config.gateway.resume_buffer_events,
      buffer_bytes: config.gateway.resume_buffer_bytes,
      max_total_buffer_bytes: config.gateway.max_buffered_bytes,
      max_sessions_per_device: config.gateway.max_sessions_per_device,
      max_sessions_per_user: config.gateway.max_sessions_per_user,
      attention_lease: Duration::from_secs(config.notifications.attention_lease_secs),
      desktop_activity_window: Duration::from_secs(config.notifications.desktop_activity_secs),
    })),
    rendezvous: Arc::new(RendezvousHub::new(&config.rendezvous)),
    drain: Arc::default(),
    dependencies: dependencies.clone(),
    maybe_blob_store: config
      .storage
      .as_ref()
      .map(BlobStore::new)
      .transpose()
      .context("configuring attachment storage")?
      .map(|store| Arc::new(store.with_guard(dependencies.guard(DependencyName::ObjectStorage)))),
    maybe_calls: config
      .calls
      .as_ref()
      .map(CallService::from_config)
      .transpose()
      .context("configuring calls")?
      .map(|calls| Arc::new(calls.with_dependency_guard(dependencies.guard(DependencyName::Sfu)))),
    maybe_meetings: build_meetings(&config, &mailer)?.map(Arc::new),
    maybe_local: build_local_auth(&config)?.map(Arc::new),
    mailer,
    mail_status: Arc::new(MailStatus::default()),
    brand_mail: Arc::default(),
    maybe_settings_key: maybe_settings_key.map(Arc::new),
    settings_lock: Arc::default(),
    dpop: Arc::default(),
    policy: Arc::new(PolicyHolder::default()),
    scheme: Arc::new(SchemeStore::default()),
    settings: Arc::new(SettingsCell::new(Settings {
      maybe_oidc_sync,
      is_oidc_sync_switched_off: config.oidc.sync.maybe_client_secret.is_some()
        && !config.oidc.sync.is_requested(),
      policy: config.policy.clone(),
      limits: config.limits.clone(),
      gateway: config.gateway.clone(),
      rendezvous: config.rendezvous.clone(),
      retention: config.retention.clone(),
      notifications: config.notifications.clone(),
      integration: config.integration.clone(),
      web: config.web.clone(),
      security: config.security.clone(),
      guests: config.guests.clone(),
      inactivity: config.inactivity.clone(),
      mail: config.mail.clone(),
      local_accounts: config.local_accounts.clone(),
      sign_in_page: config.sign_in_page.clone(),
      presence: config.presence.clone(),
      shares: config.shares.clone(),
      // Each worker holds a pooled connection while it sends: at most half the pool.
      webhooks: WebhooksConfig {
        workers: config.webhooks.workers.clamp(
          1,
          usize::try_from(config.database.max_connections / 2)
            .unwrap_or(1)
            .max(1),
        ),
        ..config.webhooks.clone()
      },
      scim: config.scim.clone(),
      maybe_organization_claim: config.oidc.maybe_organization_claim.clone(),
      sign_in: SignInSettings::new(
        config.oidc.issuer.clone(),
        config.oidc.client_id.clone(),
        &config.oidc.app_scopes,
        config.oidc.maybe_app_redirect_uris.clone(),
      ),
      branding: config.branding.clone(),
      brands: config.brands.clone(),
      push: push_settings(&config),
      token_binding: teamcraft_proto::TokenBindingSettings::default(),
      app_links: teamcraft_proto::AppLinkSettings::default(),
      health_alerts: teamcraft_proto::HealthAlertSettings::default(),
      holidays: teamcraft_proto::HolidaySettings::default(),
      crash_reports: teamcraft_proto::CrashReportSettings::default(),
      max_attachment_bytes: config
        .storage
        .as_ref()
        .map_or(DEFAULT_MAX_ATTACHMENT_BYTES, |storage| {
          storage.max_attachment_bytes
        }),
      meeting_mail: config
        .meetings
        .as_ref()
        .map_or_else(MeetingMailConfig::default, |meetings| MeetingMailConfig {
          max_invitees: meetings.max_invitees,
          texts: meetings.mail_texts.clone(),
        }),
      maybe_mail_seed: config.mail.smtp.clone().or_else(|| {
        config
          .meetings
          .as_ref()
          .and_then(|meetings| meetings.smtp.clone())
      }),
    })),
    rate_limits: Arc::new(RateLimits::new(&config.security.rate_limits)),
    directory_filters: Arc::default(),
    brands: Arc::new(brands),
    image_decodes: Arc::new(tokio::sync::Semaphore::new(
      config.limits.max_concurrent_image_decodes.max(1),
    )),
    metrics: Arc::new(ServerMetrics::new().context("setting up the metrics")?),
    oidc_sync: Arc::default(),
    health: Arc::new(HealthMonitor::new(
      config.health.clone(),
      job_schedules(&config, has_oidc_sync),
      time::OffsetDateTime::now_utc(),
    )),
    holiday_feed: Arc::default(),
    provider_pictures: Arc::new(
      teamcraft_server::services::provider_avatars::ProviderPictures::new(
        config.limits.max_concurrent_avatar_imports,
      ),
    ),
    crash_relay: Arc::new(
      teamcraft_server::services::crash_reports::CrashRelay::new(false)
        .context("building the crash reports relay client")?,
    ),
    webhooks: Arc::new(
      teamcraft_server::webhooks::WebhookDispatcher::new(&config.webhooks)
        .context("building the webhook client")?,
    ),
  };
  with_startup_retries("loading the settings", startup_deadline, || {
    load_runtime_settings(&state)
  })
  .await?;
  teamcraft_server::services::crash_reports::install_panic_hook(state.clone());
  teamcraft_server::services::crash_reports::spawn_trace_sender(state.clone());
  spawn_session_sweeper(state.clone());
  if state.settings.get().maybe_oidc_sync.is_some() {
    spawn_oidc_sync(
      state.clone(),
      Duration::from_secs(config.oidc.sync.initial_delay_secs),
      Duration::from_secs(config.oidc.sync.interval_secs),
      Duration::from_secs(config.oidc.sync.event_min_gap_secs),
    );
  }
  if config.retention.is_enabled {
    spawn_retention_job(state.clone());
  }
  with_startup_retries("loading the permission scheme", startup_deadline, || async {
    Ok(permission_scheme::load_scheme(&state).await?)
  })
  .await?;
  with_startup_retries("loading the workspace policy", startup_deadline, || async {
    Ok(session::load_policy(&state).await?)
  })
  .await?;
  spawn_urgent_scheduler(state.clone());
  spawn_meeting_notices(state.clone());
  spawn_scheduled_messages(state.clone());
  spawn_email_digests(state.clone());
  spawn_email_reminders(state.clone());
  spawn_account_housekeeping(state.clone());
  spawn_inactivity_housekeeping(state.clone());
  spawn_background_sweeper(state.clone());
  spawn_storage_probe(state.clone());
  spawn_partition_maintenance(state.clone(), config.server.partitions_ahead_months);
  spawn_derived_presence(state.clone());
  health::spawn(state.clone());
  teamcraft_server::holidays::feed::load(&state).await;
  teamcraft_server::holidays::feed::spawn(state.clone());
  spawn_call_roster_sweeper(state.clone());
  spawn_guest_sweeper(state.clone());
  // Before anybody asks for a join token: calls that ran on through this restart are taken over,
  // not opened a second time next to themselves (at most the SFU control timeout).
  calls::adopt_running_calls(&state).await;
  // Wake-ups that failed for a temporary reason, also those queued before a restart.
  spawn_retry_workers(&state);
  teamcraft_server::webhooks::spawn_workers(&state);
  let app = serve_metrics(&state, &config.metrics).context("[metrics]")?;

  let listener = bind_listener(config.server.listen_addr)
    .with_context(|| format!("binding {}", config.server.listen_addr))?;
  info!(addr = %config.server.listen_addr, "teamcraft-server listening");
  let drain = state.drain.clone();
  let drain_timeout = Duration::from_secs(config.gateway.drain_timeout_secs);
  axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
    .with_graceful_shutdown(begin_drain(drain.clone()))
    .await?;
  // Upgraded WebSockets outlive the HTTP server: give them a bounded time to send their 1012.
  let open_sockets = drain.open_sockets();
  if drain.wait_closed(drain_timeout).await {
    info!(open_sockets, "shut down");
  } else {
    warn!(
      left_open = drain.open_sockets(),
      "shut down before every WebSocket was closed"
    );
  }
  Ok(())
}

/// The HTTP router. With `[metrics]` on, it counts its requests, and the metrics listener and the
/// periodic database check run; with it off, requests pay nothing for them.
fn serve_metrics(state: &AppState, config: &MetricsConfig) -> anyhow::Result<axum::Router> {
  let app = router(state.clone());
  if !config.is_enabled {
    return Ok(app);
  }
  let listeners = bind_metrics(&config.listen_addrs)?;
  let scraped = state.clone();
  spawn_metrics_endpoint(listeners, move || scraped.metrics.render(&scraped));
  spawn_metrics_database_check(state.clone(), config.database_check_interval());
  Ok(with_http_metrics(app, state.metrics.http()))
}

/// Reads the database size and the push retry queue for the metrics, every
/// `[metrics] database_check_interval_secs`: a query that is too slow for a request or a scrape.
fn spawn_metrics_database_check(state: AppState, period: Duration) {
  tokio::spawn(async move {
    let mut interval = tokio::time::interval(period);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
      interval.tick().await;
      state
        .metrics
        .check_database(&state.database, period, time::OffsetDateTime::now_utc())
        .await;
    }
  });
}

/// Resolves on SIGTERM or Ctrl-C after starting the drain: readiness fails at once and every
/// gateway and relay socket is closed with 1012, while the HTTP server finishes what it serves.
async fn begin_drain(drain: Arc<Drain>) {
  shutdown_signal().await;
  info!(
    open_sockets = drain.open_sockets(),
    "shutting down, closing WebSockets"
  );
  drain.begin();
}

/// Connects to Postgres, waiting up to `startup_wait_secs` while it is unreachable (it may be
/// restarting, or start after the server): exiting at once would make a restart policy loop.
/// Configuration errors (wrong password, unknown database) fail at once.
async fn connect_database(
  config: &DatabaseConfig,
  give_up_at: tokio::time::Instant,
) -> Result<Database, DbError> {
  let options = DatabaseOptions {
    max_connections: config.max_connections,
    acquire_timeout: config.acquire_timeout(),
  };
  let mut jitter = Jitter::new(OsRng.next_u64());
  let mut failures = 0;
  loop {
    let delay = STARTUP_RETRY.delay(failures, &mut jitter, None);
    match Database::connect(config.url.expose_secret(), &options).await {
      Ok(database) => return Ok(database),
      Err(error) if error.is_transient() && tokio::time::Instant::now() + delay < give_up_at => {
        warn!(%error, retry_in_ms = delay.as_millis(), "the database is unreachable, retrying");
        tokio::time::sleep(delay).await;
        failures += 1;
      },
      Err(error) => return Err(error),
    }
  }
}

/// Runs a startup step that reads the database, again while it fails for a transient reason (the
/// database restarted right after the connect), until `give_up_at`. Other errors fail at once.
async fn with_startup_retries<T, F, Fut>(
  what: &'static str,
  give_up_at: tokio::time::Instant,
  mut step: F,
) -> anyhow::Result<T>
where
  F: FnMut() -> Fut,
  Fut: std::future::Future<Output = anyhow::Result<T>>,
{
  let mut jitter = Jitter::new(OsRng.next_u64());
  let mut failures = 0;
  loop {
    match step().await {
      Ok(value) => return Ok(value),
      Err(error) => {
        let delay = STARTUP_RETRY.delay(failures, &mut jitter, None);
        if !is_transient(&error) || tokio::time::Instant::now() + delay >= give_up_at {
          return Err(error.context(what));
        }
        warn!(error = %format!("{error:#}"), step = what, retry_in_ms = delay.as_millis(), "a startup step failed, retrying");
        tokio::time::sleep(delay).await;
        failures += 1;
      },
    }
  }
}

/// Whether a startup step failed because the database was briefly unavailable.
fn is_transient(error: &anyhow::Error) -> bool {
  error.chain().any(|cause| {
    cause.downcast_ref::<DbError>().is_some_and(DbError::is_transient)
      || matches!(cause.downcast_ref::<ApiError>(), Some(ApiError::Database(error)) if error.is_transient())
  })
}

/// Keeps the object storage's breaker current (`[dependencies] storage_probe_secs`): clients talk
/// to the storage directly, so the server may not see an outage or its end otherwise.
fn spawn_storage_probe(state: AppState) {
  let (Some(store), Some(period)) = (
    state.maybe_blob_store.clone(),
    state.dependencies.options().maybe_storage_probe,
  ) else {
    return;
  };
  tokio::spawn(async move {
    let mut interval = tokio::time::interval(period);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
      interval.tick().await;
      let started = std::time::Instant::now();
      let result = store.probe().await;
      let reading =
        health::ProbeReading::of(result.is_ok(), started.elapsed(), time::OffsetDateTime::now_utc());
      state.health.probes().set(health::Probe::ObjectStorage, reading);
      if let Err(error) = result {
        tracing::debug!(%error, "the storage probe failed");
      }
    }
  });
}

/// Removes deleted and abandoned call backgrounds and unfinished attachments once their upload URLs
/// have expired, and files of drafts that were not sent in time (#1220).
fn spawn_background_sweeper(state: AppState) {
  tokio::spawn(async move {
    let mut interval = tokio::time::interval(BACKGROUND_SWEEP_INTERVAL);
    loop {
      interval.tick().await;
      let cutoff = backgrounds::sweep_cutoff(&state, time::OffsetDateTime::now_utc());
      match backgrounds::sweep(&state, cutoff).await {
        Ok(0) => {},
        Ok(swept) => info!(swept, "swept deleted call backgrounds"),
        Err(error) => warn!(%error, "sweeping call backgrounds failed"),
      }
      match attachments::sweep_unfinished(&state, cutoff).await {
        Ok(0) => {},
        Ok(swept) => info!(swept, "swept unfinished attachments"),
        Err(error) => warn!(%error, "sweeping unfinished attachments failed"),
      }
      match attachments::sweep_expired_drafts(&state, time::OffsetDateTime::now_utc()).await {
        Ok(0) => {},
        Ok(swept) => info!(swept, "swept files of drafts that were not sent"),
        Err(error) => warn!(%error, "sweeping drafts' files failed"),
      }
      if let Err(error) = storage_cleanup::sweep(&state).await {
        warn!(%error, "deleting queued objects failed");
      }
    }
  });
}

/// Ends the sessions of meeting guests whose meeting's access is over, and of admitted guests who
/// stayed away longer than `guest_reconnect_secs` (docs/meetings.md, "Guests in the browser"). Runs
/// a tenth of that window apart (between 5 s and a minute), read anew each round so a change in the
/// admin console applies. Only with meetings configured.
fn spawn_guest_sweeper(state: AppState) {
  if state.maybe_meetings.is_none() {
    return;
  }
  tokio::spawn(async move {
    loop {
      tokio::time::sleep(meeting_guests::absence_sweep_interval(&state)).await;
      match meeting_guests::sweep_expired_guests(&state).await {
        Ok(0) => {},
        Ok(ended) => info!(ended, "ended sessions of guests whose meeting is over"),
        Err(error) => warn!(%error, "ending expired guest sessions failed"),
      }
      match meeting_guests::sweep_absent_guests(&state).await {
        Ok(0) => {},
        Ok(ended) => info!(
          ended,
          "ended sessions of guests who stayed away from their meeting"
        ),
        Err(error) => warn!(%error, "ending the sessions of absent guests failed"),
      }
    }
  });
}

/// Ends the calls of an SFU that stopped sending its roster (#684), a few times per
/// `[calls] roster_timeout_secs`. Only with calls and SFU reports configured.
fn spawn_call_roster_sweeper(state: AppState) {
  let Some(period) = state
    .maybe_calls
    .as_ref()
    .filter(|calls| calls.is_reporting_enabled())
    .map(|calls| calls.roster_sweep_interval())
  else {
    return;
  };
  tokio::spawn(async move {
    let mut interval = tokio::time::interval(period);
    loop {
      interval.tick().await;
      calls::expire_silent_sfu(&state).await;
    }
  });
}

/// Keeps message partitions created ahead, whether or not the retention job runs: a server that
/// runs for longer than `months_ahead` would otherwise write messages into the default partition,
/// and creating the partition for that month then fails, also on the next start.
fn spawn_partition_maintenance(state: AppState, months_ahead: u32) {
  tokio::spawn(async move {
    let mut interval = tokio::time::interval(PARTITION_MAINTENANCE_INTERVAL);
    // The first tick fires at once; startup has just created the partitions.
    interval.tick().await;
    state.metrics.job_succeeded(
      BackgroundJob::PartitionMaintenance,
      time::OffsetDateTime::now_utc(),
    );
    loop {
      interval.tick().await;
      match state.database.ensure_partitions(months_ahead).await {
        Ok(_) => state.metrics.job_succeeded(
          BackgroundJob::PartitionMaintenance,
          time::OffsetDateTime::now_utc(),
        ),
        Err(error) => warn!(%error, "creating message partitions ahead failed"),
      }
    }
  });
}

/// Drops gateway sessions nobody resumed within the window and updates presence for their users.
fn spawn_session_sweeper(state: AppState) {
  tokio::spawn(async move {
    let mut interval = tokio::time::interval(SESSION_SWEEP_INTERVAL);
    loop {
      interval.tick().await;
      match presence::expire_statuses(&state, time::OffsetDateTime::now_utc()).await {
        Ok(_) => {},
        Err(error) => warn!(%error, "expiring custom statuses failed"),
      }
      for user in state.hub.sweep_expired() {
        if let Err(error) = refresh_presence(&state, user).await {
          warn!(%error, "presence refresh failed");
        }
      }
    }
  });
}

/// Keeps derived presence current: "in a meeting" / "in a call" for online users and the away
/// timeout.
fn spawn_derived_presence(state: AppState) {
  tokio::spawn(async move {
    let settings = state.settings.get().presence.clone();
    let mut interval = tokio::time::interval(Duration::from_secs(settings.auto_status_interval_secs.max(1)));
    loop {
      interval.tick().await;
      if let Some(minutes) = state.policy.get().presence.effective_away_timeout_minutes() {
        let cutoff = tokio::time::Instant::now().checked_sub(Duration::from_secs(u64::from(minutes) * 60));
        if let Some(cutoff) = cutoff
          && let Err(error) = presence::demote_idle_devices(&state, cutoff).await
        {
          warn!(%error, "applying the away timeout failed");
        }
      }
      if let Err(error) = presence::refresh_derived_statuses(&state).await {
        warn!(%error, "refreshing derived statuses failed");
      }
    }
  });
}

/// Runs the retention job periodically (deletes what is past retention, tops up partitions).
fn spawn_retention_job(state: AppState) {
  tokio::spawn(async move {
    let settings = state.settings.get().retention.clone();
    tokio::time::sleep(Duration::from_secs(settings.initial_delay_secs)).await;
    let mut interval = tokio::time::interval(Duration::from_secs(settings.interval_secs.max(1)));
    loop {
      interval.tick().await;
      let now = time::OffsetDateTime::now_utc();
      match retention::run_once(&state, now).await {
        Ok(_) => state.metrics.job_succeeded(BackgroundJob::Retention, now),
        Err(error) => warn!(%error, "retention run failed"),
      }
    }
  });
}

/// The web client talks to the identity provider, the SFU and the storage: its policy allows
/// exactly those origins (and the ones listed in `web.connect_origins`), not all of https.
fn allow_web_connections(config: &mut Config) {
  let mut urls = vec![config.oidc.issuer.as_str()];
  if let Some(calls) = &config.calls {
    urls.push(&calls.sfu_url);
  }
  let mut urls: Vec<String> = urls.into_iter().map(str::to_owned).collect();
  // `https:` in a policy doesn't cover `wss:`: the fallback's origin is listed by itself.
  urls.extend(config.calls.as_ref().and_then(|calls| calls.sfu_fallback_url()));
  if let Some(storage) = &config.storage {
    urls.push(storage.client_url());
  }
  config
    .web
    .allow_connections_to(&urls.iter().map(String::as_str).collect::<Vec<_>>());
}

/// Local guest accounts, if enabled.
fn build_local_auth(config: &Config) -> anyhow::Result<Option<LocalAuth>> {
  if !config.local_accounts.is_enabled {
    return Ok(None);
  }
  LocalAuth::new(&config.local_accounts)
    .map(Some)
    .context("configuring local accounts")
}

/// The meeting feature, if `[meetings]` is configured. Its mail goes through the server's mail
/// server.
fn build_meetings(config: &Config, mailer: &Arc<Slot<dyn Mailer>>) -> anyhow::Result<Option<MeetingService>> {
  let Some(meetings) = &config.meetings else {
    return Ok(None);
  };
  if meetings.maybe_legacy_caldav.is_some() {
    warn!(
      "[meetings.caldav] is no longer used: meetings are events in the apps' calendars (docs/calendar.md)"
    );
  }
  MeetingService::new(
    meetings,
    MeetingBackends {
      mailer: Arc::clone(mailer),
    },
  )
  .map(Some)
  .context("configuring meetings")
}

/// Puts the admin console's settings on top of the configuration: instance settings, mail server
/// and brands.
async fn load_runtime_settings(state: &AppState) -> anyhow::Result<()> {
  runtime_settings::load(state)
    .await
    .context("loading the instance settings")?;
  mail_settings::load(state)
    .await
    .context("loading the mail server settings")?;
  brands::load(state).await.context("loading the brands")?;
  // After the brands: a brand's transport sends as that brand.
  brand_mail::load(state)
    .await
    .context("loading the brands' mail servers")?;
  Ok(())
}

/// Looks for quiet channels (when the signed policy asks for it) and deactivates idle local guest
/// accounts (likewise): notices, auto-archive and the retention step, each bounded per run (issue
/// #212). Does nothing on an instance whose policy is off.
fn spawn_inactivity_housekeeping(state: AppState) {
  tokio::spawn(async move {
    let period = Duration::from_secs(state.settings.get().inactivity.check_interval_secs.max(1));
    let mut interval = tokio::time::interval(period);
    loop {
      interval.tick().await;
      let now = time::OffsetDateTime::now_utc();
      if let Err(error) = inactivity::run_once(&state, now).await {
        warn!(%error, "running the inactivity policy failed");
      }
      match inactivity::deactivate_idle_guest_accounts(&state, now).await {
        Ok(0) => {},
        Ok(deactivated) => info!(deactivated, "deactivated idle local guest accounts"),
        Err(error) => warn!(%error, "deactivating idle guest accounts failed"),
      }
    }
  });
}

/// Warns about guests expiring soon, removes guests whose membership expired (and tells their
/// sponsors), forgets old sessions,
/// removes long-deactivated users from all chats (when an admin set a period) and deletes key
/// packages that expire too soon to be handed out.
fn spawn_account_housekeeping(state: AppState) {
  tokio::spawn(async move {
    let period = Duration::from_secs(state.settings.get().guests.expiry_check_interval_secs.max(1));
    let mut interval = tokio::time::interval(period);
    loop {
      interval.tick().await;
      let now = time::OffsetDateTime::now_utc();
      match guests::expire_once(&state, now).await {
        Ok(_) => state.metrics.job_succeeded(BackgroundJob::GuestExpiry, now),
        Err(error) => warn!(%error, "expiring guests failed"),
      }
      match guests::send_notices_once(&state, now).await {
        Ok(0) => {},
        Ok(sent) => info!(sent, "sent notices about guests expiring soon"),
        Err(error) => warn!(%error, "sending notices about expiring guests failed"),
      }
      if let Err(error) = session::forget_stale_sessions(&state, now).await {
        warn!(%error, "forgetting stale sessions failed");
      }
      match admin::retry_deactivation_followups(&state).await {
        Ok(0) => {},
        Ok(finished) => info!(finished, "finished deactivations left unfinished"),
        Err(error) => warn!(%error, "finishing deactivations failed"),
      }
      match admin::sweep_deactivated_users(&state, now).await {
        Ok(0) => {},
        Ok(removed) => info!(removed, "removed long-deactivated users from all chats"),
        Err(error) => warn!(%error, "removing deactivated users from chats failed"),
      }
      match admin_join_requests::sweep_expired(&state).await {
        Ok(0) => {},
        Ok(closed) => info!(closed, "closed expired admin join requests"),
        Err(error) => warn!(%error, "closing expired admin join requests failed"),
      }
      match admin::delete_leftover_direct_conversations(&state).await {
        Ok(0) => {},
        Ok(deleted) => info!(deleted, "deleted direct messages left with deleted accounts"),
        Err(error) => warn!(%error, "deleting direct messages of deleted accounts failed"),
      }
      match conversations::sweep_deleted(&state).await {
        Ok(0) => {},
        Ok(cleared) => info!(cleared, "cleared deleted channels"),
        Err(error) => warn!(%error, "clearing deleted channels failed"),
      }
      match admin::prune_deleted_conversations(&state, now).await {
        Ok(0) => {},
        Ok(pruned) => info!(pruned, "forgot old deleted direct messages"),
        Err(error) => warn!(%error, "forgetting deleted direct messages failed"),
      }
      match key_packages::sweep_expired(&state, now).await {
        Ok(deleted) => {
          state.metrics.job_succeeded(BackgroundJob::KeyPackagePruning, now);
          if deleted > 0 {
            info!(deleted, "deleted expiring key packages");
          }
        },
        Err(error) => warn!(%error, "deleting expiring key packages failed"),
      }
      if let Err(error) = teamcraft_server::services::role_evidence::prune(&state).await {
        warn!(%error, "deleting old role evidence failed");
      }
      match teamcraft_server::services::calendars::prune_tombstones(&state, now).await {
        Ok(0) => {},
        Ok(pruned) => info!(pruned, "pruned old calendar tombstones"),
        Err(error) => warn!(%error, "pruning calendar tombstones failed"),
      }
      match state.database.delete_expired_create_keys().await {
        Ok(0) => {},
        Ok(deleted) => info!(deleted, "deleted expired idempotency keys"),
        Err(error) => warn!(%error, "deleting expired idempotency keys failed"),
      }
    }
  });
}

/// Pushes urgent direct messages again until they are acknowledged (PLAN.md §5).
/// Releases scheduled messages at their time (docs/scheduled-messages.md). Runs on every instance:
/// they claim different rows, and a message is stored once.
fn spawn_scheduled_messages(state: AppState) {
  tokio::spawn(async move {
    let period = Duration::from_secs(state.settings.get().limits.scheduled_release_interval_secs.max(1));
    let mut interval = tokio::time::interval(period);
    loop {
      interval.tick().await;
      let now = time::OffsetDateTime::now_utc();
      match scheduled_messages::run_due(&state, now).await {
        Ok(_) => state.metrics.job_succeeded(BackgroundJob::ScheduledMessages, now),
        Err(error) => warn!(%error, "scheduled messages failed"),
      }
    }
  });
}

fn spawn_urgent_scheduler(state: AppState) {
  tokio::spawn(async move {
    let period = Duration::from_secs(
      state
        .settings
        .get()
        .notifications
        .urgent_scheduler_interval_secs
        .max(1),
    );
    let mut interval = tokio::time::interval(period);
    loop {
      interval.tick().await;
      let now = time::OffsetDateTime::now_utc();
      match urgent::run_due(&state, now).await {
        Ok(_) => state.metrics.job_succeeded(BackgroundJob::UrgentScheduler, now),
        Err(error) => warn!(%error, "urgent reminders failed"),
      }
    }
  });
}

/// Reminders before a meeting and the notice at its start (docs/meetings.md, "Starting"), for every
/// instance: they take each notice in the database, so only one of them sends it.
fn spawn_meeting_notices(state: AppState) {
  tokio::spawn(async move {
    let mut interval = tokio::time::interval(MEETING_NOTICE_PERIOD);
    loop {
      interval.tick().await;
      let now = time::OffsetDateTime::now_utc();
      match meeting_notices::run_due(&state, now).await {
        Ok(_) => state.metrics.job_succeeded(BackgroundJob::MeetingNotices, now),
        Err(error) => warn!(%error, "meeting notices failed"),
      }
    }
  });
}

/// Mails the digests of missed mentions that are due (PLAN.md §5). Runs always: admins can switch
/// the digest on and off in the console, and a pass with it off does nothing.
fn spawn_email_digests(state: AppState) {
  tokio::spawn(async move {
    let period = Duration::from_secs(
      state
        .settings
        .get()
        .notifications
        .email_digest
        .scheduler_interval_secs
        .max(1),
    );
    let mut interval = tokio::time::interval(period);
    loop {
      interval.tick().await;
      let now = time::OffsetDateTime::now_utc();
      match email_digest::run_due(&state, now).await {
        Ok(_) => state.metrics.job_succeeded(BackgroundJob::EmailDigest, now),
        Err(error) => warn!(%error, "mention digests failed"),
      }
    }
  });
}

/// Mails the calendar e-mail reminders that are due (docs/calendar.md §8.2), on every instance:
/// they take different reminders, so each goes out once. Runs always: the signed policy switches
/// them on and off, and a pass with them off forgets what waits.
fn spawn_email_reminders(state: AppState) {
  tokio::spawn(async move {
    let mut interval = tokio::time::interval(EMAIL_REMINDER_PERIOD);
    loop {
      interval.tick().await;
      let now = time::OffsetDateTime::now_utc();
      match email_reminders::run_due(&state, now).await {
        Ok(_) => state.metrics.job_succeeded(BackgroundJob::EmailReminders, now),
        Err(error) => warn!(%error, "calendar e-mail reminders failed"),
      }
    }
  });
}

/// When the jobs the health checks watch are expected to run, from the configuration.
fn job_schedules(config: &Config, has_oidc_sync: bool) -> JobSchedules {
  let every = |interval_secs: u64, initial_delay_secs: u64| JobSchedule {
    interval: time::Duration::seconds(i64::try_from(interval_secs.max(1)).unwrap_or(i64::MAX)),
    initial_delay: time::Duration::seconds(i64::try_from(initial_delay_secs).unwrap_or(i64::MAX)),
    missed_runs: JobSchedule::DEFAULT_MISSED_RUNS,
  };
  JobSchedules {
    maybe_oidc_sync: has_oidc_sync.then(|| JobSchedule {
      missed_runs: i32::try_from(config.oidc.sync.stale_after_intervals.max(1)).unwrap_or(i32::MAX),
      ..every(
        config.oidc.sync.interval_secs,
        config.oidc.sync.initial_delay_secs,
      )
    }),
    maybe_retention: config.retention.is_enabled.then(|| {
      every(
        config.retention.interval_secs,
        config.retention.initial_delay_secs,
      )
    }),
    maybe_partition_maintenance: Some(every(PARTITION_MAINTENANCE_INTERVAL.as_secs(), 0)),
  }
}

/// Settings of the OIDC sync, if it should run. On by default once the service account is
/// configured; `is_enabled = true` without a complete configuration is an error, a default that
/// can't work only a warning, so that an upgrade never stops a server from starting.
fn build_oidc_sync(config: &Config) -> anyhow::Result<Option<OidcSyncSettings>> {
  let oidc = &config.oidc;
  if !oidc.sync.is_requested() {
    if oidc.sync.maybe_client_secret.is_some() {
      warn!(
        "the identity provider sync is switched off (oidc.sync.is_enabled = false): deactivated users keep access until their tokens end; required for production (admin.md 3.2.3)"
      );
    } else if oidc.sync.maybe_is_enabled == Some(false) {
      // A provider without an admin API (operations.md, "Demo instance") runs like this on purpose.
      info!(
        "the identity provider sync is off (oidc.sync.is_enabled = false): no admin API, group sync, pre-created accounts or leaver events; deactivated users keep access until their tokens end"
      );
    } else {
      // Unset and no secret: likely a missing or misspelled secret on a production server.
      let maybe_hint = teamcraft_server::services::oidc::admin_url_from_issuer(&oidc.issuer)
        .map(|_| "; the issuer looks like a Keycloak realm, whose admin API the sync would use")
        .unwrap_or_default();
      warn!(
        "the identity provider sync is off: oidc.sync.client_secret is not set, so deactivated users keep access until their tokens end, and group sync, pre-created accounts and leaver events are off; required for production (admin.md 3.2.3), set is_enabled = false where that is intended{maybe_hint}"
      );
    }
    return Ok(None);
  }
  let is_explicit = oidc.sync.maybe_is_enabled == Some(true);
  let Some(secret) = oidc.sync.maybe_client_secret.clone() else {
    anyhow::bail!("oidc.sync.client_secret is required");
  };
  let derived_url = teamcraft_server::services::oidc::admin_url_from_issuer(&oidc.issuer);
  let admin_url = match (&oidc.sync.maybe_admin_url, derived_url) {
    (Some(url), _) => url.clone(),
    (None, Some(url)) => url,
    (None, None) if is_explicit => {
      anyhow::bail!("oidc.sync.admin_url is required: the issuer is not <base>/realms/<realm>")
    },
    (None, None) => {
      warn!(
        "the identity provider sync is off: set oidc.sync.admin_url (the issuer is not <base>/realms/<realm>)"
      );
      return Ok(None);
    },
  };
  Ok(Some(OidcSyncSettings {
    issuer: oidc.issuer.clone(),
    token_url: format!(
      "{}/protocol/openid-connect/token",
      oidc.issuer.trim_end_matches('/')
    ),
    admin_url,
    client_id: oidc.client_id.clone(),
    server_client: oidc.server_client.clone(),
    client_secret: secret,
    roles: oidc.roles.clone(),
    page_size: oidc.sync.page_size,
    sync_groups: oidc.sync.sync_groups,
    mode: oidc.sync.mode,
    brake: teamcraft_server::services::oidc_brake::Brake::new(
      oidc.sync.brake_max_percent,
      oidc.sync.brake_min_allowed,
    ),
    precreation: if oidc.sync.precreate_accounts {
      oidc::AccountPrecreation::UpTo(oidc.sync.max_created_per_run.max(1))
    } else {
      oidc::AccountPrecreation::Off
    },
    interval: Duration::from_secs(oidc.sync.interval_secs.max(1)),
    stale_after_intervals: oidc.sync.stale_after_intervals.max(1),
  }))
}

/// Compares users with the identity provider periodically, and soon after the provider reports a
/// change (docs/provisioning.md §4): such runs are at least `event_gap` apart, and events during a
/// run start one more after it, never more.
fn spawn_oidc_sync(state: AppState, initial_delay: Duration, interval: Duration, event_gap: Duration) {
  tokio::spawn(async move {
    oidc::load_brake_state(&state).await;
    tokio::time::sleep(initial_delay).await;
    let mut ticker = tokio::time::interval(interval.max(Duration::from_secs(1)));
    let mut maybe_last_run: Option<tokio::time::Instant> = None;
    loop {
      tokio::select! {
        _ = ticker.tick() => {},
        () = state.oidc_sync.requested() => {
          if let Some(wait) = maybe_last_run.and_then(|last| event_gap.checked_sub(last.elapsed())) {
            tokio::time::sleep(wait).await;
          }
        },
      }
      maybe_last_run = Some(tokio::time::Instant::now());
      match oidc::sync_once(&state).await {
        // Changes that failed count as a run that failed: repeated, it becomes an alert.
        Ok(report) if report.failed > 0 => warn!(failed = report.failed, "oidc sync: some changes failed"),
        Ok(_) => state
          .metrics
          .job_succeeded(BackgroundJob::OidcSync, time::OffsetDateTime::now_utc()),
        Err(error) => warn!(%error, "oidc sync failed"),
      }
    }
  });
}

/// The push senders: each provider whose credentials are configured, UnifiedPush unless disabled.
fn build_push(config: &Config, dependencies: &Dependencies) -> anyhow::Result<PushDispatcher> {
  let push = &config.push;
  let timeout = Duration::from_secs(push.request_timeout_secs);
  let mut dispatcher = PushDispatcher::new(push.max_concurrent_sends)
    .with_max_concurrent_sends_per_user(push.max_concurrent_sends_per_user);
  if let Some(private_key) = &push.maybe_vapid_private_key {
    let vapid = VapidKey::from_base64url(private_key.expose_secret()).context("push.vapid_private_key")?;
    let public_key = vapid.public_key_base64url();
    info!(%public_key, "Web Push enabled (applicationServerKey)");
    let sender = WebPushSender::new(
      Vapid::new(vapid, push.vapid_subject.clone()),
      timeout,
      push.allow_private_endpoints,
    )
    .context("building the Web Push client")?;
    dispatcher = dispatcher
      .with_sender(&PushProvider::WebPush, Arc::new(sender))
      .with_web_public_key(public_key);
  }
  let maybe_gateway = build_gateway(config, dependencies)?;
  if let Some(settings) = apns_settings(config)? {
    let sender = ApnsSender::new(settings).context("push.apns")?;
    info!("APNs enabled (direct)");
    dispatcher = dispatcher.with_sender(&PushProvider::Apns, Arc::new(sender));
  } else if let Some(gateway) = &maybe_gateway {
    dispatcher = dispatcher.with_sender(&PushProvider::Apns, Arc::new(gateway.sender(PushProvider::Apns)));
  }
  if let Some(json) = secret_from_config(
    push.fcm.maybe_service_account.as_ref(),
    push.fcm.maybe_service_account_path.as_deref(),
    "push.fcm.service_account",
  )? {
    let account = ServiceAccount::from_json(json.expose_secret()).context("push.fcm.service_account")?;
    if let Some(key) = account.key_identity() {
      // Only Google's own address: the URL comes from the key file and is fetched unsigned.
      if key.certificates_url.starts_with(FCM_CERTIFICATES_URL_PREFIX) {
        dispatcher = dispatcher.with_fcm_key(key);
      }
    }
    let base_url = push
      .fcm
      .maybe_base_url
      .clone()
      .unwrap_or_else(|| FCM_BASE_URL.into());
    require_tls(&base_url, "push.fcm.base_url", push.allow_private_endpoints)?;
    require_tls(
      &account.token_uri,
      "token_uri of push.fcm.service_account",
      push.allow_private_endpoints,
    )?;
    let sender = FcmSender::new(FcmSettings {
      account,
      base_url,
      timeout,
    })
    .context("push.fcm.service_account")?;
    info!("FCM enabled (direct)");
    dispatcher = dispatcher.with_sender(&PushProvider::Fcm, Arc::new(sender));
  } else if let Some(gateway) = &maybe_gateway {
    dispatcher = dispatcher.with_sender(&PushProvider::Fcm, Arc::new(gateway.sender(PushProvider::Fcm)));
  }
  if let Some(gateway) = &maybe_gateway {
    dispatcher = dispatcher.with_gateway_client(gateway.clone());
    let providers: Vec<PushProvider> = [PushProvider::Apns, PushProvider::Fcm]
      .into_iter()
      .filter(|provider| dispatcher.is_gateway(provider))
      .collect();
    if !providers.is_empty() {
      dispatcher = dispatcher.with_gateway_binding(GatewayBinding {
        url: gateway.url().to_owned(),
        server_id: gateway.server_id().to_owned(),
        providers,
      });
    }
  }
  if push.unified_push.is_enabled {
    // Distributors may check a VAPID token; the same key as Web Push signs it when there is one.
    let maybe_vapid = match &push.maybe_vapid_private_key {
      Some(private_key) => Some(Vapid::new(
        VapidKey::from_base64url(private_key.expose_secret()).context("push.vapid_private_key")?,
        push.vapid_subject.clone(),
      )),
      None => None,
    };
    let sender = UnifiedPushSender::new(maybe_vapid, timeout, push.allow_private_endpoints)
      .context("building the UnifiedPush client")?;
    dispatcher = dispatcher.with_sender(&PushProvider::UnifiedPush, Arc::new(sender));
  }
  Ok(dispatcher)
}

/// The push gateway client, if `push.gateway.url` is set. The first push registers the server key
/// anyway; registering at startup surfaces a wrong URL or a refusing gateway in the log early.
fn build_gateway(config: &Config, dependencies: &Dependencies) -> anyhow::Result<Option<Arc<GatewayClient>>> {
  let push = &config.push;
  let gateway = &push.gateway;
  let Some(url) = gateway.maybe_url.clone().filter(|url| !url.is_empty()) else {
    anyhow::ensure!(
      gateway.maybe_key.is_none() && gateway.maybe_key_path.is_none(),
      "push.gateway: a key is set but no url"
    );
    return Ok(None);
  };
  require_tls(&url, "push.gateway.url", push.allow_private_endpoints)?;
  let key = match (&gateway.maybe_key, &gateway.maybe_key_path) {
    (Some(key), _) => parse_gateway_key(key.expose_secret()).context("push.gateway.key")?,
    (None, Some(path)) => {
      load_or_create_gateway_key(path).with_context(|| format!("push.gateway.key_path {}", path.display()))?
    },
    (None, None) => anyhow::bail!("push.gateway.key or key_path is required with push.gateway.url"),
  };
  let client = GatewayClient::new(GatewaySettings {
    url,
    key,
    timeout: Duration::from_secs(push.request_timeout_secs),
    accept_unbound_tokens: gateway.accept_unbound_tokens,
  })
  .context("push.gateway")?;
  client.watch_health(dependencies.guard(DependencyName::PushGateway));
  info!(server_id = %client.server_id(), "push gateway enabled");
  let registering = client.clone();
  tokio::spawn(async move {
    if let Err(error) = registering.register().await {
      warn!(%error, "registering at the push gateway failed; the first push tries again");
    }
  });
  Ok(Some(client))
}

/// APNs is on when the key and its three identifiers are set; a partial setup is an error, not a
/// silently disabled provider.
fn apns_settings(config: &Config) -> anyhow::Result<Option<ApnsSettings>> {
  let push = &config.push;
  let apns = &push.apns;
  let maybe_key = secret_from_config(
    apns.maybe_key.as_ref(),
    apns.maybe_key_path.as_deref(),
    "push.apns.key",
  )?;
  let Some(key_pem) = maybe_key else {
    anyhow::ensure!(
      apns.maybe_key_id.is_none() && apns.maybe_team_id.is_none() && apns.maybe_bundle_id.is_none(),
      "push.apns: key_id, team_id or bundle_id is set but no key (push.apns.key or key_path)"
    );
    return Ok(None);
  };
  let required = |value: &Option<String>, name: &str| {
    value
      .clone()
      .filter(|value| !value.is_empty())
      .with_context(|| format!("push.apns.{name} is required with an APNs key"))
  };
  let base_url = apns.maybe_base_url.clone().unwrap_or_else(|| {
    if apns.use_sandbox {
      APNS_SANDBOX_URL
    } else {
      APNS_PRODUCTION_URL
    }
    .into()
  });
  require_tls(&base_url, "push.apns.base_url", push.allow_private_endpoints)?;
  Ok(Some(ApnsSettings {
    key_pem,
    key_id: required(&apns.maybe_key_id, "key_id")?,
    team_id: required(&apns.maybe_team_id, "team_id")?,
    bundle_id: required(&apns.maybe_bundle_id, "bundle_id")?,
    base_url,
    alert_text: apns.alert_text.clone(),
    timeout: Duration::from_secs(push.request_timeout_secs),
  }))
}

/// Push credentials (the APNs provider token, the FCM assertion and access token) only travel over
/// TLS. Plain `http://` is for local fakes and needs `push.allow_private_endpoints`.
fn require_tls(url: &str, name: &str, allow_plain_http: bool) -> anyhow::Result<()> {
  if url.starts_with("https://") {
    return Ok(());
  }
  anyhow::ensure!(
    allow_plain_http && url.starts_with("http://"),
    "{name} must be an https URL (plain http only with push.allow_private_endpoints, for development)"
  );
  warn!(
    setting = name,
    "push credentials are sent over plain http (development only)"
  );
  Ok(())
}

/// A secret given inline or as a file (for container secrets mounted as files). Inline wins.
fn secret_from_config(
  maybe_inline: Option<&SecretString>,
  maybe_path: Option<&std::path::Path>,
  name: &str,
) -> anyhow::Result<Option<SecretString>> {
  if let Some(inline) = maybe_inline {
    return Ok(Some(SecretString::from(inline.expose_secret().to_owned())));
  }
  let Some(path) = maybe_path else {
    return Ok(None);
  };
  let text =
    std::fs::read_to_string(path).with_context(|| format!("reading {name} from {}", path.display()))?;
  Ok(Some(SecretString::from(text)))
}

fn build_validator(config: &Config, dependencies: &Dependencies) -> anyhow::Result<TokenValidator> {
  let oidc = &config.oidc;
  let source = HttpJwkSource::new(
    oidc.issuer.clone(),
    oidc.maybe_jwks_uri.clone(),
    Duration::from_secs(oidc.http_timeout_secs),
  )
  .context("building the HTTP client for the identity provider")?;
  let keys = JwksCache::new(
    Box::new(source),
    JwksCacheOptions {
      ttl: Duration::from_secs(oidc.jwks_cache_ttl_secs),
      min_refresh_interval: Duration::from_secs(oidc.jwks_min_refresh_interval_secs),
    },
  )
  .with_guard(dependencies.guard(DependencyName::IdentityProvider));
  let algorithms = TokenValidator::parse_algorithms(&oidc.algorithms)
    .map_err(|e| anyhow::anyhow!("oidc.algorithms: {e}"))?;
  if let Some(claim) = &oidc.maybe_roles_claim {
    info!(claim = %claim, "roles are read from this token claim besides the client roles");
  }
  Ok(TokenValidator::new(
    keys,
    RoleMapping::new(oidc.roles.clone()),
    ValidatorOptions {
      issuer: oidc.issuer.clone(),
      client_id: oidc.client_id.clone(),
      algorithms,
      leeway_secs: oidc.leeway_secs,
      logout_audiences: vec![oidc.client_id.clone(), oidc.server_client.clone()],
      maybe_organization_claim: oidc.maybe_organization_claim.clone(),
      maybe_roles_claim: oidc.maybe_roles_claim.clone(),
    },
  ))
}

/// `--config <path>` or `TEAMCRAFT_CONFIG`; without either only environment variables are used.
fn config_path() -> Option<PathBuf> {
  let mut args = std::env::args().skip(1);
  while let Some(arg) = args.next() {
    if arg == "--config" {
      return args.next().map(PathBuf::from);
    }
    if let Some(path) = arg.strip_prefix("--config=") {
      return Some(PathBuf::from(path));
    }
  }
  std::env::var_os(CONFIG_PATH_ENV).map(PathBuf::from)
}

/// The push settings of the routing; a ring waits at most as long as it rings.
fn push_settings(config: &Config) -> PushSettings {
  let push = &config.push;
  let call_ttl_secs = match push.call_ttl_secs {
    0 => config.calls.as_ref().map_or(30, |calls| calls.ring_timeout_secs),
    secs => secs,
  };
  PushSettings {
    ttls: PushTtls {
      message: Duration::from_secs(push.ttl_secs),
      call: Duration::from_secs(call_ttl_secs),
      dismiss: Duration::from_secs(push.dismiss_ttl_secs),
      test: Duration::from_secs(push.test_ttl_secs),
      meeting: Duration::from_secs(push.meeting_ttl_secs),
    },
    retry: RetryPolicy {
      max_retries: push.max_retries,
      initial_delay: Duration::from_millis(push.retry_initial_delay_ms),
      max_delay: Duration::from_secs(push.retry_max_delay_secs),
      workers: push.retry_workers.max(1),
      max_queued_per_device: push.retry_max_queued_per_device,
      poll_interval: Duration::from_millis(push.retry_poll_interval_ms.max(10)),
    },
    test_interval: Duration::from_secs(push.test_interval_secs),
    max_rings_per_minute: push.max_rings_per_minute,
    scheduled_wake_coalesce: Duration::from_millis(push.scheduled_wake_coalesce_ms),
    scheduled_wake_min_interval: Duration::from_secs(push.scheduled_wake_min_interval_secs),
    sync_wake_coalesce: Duration::from_millis(push.sync_wake_coalesce_ms),
    sync_wake_min_interval: Duration::from_secs(push.sync_wake_min_interval_secs),
    background_hand_off: Duration::from_millis(push.background_hand_off_ms),
    dismiss_coalesce: Duration::from_millis(push.dismiss_coalesce_ms),
    allow_private_endpoints: push.allow_private_endpoints,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn push_credentials_need_tls_unless_development_allows_plain_http() {
    assert!(require_tls("https://api.push.apple.com", "x", false).is_ok());
    assert!(require_tls("http://127.0.0.1:9000", "x", false).is_err());
    assert!(require_tls("http://127.0.0.1:9000", "x", true).is_ok());
    assert!(require_tls("ftp://push.example.com", "x", true).is_err());
  }
}
