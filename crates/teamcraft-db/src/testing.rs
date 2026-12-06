//! Throwaway databases for integration tests (feature `integration`).
//!
//! Tests skip themselves (with a note on stderr) when `DATABASE_URL` is not set, so
//! `cargo test --workspace --all-features` also works without the dev stack. Each test migrates its
//! own database on the server named by `DATABASE_URL` and drops it at the end.
//!
//! CI sets `TEST_DATABASE_REQUIRED`: there a test without a database fails, because a suite that
//! skips itself looks exactly like a suite that passed (#1280).
//!
//! A test killed by a timeout or a crash never drops its database. On the shared dev Postgres these
//! pile up (gigabytes, and each one keeps statistics in shared memory), so the first test of a
//! process drops the ones that are leaked: named by this module, older than [`LEAKED_AFTER`] and
//! without a connection. The creation time is part of the name for that.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sqlx::{Connection, PgConnection};

/// Re-exported so tests of other crates can seed and inspect the database directly.
pub use sqlx::{self, PgPool};

use crate::{Database, DatabaseOptions};

/// Not `TEAMCRAFT_...`: the server's configuration takes every variable with that prefix as a
/// setting, and refuses the ones it doesn't know.
const DATABASE_REQUIRED: &str = "TEST_DATABASE_REQUIRED";

/// Names are `{DATABASE_PREFIX}{creation time in Unix seconds}_{pid}_{counter}_{nanos}`. The `t` keeps
/// the names of the earlier scheme (no time in them) out of the sweep: they are never touched.
const DATABASE_PREFIX: &str = "tc_test_t";

/// A test database older than this with no connection is leaked. Far above the longest test, so a
/// database a running test uses is never taken, even on a slow machine.
const LEAKED_AFTER: Duration = Duration::from_secs(6 * 60 * 60);

static DATABASE_COUNTER: AtomicU32 = AtomicU32::new(0);

/// Set until the first test of this process has swept the leaked databases.
static IS_SWEEP_PENDING: AtomicBool = AtomicBool::new(true);

pub struct TestDatabase {
  pub db: Database,
  pub pool: PgPool,
  name: String,
  admin_url: String,
}

impl TestDatabase {
  /// `None` (the test is skipped) when `DATABASE_URL` is not set, unless `DATABASE_REQUIRED` is set.
  pub async fn create() -> Option<Self> {
    let test_db = Self::create_unmigrated().await?;
    test_db.db.migrate().await.unwrap();
    Some(test_db)
  }

  /// Like [`Self::create`], migrated only up to `version` (inclusive): for a test of a migration
  /// against rows of the schema before it. [`Database::migrate`] then applies the rest.
  pub async fn create_migrated_to(version: i64) -> Option<Self> {
    let test_db = Self::create_unmigrated().await?;
    sqlx::migrate!("./migrations")
      .run_to(version, &test_db.pool)
      .await
      .unwrap();
    Some(test_db)
  }

  async fn create_unmigrated() -> Option<Self> {
    let Ok(admin_url) = std::env::var("DATABASE_URL") else {
      assert!(
        std::env::var_os(DATABASE_REQUIRED).is_none(),
        "{DATABASE_REQUIRED} is set, so this test may not skip, but DATABASE_URL is not set"
      );
      eprintln!("skipping: DATABASE_URL is not set");
      return None;
    };
    let created = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let name = format!(
      "{DATABASE_PREFIX}{}_{}_{}_{}",
      created.as_secs(),
      std::process::id(),
      DATABASE_COUNTER.fetch_add(1, Ordering::SeqCst),
      created.subsec_nanos()
    );

    let mut admin = PgConnection::connect(&admin_url).await.unwrap();
    if IS_SWEEP_PENDING.swap(false, Ordering::SeqCst) {
      drop_leaked_databases(&mut admin, SystemTime::now()).await;
    }
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
      .execute(&mut admin)
      .await
      .unwrap();

    let (base, _) = admin_url.rsplit_once('/').unwrap();
    // The same connection settings as production (jit off).
    let db = Database::connect(&format!("{base}/{name}"), &DatabaseOptions::default())
      .await
      .unwrap();
    let pool = db.pool().clone();
    Some(Self {
      db,
      pool,
      name,
      admin_url,
    })
  }

  pub async fn table_exists(&self, name: &str) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
      .bind(name)
      .fetch_one(&self.pool)
      .await
      .unwrap()
  }

  /// What Postgres sees when a server process is killed (`kill -9`): every other connection to
  /// the database ends at once, and their open transactions roll back.
  pub async fn terminate_connections(&self) {
    sqlx::query(
      "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
       WHERE datname = current_database() AND pid <> pg_backend_pid()",
    )
    .execute(&self.pool)
    .await
    .unwrap();
  }

  /// A new pool on the same database, as a restarted server process opens it.
  pub async fn reconnect(&self) -> Database {
    let (base, _) = self.admin_url.rsplit_once('/').unwrap();
    Database::connect(&format!("{base}/{}", self.name), &DatabaseOptions::default())
      .await
      .unwrap()
  }

  pub async fn drop_database(self) {
    self.pool.close().await;
    let mut admin = PgConnection::connect(&self.admin_url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
      "DROP DATABASE IF EXISTS {} WITH (FORCE)",
      self.name
    )))
    .execute(&mut admin)
    .await
    .unwrap();
  }
}

