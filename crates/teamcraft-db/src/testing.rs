//! Throwaway databases for integration tests (feature `integration`).
//!
//! Tests skip themselves (with a note on stderr) when `DATABASE_URL` is not set, so
//! `cargo test --workspace --all-features` also works without the dev stack. Each test migrates its
//! own database on the server named by `DATABASE_URL` and drops it at the end.
//!
//! CI sets `TEST_DATABASE_REQUIRED`: there a test without a database fails, because a suite that
//! skips itself looks exactly like a suite that passed (#1280).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sqlx::{Connection, PgConnection};

/// Re-exported so tests of other crates can seed and inspect the database directly.
pub use sqlx::{self, PgPool};

use crate::{Database, DatabaseOptions};

/// Not `TEAMCRAFT_...`: the server's configuration takes every variable with that prefix as a
/// setting, and refuses the ones it doesn't know.
const DATABASE_REQUIRED: &str = "TEST_DATABASE_REQUIRED";

static DATABASE_COUNTER: AtomicU32 = AtomicU32::new(0);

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
    let nanos = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .unwrap()
      .subsec_nanos();
    let name = format!(
      "tc_test_{}_{}_{nanos}",
      std::process::id(),
      DATABASE_COUNTER.fetch_add(1, Ordering::SeqCst)
    );

    let mut admin = PgConnection::connect(&admin_url).await.unwrap();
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
