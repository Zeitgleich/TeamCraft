//! Unread and entry counts: the scans, the tallies kept between them and what decides a row's attention.

use std::collections::{BTreeMap, HashMap};

use super::CoreChatBackend;
use super::views::view_kind;
use crate::attention::{AttentionInput, AttentionKind, AttentionLevel, LevelChoice};
#[cfg(not(target_arch = "wasm32"))]
use crate::attention::{AttentionPolicy, COUNTS_MUTED_SETTING_KEY, DEFAULT_LEVEL_SETTING_KEY};
use crate::entry_tally::EntryNeed;
use crate::entry_tally::{
  self, AheadStep, Counted, EntryPass, EntryTally, HiddenEvents, TallyInputs, UnreadRows, UnreadScan,
  UnreadStep,
};
use crate::error::CoreError;
use crate::notify_rules::{MentionPreferences, load_mention_preferences, mention_rule};
use crate::row_flags::UnreadRules;
use crate::store::{
  FeedVersion, KeptActivity, LocalStore, MessageFilter, RowClassifier as _, StoredMessage, Table,
  UnreadTally, try_write_group, write_group,
};
use crate::unread_rule::{RowClass, RowRules, UnreadBoundary};
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::model::{ConversationId, ConversationKind, TimestampMs};
use teamcraft_client_api::notify::MentionRule;
use teamcraft_proto::{ClientMessageId, ConversationResponse, MessageId, NotificationLevel, UserSummary};
use teamcraft_proto::{ConversationNotificationSettings, EffectiveNotifications, effective_notifications};

/// How often the tallies of unread counts that follow the journal are handed to the store at most
/// ([`CoreChatBackend::keep_followed_tallies_if_due`]).
const FOLLOWED_KEEP_EVERY_MS: i64 = 5_000;
/// How often a count ahead starts again when what it counted no longer holds
/// ([`CoreChatBackend::count_ahead_step`]); after that the count reads the rest in one go.
const COUNT_AHEAD_STARTS: u32 = 3;
/// How often a stepwise scan of the unread counts begins again when what it read no longer holds
/// ([`CoreChatBackend::advance_unread_scan`]); after that the count reads the rest in one go.
const UNREAD_SCAN_STARTS: u32 = 3;

/// Where a backend hands the tallies it counted instead of writing them itself
/// ([`CoreChatBackend::with_tally_keeper`]).
pub type TallyKeeper = Box<dyn Fn(CountedTallies)>;

/// Unread tallies a backend counted and didn't write (issue #1962): a read thread hands them to the
/// thread that writes, which keeps them with [`Self::write`]. They are a cache: one that never gets
/// written is counted again.
#[derive(Default)]
pub struct CountedTallies {
  tallies: BTreeMap<ConversationId, EntryTally>,
}

impl CountedTallies {
  pub fn is_empty(&self) -> bool {
    self.tallies.is_empty()
  }

  /// How many conversations' tallies these are.
  pub fn len(&self) -> usize {
    self.tallies.len()
  }

  /// Adds tallies counted after these: for a conversation in both, the newer one wins.
  pub fn add_newer(&mut self, newer: Self) {
    self.tallies.extend(newer.tallies);
  }

  /// Writes them, in one group: a start counts many at once, and each on its own would wait for the
  /// disk.
  pub fn write<S: LocalStore + ?Sized>(&self, store: &S) -> Result<(), CoreError> {
    if self.tallies.is_empty() {
      return Ok(());
    }
    write_group(store, || {
      for (conversation, tally) in &self.tallies {
        store.put(Table::EntryTallies, &conversation.to_string(), &tally.to_bytes())?;
      }
      Ok(())
    })
  }
}

/// A level as the attention rule reads it; one this build doesn't know is no choice.
fn attention_level(level: &NotificationLevel) -> Option<AttentionLevel> {
  match level {
    NotificationLevel::All => Some(AttentionLevel::All),
    NotificationLevel::Mentions => Some(AttentionLevel::Mentions),
    NotificationLevel::None => Some(AttentionLevel::Nothing),
    NotificationLevel::Unknown(_) => None,
  }
}

/// A conversation kind as the attention rule tells them apart.
fn attention_kind(kind: ConversationKind) -> AttentionKind {
  match kind {
    ConversationKind::Direct | ConversationKind::Group => AttentionKind::Direct,
    ConversationKind::Integration => AttentionKind::Integration,
    ConversationKind::Public | ConversationKind::Private => AttentionKind::Channel,
  }
}

/// A count of one conversation's entry ahead of [`CoreChatBackend::entry_counts`], a step at a
/// time ([`CoreChatBackend::count_ahead`]).
pub(crate) struct CountAhead {
  /// Where the next step goes on; `None` once done.
  maybe_tally: Option<EntryTally>,
  /// The counts started so far, the first one included.
  starts: u32,
}

/// The unread rows of one conversation, counted by a scan and followed since through the store's
/// journal of writes ([`CoreChatBackend::followed_unread`]).
pub(super) struct LiveUnread {
  /// What decided them: another read position, mark or rule set scans again.
  unread_key: u64,
  /// Where the journal stood when they were last brought up to date.
  cursor: u64,
  rows: UnreadRows,
  /// A tally of them not handed to the store yet ([`CoreChatBackend::keep_followed_tallies_if_due`]).
  maybe_unkept: Option<EntryTally>,
}

/// A scan of unread counts under way, and how often it began ([`CoreChatBackend::advance_unread_scan`]).
pub(super) struct SteppedScan {
  scan: UnreadScan,
  starts: u32,
}

/// What a sidebar entry counts of a conversation ([`CoreChatBackend::entry_counts`]).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EntryCounts {
  /// Top-level messages, deleted ones not counted.
  pub(crate) messages: usize,
  pub(crate) maybe_last_activity: Option<TimestampMs>,
  pub(crate) unread: UnreadCounts,
}

/// The unread top-level messages of a conversation, and how many of them mention the user: an
/// explicit mention, or, decided on the decrypted text, `@username`, `@channel`/`@here`/`@all`,
/// the first name or a keyword (docs/notifications.md). Derived from the unread set, so a read
/// marker resets it and a replayed event can't raise it twice. Muted conversations count too.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct UnreadCounts {
  pub(crate) messages: u32,
  pub(crate) mentions: u32,
}

