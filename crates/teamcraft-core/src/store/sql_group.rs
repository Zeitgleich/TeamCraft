//! What the SQLite stores share: groups of writes as one transaction
//! ([`super::LocalStore::begin_writes`]), numbered layout migrations, and error mapping.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

#[cfg(target_arch = "wasm32")]
use web_time::Instant;

use rusqlite::{Connection, ErrorCode};
#[cfg(all(feature = "web-sqlite", target_arch = "wasm32"))]
use teamcraft_web_sqlite::rusqlite;

use super::log_purger::{LogPurge, WriteTurn};
use super::{GroupSite, StoreError, WriteTally};

/// A group of writes open this long is logged (issue #1681): every read thread's action and every
/// read through the writing connection waits for it. The same bound as a slow engine job.
pub(crate) const LONG_GROUP: Duration = Duration::from_millis(250);

/// Upkeep steps a marker passed over after they failed ([`MigrationKind::Marker`]): run again on
/// every open until they succeed.
const UPKEEP_DUE_TABLE: &str = "CREATE TABLE IF NOT EXISTS upkeep_due (version INTEGER PRIMARY KEY)";

/// The write tally a connection's last look found ([`super::LocalStore::recent_write_tally`]),
/// apart from the connection's lock: a read thread takes it instead of waiting for a thread that
/// holds the connection, through a `BEGIN` that waits for the log purge's truncation or a commit's
/// sync, for seconds on a phone (issue #2711).
#[derive(Debug, Default)]
pub(crate) struct LastTally {
  maybe_tally: Mutex<Option<WriteTally>>,
}

/// The group of writes open on a connection; kept under the connection's lock.
#[derive(Debug, Default)]
pub(crate) struct WriteGroup {
  /// Nesting depth; the transaction is open while it is above zero.
  depth: u32,
  /// A write of the open group failed: the group is rolled back when it ends.
  has_failed: bool,
  /// Writes lost and other connections' commits seen so far ([`super::LocalStore::write_tally`]).
  tally: WriteTally,
  /// `PRAGMA data_version` when last looked at: it changes when another connection (another
  /// process: the iOS notification extension) committed. `None` until the store watches it.
  maybe_data_version: Option<i64>,
  /// When the outermost group began, once it holds the write lock.
  maybe_began: Option<Instant>,
  /// The writing connection's log purge, whose truncation the groups take turns with: it holds
  /// SQLite's write lock for as long as its syncs take, which SQLite's busy timeout doesn't cover
  /// (issue #2651).
  maybe_purge: Option<Arc<LogPurge>>,
  /// The open group's turn, from before its `BEGIN IMMEDIATE` until it ends.
  maybe_turn: Option<WriteTurn>,
}

impl WriteGroup {
  pub(crate) fn begin(&mut self, connection: &Connection) -> Result<(), StoreError> {
    if self.depth == 0 {
      let asked = Instant::now();
      // First the turn: a truncation of the log that holds SQLite's write lock is waited for here,
      // as long as it takes. Dropped again if the group can't begin.
      let maybe_turn = self.maybe_purge.as_ref().map(LogPurge::write_turn);
      // IMMEDIATE takes the write lock now, so the commit can't fail on a reader upgrading late.
      connection
        .execute_batch("BEGIN IMMEDIATE")
        .map_err(sqlite_error)?;
      Self::note_begin_wait(asked.elapsed());
      self.maybe_turn = maybe_turn;
      self.has_failed = false;
      self.maybe_began = Some(Instant::now());
    }
    self.depth += 1;
    Ok(())
  }

  /// Commits the outermost group, or rolls it back if one of its writes failed.
  pub(crate) fn end(&mut self, connection: &Connection) -> Result<(), StoreError> {
    match self.depth {
      0 => return Ok(()),
      1 => {},
      _ => {
        self.depth -= 1;
        return Ok(());
      },
    }
    self.depth = 0;
    let maybe_writing = self.maybe_began.take().map(|began| (began, began.elapsed()));
    let ended = Self::commit_or_roll_back(self.has_failed, connection);
    self.maybe_turn = None;
    if ended.is_err() {
      self.tally.lost = self.tally.lost.saturating_add(1);
    }
    if let Some((began, writing)) = maybe_writing {
      Self::note_length(began.elapsed(), writing);
    }
    ended
  }

