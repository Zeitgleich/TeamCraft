//! The periodic work of an app's sync loop besides the gateway: retrying what is waiting (outbox,
//! file uploads, link previews), committing staggered membership changes, syncing account data and
//! keeping the workspace roster and recovery keys current.
//!
//! Every shell's loop (the mobile runner, the web client, the desktop app) calls the same
//! [`Upkeep::tick`], so none of them silently skips a duty (docs/robustness-audit.md).
//!
//! The rounds only a workspace member's device has work in (signing roles and the roster, founding
//! channels' role logs, removing leavers) can be handed to the host: [`Upkeep::tick_shared`] leaves
//! them out and [`Upkeep::run_member_rounds`] runs them. The web client does that, so their code
//! loads with the signed-in app and a meeting guest's page never downloads it (docs/performance.md,
//! "Web bundle size"). The calendars' round is left to the host the same way
//! ([`Upkeep::run_calendar_round`]): the web client runs it from the calendars' own module, which
//! neither a guest's nor a member's first visit downloads. Every other shell calls [`Upkeep::tick`],
//! which runs them in place.
//!
//! Nothing here asks the server on a timer while all is well (issue #252): account data is read
//! once after each gateway connection (events in between may be lost) and whenever this device
//! changed it; `key_bag_update` events bring other devices' changes in between. The timer only
//! paces retries after a failure and local checks that rarely lead to a request.

use std::future::Future;
use std::time::Duration;

use rand_core::{OsRng, RngCore};

use crate::api::ServerApi;
use crate::client::{Client, ReaskTrigger};
use crate::retry::{FailureBackoff, RetryPolicy};
use crate::store::LocalStore;
use crate::timing;

/// How often a device looks for scheduled messages to seal again: one local read, and a key change
/// usually comes with a gateway event long before their time.
#[cfg(feature = "ui")]
const SCHEDULED_CHECK_MS: i64 = 15_000;
/// How often a device reads the list because the gateway said it changed: a burst costs one read.
#[cfg(feature = "ui")]
const SCHEDULED_READ_PACE_MS: i64 = 5_000;
/// The longest a failed round of sealing waits for the next, doubling up to it from the interval.
/// Shorter than the server's last stretch, so that an entry that fails doesn't hold up another that
/// only needs one round before its time.
#[cfg(feature = "ui")]
const SCHEDULED_SEAL_BACKOFF_MAX_MS: i64 = 600_000;

/// The longest a failed round of the calendars, the call history or the scheduled messages waits
/// for the next, doubling up to it from the interval (issue #2661).
const FAILED_ROUND_MAX: Duration = Duration::from_secs(15 * 60);

/// What a failed calendar round was for: any change ends its wait.
#[cfg(feature = "ui")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CalendarKey {
  maybe_connection: Option<u64>,
  meetings_mark: u64,
  has_queued_updates: bool,
}

/// When the local search index takes its next step (issue #2608): at most every
/// `SearchIndexSettings::pace`, at once while a backlog waits. Each step commits a segment and
/// saves it, which at a step a minute wrote more than a busy channel's messages; searches read what
/// waits anyway.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug)]
struct SearchIndexPace {
  next_ms: i64,
}

/// What runs on every tick, with the state of the work that runs less often.
#[derive(Clone, Debug)]
pub struct Upkeep {
  /// How long a failed account sync waits before it is tried again, and how often the roster's
  /// age is checked locally (owners re-sign it before it expires).
  interval: Duration,
  /// The gateway connection (`LiveMarks::connections`) the account data was synced for.
  maybe_synced_connection: Option<u64>,
  /// When the account sync was last attempted, and whether that attempt failed.
  last_attempt_ms: i64,
  has_failed: bool,
  /// The server refused the key bag as too large and the user was told; once per run until an
  /// upload goes through again, since every retry fails the same way.
  has_reported_refusal: bool,
  /// When the roster and workspace head were last checked.
  last_local_check_ms: i64,
  /// The gateway connection this device last asked again for keys on (issue #1878).
  maybe_key_reask_connection: Option<u64>,
  /// [`Self::tick_shared`] came to the workspace's signing (roster, channels' role logs) and left it
  /// to [`Self::run_member_rounds`], which runs it once and clears this.
  is_workspace_signing_due: bool,
  /// When scheduled messages were last looked at, to notice this device's clock jumping back.
  #[cfg(feature = "ui")]
  last_scheduled_check_ms: i64,
  /// When they are looked at next.
  #[cfg(feature = "ui")]
  next_scheduled_check_ms: i64,
  /// Rounds of sealing that failed in a row: they pace the next one.
  #[cfg(feature = "ui")]
  scheduled_seal_failures: u32,
  /// After a failed read of the list of scheduled messages.
  #[cfg(feature = "ui")]
  scheduled_read_backoff: FailureBackoff<Option<u64>>,
  /// When the list was last read because the gateway said it changed.
  #[cfg(feature = "ui")]
  last_scheduled_event_read_ms: i64,
  /// The gateway connection the list of scheduled messages was read for.
  #[cfg(feature = "ui")]
  maybe_scheduled_connection: Option<u64>,
  /// The gateway connection the call history was read for (docs/notifications.md, "Calls in the timeline").
  maybe_call_lines_connection: Option<u64>,
  /// After a failed read of the call history.
  call_lines_backoff: FailureBackoff<Option<u64>>,
  /// The unread counts' row flags still to decide (docs/unread-model.md §4.7). Native only: the
  /// browser's store keeps no flags.
  #[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
  row_flags: crate::row_flags::RowFlagsJob,
  /// When the local search index takes its next step ([`SearchIndexPace`]).
  #[cfg(not(target_arch = "wasm32"))]
  search_index_pace: SearchIndexPace,
  /// The gateway connection the calendars were read for (docs/calendar.md §11).
  #[cfg(feature = "ui")]
  maybe_calendar_connection: Option<u64>,
  /// After a failed read of the calendars: not before the backoff ([`FailureBackoff`]).
  #[cfg(feature = "ui")]
  calendar_backoff: FailureBackoff<CalendarKey>,
  /// The gateway connection and meetings mark the calendar's meetings were read for
  /// (docs/calendar.md §6.1): again on a new connection and after a `meeting_update`.
  #[cfg(feature = "ui")]
  maybe_calendar_meetings_read: Option<(Option<u64>, u64)>,
  /// The gateway connection the published busy records were checked against the server for
  /// (docs/calendar.md §6.3).
  #[cfg(feature = "ui")]
  maybe_busy_connection: Option<u64>,
  /// The calendar mark and policy version the busy records were last published for.
  #[cfg(feature = "ui")]
  maybe_busy_published_for: Option<(u64, u64)>,
  /// The gateway connection the e-mail reminder availability was asked on (docs/calendar.md §8.2).
  #[cfg(feature = "ui")]
  maybe_email_reminders_connection: Option<u64>,
  /// What the e-mail reminders were last registered for (`Client::email_reminder_round_key`).
  #[cfg(feature = "ui")]
  maybe_email_reminders_for: Option<(u64, u64, String, i64)>,
  uploads: UploadMode,
}