impl<S: LocalStore> CoreChatBackend<S> {
  /// What a conversation's sidebar entry counts, from the kept tally and only the rows it doesn't
  /// cover ([`crate::entry_tally`]). Run on every change of the conversation, so it neither copies
  /// messages nor decides a message's mention twice (a log channel can hold thousands unread, issue
  /// #1000). Callers [`Self::flush_entry_tallies`] when done.
  ///
  /// Where the device doesn't hold the conversation up to its head, the server's count stands in
  /// for the rows it lacks ([`crate::count_hint`], docs/unread-model.md §4.6).
  pub(crate) fn entry_counts(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
    need: EntryNeed,
  ) -> EntryCounts {
    let _step = crate::timing::step("entry_counts");
    let mut counts = self.local_entry_counts(response, maybe_mark, maybe_me, preferences, need);
    counts.unread = self.hinted_unread(response.id, maybe_mark, maybe_me, preferences, counts.unread);
    counts
  }

  /// `local`, the device's own counts of `conversation`, or the server's hint for what it doesn't
  /// hold ([`crate::count_hint::shown_tally`]).
  fn hinted_unread(
    &self,
    conversation: ConversationId,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
    local: UnreadCounts,
  ) -> UnreadCounts {
    // A "mark unread" is the device's own boundary, which the server doesn't know.
    if maybe_mark.is_some() {
      return local;
    }
    let to_usize = |count: u32| usize::try_from(count).unwrap_or(usize::MAX);
    let local_tally = UnreadTally {
      rows: to_usize(local.messages),
      mentions: to_usize(local.mentions),
    };
    let count_after = |through: MessageId| {
      let rules = UnreadRules::new(mention_rule(self.me, maybe_me, preferences), self.importer());
      rules.unread_tally(
        &self.store,
        conversation,
        UnreadBoundary::new(None, Some(through)),
      )
    };
    // The sealed store counts a range only by decoding the whole conversation (until S8 deletes it).
    let maybe_count_after: Option<&dyn Fn(MessageId) -> Result<UnreadTally, CoreError>> =
      self.store.keeps_summary().then_some(&count_after);
    let maybe_known = self.count_hints.borrow().clone();
    let shown = crate::count_hint::shown_tally(
      &self.store,
      maybe_known.as_deref(),
      conversation,
      || UnreadBoundary::new(None, self.read_state(conversation).effective()).start(),
      local_tally,
      maybe_count_after,
    );
    match shown {
      Ok(tally) => UnreadCounts {
        messages: u32::try_from(tally.rows).unwrap_or(u32::MAX),
        mentions: u32::try_from(tally.mentions).unwrap_or(u32::MAX),
      },
      Err(error) => {
        tracing::error!(%error, "local store read failed");
        local
      },
    }
  }

  /// [`Self::entry_counts`] of what the device holds alone.
  fn local_entry_counts(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
    need: EntryNeed,
  ) -> EntryCounts {
    if self.store.keeps_summary() {
      return self.kept_entry_counts(response, maybe_mark, maybe_me, preferences, need);
    }
    let conversation = response.id;
    let result = self.with_entry_pass(
      response,
      maybe_mark,
      maybe_me,
      preferences,
      |mut pass, maybe_inputs| {
        let Some(inputs) = maybe_inputs else {
          return entry_tally::counted_unkept(&self.store, conversation, pass);
        };
        if need == EntryNeed::Unread
          && let Some(unread) = self.followed_unread(conversation, &inputs, &mut pass)
        {
          return Ok(EntryCounts {
            unread,
            ..EntryCounts::default()
          });
        }
        // Taken before the scan: what is written meanwhile is decided again on the next read.
        let maybe_cursor = self.store.written_cursor();
        let mut rows = UnreadRows::new();
        let maybe_kept = entry_tally::kept_tally(&self.store, conversation);
        entry_tally::counted(
          &self.store,
          conversation,
          &inputs,
          maybe_kept.clone(),
          need,
          pass,
          maybe_cursor.is_some().then_some(&mut rows),
        )
        .map(|counted| match counted {
          Counted::Kept(counts, tally) => {
            if maybe_kept.as_ref() != Some(&tally) {
              self.entry_tallies.borrow_mut().insert(conversation, tally);
            }
            counts
          },
          Counted::Scanned(unread, maybe_tally) => {
            if let Some(tally) = maybe_tally {
              self.entry_tallies.borrow_mut().insert(conversation, tally);
            }
            if let Some(cursor) = maybe_cursor {
              self.live_unread.borrow_mut().insert(
                conversation,
                LiveUnread {
                  unread_key: inputs.unread_key,
                  cursor,
                  rows,
                  maybe_unkept: None,
                },
              );
            }
            EntryCounts {
              unread,
              ..EntryCounts::default()
            }
          },
        })
      },
    );
    result.unwrap_or_else(|error| {
      tracing::error!(%error, "local store read failed");
      EntryCounts::default()
    })
  }

  /// [`Self::entry_counts`] of a store that keeps each conversation's summary on write
  /// ([`LocalStore::keeps_summary`], docs/unread-model.md §4.3): O(1) where it holds under the
  /// user's rules and read position; else (a mark, rules or a summary the store's job hasn't
  /// decided yet) counted from the counting rows' index, decoding only rows the flags don't cover
  /// yet, with the same rules. Nothing is kept: the store keeps it.
  fn kept_entry_counts(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
    need: EntryNeed,
  ) -> EntryCounts {
    let conversation = response.id;
    let rules = UnreadRules::new(mention_rule(self.me, maybe_me, preferences), self.importer());
    let boundary = UnreadBoundary::new(maybe_mark, self.read_state(conversation).effective());
    let summary = self
      .read(self.store.unread_summary(conversation).map_err(CoreError::from))
      .unwrap_or_default();
    let maybe_kept = summary
      .maybe_counted
      .filter(|counted| maybe_mark.is_none() && counted.holds(rules.revision(), boundary.start()));
    let tally = match maybe_kept {
      Some(counted) => counted.tally,
      None => self.read(rules.unread_tally(&self.store, conversation, boundary)),
    };
    let mut counts = EntryCounts {
      unread: UnreadCounts {
        messages: u32::try_from(tally.rows).unwrap_or(u32::MAX),
        mentions: u32::try_from(tally.mentions).unwrap_or(u32::MAX),
      },
      ..EntryCounts::default()
    };
    if need == EntryNeed::Everything {
      counts.messages = self.message_count(conversation);
      counts.maybe_last_activity = match summary.activity {
        KeptActivity::At(at) => Some(at),
        KeptActivity::None => None,
        KeptActivity::Unknown => self.last_activity(conversation),
      };
    }
    counts
  }