  /// The groups of the writing connection take turns with the truncations of `purge`, its log
  /// purge ([`LogPurge::write_turn`]).
  pub(crate) fn take_turns_with(&mut self, purge: Arc<LogPurge>) {
    self.maybe_purge = Some(purge);
  }

  /// Starts counting other connections' commits from what `connection` sees now; called when the
  /// store opens, before anything is read into memory.
  pub(crate) fn watch_other_connections(&mut self, connection: &Connection) -> Result<(), StoreError> {
    self.maybe_data_version = Some(data_version(connection)?);
    Ok(())
  }

  /// What was lost so far, and whether another connection committed since the last look. A
  /// `data_version` that can't be read counts as a foreign commit: the caller then writes all.
  #[cfg(test)]
  pub(crate) fn tally(&mut self, connection: &Connection) -> WriteTally {
    self.tally_checking(connection, || true)
  }

  /// [`Self::tally`], where a changed data version counts only if `is_commit` says another
  /// connection committed since the last look; otherwise it was a checkpoint of the log (the
  /// sealed store's purge, issue #1684), which changes no record. `is_commit` runs after the
  /// data version was read, so a commit after that read shows at the next look.
  pub(crate) fn tally_checking(
    &mut self,
    connection: &Connection,
    is_commit: impl FnOnce() -> bool,
  ) -> WriteTally {
    if let Some(seen) = self.maybe_data_version {
      let maybe_now = data_version(connection).ok();
      if maybe_now != Some(seen) {
        if maybe_now.is_none() || is_commit() {
          self.tally.foreign = self.tally.foreign.saturating_add(1);
        }
        self.maybe_data_version = maybe_now.or(Some(seen));
      }
    }
    self.tally
  }

  /// Before a write: inside a group, the transaction must still be open. SQLite rolls it back by
  /// itself on some errors (a full disk, an I/O error); a later write would then be committed on
  /// its own, outside the group, so it is refused and the group fails.
  pub(crate) fn check_open(&mut self, connection: &Connection) -> Result<(), StoreError> {
    if self.depth > 0 && connection.is_autocommit() {
      self.has_failed = true;
      return Err(StoreError::GroupFailed("the transaction ended early".into()));
    }
    Ok(())
  }

  /// Whether the open group is the outermost and will commit when it ends (none of its writes
  /// failed, and SQLite didn't end its transaction early).
  pub(crate) fn will_commit(&self, connection: &Connection) -> bool {
    self.depth == 1 && !self.has_failed && !connection.is_autocommit()
  }

  /// Whether a group of writes is open on the connection.
  pub(crate) fn is_open(&self) -> bool {
    self.depth > 0
  }

  /// A write failed; inside a group this undoes the group. Outside one it is lost by itself.
  pub(crate) fn note_failure(&mut self) {
    if self.depth > 0 {
      self.has_failed = true;
    } else {
      self.tally.lost = self.tally.lost.saturating_add(1);
    }
  }

  /// Logs a group that waited long to begin (issue #2530): for the log purge's truncation (its
  /// turn), or for SQLite's write lock another process held. It counts in no group's length.
  fn note_begin_wait(waited: Duration) {
    if waited < LONG_GROUP {
      return;
    }
    let site = GroupSite::current().map_or_else(|| "unknown".to_owned(), site_label);
    tracing::info!(
      target: "teamcraft_lifecycle",
      site = %site,
      waited_ms = waited.as_millis(),
      "write group waited for the database"
    );
  }

  /// Logs a group that held the write lock for long: `held` from its beginning to the end of its
  /// commit, `writing` until the commit began, so a slow sync (a checkpoint of the log in the
  /// commit) tells apart from slow steps. `site` names the code that began it ([`GroupSite`]).
  fn note_length(held: Duration, writing: Duration) {
    if held < LONG_GROUP {
      return;
    }
    let site = GroupSite::current().map_or_else(|| "unknown".to_owned(), site_label);
    tracing::info!(
      target: "teamcraft_lifecycle",
      site = %site,
      held_ms = held.as_millis(),
      writing_ms = writing.as_millis(),
      commit_ms = held.saturating_sub(writing).as_millis(),
      "long write group"
    );
  }

