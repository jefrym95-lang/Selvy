use anyhow::Context;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

/// Creates an industry-grade SQLite WAL connection pool with enforced foreign keys
/// and runs embedded SQL migrations automatically.
pub async fn create_pool(database_url: &str) -> anyhow::Result<SqlitePool> {
    if let Some(path_str) = database_url.strip_prefix("sqlite://") {
        let clean = path_str.split('?').next().unwrap_or(path_str);
        if clean != ":memory:"
            && !clean.is_empty()
            && let Some(parent) = Path::new(clean).parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Gagal membuat direktori database: {parent:?}"))?;
        }
    }

    let options = SqliteConnectOptions::from_str(database_url)
        .with_context(|| format!("DATABASE_URL tidak valid: {database_url}"))?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(options)
        .await
        .context("Gagal terhubung ke database SQLite")?;

    sqlx::migrate!("../../migrations")
        .run(&pool)
        .await
        .context("Gagal menjalankan migrasi database SQL")?;

    Ok(pool)
}

/// Performs an online, ACID-consistent atomic SQLite database backup using `VACUUM INTO`.
pub async fn backup_database(pool: &SqlitePool, output_path: &str) -> anyhow::Result<()> {
    if Path::new(output_path).exists() {
        std::fs::remove_file(output_path)?;
    }
    if let Some(parent) = Path::new(output_path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    sqlx::query("VACUUM INTO ?")
        .bind(output_path)
        .execute(pool)
        .await
        .with_context(|| format!("Gagal melakukan backup database ke {output_path}"))?;
    Ok(())
}