  /// Reads the next few rows of `response`'s unread counts where [`Self::entry_counts`] would read
  /// hundreds or thousands of them in one go ([`EntryNeed::Unread`], issue #2477): older history
  /// came into a busy channel, and its kept tally no longer holds. True once the counts read few
  /// rows: then [`Self::entry_counts`] answers from the tally or the unread rows this scan found.
  /// The chat list calls it between entries and lets other reads in while it returns false. A scan
  /// that no longer holds begins again a few times, then leaves the rest to the count in one go.
  pub(crate) fn advance_unread_scan(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
  ) -> bool {
    // A store that keeps the summary counts no rows to step through.
    if self.store.keeps_summary() {
      return true;
    }
    let conversation = response.id;
    let maybe_stepped = self.unread_scans.borrow_mut().remove(&conversation);
    let mut stepped = match maybe_stepped {
      Some(stepped) => stepped,
      None => match self.begin_unread_scan(response, maybe_mark, maybe_me, preferences) {
        Some(scan) => SteppedScan { scan, starts: 1 },
        None => return true,
      },
    };
    let _step = crate::timing::step("entry_unread_step");
    let step = self.with_entry_pass(
      response,
      maybe_mark,
      maybe_me,
      preferences,
      |pass, maybe_inputs| {
        let inputs = maybe_inputs?;
        Some(
          stepped
            .scan
            .step(&self.store, conversation, &inputs, pass)
            .map(|(step, maybe_scan)| (step, maybe_scan, inputs.unread_key)),
        )
      },
    );
    match step {
      Some(Ok((UnreadStep::More, Some(scan), _))) => {
        stepped.scan = scan;
        self.unread_scans.borrow_mut().insert(conversation, stepped);
        false
      },
      Some(Ok((
        UnreadStep::Done {
          maybe_tally,
          rows,
          cursor,
          ..
        },
        _,
        unread_key,
      ))) => {
        if let Some(tally) = maybe_tally {
          self.entry_tallies.borrow_mut().insert(conversation, tally);
        }
        self.live_unread.borrow_mut().insert(
          conversation,
          LiveUnread {
            unread_key,
            cursor,
            rows,
            maybe_unkept: None,
          },
        );
        true
      },
      Some(Ok((UnreadStep::Lost, _, _))) if stepped.starts < UNREAD_SCAN_STARTS => {
        match self.begin_unread_scan(response, maybe_mark, maybe_me, preferences) {
          Some(scan) => {
            let starts = stepped.starts + 1;
            self
              .unread_scans
              .borrow_mut()
              .insert(conversation, SteppedScan { scan, starts });
            false
          },
          None => true,
        }
      },
      Some(Ok(_)) | None => true,
      Some(Err(error)) => {
        // The count after reads the store again and says so if it fails.
        tracing::debug!(%error, "local store read failed, counting in one go");
        true
      },
    }
  }

  /// A stepwise scan of `response`'s unread counts, where [`Self::entry_counts`] would scan many
  /// rows: neither the journal nor a kept tally answers them.
  fn begin_unread_scan(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
  ) -> Option<UnreadScan> {
    let conversation = response.id;
    self.with_entry_pass(response, maybe_mark, maybe_me, preferences, |_, maybe_inputs| {
      let inputs = maybe_inputs?;
      if self.is_followed(conversation, &inputs) {
        return None;
      }
      let begun = entry_tally::kept_tally(&self.store, conversation)
        .map(|kept| entry_tally::kept_holds_unread(&self.store, conversation, &inputs, &kept))
        .transpose()
        .and_then(|maybe_holds| match maybe_holds {
          Some(true) => Ok(None),
          _ => UnreadScan::begin(&self.store, conversation, &inputs),
        });
      begun.unwrap_or_else(|error| {
        // The count after reads the store again and says so if it fails.
        tracing::debug!(%error, "local store read failed, counting in one go");
        None
      })
    })
  }

  /// Whether `conversation`'s unread counts follow the store's journal under `inputs`
  /// ([`Self::followed_unread`]), without following it yet.
  fn is_followed(&self, conversation: ConversationId, inputs: &TallyInputs) -> bool {
    self.live_unread.borrow().get(&conversation).is_some_and(|live| {
      live.unread_key == inputs.unread_key && self.store.written_since(conversation, live.cursor).is_some()
    })
  }

  /// Starts counting `response`'s entry ahead of [`Self::entry_counts`], for a host whose only
  /// thread is the UI's (web, issue #2437): where [`Self::entry_counts`] would read thousands of
  /// rows in one go (older history came in, a rebuilt index, a long absence),
  /// [`Self::count_ahead_step`] reads them a few hundred at a time and keeps the tally, so the
  /// count after reads only what came in meanwhile. `None` when it would read few rows anyway, or
  /// the counts need no full read ([`EntryNeed::Unread`]).
  pub(crate) fn count_ahead(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
  ) -> Option<CountAhead> {
    let maybe_tally = self.ahead_start(response, maybe_mark, maybe_me, preferences);
    maybe_tally.map(|tally| CountAhead {
      maybe_tally: Some(tally),
      starts: 1,
    })
  }