/// Who runs the file uploads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UploadMode {
  /// The upkeep, in [`flush`]: the loop waits for every upload (the mobile runner).
  #[default]
  Inline,
  /// The host, beside its loop (`Client::start_upload`), so reads and sends are answered while a
  /// large file goes up (the web and desktop cores).
  Host,
}

impl Upkeep {
  pub fn new(interval: Duration) -> Self {
    Self {
      interval,
      maybe_synced_connection: None,
      last_attempt_ms: i64::MIN,
      has_failed: false,
      has_reported_refusal: false,
      last_local_check_ms: i64::MIN,
      maybe_key_reask_connection: None,
      is_workspace_signing_due: false,
      #[cfg(feature = "ui")]
      last_scheduled_check_ms: i64::MIN,
      #[cfg(feature = "ui")]
      next_scheduled_check_ms: i64::MIN,
      #[cfg(feature = "ui")]
      scheduled_seal_failures: 0,
      #[cfg(feature = "ui")]
      scheduled_read_backoff: Self::backoff(interval, 1),
      #[cfg(feature = "ui")]
      last_scheduled_event_read_ms: i64::MIN,
      #[cfg(feature = "ui")]
      maybe_scheduled_connection: None,
      maybe_call_lines_connection: None,
      call_lines_backoff: Self::backoff(interval, 2),
      #[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
      row_flags: crate::row_flags::RowFlagsJob::default(),
      #[cfg(not(target_arch = "wasm32"))]
      search_index_pace: SearchIndexPace::default(),
      #[cfg(feature = "ui")]
      maybe_calendar_connection: None,
      #[cfg(feature = "ui")]
      calendar_backoff: Self::backoff(interval, 3),
      #[cfg(feature = "ui")]
      maybe_calendar_meetings_read: None,
      #[cfg(feature = "ui")]
      maybe_busy_connection: None,
      #[cfg(feature = "ui")]
      maybe_busy_published_for: None,
      #[cfg(feature = "ui")]
      maybe_email_reminders_connection: None,
      #[cfg(feature = "ui")]
      maybe_email_reminders_for: None,
      uploads: UploadMode::Inline,
    }
  }

  /// The pause after a failed round: the interval, doubling up to [`FAILED_ROUND_MAX`] (issue
  /// #2661). Each backoff has its own jitter, seeded randomly so that apps don't retry in step.
  fn backoff<K: Copy + PartialEq>(interval: Duration, stream: u64) -> FailureBackoff<K> {
    let policy = RetryPolicy::new(interval, FAILED_ROUND_MAX.max(interval));
    FailureBackoff::new(policy, OsRng.next_u64() ^ stream)
  }

  /// Leaves the uploads to the host ([`UploadMode::Host`]).
  pub fn with_uploads(mut self, uploads: UploadMode) -> Self {
    self.uploads = uploads;
    self
  }

  /// Runs what is due, the member-only rounds included. Returns whether the store may have changed
  /// (the UI re-reads it then). Failures are logged and retried on a later tick: offline, every step
  /// fails fast.
  pub async fn tick<A: ServerApi, S: LocalStore>(&mut self, client: &mut Client<A, S>) -> bool {
    self.tick_with::<A, S, InPlace>(client).await
  }

  /// [`Self::tick`] without the member-only rounds, for a host that runs them itself with
  /// [`Self::run_member_rounds`] after every tick (the web client, from the signed-in app's module).
  /// Its code doesn't reference theirs ([`LeftToHost`]), so a split build can leave them out.
  pub async fn tick_shared<A: ServerApi, S: LocalStore>(&mut self, client: &mut Client<A, S>) -> bool {
    self.tick_with::<A, S, LeftToHost>(client).await
  }

  /// The rounds [`Self::tick_shared`] left out, on the same schedule as in [`Self::tick`]: the
  /// workspace's signing whenever the tick checked the workspace, roles and leavers on every call
  /// (each paced by its own state). Nothing on a meeting guest's device, which signs nothing
  /// (e2ee.md §4.6). Returns whether the store may have changed.
  pub async fn run_member_rounds<A: ServerApi, S: LocalStore>(&mut self, client: &mut Client<A, S>) -> bool {
    if !runs_member_rounds(client) {
      self.is_workspace_signing_due = false;
      return false;
    }
    if std::mem::take(&mut self.is_workspace_signing_due) {
      sign_workspace(client).await;
    }
    sign_and_remove(client).await
  }

