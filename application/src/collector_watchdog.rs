//! Bound inactivity and individual operations, never total collection runtime.
use anyhow::Result;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

static PROGRESS: AtomicU64 = AtomicU64::new(0);
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn progress() {
    PROGRESS.store(now(), Ordering::Relaxed);
}

#[derive(Debug)]
pub struct OperationTimeout(pub &'static str);
impl std::fmt::Display for OperationTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Collector operation stalled: {}; saved commits and checkpoints retained",
            self.0
        )
    }
}
impl std::error::Error for OperationTimeout {}

pub async fn bounded<T>(
    name: &'static str,
    seconds: u64,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let value = tokio::time::timeout(Duration::from_secs(seconds), work)
        .await
        .map_err(|_| OperationTimeout(name))??;
    progress();
    Ok(value)
}

pub struct Guard(Arc<AtomicBool>);
pub fn recoverable(error: &anyhow::Error) -> bool {
    error.downcast_ref::<OperationTimeout>().is_some()
        || error
            .downcast_ref::<crate::graph::GraphStatus>()
            .is_some_and(|s| matches!(s.0, 408 | 429 | 500..=599))
        || error
            .downcast_ref::<reqwest::Error>()
            .is_some_and(|e| e.is_timeout() || e.is_connect())
        || error
            .downcast_ref::<sqlx::Error>()
            .is_some_and(|e| match e {
                sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut => true,
                sqlx::Error::Database(e) => e.code().is_some_and(|c| {
                    matches!(c.as_ref(), "57014" | "57P01" | "08006" | "40001" | "40P01")
                }),
                _ => false,
            })
}
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}
pub fn start() -> Guard {
    let stop = Arc::new(AtomicBool::new(false));
    progress();
    if std::env::var("KUBERNETES_SERVICE_HOST").is_ok() {
        let stopped = stop.clone();
        std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let timestamp = now();
                if std::fs::write("/tmp/collector-heartbeat.next", timestamp.to_string()).is_ok() {
                    let _ = std::fs::rename(
                        "/tmp/collector-heartbeat.next",
                        "/tmp/collector-heartbeat",
                    );
                }
                if timestamp.saturating_sub(PROGRESS.load(Ordering::Relaxed)) > 1800 {
                    terminate("No completed operation or progress for 30 minutes");
                }
                std::thread::sleep(Duration::from_secs(15));
            }
        });
    }
    Guard(stop)
}
pub fn terminate(message: &str) -> ! {
    let message = format!(
        "Collector progress watchdog: {message}. Resume the same run; checkpoints retained."
    );
    eprintln!("{message}");
    let _ = std::fs::write("/dev/termination-log", &message);
    // Closing the process closes every database connection/transaction. A new
    // attempt must still obtain the run lock and wait for the terminal Job.
    std::process::exit(75)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn hung_operation_is_bounded_without_a_job_deadline() {
        let error = bounded::<()>("fixture database response", 0, std::future::pending())
            .await
            .unwrap_err();
        assert!(error.downcast_ref::<OperationTimeout>().is_some());
        assert_eq!(bounded("fixture", 1, async { Ok(42) }).await.unwrap(), 42);
    }
    #[tokio::test]
    #[ignore = "requires disposable PostgreSQL"]
    async fn interrupted_database_write_rolls_back_and_retry_is_idempotent() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql(
                "CREATE TABLE watchdog_fixture(id integer PRIMARY KEY, value text)",
            ))
            .execute(&pool)
            .await?;
            let error = bounded("stalled snapshot write", 1, async {
                let mut tx = pool.begin().await?;
                sqlx::query(&crate::tenants::sql(
                    "INSERT INTO watchdog_fixture VALUES(1,'saved')",
                ))
                .execute(&mut *tx)
                .await?;
                sqlx::query(&crate::tenants::sql("SELECT pg_sleep(2)"))
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                Ok(())
            })
            .await
            .unwrap_err();
            assert!(recoverable(&error));
            tokio::time::sleep(Duration::from_secs(2)).await;
            let count: i64 = sqlx::query_scalar(&crate::tenants::sql(
                "SELECT count(*) FROM watchdog_fixture",
            ))
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                count, 0,
                "Timed-out transaction must not publish partial evidence"
            );
            for _ in 0..2 {
                sqlx::query(&crate::tenants::sql(
                    "INSERT INTO watchdog_fixture VALUES(1,'saved') ON CONFLICT(id) DO NOTHING",
                ))
                .execute(&pool)
                .await?;
            }
            let count: i64 = sqlx::query_scalar(&crate::tenants::sql(
                "SELECT count(*) FROM watchdog_fixture",
            ))
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                count, 1,
                "Retry after ambiguous acknowledgement must remain idempotent"
            );
            let mut tx = pool.begin().await?;
            let pid: i32 = sqlx::query_scalar(&crate::tenants::sql("SELECT pg_backend_pid()"))
                .fetch_one(&mut *tx)
                .await?;
            sqlx::query(&crate::tenants::sql("SELECT pg_terminate_backend($1)"))
                .bind(pid)
                .execute(&pool)
                .await?;
            let error = sqlx::query(&crate::tenants::sql("SELECT 1"))
                .execute(&mut *tx)
                .await
                .unwrap_err();
            assert!(
                recoverable(&anyhow::Error::from(error)),
                "Lost database connection must be recoverable"
            );
            Ok(())
        })
        .await
    }
}