  /// Counts the next rows of `ahead` ([`Self::count_ahead`]); false once it is done, its tally
  /// kept. A count that no longer holds (older rows came in meanwhile) starts again a few times,
  /// then leaves the rest to [`Self::entry_counts`]. The same arguments as the start, each step.
  pub(crate) fn count_ahead_step(
    &self,
    ahead: &mut CountAhead,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
  ) -> bool {
    let _step = crate::timing::step("entry_count_ahead");
    let Some(tally) = ahead.maybe_tally.take() else {
      return false;
    };
    let step = self.with_entry_pass(
      response,
      maybe_mark,
      maybe_me,
      preferences,
      |pass, maybe_inputs| {
        maybe_inputs.map(|inputs| entry_tally::ahead_step(&self.store, response.id, &inputs, tally, pass))
      },
    );
    match step {
      Some(Ok(AheadStep::More(next))) => {
        ahead.maybe_tally = Some(next);
        true
      },
      Some(Ok(AheadStep::Done(done))) => {
        self.entry_tallies.borrow_mut().insert(response.id, done);
        self.flush_entry_tallies();
        false
      },
      Some(Ok(AheadStep::Lost)) if ahead.starts < COUNT_AHEAD_STARTS => {
        ahead.starts += 1;
        ahead.maybe_tally = self.ahead_start(response, maybe_mark, maybe_me, preferences);
        ahead.maybe_tally.is_some()
      },
      Some(Ok(AheadStep::Lost)) | None => false,
      Some(Err(error)) => {
        // The count after reads the store again and says so if it fails.
        tracing::debug!(%error, "local store read failed, counting in one go");
        false
      },
    }
  }

  fn ahead_start(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
  ) -> Option<EntryTally> {
    if self.entry_need != EntryNeed::Everything || self.store.keeps_summary() {
      return None;
    }
    self.with_entry_pass(response, maybe_mark, maybe_me, preferences, |_, maybe_inputs| {
      let inputs = maybe_inputs?;
      let maybe_kept = entry_tally::kept_tally(&self.store, response.id);
      entry_tally::ahead_start(&self.store, response.id, &inputs, maybe_kept).unwrap_or_else(|error| {
        // The count after reads the store again and says so if it fails.
        tracing::debug!(%error, "local store read failed, counting in one go");
        None
      })
    })
  }