  /// The calendars' round [`Self::tick_shared`] left out (docs/calendar.md §11), on the same
  /// schedule as in [`Self::tick`]: the web client runs it from the calendars' own module
  /// (`calendar_engine`), so neither a guest's nor a member's first visit downloads the calendar
  /// code. Nothing on a meeting guest's device, which has no calendars. Returns whether the store
  /// may have changed.
  #[cfg(feature = "ui")]
  pub async fn run_calendar_round<A: ServerApi, S: LocalStore>(&mut self, client: &mut Client<A, S>) -> bool {
    if !runs_member_rounds(client) {
      return false;
    }
    let now = client.now_ms();
    Box::pin(self.tend_calendars(client, now)).await
  }

  /// Decides a slice of the unread counts' row flags that wait ([`crate::row_flags`]): on every
  /// tick, and soon again from the host's loop while [`Self::is_row_flags_backlog`] says rows
  /// wait. Nothing the UI shows changes, so it reports no change. Nothing for a store without flags.
  #[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
  pub fn classify_rows<A: ServerApi, S: LocalStore>(&mut self, client: &Client<A, S>) {
    if let Err(error) = self
      .row_flags
      .step(client.store(), crate::row_flags::RowFlagsSlice::default())
    {
      tracing::warn!(%error, "unread row flags not decided yet");
    }
  }

  /// Whether rows wait for their flags after the last slice: the host runs the next soon.
  #[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
  pub fn is_row_flags_backlog(&self) -> bool {
    self.row_flags.is_backlog()
  }

  /// Whether the workspace's signing waits for [`Self::run_member_rounds`].
  pub fn is_workspace_signing_due(&self) -> bool {
    self.is_workspace_signing_due
  }

  /// Brings the local search index up to date now rather than at its next paced step (issue
  /// #2608): the app went to the background (what waits is indexed in the time it has left) or a
  /// search started (it read what waits itself; the next one needn't). With the index on a thread
  /// of its own this only wakes it. Nothing in the browser, which keeps no index.
  pub fn index_search_now<A: ServerApi, S: LocalStore>(&mut self, client: &mut Client<A, S>) {
    #[cfg(not(target_arch = "wasm32"))]
    self.step_search_index(client, client.now_ms());
    #[cfg(target_arch = "wasm32")]
    let _ = client;
  }

  /// The body of [`Self::tick`] and [`Self::tick_shared`].
  async fn tick_with<A: ServerApi, S: LocalStore, R: MemberRounds>(
    &mut self,
    client: &mut Client<A, S>,
  ) -> bool {
    let _step = timing::step("upkeep_tick");
    // One name per part, each ending the one before: a tick that held the thread says in which (#2530).
    let now = client.now_ms();
    let interval_ms = i64::try_from(self.interval.as_millis()).unwrap_or(i64::MAX);
    let mut is_changed = false;
    let mut _phase = timing::step("upkeep_account");
    if self.is_account_sync_due(client, now, interval_ms) {
      is_changed |= self.sync_account::<A, S, R>(client, now).await;
    }
    let is_local_check_due = now.saturating_sub(self.last_local_check_ms) >= interval_ms;
    if is_local_check_due {
      self.last_local_check_ms = now;
      _phase = timing::step("upkeep_workspace");
      self.check_workspace::<A, S, R>(client).await;
      _phase = timing::step("upkeep_marked");
      // Conversations a sync had to skip (a 403 right after a removal, a group in a bad state);
      // a local read that asks the server only for conversations that are marked.
      match client.resync_marked_conversations().await {
        Ok(caught_up) => is_changed |= caught_up > 0,
        Err(error) => tracing::debug!(%error, "skipped conversations not synced yet"),
      }
      _phase = timing::step("upkeep_self_adds");
      // Self-adds no member answered (issue #907); a local read while none is due.
      match client.retry_due_self_adds().await {
        Ok(posted) => is_changed |= posted > 0,
        Err(error) => tracing::debug!(%error, "self-adds not posted again yet"),
      }
      _phase = timing::step("upkeep_missing_keys");
      // Messages whose keys didn't come in time read "not available" (issue #888); a local read
      // of one record per conversation that waits.
      match client.settle_missing_keys() {
        Ok(changed) => is_changed |= changed,
        Err(error) => tracing::debug!(%error, "messages waiting for keys not checked"),
      }
      _phase = timing::step("upkeep_abandoned_devices");
      // Devices registered by setups given up before this one finished (issue #415); a local read
      // while there are none.
      if let Err(error) = client.revoke_abandoned_devices().await {
        tracing::debug!(%error, "abandoned device registrations not revoked yet");
      }
    }
    _phase = timing::step("upkeep_key_requests");
    // On the heap: the requests are rare, and their future would add to every tick's frame.
    is_changed |= Box::pin(self.ask_again_for_keys(client, is_local_check_due)).await;
    _phase = timing::step("upkeep_member_rounds");
    is_changed |= R::run(client, MemberRound::RolesAndLeavers).await;
    _phase = timing::step("upkeep_key_packages");
    // Key packages expire; a device that runs for weeks renews them in time (e2ee.md §4.3).
    if let Err(error) = client.renew_key_packages_if_due().await {
      tracing::debug!(%error, "key packages not renewed yet");
    }
    _phase = timing::step("upkeep_pending_changes");
    // Staggered commits (a colleague's new device) come due without a gateway event.
    if let Err(error) = client.apply_pending_changes().await {
      tracing::debug!(%error, "pending membership changes not applied yet");
    }
    _phase = timing::step("upkeep_imported_history");
    // Imported history before what this device held: one page per tick until it is all here, so
    // the loop stays responsive; nothing is read once it is.
    match client.page_imported_history().await {
      Ok(loaded) => is_changed |= loaded > 0,
      Err(error) => tracing::debug!(%error, "imported history not read further yet"),
    }
    _phase = timing::step("upkeep_search_index");
    // The local search index (issue #154): one bounded batch of what was written since, at most
    // every `SearchIndexSettings::pace` unless a backlog waits (issue #2608). Searches find what
    // waits anyway, so nothing shown changes.
    #[cfg(not(target_arch = "wasm32"))]
    if self
      .search_index_pace
      .is_due(now, client.search_index_settings().pace)
    {
      self.step_search_index(client, now);
    }
    _phase = timing::step("upkeep_row_flags");
    // The unread counts' row flags (docs/unread-model.md §4.7): one slice of at most 40 ms; the
    // host runs more while a backlog waits.
    #[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
    self.classify_rows(client);
    _phase = timing::step("upkeep_call_lines");
    // On the heap: the read is rare, and its future would add to every tick's frame.
    is_changed |= Box::pin(self.tend_call_lines(client, now)).await;
    #[cfg(feature = "ui")]
    {
      _phase = timing::step("upkeep_scheduled");
      // On the heap: sealing catches groups up, too big a future for the frame of every tick's caller.
      is_changed |= Box::pin(self.tend_scheduled(client, now)).await;
      _phase = timing::step("upkeep_calendars");
      is_changed |= Box::pin(R::tend_calendars(self, client, now)).await;
    }
    _phase = timing::step("upkeep_flush");
    let is_flushed = match self.uploads {
      UploadMode::Inline => flush(client).await,
      UploadMode::Host => flush_sends(client).await,
    };
    is_changed | is_flushed
  }