  /// Ends the outermost group's transaction: commits it, or rolls it back if one of its writes
  /// failed.
  fn commit_or_roll_back(has_failed: bool, connection: &Connection) -> Result<(), StoreError> {
    // SQLite may have rolled the transaction back by itself (a full disk, an I/O error).
    let is_open = !connection.is_autocommit();
    if has_failed {
      if is_open {
        connection.execute_batch("ROLLBACK").map_err(sqlite_error)?;
      }
      return Err(StoreError::GroupFailed("a write of the group failed".into()));
    }
    if !is_open {
      return Err(StoreError::GroupFailed("the transaction ended early".into()));
    }
    if let Err(error) = connection.execute_batch("COMMIT") {
      // Deliberately ignored: rolling back after a failed commit only makes sure the connection
      // leaves the transaction; the commit's error is the one reported.
      let _ = connection.execute_batch("ROLLBACK");
      return Err(StoreError::GroupFailed(error.to_string()));
    }
    Ok(())
  }
}

/// A group's site as the reports show it: the source file from its crate's folder on, and the line
/// (`teamcraft-core/src/search_index.rs:271`). A place in the code, never data; the debug log keeps
/// the `site` field (issue #1967). Whatever the build machine's path was before `crates/` goes, and
/// a file outside the workspace keeps only its name.
fn site_label(at: &std::panic::Location<'_>) -> String {
  let file = at.file().replace('\\', "/");
  let short = match file.rsplit_once("crates/") {
    Some((_, inside)) => inside,
    None => file.rsplit('/').next().unwrap_or(&file),
  };
  format!("{short}:{}", at.line())
}

/// SQLite's own corruption reports become [`StoreError::Corrupt`], so the app offers recovery
/// instead of a generic failure.
pub(crate) fn sqlite_error(error: rusqlite::Error) -> StoreError {
  match error.sqlite_error_code() {
    Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => StoreError::Corrupt(error.to_string()),
    _ => StoreError::Database(error.to_string()),
  }
}

/// One step of a store's layout: brings `version - 1` to `version`. Released steps are never
/// edited; a new one is appended (with a fixture database, store/fixtures.rs, if it changes the
/// layout).
#[derive(Clone, Copy)]
pub(crate) struct Migration {
  pub(crate) version: i64,
  pub(crate) kind: MigrationKind,
}

/// How a step runs.
#[derive(Clone, Copy)]
pub(crate) enum MigrationKind {
  /// Changes tables: runs in a transaction together with setting its version, so it is applied
  /// whole or not at all.
  Layout(fn(&Connection) -> Result<(), StoreError>),
  /// Upkeep that can't run in a transaction (`VACUUM`), after the earlier steps committed; the
  /// version is set only once it succeeded. It doesn't change what the store reads, so a failure
  /// (a full disk) is retried on the next start, unless a later layout step depends on it.
  Maintenance(fn(&Connection) -> Result<(), StoreError>),
  /// Changes no table but what records hold, which the client moves when it opens the store (the
  /// MLS state per entry, `mls_storage`): versions before refuse the database instead of misreading
  /// it. It must not wait for upkeep: a failed upkeep step before it is noted as due
  /// (`upkeep_due`) and run again on every open, and the marker is set anyway. A process that leaves
  /// the layout to the app reads a store with only markers ahead (`check_layout_left_to_app`): a
  /// marker whose records such a process can't read refuses them itself, as the MLS record does.
  Marker,
}

/// The version the last of `steps` brings a database to.
pub(crate) const fn latest_version(steps: &[Migration]) -> i64 {
  match steps.last() {
    Some(step) => step.version,
    None => 0,
  }
}

/// Brings the layout (`PRAGMA user_version`) up to the last of `steps`, in order. A layout step
/// runs in its own transaction together with setting its version, so a crash or a failed step
/// leaves the database at the last step that completed; a maintenance step runs outside one
/// ([`MigrationKind::Maintenance`]). A newer layout than this version knows is refused untouched.
/// Upkeep a marker passed over earlier runs first.
pub(crate) fn run_migrations(connection: &Connection, steps: &[Migration]) -> Result<(), StoreError> {
  let supported = latest_version(steps);
  let found = user_version(connection)?;
  if found > supported {
    return Err(StoreError::NewerSchema { found, supported });
  }
  run_due_upkeep(connection, steps)?;
  for (index, step) in steps.iter().enumerate().filter(|(_, step)| step.version > found) {
    match step.kind {
      MigrationKind::Layout(apply) => {
        let transaction = connection.unchecked_transaction().map_err(sqlite_error)?;
        apply(&transaction)?;
        set_user_version(&transaction, step.version)?;
        transaction.commit().map_err(sqlite_error)?;
      },
      MigrationKind::Marker => set_user_version(connection, step.version)?,
      MigrationKind::Maintenance(apply) => {
        if let Err(error) = apply(connection).and_then(|()| set_user_version(connection, step.version)) {
          let later = &steps[index + 1..];
          let is_needed_later = later
            .iter()
            .any(|later| matches!(later.kind, MigrationKind::Layout(_)));
          if error.is_unreadable() || is_needed_later {
            return Err(error);
          }
          let has_marker_later = later
            .iter()
            .any(|later| matches!(later.kind, MigrationKind::Marker));
          if has_marker_later && pass_over_upkeep(connection, step.version).is_ok() {
            tracing::warn!(%error, version = step.version, "local database upkeep failed; trying again on the next start, the layout goes on");
            continue;
          }
          // Steps run in order: the later maintenance steps wait for this one too.
          tracing::warn!(%error, version = step.version, "local database upkeep failed; trying again on the next start");
          return Ok(());
        }
      },
    }
  }
  Ok(())
}