  /// Runs `run` with a pass that counts `response`'s rows the way [`Self::entry_counts`] does, and
  /// what a kept tally must have been counted under (`None` when the store keeps none).
  fn with_entry_pass<T>(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
    maybe_me: Option<&UserSummary>,
    preferences: &MentionPreferences,
    run: impl FnOnce(EntryPass<'_>, Option<TallyInputs>) -> T,
  ) -> T {
    let maybe_last_read = self.read_state(response.id).effective();
    let maybe_importer = self.importer();
    let mention = mention_rule(self.me, maybe_me, preferences);
    let rules = RowRules {
      mention: &mention,
      maybe_importer,
    };
    let mut memo = self.mentions.borrow_mut();
    // The import's additions among the rows come from the feed's layout, kept while the
    // conversation doesn't change: the message count reads no event of it again (issue #2518).
    // The unread counts never need them: no event counts.
    let hidden_events = || self.hidden_rows(response.id);
    let maybe_hidden_events: Option<HiddenEvents<'_>> =
      maybe_importer.map(|_| HiddenEvents::new(&hidden_events));
    let pass = EntryPass::new(
      &rules,
      &mut memo,
      UnreadBoundary::new(maybe_mark, maybe_last_read),
      maybe_hidden_events,
    );
    let maybe_inputs = self.kept_feed_version(response.id).map(|version| TallyInputs {
      version,
      maybe_importer,
      unread_key: entry_tally::unread_key(maybe_mark, maybe_last_read, maybe_importer, &mention),
      maybe_boundary: entry_tally::read_boundary(maybe_mark, maybe_last_read),
    });
    run(pass, maybe_inputs)
  }

  /// The unread counts of a conversation a scan counted before, after what the store's journal says
  /// was written to it since; a tally of them is kept when they changed. `None` when the journal
  /// can't tell or what decides them changed (a read position, a mark, the rules): scan again.
  fn followed_unread(
    &self,
    conversation: ConversationId,
    inputs: &TallyInputs,
    pass: &mut EntryPass<'_>,
  ) -> Option<UnreadCounts> {
    let mut lives = self.live_unread.borrow_mut();
    let live = lives.get_mut(&conversation)?;
    let maybe_followed = (live.unread_key == inputs.unread_key)
      .then(|| self.store.written_cursor())
      .flatten()
      .and_then(|cursor| {
        let written = self.store.written_since(conversation, live.cursor)?;
        let result = entry_tally::followed_unread(&self.store, conversation, &mut live.rows, &written, pass);
        let unread = result.unwrap_or_else(|error| {
          tracing::debug!(%error, "local store read failed, counting again");
          None
        })?;
        live.cursor = cursor;
        Some((unread, !written.is_empty()))
      });
    let Some((unread, has_changed)) = maybe_followed else {
      lives.remove(&conversation);
      return None;
    };
    let live = lives.get_mut(&conversation)?;
    if has_changed {
      match entry_tally::unread_kept_now(&self.store, conversation, inputs, unread) {
        Ok(maybe_tally) => live.maybe_unkept = maybe_tally,
        // The tally is a cache: the next start counts again.
        Err(error) => tracing::debug!(%error, "could not keep the unread counts"),
      }
    }
    self.keep_followed_tallies_if_due(&mut lives);
    Some(unread)
  }

  /// Hands the tallies of followed counts to [`Self::flush_entry_tallies`] at most every
  /// [`FOLLOWED_KEEP_EVERY_MS`]: they are only what the next start begins from, and a write group
  /// on every pass of a catch-up waits for the disk and for the catch-up's own writes.
  fn keep_followed_tallies_if_due(&self, lives: &mut HashMap<ConversationId, LiveUnread>) {
    let now = self.clock.now_ms();
    if self
      .followed_kept_at
      .get()
      .is_some_and(|at| now.saturating_sub(at) < FOLLOWED_KEEP_EVERY_MS)
    {
      return;
    }
    let mut tallies = self.entry_tallies.borrow_mut();
    for (conversation, live) in lives.iter_mut() {
      if let Some(tally) = live.maybe_unkept.take() {
        tallies.insert(*conversation, tally);
      }
    }
    self.followed_kept_at.set(Some(now));
  }

  /// The feed's version, where reads can use the store's feed index and a tally can be kept.
  fn kept_feed_version(&self, conversation: ConversationId) -> Option<FeedVersion> {
    if !self.store.indexes_feed() {
      return None;
    }
    // One that doesn't read means counting every row, which reads what is damaged anyway.
    self.store.feed_version(conversation).ok().flatten()
  }

  /// Keeps the tallies counted since the last call, in one group: a start counts many at once, and
  /// each on its own would wait for the disk. They are a cache: one not kept is counted again.
  /// While another thread holds the store's group they stay for the next call: a read pass that
  /// waited for the write lock here held up every read behind it (issue #1756). With a
  /// [`Self::with_tally_keeper`] they go to the keeper, and this backend writes nothing.
  pub(crate) fn flush_entry_tallies(&self) {
    let _step = crate::timing::step("flush_entry_tallies");
    let tallies = std::mem::take(&mut *self.entry_tallies.borrow_mut());
    if tallies.is_empty() {
      return;
    }
    if let Some(keeper) = &self.maybe_tally_keeper {
      keeper(CountedTallies { tallies });
      return;
    }
    let result: Result<Option<()>, CoreError> = try_write_group(&self.store, || {
      for (conversation, tally) in &tallies {
        self
          .store
          .put(Table::EntryTallies, &conversation.to_string(), &tally.to_bytes())?;
      }
      Ok(())
    });
    match result {
      Ok(Some(())) => {},
      Ok(None) => self.keep_for_next_flush(tallies),
      Err(error) => tracing::debug!(%error, "could not keep the sidebar counts"),
    }
  }

  /// Tallies a flush couldn't write now: the next flush tries again, and a tally counted since
  /// is newer than the one put back.
  fn keep_for_next_flush(&self, tallies: BTreeMap<ConversationId, EntryTally>) {
    let mut kept = self.entry_tallies.borrow_mut();
    for (conversation, tally) in tallies {
      kept.entry(conversation).or_insert(tally);
    }
  }

  /// What the attention rule (docs/unread-model.md §4.5) reads of a conversation: its counts and
  /// the server's word on its mute and its own and its space's notification choices.
  pub(crate) fn attention_input(
    &self,
    response: &ConversationResponse,
    unread: UnreadCounts,
  ) -> AttentionInput {
    let now = self.now_ms();
    let is_running =
      |maybe_until: Option<teamcraft_proto::UnixMillis>| maybe_until.is_some_and(|until| until.0 > now);
    let own = response
      .maybe_my_membership
      .as_ref()
      .map(|membership| LevelChoice {
        maybe_level: (!membership.is_notification_inherited)
          .then(|| attention_level(&membership.notification_level))
          .flatten(),
        is_muted: is_running(membership.maybe_muted_until),
      })
      .unwrap_or_default();
    let space = response
      .maybe_space_id
      .and_then(|space| self.space_record(space))
      .and_then(|space| space.maybe_my_notifications)
      .map(|settings| LevelChoice {
        maybe_level: settings.maybe_level.as_ref().and_then(attention_level),
        is_muted: is_running(settings.maybe_muted_until),
      })
      .unwrap_or_default();
    AttentionInput {
      id: response.id,
      maybe_space: response.maybe_space_id,
      kind: attention_kind(view_kind(response)),
      unread: unread.messages,
      mentions: unread.mentions,
      is_archived: response.is_archived,
      is_muted_by_server: self.is_muted(response),
      own,
      space,
    }
  }

  /// What applies to every conversation's attention: the synced default level and "Count muted
  /// conversations" (docs/unread-model.md §4.5). Only the apps' and the shell's ledger read it
  /// (`ui_snapshot`); a browser's page reads its own preferences.
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn attention_policy(&self) -> AttentionPolicy {
    let settings = self
      .read(crate::client::stored_account_data(&self.store))
      .settings
      .entries;
    let value = |key: &str| settings.get(key).map(|entry| entry.value.clone());
    AttentionPolicy {
      default_level: value(DEFAULT_LEVEL_SETTING_KEY)
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default(),
      counts_muted_conversations: value(COUNTS_MUTED_SETTING_KEY)
        .and_then(|value| value.as_bool())
        .unwrap_or(false),
    }
  }

  /// Whether notifications of the conversation are off now: its level is none or a mute time has
  /// not passed yet, with the space's setting standing in for a conversation the member never
  /// configured.
  pub(super) fn is_muted(&self, response: &ConversationResponse) -> bool {
    let Some(effective) = self.effective_notifications(response) else {
      return false;
    };
    effective.level == NotificationLevel::None
      || effective
        .maybe_muted_until
        .is_some_and(|until| until.0 > self.now_ms())
  }

  /// When a mute that is on now ends by itself (Unix milliseconds): the conversation's entry
  /// changes then without any write (issue #246, the snapshot cache reads it again).
  pub(crate) fn mute_end(&self, response: &ConversationResponse) -> Option<i64> {
    let until = self.effective_notifications(response)?.maybe_muted_until?.0;
    (until > self.now_ms()).then_some(until)
  }

  pub(super) fn effective_notifications(
    &self,
    response: &ConversationResponse,
  ) -> Option<EffectiveNotifications> {
    let membership = response.maybe_my_membership.as_ref()?;
    let own = ConversationNotificationSettings {
      level: membership.notification_level.clone(),
      maybe_muted_until: membership.maybe_muted_until,
      is_inherited: membership.is_notification_inherited,
      maybe_channel_mentions: None,
      maybe_quiet_hours: None,
    };
    let maybe_space = response.maybe_space_id.and_then(|space| self.space_record(space));
    Some(effective_notifications(
      &own,
      maybe_space
        .as_ref()
        .and_then(|space| space.maybe_my_notifications.as_ref()),
    ))
  }

  /// The saved mention preferences, read once per list of conversations.
  pub(crate) fn mention_preferences(&self) -> MentionPreferences {
    load_mention_preferences(&self.store).unwrap_or_else(|error| {
      tracing::warn!(%error, "mention preferences unreadable, using defaults");
      MentionPreferences::default()
    })
  }

  /// The oldest row the user hasn't read ([`crate::unread_rule`]): where the "new messages" line
  /// goes. A store with a feed index reads only the rows after the read position
  /// ([`entry_tally::first_unread_row`]), not the whole conversation (TEAMCRAFT-1D).
  pub(crate) fn first_unread_message(&self, response: &ConversationResponse) -> Option<StoredMessage> {
    let maybe_mark = self
      .read(crate::client::stored_account_data(&self.store))
      .unread_mark(response.id);
    if self.store.keeps_summary() {
      return self.kept_first_unread(response.id, maybe_mark);
    }
    let is_unread = self.unread_check(response, maybe_mark);
    if !self.store.indexes_feed() {
      return self
        .top_level(response.id)
        .into_iter()
        .find(|message| is_unread(message));
    }
    let maybe_last_read = self.read_state(response.id).effective();
    self.read(
      entry_tally::first_unread_row(
        &self.store,
        response.id,
        entry_tally::read_boundary(maybe_mark, maybe_last_read),
        &is_unread,
      )
      .map_err(CoreError::from),
    )
  }

  /// [`Self::first_unread_message`] of a store that keeps the summary: its first unread row where
  /// it holds, else one seek in the counting rows' index (the marked row when it is the user's own).
  fn kept_first_unread(
    &self,
    conversation: ConversationId,
    maybe_mark: Option<MessageId>,
  ) -> Option<StoredMessage> {
    let rules = UnreadRules::new(self.mention_rule(), self.importer());
    let boundary = UnreadBoundary::new(maybe_mark, self.read_state(conversation).effective());
    let maybe_kept = self
      .read(self.store.unread_summary(conversation).map_err(CoreError::from))
      .and_then(|summary| summary.maybe_counted)
      .filter(|counted| maybe_mark.is_none() && counted.holds(rules.revision(), boundary.start()));
    let maybe_order = match maybe_kept {
      Some(counted) => counted.maybe_first,
      None => self.read(rules.first_unread(&self.store, conversation, boundary)),
    };
    let order = maybe_order?;
    self.read(
      self
        .store
        .message(conversation, ClientMessageId::from_bytes(order.client_message_id))
        .map_err(CoreError::from),
    )
  }

  /// A conversation's top-level messages, deleted ones included.
  pub(crate) fn top_level(&self, conversation: ConversationId) -> Vec<StoredMessage> {
    self.read(
      self
        .store
        .messages(conversation, MessageFilter::TopLevel)
        .map_err(CoreError::from),
    )
  }

  /// Whether a row of `response`'s conversation is unread, given the user's "mark unread": the one
  /// row rule ([`crate::unread_rule`]) against the read position.
  pub(crate) fn unread_check(
    &self,
    response: &ConversationResponse,
    maybe_mark: Option<MessageId>,
  ) -> impl Fn(&StoredMessage) -> bool + use<S> {
    let boundary = UnreadBoundary::new(maybe_mark, self.read_state(response.id).effective());
    let mention = self.mention_rule();
    let maybe_importer = self.importer();
    move |message: &StoredMessage| {
      let rules = RowRules {
        mention: &mention,
        maybe_importer,
      };
      boundary.is_unread(message, RowClass::of(message, &rules))
    }
  }

  /// The one mention rule ([`crate::notify_rules::mention_rule`]) for the user as the store knows
  /// them.
  pub(crate) fn mention_rule(&self) -> MentionRule {
    mention_rule(
      self.me,
      self.summary_of(self.me).as_ref(),
      &self.mention_preferences(),
    )
  }
}

#[cfg(test)]
mod tests {