  /// Keeps the calls in the timeline (docs/notifications.md, "Calls in the timeline"): the call history is
  /// read once per gateway connection (gateway call events bring starts and ends in between) and
  /// after a call ended, for when it ended. After a failed read not before the interval.
  /// One step of the local search index, and when the next is due.
  #[cfg(not(target_arch = "wasm32"))]
  fn step_search_index<A: ServerApi, S: LocalStore>(&mut self, client: &mut Client<A, S>, now: i64) {
    let settings = client.search_index_settings().clone();
    let is_backlog = match client.index_search_step(settings.step_messages) {
      Ok(step) => !step.is_done,
      Err(error) => {
        tracing::warn!(%error, "the local search index was not brought up to date");
        false
      },
    };
    self.search_index_pace.stepped(now, settings.pace, is_backlog);
  }

  async fn tend_call_lines<A: ServerApi, S: LocalStore>(
    &mut self,
    client: &mut Client<A, S>,
    now: i64,
  ) -> bool {
    let maybe_connection = client.gateway_connections();
    let is_new_connection =
      maybe_connection.is_some() && maybe_connection != self.maybe_call_lines_connection;
    if self.call_lines_backoff.is_waiting(now, maybe_connection) {
      return false;
    }
    let is_stale = client.take_call_lines_stale();
    if !is_new_connection && !is_stale {
      return false;
    }
    match client.sync_call_lines().await {
      Ok(changed) => {
        self.maybe_call_lines_connection = maybe_connection;
        self.call_lines_backoff.succeeded();
        changed > 0
      },
      Err(error) => {
        self.call_lines_backoff.failed(now, maybe_connection);
        if is_stale {
          client.mark_call_lines_stale();
        }
        tracing::debug!(%error, "the call history was not read yet");
        false
      },
    }
  }

  /// Keeps the calendars (docs/calendar.md §11): all of them read once per gateway connection,
  /// in between only what a `calendar_update` event (or a membership change) marked stale, and the
  /// calendar outbox sent while something in it is due. No request while nothing is stale or due.
  #[cfg(feature = "ui")]
  async fn tend_calendars<A: ServerApi, S: LocalStore>(
    &mut self,
    client: &mut Client<A, S>,
    now: i64,
  ) -> bool {
    let maybe_connection = client.gateway_connections();
    // A new connection, a `meeting_update` or a `calendar_update` ends the wait after a failure.
    let key = CalendarKey {
      maybe_connection,
      meetings_mark: client.meetings_mark().unwrap_or(0),
      has_queued_updates: client.has_queued_calendar_updates(),
    };
    if self.calendar_backoff.is_waiting(now, key) {
      return false;
    }
    let is_new_connection = maybe_connection.is_some() && maybe_connection != self.maybe_calendar_connection;
    // What the gateway's `calendar_update` events noted since the last round.
    if let Err(error) = client.apply_queued_calendar_updates() {
      tracing::debug!(%error, "calendar events not judged yet");
    }
    let is_stale = client.are_calendars_stale().unwrap_or(false);
    let mut is_changed = false;
    if is_new_connection || is_stale {
      match client.sync_calendars(is_new_connection).await {
        Ok(changed) => {
          if is_new_connection {
            self.maybe_calendar_connection = maybe_connection;
          }
          is_changed |= changed;
        },
        Err(error) => {
          self.calendar_backoff.failed(now, key);
          tracing::debug!(%error, "the calendars were not read yet");
          return false;
        },
      }
    }
    // docs/calendar.md §6.1: the meetings without an entry, read again when they changed.
    let meetings_mark = client.meetings_mark().unwrap_or(0);
    let read_for = Some((maybe_connection, meetings_mark));
    if maybe_connection.is_some() && self.maybe_calendar_meetings_read != read_for {
      match client.sync_calendar_meetings().await {
        Ok(changed) => {
          self.maybe_calendar_meetings_read = read_for;
          is_changed |= changed;
          // docs/calendar.md §6.5: the space's joiners into the space-wide meetings' groups.
          if let Err(error) = client.add_space_meeting_joiners().await {
            tracing::debug!(%error, "space joiners wait for the next read of the meetings");
          }
        },
        Err(error) => {
          self.calendar_backoff.failed(now, key);
          tracing::debug!(%error, "the calendar's meetings were not read yet");
          return is_changed;
        },
      }
    }
    // docs/calendar.md §9.2: once a day, the entries the signed retention lets go join the outbox.
    if let Err(error) = client.prune_expired_calendar_entries() {
      tracing::debug!(%error, "calendar retention waits");
    }
    if client.has_due_calendar_writes().unwrap_or(false) {
      match client.flush_calendar_outbox().await {
        Ok(taken) => is_changed |= taken > 0,
        Err(error) => tracing::debug!(%error, "calendar changes wait for the server"),
      }
    }
    // docs/calendar.md §5.4: what sharing the user's own calendars still needs; a local read while
    // that is nothing.
    if maybe_connection.is_some() {
      match client.settle_calendar_shares().await {
        Ok(changed) => is_changed |= changed,
        Err(error) => tracing::debug!(%error, "the sharing of calendars waits for the server"),
      }
    }
    self.publish_busy_records(client, maybe_connection).await;
    self.register_email_reminders(client, maybe_connection).await;
    self.calendar_backoff.succeeded();
    is_changed
  }

