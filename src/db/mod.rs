//! Diesel queries live here and only here. Every function takes the connection to run on, so
//! the caller decides whether it is part of a transaction.

pub mod accounts;
pub mod offers;
pub mod orders;
pub mod payments;
pub mod schema;
mod tls;

use std::time::Duration;

use chrono::{DateTime, Utc};
use diesel::{
    IntoSql,
    sql_types::{BigInt, Bool, Integer},
};
use diesel_async::{
    AsyncMigrationHarness, RunQueryDsl,
    pooled_connection::{
        AsyncDieselConnectionManager,
        bb8::{Pool, PooledConnection},
    },
};
use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};
use error_stack::{Report, ResultExt};
use secrecy::ExposeSecret;

use crate::{
    errors::{ApiError, AppResult, DbResultExt},
    settings,
};

pub type PgConn = diesel_async::AsyncPgConnection;

const MIGRATIONS: EmbeddedMigrations = embed_migrations!("migrations");

diesel::define_sql_function! {
    /// Start of the current transaction; constant within it.
    fn transaction_timestamp() -> Timestamptz;
}
diesel::define_sql_function! {
    /// The actual time, also in the middle of a transaction.
    fn clock_timestamp() -> Timestamptz;
}

diesel::define_sql_function! {
    /// Waits for a session-level lock.
    fn pg_advisory_lock(key: BigInt);
}
diesel::define_sql_function! {
    fn pg_advisory_unlock(key: BigInt) -> Bool;
}

/// Any number will do, as long as every instance uses the same one.
const MIGRATION_LOCK: i64 = 0x70_616e_6e69_6572;

#[derive(Clone)]
pub struct Db {
    pool: Pool<PgConn>,
}

impl Db {
    pub async fn connect(settings: &settings::Database) -> AppResult<Self> {
        let url = settings.url.expose_secret();
        let manager = AsyncDieselConnectionManager::new_with_config(url, tls::manager_config(url)?);
        let pool = Pool::builder()
            .max_size(settings.max_connections)
            .min_idle(Some(settings.min_connections))
            .connection_timeout(Duration::from_secs(settings.acquire_timeout_secs))
            .build(manager)
            .await
            .change_context(ApiError::ServiceUnavailable)?;
        Ok(Self { pool })
    }

    /// Checks a connection out of the pool.
    ///
    /// For several statements that must stand or fall together, call `transaction` on it.
    /// Transactions run at READ COMMITTED, the server default. Lock order across the whole
    /// crate is order row, then offer row, then rider row.
    pub async fn conn(&self) -> AppResult<PooledConnection<'_, PgConn>> {
        self.pool
            .get()
            .await
            .change_context(ApiError::ServiceUnavailable)
    }

    /// Brings the schema up to date. Instances starting together take turns: the second one
    /// waits for the lock and then finds nothing left to do.
    pub async fn migrate(&self) -> AppResult<()> {
        let mut conn = self
            .pool
            .get_owned()
            .await
            .change_context(ApiError::ServiceUnavailable)?;
        diesel::select(pg_advisory_lock(MIGRATION_LOCK))
            .execute(&mut conn)
            .await
            .db()?;
        // Diesel's migration harness is synchronous.
        let (mut conn, migrated) = tokio::task::spawn_blocking(move || {
            let mut harness = AsyncMigrationHarness::new(conn);
            let migrated = harness
                .run_pending_migrations(MIGRATIONS)
                .map(|_| ())
                .map_err(|error| Report::new(ApiError::Internal).attach(error.to_string()));
            (harness.into_inner(), migrated)
        })
        .await
        .change_context(ApiError::Internal)?;
        // The lock belongs to the session, and this one goes back to the pool.
        diesel::select(pg_advisory_unlock(MIGRATION_LOCK))
            .execute(&mut conn)
            .await
            .db()?;
        migrated.attach("migrations failed")
    }

    pub async fn ping(&self) -> AppResult<()> {
        diesel::select(1_i32.into_sql::<Integer>())
            .execute(&mut *self.conn().await?)
            .await
            .db()?;
        Ok(())
    }
}

/// The database clock at the start of the transaction. Deadlines are computed from it, so
/// that instances with skewed clocks agree on them.
pub async fn now(conn: &mut PgConn) -> AppResult<DateTime<Utc>> {
    diesel::select(transaction_timestamp())
        .get_result(conn)
        .await
        .db()
}