/// Drops the test databases that were created more than [`LEAKED_AFTER`] before `now`. Best effort:
/// a failure only leaves a database for the next sweep. `DROP DATABASE` without `FORCE` refuses a
/// database somebody is connected to, so even a wrong guess about its age cannot end a running test.
async fn drop_leaked_databases(admin: &mut PgConnection, now: SystemTime) {
  let Ok(names) =
    sqlx::query_scalar::<_, String>("SELECT datname FROM pg_database WHERE starts_with(datname, $1)")
      .bind(DATABASE_PREFIX)
      .fetch_all(&mut *admin)
      .await
  else {
    return;
  };
  let mut dropped = 0_usize;
  for name in names.iter().filter(|name| is_leaked(name, now)) {
    // `is_leaked` only passes `[a-z0-9_]`, so the name is safe to put in the statement.
    let statement = format!("DROP DATABASE IF EXISTS \"{name}\"");
    if sqlx::query(sqlx::AssertSqlSafe(statement))
      .execute(&mut *admin)
      .await
      .is_ok()
    {
      dropped += 1;
    }
  }
  if dropped > 0 {
    eprintln!("dropped {dropped} leaked test database(s) from earlier runs");
  }
}

fn is_leaked(name: &str, now: SystemTime) -> bool {
  created_at(name)
    .and_then(|created| now.duration_since(created).ok())
    .is_some_and(|age| age > LEAKED_AFTER)
}

/// The creation time in the name; `None` for a name this module did not write. A time in the future
/// (a fast clock on the creator's machine) is returned as it is: it is simply not old yet.
fn created_at(name: &str) -> Option<SystemTime> {
  if !name
    .bytes()
    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
  {
    return None;
  }
  let secs: u64 = name
    .strip_prefix(DATABASE_PREFIX)?
    .split('_')
    .next()?
    .parse()
    .ok()?;
  UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

#[cfg(test)]
mod tests {
  use super::*;

  const HOUR: Duration = Duration::from_secs(60 * 60);

  mod leaked_names {
    use super::*;

    #[test]
    fn an_old_database_is_leaked_and_a_young_one_is_not() {
      let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
      let created = |age: Duration| {
        let secs = (now - age).duration_since(UNIX_EPOCH).unwrap().as_secs();
        format!("{DATABASE_PREFIX}{secs}_4242_0_123456789")
      };

      assert!(is_leaked(&created(7 * HOUR), now));
      assert!(!is_leaked(&created(5 * HOUR), now));
      assert!(!is_leaked(&created(Duration::ZERO), now));
    }

    #[test]
    fn a_creation_time_in_the_future_is_not_leaked() {
      let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);

      assert!(!is_leaked("tc_test_t1800003600_1_0_0", now));
    }

    #[test]
    fn names_not_written_by_this_module_are_never_leaked() {
      let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);

      // The scheme before the time was part of the name, and other databases of the instance.
      assert!(!is_leaked("tc_test_4242_0_123456789", now));
      assert!(!is_leaked("teamcraft", now));
      assert!(!is_leaked("teamcraft_e2e_0123456789abcdef", now));
      assert!(!is_leaked("tc_test_t", now));
      assert!(!is_leaked("tc_test_tabc_1_0_0", now));
      // Not safe to put into a statement, so not touched even if the time is old.
      assert!(!is_leaked("tc_test_t1_0\"; DROP DATABASE teamcraft; --", now));
      assert!(!is_leaked("TC_TEST_T1_0_0_0", now));
    }

    #[test]
    fn a_name_made_by_create_is_read_back() {
      let name = format!("{DATABASE_PREFIX}1800000000_4242_7_999");

      assert_eq!(
        created_at(&name),
        Some(UNIX_EPOCH + Duration::from_secs(1_800_000_000))
      );
    }
  }

  mod sweep {
    use super::*;

    #[tokio::test]
    async fn only_old_databases_without_connections_are_dropped() {
      let Some(test_db) = TestDatabase::create().await else {
        return;
      };
      let mut admin = PgConnection::connect(&test_db.admin_url).await.unwrap();
      let id = format!(
        "{}_{}",
        std::process::id(),
        DATABASE_COUNTER.fetch_add(1, Ordering::SeqCst)
      );
      // A clock ahead of the real one: to the sweeps of tests running in parallel these databases
      // are not old yet, so none of them is taken before this test looks at it.
      let now = SystemTime::now() + 2 * LEAKED_AFTER;
      let now_secs = now.duration_since(UNIX_EPOCH).unwrap().as_secs();
      let old_secs = now_secs - 7 * 60 * 60;
      let old_idle = format!("{DATABASE_PREFIX}{old_secs}_{id}_idle");
      let old_in_use = format!("{DATABASE_PREFIX}{old_secs}_{id}_in_use");
      let young = format!("{DATABASE_PREFIX}{now_secs}_{id}_young");
      let legacy = format!("tc_test_{id}_legacy");
      for name in [&old_idle, &old_in_use, &young, &legacy] {
        create_database(&mut admin, name).await;
      }
      let (base, _) = test_db.admin_url.rsplit_once('/').unwrap();
      let in_use = PgConnection::connect(&format!("{base}/{old_in_use}"))
        .await
        .unwrap();

      drop_leaked_databases(&mut admin, now).await;

      assert!(!database_exists(&mut admin, &old_idle).await);
      assert!(database_exists(&mut admin, &old_in_use).await);
      assert!(database_exists(&mut admin, &young).await);
      assert!(database_exists(&mut admin, &legacy).await);
      in_use.close().await.unwrap();
      for name in [&old_in_use, &young, &legacy] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {name} WITH (FORCE)")))
          .execute(&mut admin)
          .await
          .unwrap();
      }
      test_db.drop_database().await;
    }
  }

  async fn create_database(admin: &mut PgConnection, name: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
      .execute(admin)
      .await
      .unwrap();
  }

  async fn database_exists(admin: &mut PgConnection, name: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_database WHERE datname = $1)")
      .bind(name)
      .fetch_one(admin)
      .await
      .unwrap()
  }
}