  /// Publishes the busy records (docs/calendar.md §6.3) when the calendars or the policy changed
  /// since the last round, and checks them against the server once per gateway connection. No
  /// request while nothing changed; a failure tries again with the next round.
  #[cfg(feature = "ui")]
  async fn publish_busy_records<A: ServerApi, S: LocalStore>(
    &mut self,
    client: &mut Client<A, S>,
    maybe_connection: Option<u64>,
  ) {
    if maybe_connection.is_none() {
      return;
    }
    let is_full = maybe_connection != self.maybe_busy_connection;
    let Ok(round) = client.busy_round_key() else {
      return;
    };
    if !is_full && self.maybe_busy_published_for == Some(round) {
      return;
    }
    match client.publish_busy_records(is_full).await {
      Ok(_) => {
        self.maybe_busy_connection = maybe_connection;
        // Publishing may have given calendars their keys, which moves the mark once more.
        self.maybe_busy_published_for = client.busy_round_key().ok();
      },
      Err(error) => tracing::debug!(%error, "busy records wait for the server"),
    }
  }

  /// Registers the e-mail reminders with the server (docs/calendar.md §8.2): the availability is
  /// asked once per gateway connection; the sets are registered when the calendars, the policy,
  /// the answer or the day changed since the last round. No request while nothing changed; a
  /// failure tries again with the next round.
  #[cfg(feature = "ui")]
  async fn register_email_reminders<A: ServerApi, S: LocalStore>(
    &mut self,
    client: &mut Client<A, S>,
    maybe_connection: Option<u64>,
  ) {
    if maybe_connection.is_none() {
      return;
    }
    if maybe_connection != self.maybe_email_reminders_connection {
      match Box::pin(client.refresh_email_reminder_availability()).await {
        Ok(_) => self.maybe_email_reminders_connection = maybe_connection,
        Err(error) => {
          tracing::debug!(%error, "e-mail reminder availability waits for the server");
          return;
        },
      }
    }
    let Ok(round) = client.email_reminder_round_key() else {
      return;
    };
    if self.maybe_email_reminders_for.as_ref() == Some(&round) {
      return;
    }
    match Box::pin(client.sync_email_reminders()).await {
      Ok(_) => self.maybe_email_reminders_for = client.email_reminder_round_key().ok(),
      Err(error) => tracing::debug!(%error, "e-mail reminders wait for the server"),
    }
  }

  /// Asks the members again where this device can't write (e2ee.md §4.6, "Asking again for a lost
  /// hand-over"): with the local checks, and at once on a new gateway connection (a reconnect, a
  /// resume, the app's start). Local reads while nothing waits.
  async fn ask_again_for_keys<A: ServerApi, S: LocalStore>(
    &mut self,
    client: &mut Client<A, S>,
    is_local_check_due: bool,
  ) -> bool {
    let maybe_connection = client.gateway_connections();
    let is_new_connection = maybe_connection.is_some() && maybe_connection != self.maybe_key_reask_connection;
    if !is_local_check_due && !is_new_connection {
      return false;
    }
    let trigger = if is_new_connection {
      ReaskTrigger::NewConnection
    } else {
      ReaskTrigger::Timer
    };
    self.maybe_key_reask_connection = maybe_connection;
    match client.ask_again_for_keys(trigger).await {
      Ok(posted) => posted > 0,
      Err(error) => {
        tracing::debug!(%error, "not every request for keys went out; asked again later");
        false
      },
    }
  }