  use super::*;
  use crate::clock::ManualClock;
  use crate::records;
  use crate::store::ConversationEvent;
  use crate::store::MemoryStore;
  use crate::store::MessageContent;
  use crate::ui_backend::tests::id;
  use teamcraft_client_api::model::MessageKind;
  use teamcraft_client_api::model::UserId;
  use teamcraft_proto::ConversationKind as ConversationKindProto;
  use teamcraft_proto::ConversationVisibility;

  mod mention_counts {
    use super::*;

    #[test]
    fn counts_explicit_mentions_channel_words_and_keywords_but_not_own_or_plain_messages() {
      let (backend, conversation, users) = mention_fixture(&[
        (2, "hello everyone", &[]),
        (2, "ping @alice", &[]),
        (2, "@here standup", &[]),
        (2, "no text match", &[1]),
        (1, "@alice my own message", &[1]),
      ]);
      let counted = backend.to_conversation(&conversation, &users, &backend.mention_preferences());
      assert_eq!(counted.unread_count, 4);
      assert_eq!(counted.mention_count, 3);
    }

    #[test]
    fn keywords_count_and_replayed_messages_do_not_raise_the_count() {
      let (backend, conversation, users) = mention_fixture(&[(2, "deploy failed", &[])]);
      let preferences = MentionPreferences {
        keywords: vec!["deploy".into()],
        ..MentionPreferences::default()
      };
      crate::notify_rules::save_mention_preferences(&backend.store, &preferences).unwrap();
      assert_eq!(
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count,
        1
      );
      // The same event arriving again is the same stored message.
      store_message(&backend, &conversation, 0, 2, "deploy failed", &[]);
      assert_eq!(
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count,
        1
      );
    }

    #[test]
    fn messages_at_or_before_the_read_position_do_not_count() {
      let (backend, mut conversation, users) =
        mention_fixture(&[(2, "@alice one", &[]), (2, "@alice two", &[])]);
      assert_eq!(
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count,
        2
      );
      conversation.maybe_my_membership = Some(test_membership());
      set_server_read(&backend, &conversation, id(101));
      assert_eq!(
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count,
        1
      );
      set_server_read(&backend, &conversation, id(102));
      assert_eq!(
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count,
        0
      );
    }

    /// Decisions are kept per message (issue #1000), but new rules and an edited text decide again.
    #[test]
    fn new_rules_and_an_edit_decide_again() {
      let (backend, conversation, users) = mention_fixture(&[(2, "deploy failed", &[])]);
      let count = || {
        backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .mention_count
      };
      assert_eq!(count(), 0);
      let preferences = MentionPreferences {
        keywords: vec!["deploy".into()],
        ..MentionPreferences::default()
      };
      crate::notify_rules::save_mention_preferences(&backend.store, &preferences).unwrap();
      assert_eq!(count(), 1, "a new keyword");

      let mut edited = backend
        .store
        .message(conversation.id, ClientMessageId::from_bytes([1; 16]))
        .unwrap()
        .unwrap();
      edited.edits.push(crate::store::EditRecord {
        body: "deploy failed".into(),
        replaced_at_ms: 5_000,
      });
      edited.content = MessageContent::Text {
        body: "all green".into(),
        mentions: Vec::new(),
        meta: Default::default(),
      };
      backend.store.upsert_message(&edited).unwrap();
      assert_eq!(count(), 0, "the edited text");
    }