/// Notes a failed upkeep step as due and moves the layout past it, together: a later marker must
/// not wait for upkeep ([`MigrationKind::Marker`]).
fn pass_over_upkeep(connection: &Connection, version: i64) -> Result<(), StoreError> {
  let transaction = connection.unchecked_transaction().map_err(sqlite_error)?;
  transaction
    .execute_batch(UPKEEP_DUE_TABLE)
    .map_err(sqlite_error)?;
  transaction
    .execute(
      "INSERT OR IGNORE INTO upkeep_due (version) VALUES (?1)",
      [version],
    )
    .map_err(sqlite_error)?;
  set_user_version(&transaction, version)?;
  transaction.commit().map_err(sqlite_error)
}

/// Runs the upkeep steps [`pass_over_upkeep`] noted as due; one that fails again stays due.
fn run_due_upkeep(connection: &Connection, steps: &[Migration]) -> Result<(), StoreError> {
  let has_table = connection
    .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'upkeep_due'")
    .and_then(|mut statement| statement.exists([]))
    .map_err(sqlite_error)?;
  if !has_table {
    return Ok(());
  }
  let due: Vec<i64> = connection
    .prepare("SELECT version FROM upkeep_due ORDER BY version")
    .and_then(|mut statement| {
      statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()
    })
    .map_err(sqlite_error)?;
  for version in due {
    let maybe_apply = steps.iter().find_map(|step| match step.kind {
      MigrationKind::Maintenance(apply) if step.version == version => Some(apply),
      _ => None,
    });
    let outcome = match maybe_apply {
      Some(apply) => apply(connection),
      // Not a step of this version: nothing to run.
      None => Ok(()),
    };
    match outcome {
      Ok(()) => {
        connection
          .execute("DELETE FROM upkeep_due WHERE version = ?1", [version])
          .map_err(sqlite_error)?;
      },
      Err(error) if error.is_unreadable() => return Err(error),
      Err(error) => {
        tracing::warn!(%error, version, "local database upkeep failed again; trying on the next start");
      },
    }
  }
  Ok(())
}

/// Whether a process that leaves the layout to the app may read this database without running a
/// step: a newer layout is refused as always, and so is any step that changes tables or the file.
/// Marker steps change neither, so a store with only those ahead reads as it is; they stay ahead,
/// as does upkeep noted as due, for the app.
pub(crate) fn check_layout_left_to_app(
  connection: &Connection,
  steps: &[Migration],
) -> Result<(), StoreError> {
  let supported = latest_version(steps);
  let found = user_version(connection)?;
  if found > supported {
    return Err(StoreError::NewerSchema { found, supported });
  }
  let runs_steps = steps
    .iter()
    .filter(|step| step.version > found)
    .any(|step| !matches!(step.kind, MigrationKind::Marker));
  if runs_steps {
    return Err(StoreError::LayoutBehind { found, supported });
  }
  Ok(())
}

fn user_version(connection: &Connection) -> Result<i64, StoreError> {
  connection
    .query_row("PRAGMA user_version", [], |row| row.get(0))
    .map_err(sqlite_error)
}

fn set_user_version(connection: &Connection, version: i64) -> Result<(), StoreError> {
  connection
    .execute_batch(&format!("PRAGMA user_version = {version}"))
    .map_err(sqlite_error)
}

fn data_version(connection: &Connection) -> Result<i64, StoreError> {
  connection
    .query_row("PRAGMA data_version", [], |row| row.get(0))
    .map_err(sqlite_error)
}