  /// Keeps this device's view of the scheduled messages (docs/scheduled-messages.md) and seals again
  /// what the group left behind. The list is read once per gateway connection (events bring changes
  /// in between); the check is a local read every [`SCHEDULED_CHECK_MS`] and no request while nothing
  /// is stale.
  #[cfg(feature = "ui")]
  async fn tend_scheduled<A: ServerApi, S: LocalStore>(
    &mut self,
    client: &mut Client<A, S>,
    now: i64,
  ) -> bool {
    let interval_ms = i64::try_from(self.interval.as_millis()).unwrap_or(i64::MAX);
    let mut is_changed = false;
    if let Some(connection) = client
      .gateway_connections()
      .filter(|connection| self.maybe_scheduled_connection != Some(*connection))
      // After a failed read not before the backoff; a new connection ends it.
      .filter(|connection| {
        !self
          .scheduled_read_backoff
          .is_waiting(now, Some(*connection))
      })
    {
      match client.refresh_scheduled().await {
        Ok(()) => {
          self.maybe_scheduled_connection = Some(connection);
          self.scheduled_read_backoff.succeeded();
          self.seal_soon(now);
          is_changed = true;
        },
        Err(error) => {
          self.scheduled_read_backoff.failed(now, Some(connection));
          tracing::debug!(%error, "scheduled messages not read yet");
        },
      }
    }
    if now.abs_diff(self.last_scheduled_event_read_ms) >= SCHEDULED_READ_PACE_MS.unsigned_abs()
      && client.take_scheduled_list_stale()
    {
      self.last_scheduled_event_read_ms = now;
      match client.refresh_scheduled().await {
        Ok(()) => {
          self.seal_soon(now);
          is_changed = true;
        },
        Err(error) => {
          tracing::debug!(%error, "scheduled messages not read yet");
          client.note_scheduled_list_stale();
        },
      }
    }
    if !self.is_scheduled_check_due(now, interval_ms) {
      return is_changed;
    }
    self.last_scheduled_check_ms = now;
    match client.seal_stale_scheduled().await {
      Ok(sealed) => {
        self.scheduled_seal_failures = 0;
        self.next_scheduled_check_ms = now.saturating_add(SCHEDULED_CHECK_MS);
        is_changed || sealed > 0
      },
      Err(error) => {
        // They stay as they are, and the list says what that means. A group that can't be caught up
        // here isn't asked about every few seconds.
        tracing::debug!(%error, "scheduled messages not sealed again yet");
        self.next_scheduled_check_ms =
          now.saturating_add(seal_backoff_ms(interval_ms, self.scheduled_seal_failures));
        self.scheduled_seal_failures = self.scheduled_seal_failures.saturating_add(1);
        is_changed
      },
    }
  }

  /// Something changed on the server or a connection came back: what failed may work now.
  #[cfg(feature = "ui")]
  fn seal_soon(&mut self, now: i64) {
    self.scheduled_seal_failures = 0;
    self.next_scheduled_check_ms = self.next_scheduled_check_ms.min(now);
  }

  /// Due at its time, and at once when this device's clock jumped back by more than the interval: the
  /// time it waits for may be far away now.
  #[cfg(feature = "ui")]
  fn is_scheduled_check_due(&self, now: i64, interval_ms: i64) -> bool {
    now >= self.next_scheduled_check_ms || now < self.last_scheduled_check_ms.saturating_sub(interval_ms)
  }

  /// Due after a new gateway connection and after a local change; after a failed attempt not
  /// before `interval` has passed.
  fn is_account_sync_due<A: ServerApi, S: LocalStore>(
    &self,
    client: &Client<A, S>,
    now: i64,
    interval_ms: i64,
  ) -> bool {
    let is_wanted = client.is_key_bag_dirty()
      || client
        .gateway_connections()
        .is_some_and(|connection| self.maybe_synced_connection != Some(connection));
    is_wanted && (!self.has_failed || now.saturating_sub(self.last_attempt_ms) >= interval_ms)
  }

  async fn sync_account<A: ServerApi, S: LocalStore, R: MemberRounds>(
    &mut self,
    client: &mut Client<A, S>,
    now: i64,
  ) -> bool {
    self.last_attempt_ms = now;
    let maybe_connection = client.gateway_connections();
    self.has_failed = true;
    if let Err(error) = client.sync_account_data().await {
      if error.is_key_bag_refused() {
        // Drafts' thumbnails go first; the next round tries again without them.
        match client.shed_draft_thumbnails() {
          Ok(true) => return false,
          Ok(false) => {},
          Err(error) => tracing::warn!(%error, "drafts' thumbnails were not dropped"),
        }
        tracing::warn!("the server refuses the key bag as too large: keys and account data aren't backed up");
        let is_news = !std::mem::replace(&mut self.has_reported_refusal, true);
        if is_news {
          client.note_key_bag_refused();
        }
        return is_news;
      }
      tracing::debug!(%error, "account data not synced yet");
      return false;
    }
    self.has_failed = false;
    self.has_reported_refusal = false;
    self.maybe_synced_connection = maybe_connection;
    // The org recovery wrap follows the signed roster and policy (security review B4). The gateway
    // does this when they change; this catches a change missed while away.
    if let Err(error) = Box::pin(client.reconcile_org_recovery()).await {
      tracing::debug!(%error, "org recovery wrap not up to date yet");
    }
    self.check_workspace::<A, S, R>(client).await;
    true
  }

  /// Owners keep the signed roster fresh (a no-op for everyone else and while it is), a roster
  /// newer than the one verified is fetched, and channel admins found the role logs of channels from
  /// before signed roles. All only ask the server when the local state says so. Left to the host
  /// ([`LeftToHost`]), the signing waits for [`Self::run_member_rounds`].
  async fn check_workspace<A: ServerApi, S: LocalStore, R: MemberRounds>(
    &mut self,
    client: &mut Client<A, S>,
  ) {
    if !R::IS_IN_PLACE {
      self.is_workspace_signing_due = true;
    }
    R::run(client, MemberRound::Roster).await;
    if let Err(error) = client.check_workspace_head().await {
      tracing::debug!(%error, "workspace head not checked yet");
    }
    if let Err(error) = client.check_channel_roles_heads().await {
      tracing::debug!(%error, "channel role heads not checked yet");
    }
    if let Err(error) = client.read_due_channel_roles().await {
      tracing::debug!(%error, "channel role logs due after a removal not read yet");
    }
    R::run(client, MemberRound::Channels).await;
  }
}

/// Where [`Upkeep`]'s member-only rounds run. A type, not a flag: an `.await` behind a constant
/// `false` stays in the state machine, and with it the code it awaits.
trait MemberRounds {
  const IS_IN_PLACE: bool;