    #[test]
    fn muted_conversations_still_show_mentions() {
      let (backend, mut conversation, users) = mention_fixture(&[(2, "@alice look", &[])]);
      let mut membership = test_membership();
      membership.notification_level = teamcraft_proto::NotificationLevel::None;
      conversation.maybe_my_membership = Some(membership);
      let counted = backend.to_conversation(&conversation, &users, &backend.mention_preferences());
      assert!(counted.is_muted);
      assert_eq!(counted.mention_count, 1);
    }

    #[test]
    fn log_channels_are_quiet_unless_the_level_is_set_to_all() {
      let (backend, mut conversation, users) = mention_fixture(&[
        (2, "line one", &[]),
        (2, "line two", &[]),
        (2, "ping @alice", &[]),
      ]);
      conversation.is_integration = true;
      let counted = |conversation: &ConversationResponse| {
        backend.to_conversation(conversation, &users, &backend.mention_preferences())
      };
      // Never configured (follows the space or the default): quiet, the mention still counts.
      let mut membership = test_membership();
      membership.is_notification_inherited = true;
      conversation.maybe_my_membership = Some(membership);
      let quiet = counted(&conversation);
      assert_eq!(quiet.kind, ConversationKind::Integration);
      assert_eq!(quiet.unread_count, 0);
      assert_eq!(quiet.mention_count, 1);
      // Set to mentions on purpose: still quiet.
      let mut membership = test_membership();
      membership.notification_level = teamcraft_proto::NotificationLevel::Mentions;
      conversation.maybe_my_membership = Some(membership);
      assert_eq!(counted(&conversation).unread_count, 0);
      // Explicitly "all": counts like any channel.
      conversation.maybe_my_membership = Some(test_membership());
      assert_eq!(counted(&conversation).unread_count, 3);
      // A normal channel is unaffected.
      conversation.is_integration = false;
      let mut membership = test_membership();
      membership.is_notification_inherited = true;
      conversation.maybe_my_membership = Some(membership);
      assert_eq!(counted(&conversation).unread_count, 3);
    }

    fn test_membership() -> teamcraft_proto::MyMembership {
      teamcraft_proto::MyMembership {
        role: teamcraft_proto::ChannelRole::Member,
        notification_level: teamcraft_proto::NotificationLevel::All,
        is_favorite: false,
        maybe_last_read_message_id: None,
        maybe_muted_until: None,
        is_notification_inherited: false,
        channel_mentions: Default::default(),
        maybe_quiet_hours: None,
        reactions_seen: Default::default(),
      }
    }

    /// Alice (1) is the user; messages are `(sender, body, explicit mentions)` with server IDs 101...
    /// The server's record of `conversation` says it was read through `message`.
    fn set_server_read(
      backend: &CoreChatBackend<MemoryStore>,
      conversation: &ConversationResponse,
      message: MessageId,
    ) {
      let mut response = conversation.clone();
      response
        .maybe_my_membership
        .get_or_insert_with(test_membership)
        .maybe_last_read_message_id = Some(message);
      crate::read_position::merge_server(&backend.store, &response).unwrap();
    }

    fn mention_fixture(
      messages: &[(i64, &str, &[i64])],
    ) -> (
      CoreChatBackend<MemoryStore>,
      ConversationResponse,
      BTreeMap<UserId, UserSummary>,
    ) {
      let backend = CoreChatBackend::new(MemoryStore::new(), id(1), Box::new(ManualClock::new(0)));
      let channel = id::<ConversationId>(10);
      let conversation = ConversationResponse {
        maybe_strict: None,
        id: channel,
        maybe_space_id: None,
        kind: ConversationKindProto::Channel,
        maybe_name: Some("general".into()),
        maybe_topic: None,
        maybe_description: None,
        visibility: ConversationVisibility::Public,
        history_policy: teamcraft_proto::HistoryPolicy::Full,
        maybe_category_id: None,
        is_archived: false,
        moderation: Default::default(),
        is_integration: false,
        contains_guests: false,
        maybe_organizer_user_id: None,
        maybe_meeting_id: None,
        maybe_my_permissions: None,
        maybe_importer_user_id: None,
        maybe_imported_through: None,
        maybe_inactivity: None,
        maybe_my_membership: None,
        participants: Vec::new(),
        maybe_image: None,
      };
      for (index, (sender, body, mentions)) in messages.iter().enumerate() {
        store_message(&backend, &conversation, index, *sender, body, mentions);
      }
      let me = UserSummary {
        id: id(1),
        maybe_username: Some("alice".into()),
        display_name: "Alice Example".into(),
        kind: teamcraft_proto::UserKind::Member,
        maybe_email: None,
        maybe_organization: None,
        maybe_has_devices: None,
        is_awaiting_first_sign_in: false,
        is_deactivated: false,
        is_deleted: false,
      };
      (backend, conversation, BTreeMap::from([(me.id, me)]))
    }

    fn store_message(
      backend: &CoreChatBackend<MemoryStore>,
      conversation: &ConversationResponse,
      index: usize,
      sender: i64,
      body: &str,
      mentions: &[i64],
    ) {
      let number = u8::try_from(index).unwrap() + 1;
      backend
        .store
        .upsert_message(&StoredMessage {
          conversation_id: conversation.id,
          client_message_id: ClientMessageId::from_bytes([number; 16]),
          maybe_server_id: Some(id(100 + i64::from(number))),
          sender_user_id: id(sender),
          maybe_thread_id: None,
          sent_at_ms: 1_000 * i64::from(number),
          content: MessageContent::Text {
            body: body.into(),
            mentions: mentions.iter().map(|raw| id(*raw)).collect(),
            meta: Default::default(),
          },
          is_edited: false,
          edits: Vec::new(),
          maybe_edit_id: None,
          is_pinned: false,
          maybe_verified_commit: None,
          maybe_server_change: None,
          maybe_unreadable: None,
        })
        .unwrap();
    }