impl LastTally {
  /// A look at the connection when nobody holds it (`look` runs under its lock), else the last
  /// look's tally; `None` while nobody looked yet.
  pub(crate) fn look_or_last<T>(
    &self,
    connection: &Mutex<T>,
    look: impl FnOnce(&mut T) -> WriteTally,
  ) -> Option<WriteTally> {
    let mut guard = match connection.try_lock() {
      Ok(guard) => guard,
      // A poisoned lock only means another thread panicked; SQLite keeps the connection consistent.
      Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
      Err(TryLockError::WouldBlock) => return *self.lock(),
    };
    Some(self.keep(look(&mut guard)))
  }

  /// Keeps `tally` as the last look's and returns it.
  pub(crate) fn keep(&self, tally: WriteTally) -> WriteTally {
    *self.lock() = Some(tally);
    tally
  }

  fn lock(&self) -> MutexGuard<'_, Option<WriteTally>> {
    self.maybe_tally.lock().unwrap_or_else(PoisonError::into_inner)
  }
}

#[cfg(test)]
pub(crate) mod tests {
  use super::*;

  const STEPS: &[Migration] = &[
    Migration {
      version: 1,
      kind: MigrationKind::Layout(|connection| create(connection, "one")),
    },
    Migration {
      version: 2,
      kind: MigrationKind::Layout(|connection| create(connection, "two")),
    },
    Migration {
      version: 3,
      kind: MigrationKind::Layout(|connection| {
        create(connection, "three")?;
        Err(StoreError::Database("step 3 fails".into()))
      }),
    },
  ];

  /// Upkeep that works once the table `allowed` exists (a full disk until then).
  const WITH_UPKEEP: &[Migration] = &[
    Migration {
      version: 1,
      kind: MigrationKind::Layout(|connection| create(connection, "one")),
    },
    Migration {
      version: 2,
      kind: MigrationKind::Maintenance(|connection| {
        if has_table(connection, "allowed") {
          connection.execute_batch("VACUUM").map_err(sqlite_error)
        } else {
          Err(StoreError::Database("disk full".into()))
        }
      }),
    },
  ];

  /// A store's steps go 1, 2, 3, … without gaps or repeats.
  pub(crate) fn assert_numbered(steps: &[Migration]) {
    for (index, step) in steps.iter().enumerate() {
      assert_eq!(step.version, index as i64 + 1);
    }
  }

  #[test]
  fn each_step_commits_on_its_own_and_a_failed_one_leaves_the_last_good_version() {
    assert_numbered(STEPS);
    let connection = Connection::open_in_memory().unwrap();
    let failed = run_migrations(&connection, STEPS);
    assert!(failed.is_err());
    assert_eq!(version(&connection), 2);
    assert!(has_table(&connection, "two"));
    assert!(
      !has_table(&connection, "three"),
      "the failed step was rolled back"
    );
    // Run again: only the missing step, which fails again.
    assert!(run_migrations(&connection, STEPS).is_err());
    run_migrations(&connection, &STEPS[..2]).unwrap();
    assert_eq!(version(&connection), 2);
    let newer = run_migrations(&connection, &STEPS[..1]);
    assert!(matches!(
      newer,
      Err(StoreError::NewerSchema {
        found: 2,
        supported: 1
      })
    ));
  }

  #[test]
  fn failed_upkeep_is_tried_again_on_the_next_start_and_the_store_opens() {
    assert_numbered(WITH_UPKEEP);
    let connection = Connection::open_in_memory().unwrap();
    run_migrations(&connection, WITH_UPKEEP).unwrap();
    assert_eq!(version(&connection), 1, "not marked done");
    create(&connection, "allowed").unwrap();
    run_migrations(&connection, WITH_UPKEEP).unwrap();
    assert_eq!(version(&connection), 2);
    // A later layout step that depends on it makes a failure an error.
    let connection = Connection::open_in_memory().unwrap();
    let with_layout_after: Vec<Migration> = WITH_UPKEEP
      .iter()
      .copied()
      .chain([Migration {
        version: 3,
        kind: MigrationKind::Layout(|connection| create(connection, "three")),
      }])
      .collect();
    assert!(run_migrations(&connection, &with_layout_after).is_err());
    assert_eq!(version(&connection), 1);
  }