  /// Runs `round`; whether the store may have changed.
  fn run<A: ServerApi, S: LocalStore>(
    client: &mut Client<A, S>,
    round: MemberRound,
  ) -> impl Future<Output = bool>;

  /// Keeps the calendars ([`Upkeep::tend_calendars`]); whether the store may have changed. Left to
  /// the host, it runs in [`Upkeep::run_calendar_round`].
  #[cfg(feature = "ui")]
  fn tend_calendars<A: ServerApi, S: LocalStore>(
    upkeep: &mut Upkeep,
    client: &mut Client<A, S>,
    now: i64,
  ) -> impl Future<Output = bool>;
}

/// The rounds run in the tick ([`Upkeep::tick`]).
struct InPlace;

/// The host runs them ([`Upkeep::tick_shared`], then [`Upkeep::run_member_rounds`]).
struct LeftToHost;

/// A member-only round, at its place in the tick.
#[derive(Clone, Copy, Debug)]
enum MemberRound {
  /// Owners re-sign the roster, first in the workspace check.
  Roster,
  /// Channel admins found role logs, last in it.
  Channels,
  /// Roles and leavers, after the local checks.
  RolesAndLeavers,
}

impl MemberRounds for InPlace {
  const IS_IN_PLACE: bool = true;

  async fn run<A: ServerApi, S: LocalStore>(client: &mut Client<A, S>, round: MemberRound) -> bool {
    match round {
      MemberRound::Roster => {
        refresh_roster(client).await;
        false
      },
      MemberRound::Channels => {
        found_channels(client).await;
        false
      },
      MemberRound::RolesAndLeavers => sign_and_remove(client).await,
    }
  }

  #[cfg(feature = "ui")]
  async fn tend_calendars<A: ServerApi, S: LocalStore>(
    upkeep: &mut Upkeep,
    client: &mut Client<A, S>,
    now: i64,
  ) -> bool {
    upkeep.tend_calendars(client, now).await
  }
}

impl MemberRounds for LeftToHost {
  const IS_IN_PLACE: bool = false;

  fn run<A: ServerApi, S: LocalStore>(
    _client: &mut Client<A, S>,
    _round: MemberRound,
  ) -> impl Future<Output = bool> {
    std::future::ready(false)
  }

  #[cfg(feature = "ui")]
  fn tend_calendars<A: ServerApi, S: LocalStore>(
    _upkeep: &mut Upkeep,
    _client: &mut Client<A, S>,
    _now: i64,
  ) -> impl Future<Output = bool> {
    std::future::ready(false)
  }
}

/// Whether a device has the member-only rounds to run: every device but a meeting guest's.
pub fn runs_member_rounds<A: ServerApi, S: LocalStore>(client: &Client<A, S>) -> bool {
  // An unreadable store counts as a member's: the rounds then fail and retry like any other step.
  !client.is_guest_device().unwrap_or(false)
}

/// The workspace's part of the member-only rounds, where [`Upkeep::check_workspace`] leaves it.
async fn sign_workspace<A: ServerApi, S: LocalStore>(client: &mut Client<A, S>) {
  refresh_roster(client).await;
  found_channels(client).await;
}

/// Owners sign the roster again before it expires (security review A6).
async fn refresh_roster<A: ServerApi, S: LocalStore>(client: &mut Client<A, S>) {
  if let Err(error) = client.refresh_workspace_signatures().await {
    tracing::debug!(%error, "roster not re-signed yet");
  }
}

/// Channel admins found the role logs of channels from before signed roles (e2ee.md §4.6.1).
async fn found_channels<A: ServerApi, S: LocalStore>(client: &mut Client<A, S>) {
  if let Err(error) = client.found_listed_channels().await {
    tracing::debug!(%error, "channels without a role log not founded yet");
  }
}

/// The member-only rounds of every tick: roles and leavers. Returns whether the store changed.
async fn sign_and_remove<A: ServerApi, S: LocalStore>(client: &mut Client<A, S>) -> bool {
  let mut is_changed = false;
  // Roles follow the identity provider (e2ee.md §3.1.3); a local comparison while nothing changed.
  // Boxed: the round is deep, and this future would sit in every caller's stack.
  match Box::pin(client.run_role_signing()).await {
    Ok(changed) => is_changed |= changed,
    // Paced by its own backoff, so this says it now and then at most: a person's rights may wait on it.
    Err(error) => tracing::warn!(%error, "roles not signed yet"),
  }
  // Leavers leave the groups (docs/provisioning.md §3); nothing while none is listed or due.
  match Box::pin(client.run_leaver_removal()).await {
    Ok(round) => is_changed |= round.removed > 0,
    Err(error) => tracing::warn!(%error, "leavers not removed from the groups yet"),
  }
  // Admins' devices carry on the recoveries approved on them; nothing for anybody else.
  match Box::pin(client.run_org_recovery_round()).await {
    Ok(changed) => is_changed |= changed,
    Err(error) => tracing::debug!(%error, "organization recoveries not carried on yet"),
  }
  match Box::pin(client.sync_identity_resets()).await {
    Ok(changed) => is_changed |= changed,
    Err(error) => tracing::debug!(%error, "encryption resets not read yet"),
  }
  is_changed
}

/// Sends what is waiting: problem reports into their outbox, file uploads, then link previews,
/// then the outbox (a message with files goes out once they are uploaded), then queued read
/// positions, acknowledgements, pins and presence. Returns whether the store changed.
pub async fn flush<A: ServerApi, S: LocalStore>(client: &mut Client<A, S>) -> bool {
  let mut is_changed = deliver_bug_reports(client).await;
  match client.upload_pending().await {
    Ok(uploaded) => is_changed |= uploaded > 0,
    Err(error) => tracing::debug!(%error, "uploads did not finish"),
  }
  is_changed | flush_sends(client).await
}