    /// Issue #811: a line derived from a commit is a change row at the commit's place. Like every
    /// event it is never unread (docs/unread-model.md §4.2).
    mod admin_lines {
      use super::*;

      #[test]
      fn a_line_is_a_change_row_with_the_commits_id() {
        let (backend, conversation, _) = mention_fixture(&[]);
        store_line(&backend, &conversation, 150, 2);
        let all = backend.all_messages(conversation.id);
        let row = backend.to_message(&all[0], &all);
        assert_eq!(row.kind, MessageKind::Change);
        assert_eq!(row.id, id::<MessageId>(150), "not shown as sending");
      }

      #[test]
      fn a_line_after_the_read_position_is_never_unread() {
        let (backend, mut conversation, users) = mention_fixture(&[(2, "before", &[])]);
        conversation.maybe_my_membership = Some(test_membership());
        set_server_read(&backend, &conversation, id(101));
        let unread = |backend: &CoreChatBackend<MemoryStore>| {
          backend
            .to_conversation(&conversation, &users, &backend.mention_preferences())
            .unread_count
        };
        store_line(&backend, &conversation, 150, 2);
        assert_eq!(unread(&backend), 0, "newer than everything read");
        records::put_json(
          &backend.store,
          Table::Conversations,
          &conversation.id.to_string(),
          &conversation,
        )
        .unwrap();
        assert_eq!(
          backend.ui_first_unread(conversation.id),
          None,
          "no new messages line"
        );
      }

      #[test]
      fn the_users_own_approval_is_not_unread() {
        let (backend, conversation, users) = mention_fixture(&[]);
        store_line(&backend, &conversation, 150, 1);
        assert_eq!(
          backend
            .to_conversation(&conversation, &users, &backend.mention_preferences())
            .unread_count,
          0
        );
      }

      /// The line of commit `commit` about user 3, written as `sender`'s.
      fn store_line(
        backend: &CoreChatBackend<MemoryStore>,
        conversation: &ConversationResponse,
        commit: i64,
        sender: i64,
      ) {
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&commit.to_be_bytes());
        backend
          .store
          .upsert_message(&StoredMessage {
            conversation_id: conversation.id,
            client_message_id: ClientMessageId::from_bytes(bytes),
            maybe_server_id: None,
            sender_user_id: id(sender),
            maybe_thread_id: None,
            sent_at_ms: 0,
            content: MessageContent::Event {
              event: ConversationEvent::AdminJoined {
                user: id(3),
                is_approved: true,
              },
            },
            is_edited: false,
            edits: Vec::new(),
            maybe_edit_id: None,
            is_pinned: false,
            maybe_verified_commit: Some(id(commit)),
            maybe_server_change: None,
            maybe_unreadable: None,
          })
          .unwrap();
      }
    }

    /// Issue #818: a line about a change the server reports is a change row at its place, counts
    /// as unread like a message there unless it names the user, and names nobody unless an
    /// announcement matched it.
    mod server_change_lines {
      use teamcraft_client_api::actions::WorkspaceEvent;

      use crate::store::{ChangeActor, ServerChange, nobody};

      use super::*;

      #[test]
      fn a_line_is_a_change_row_at_its_place_naming_whom_it_names() {
        let (backend, conversation, _) = mention_fixture(&[]);
        store_line(&backend, &conversation, 150, ChangeActor::Nobody, nobody());
        let all = backend.all_messages(conversation.id);
        let row = backend.to_message(&all[0], &all);
        assert_eq!(row.kind, MessageKind::Change);
        assert_eq!(row.id, id::<MessageId>(150), "not shown as sending");
        let extras = backend.ui_message_extras(conversation.id, &[row.id]);
        assert_eq!(
          extras[0].maybe_workspace_event,
          Some(WorkspaceEvent::Archived { maybe_by: None })
        );

        let announcement = ClientMessageId::from_bytes([9; 16]);
        store_line(
          &backend,
          &conversation,
          150,
          ChangeActor::Announced { announcement },
          id(2),
        );
        let extras = backend.ui_message_extras(conversation.id, &[row.id]);
        assert_eq!(
          extras[0].maybe_workspace_event,
          Some(WorkspaceEvent::Archived {
            maybe_by: Some(id(2))
          })
        );
      }

      #[test]
      fn a_line_after_the_read_position_is_never_unread() {
        let (backend, mut conversation, users) = mention_fixture(&[(2, "before", &[])]);
        conversation.maybe_my_membership = Some(test_membership());
        set_server_read(&backend, &conversation, id(101));
        store_line(&backend, &conversation, 150, ChangeActor::Nobody, nobody());
        let unread = backend
          .to_conversation(&conversation, &users, &backend.mention_preferences())
          .unread_count;
        assert_eq!(unread, 0, "newer than everything read, by nobody named");
      }

      #[test]
      fn the_users_own_change_is_not_unread() {
        let (backend, conversation, users) = mention_fixture(&[]);
        store_line(&backend, &conversation, 150, ChangeActor::ThisDevice, id(1));
        assert_eq!(
          backend
            .to_conversation(&conversation, &users, &backend.mention_preferences())
            .unread_count,
          0
        );
      }

      /// The line "This channel was archived" at `at`, naming `actor` (sent as `sender`).
      fn store_line(
        backend: &CoreChatBackend<MemoryStore>,
        conversation: &ConversationResponse,
        at: i64,
        actor: ChangeActor,
        sender: UserId,
      ) {
        let mut bytes = [0xff_u8; 16];
        bytes[..8].copy_from_slice(&at.to_be_bytes());
        backend
          .store
          .upsert_message(&StoredMessage {
            conversation_id: conversation.id,
            client_message_id: ClientMessageId::from_bytes(bytes),
            maybe_server_id: None,
            sender_user_id: sender,
            maybe_thread_id: None,
            sent_at_ms: 0,
            content: MessageContent::Event {
              event: ConversationEvent::Archived,
            },
            is_edited: false,
            edits: Vec::new(),
            maybe_edit_id: None,
            is_pinned: false,
            maybe_verified_commit: None,
            maybe_server_change: Some(ServerChange {
              at: id(at),
              seen_after: id(at - 1),
              seen_until: id(at - 1),
              actor,
            }),
            maybe_unreadable: None,
          })
          .unwrap();
      }
    }
  }
}