  /// Issue #424: a marker is set though the upkeep before it failed (an older version must refuse
  /// the database); the upkeep stays due and runs on a later open.
  #[test]
  fn a_marker_is_set_though_upkeep_before_it_failed() {
    let with_marker: Vec<Migration> = WITH_UPKEEP
      .iter()
      .copied()
      .chain([Migration {
        version: 3,
        kind: MigrationKind::Marker,
      }])
      .collect();
    assert_numbered(&with_marker);
    let connection = Connection::open_in_memory().unwrap();
    run_migrations(&connection, &with_marker).unwrap();
    assert_eq!(version(&connection), 3, "marked although the upkeep failed");
    assert_eq!(due_upkeep(&connection), [2]);
    // An older version (without the marker) refuses it now.
    assert!(matches!(
      run_migrations(&connection, &with_marker[..2]),
      Err(StoreError::NewerSchema { found: 3, .. })
    ));
    // Still failing: stays due, the store opens.
    run_migrations(&connection, &with_marker).unwrap();
    assert_eq!(due_upkeep(&connection), [2]);
    create(&connection, "allowed").unwrap();
    run_migrations(&connection, &with_marker).unwrap();
    assert!(due_upkeep(&connection).is_empty(), "ran once it could");
    assert_eq!(version(&connection), 3);
  }

  /// Issue #1967: a site names the crate's file and line, without the build machine's folders.
  #[test]
  fn a_site_names_the_file_from_its_crate_on() {
    let here = std::panic::Location::caller();
    let label = site_label(here);
    assert_eq!(
      label,
      format!("teamcraft-core/src/store/sql_group.rs:{}", here.line())
    );
  }

  /// Outside a group a failed write is lost by itself; inside one it counts once, when the group
  /// is rolled back.
  #[test]
  fn a_failed_write_counts_as_lost_outside_a_group_and_with_its_group_inside_one() {
    let connection = Connection::open_in_memory().unwrap();
    let mut group = WriteGroup::default();
    group.note_failure();
    assert_eq!(group.tally(&connection).lost, 1);

    group.begin(&connection).unwrap();
    group.note_failure();
    group.note_failure();
    assert_eq!(group.tally(&connection).lost, 1, "the group hasn't ended");
    assert!(group.end(&connection).is_err());
    assert_eq!(group.tally(&connection).lost, 2);
  }

  /// Another connection's commit shows in the tally; this connection's own don't.
  #[test]
  fn commits_of_another_connection_are_counted() {
    let directory = std::env::temp_dir().join(format!(
      "teamcraft-sql-group-{}",
      rand_core::RngCore::next_u64(&mut rand_core::OsRng)
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("shared.db");
    let ours = Connection::open(&path).unwrap();
    ours.execute_batch("CREATE TABLE t (x INTEGER)").unwrap();
    let mut group = WriteGroup::default();
    group.watch_other_connections(&ours).unwrap();
    group.begin(&ours).unwrap();
    ours.execute_batch("INSERT INTO t VALUES (1)").unwrap();
    group.end(&ours).unwrap();
    assert_eq!(
      group.tally(&ours),
      WriteTally::default(),
      "own commits don't count"
    );

    let theirs = Connection::open(&path).unwrap();
    theirs.execute_batch("INSERT INTO t VALUES (2)").unwrap();
    assert_eq!(group.tally(&ours).foreign, 1);
    assert_eq!(group.tally(&ours).foreign, 1, "counted once");
    drop((ours, theirs));
    std::fs::remove_dir_all(&directory).unwrap();
  }

  fn create(connection: &Connection, name: &str) -> Result<(), StoreError> {
    connection
      .execute_batch(&format!("CREATE TABLE {name} (x INTEGER)"))
      .map_err(sqlite_error)
  }

  fn due_upkeep(connection: &Connection) -> Vec<i64> {
    connection
      .prepare("SELECT version FROM upkeep_due ORDER BY version")
      .unwrap()
      .query_map([], |row| row.get(0))
      .unwrap()
      .map(Result::unwrap)
      .collect()
  }

  fn version(connection: &Connection) -> i64 {
    connection
      .query_row("PRAGMA user_version", [], |row| row.get(0))
      .unwrap()
  }

  fn has_table(connection: &Connection, name: &str) -> bool {
    connection
      .prepare("SELECT 1 FROM sqlite_master WHERE name = ?1")
      .and_then(|mut statement| statement.exists([name]))
      .unwrap_or(false)
  }
}