/// [`flush`] without the file uploads, for a host that runs them itself ([`UploadMode::Host`]).
/// Link previews are made first, so a message goes out with its preview.
pub async fn flush_sends<A: ServerApi, S: LocalStore>(client: &mut Client<A, S>) -> bool {
  // Before the host's uploads see the outbox: a report's files are written with its message.
  let mut is_changed = deliver_bug_reports(client).await;
  if let Err(error) = client.generate_pending_previews().await {
    tracing::debug!(%error, "link previews not made");
  }
  match client.flush_outbox().await {
    Ok(report) => {
      if report.pending > 0 || report.failed > 0 {
        tracing::debug!(
          sent = report.sent,
          pending = report.pending,
          failed = report.failed,
          "outbox"
        );
      }
      is_changed |= report.sent > 0 || report.is_wait_changed;
    },
    Err(error) => tracing::debug!(%error, "outbox flush did not finish"),
  }
  match client.flush_pending_actions().await {
    Ok(sent) => is_changed |= sent > 0,
    Err(error) => tracing::debug!(%error, "queued actions not sent"),
  }
  is_changed
}

/// Puts queued problem reports into their group DMs (docs/bug-reports.md); whether any went.
async fn deliver_bug_reports<A: ServerApi, S: LocalStore>(client: &mut Client<A, S>) -> bool {
  match client.deliver_bug_reports().await {
    Ok(delivered) => delivered > 0,
    Err(error) => {
      tracing::debug!(%error, "problem reports not delivered yet");
      false
    },
  }
}

#[cfg(not(target_arch = "wasm32"))]
impl SearchIndexPace {
  /// Whether a step is due at `now`: its time came, or this device's clock went back since the
  /// last step (the next would wait for the clock to catch up).
  fn is_due(&self, now: i64, pace: Duration) -> bool {
    now >= self.next_ms || self.next_ms.saturating_sub(now) > millis(pace)
  }

  /// A step ran at `now`: the next is due after `pace`, or at once while a backlog waits.
  fn stepped(&mut self, now: i64, pace: Duration, is_backlog: bool) {
    self.next_ms = if is_backlog {
      now
    } else {
      now.saturating_add(millis(pace))
    };
  }
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for SearchIndexPace {
  /// The first tick steps: an update or a restart may have left a queue.
  fn default() -> Self {
    Self { next_ms: i64::MIN }
  }
}

#[cfg(not(target_arch = "wasm32"))]
fn millis(duration: Duration) -> i64 {
  i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// How long the next round waits after `failures` earlier failures in a row: the interval, doubling.
#[cfg(feature = "ui")]
fn seal_backoff_ms(interval_ms: i64, failures: u32) -> i64 {
  interval_ms
    .saturating_mul(1_i64.checked_shl(failures.min(16)).unwrap_or(i64::MAX))
    .min(SCHEDULED_SEAL_BACKOFF_MAX_MS.max(interval_ms))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;

  const PACE: Duration = Duration::from_secs(600);
  const PACE_MS: i64 = 600_000;
  const START_MS: i64 = 1_700_000_000_000;

  mod search_index_pace {
    use super::*;

    /// Issue #2608: after a step, the next waits for the pace however often the upkeep ticks.
    #[test]
    fn a_step_waits_for_the_pace() {
      let mut pace = SearchIndexPace::default();
      assert!(pace.is_due(START_MS, PACE), "the first tick steps");
      pace.stepped(START_MS, PACE, false);
      // The upkeep ticks every minute: no step until the pace is over.
      for minute in 1..10 {
        assert!(!pace.is_due(START_MS + minute * 60_000, PACE), "minute {minute}");
      }
      assert!(pace.is_due(START_MS + PACE_MS, PACE));
    }

    /// A backlog goes on at once, tick after tick.
    #[test]
    fn a_backlog_goes_on_at_once() {
      let mut pace = SearchIndexPace::default();
      pace.stepped(START_MS, PACE, true);
      assert!(pace.is_due(START_MS, PACE));
      assert!(pace.is_due(START_MS + 1, PACE));
    }

    /// A step run out of turn (the app went to the background, a search started) starts the pace
    /// over from there.
    #[test]
    fn a_step_out_of_turn_starts_the_pace_over() {
      let mut pace = SearchIndexPace::default();
      pace.stepped(START_MS, PACE, false);
      let now = START_MS + 4 * 60_000;
      pace.stepped(now, PACE, false);
      assert!(!pace.is_due(START_MS + PACE_MS, PACE));
      assert!(pace.is_due(now + PACE_MS, PACE));
    }

    /// The device's clock going back doesn't hold the index up until the clock catches up: one
    /// step, then the pace from the new time.
    #[test]
    fn a_clock_that_goes_back_does_not_hold_the_steps_up() {
      let mut pace = SearchIndexPace::default();
      pace.stepped(START_MS, PACE, false);
      let back_by_a_day = START_MS - 24 * 60 * 60 * 1_000;
      assert!(pace.is_due(back_by_a_day, PACE));
      pace.stepped(back_by_a_day, PACE, false);
      assert!(!pace.is_due(back_by_a_day + 60_000, PACE));
      assert!(pace.is_due(back_by_a_day + PACE_MS, PACE));
    }

    /// Another pace from the settings applies from the next step.
    #[test]
    fn the_pace_is_a_setting() {
      let short = Duration::from_secs(60);
      let mut pace = SearchIndexPace::default();
      pace.stepped(START_MS, short, false);
      assert!(pace.is_due(START_MS + 60_000, short));
      assert_eq!(
        crate::search_index::SearchIndexSettings::default().pace,
        PACE,
        "ten minutes by default"
      );
    }
  }
}
