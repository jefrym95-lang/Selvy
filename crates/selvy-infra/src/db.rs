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

/// Runs an atomic backup into `backup_dir`, verifies `PRAGMA integrity_check` on the backup file,
/// and prunes older backups beyond `retention_count`.
pub async fn run_verified_backup(
    pool: &SqlitePool,
    backup_dir: &str,
    retention_count: usize,
) -> anyhow::Result<String> {
    std::fs::create_dir_all(backup_dir)
        .with_context(|| format!("Gagal membuat direktori backup: {backup_dir}"))?;

    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let target = Path::new(backup_dir).join(format!("backup-{stamp}.db"));
    let target_str = target.to_string_lossy().to_string();

    backup_database(pool, &target_str).await?;

    // Verify integrity of the produced backup file
    let verify_opts = SqliteConnectOptions::new().filename(&target);
    let verify_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(verify_opts)
        .await
        .context("Gagal membuka file backup untuk verifikasi integritas")?;
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&verify_pool)
        .await
        .context("Gagal menjalankan PRAGMA integrity_check pada file backup")?;
    verify_pool.close().await;

    if integrity.trim().to_lowercase() != "ok" {
        let _ = std::fs::remove_file(&target);
        anyhow::bail!("Verifikasi integritas backup gagal: {integrity}");
    }

    if retention_count > 0
        && let Ok(entries) = std::fs::read_dir(backup_dir)
    {
        let mut files: Vec<(String, std::path::PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let name = p.file_name()?.to_string_lossy().to_string();
                if name.starts_with("backup-") && name.ends_with(".db") {
                    Some((name, p))
                } else {
                    None
                }
            })
            .collect();
        files.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, old_path) in files.into_iter().skip(retention_count) {
            let _ = std::fs::remove_file(old_path);
        }
    }

    Ok(target_str)
}

/// Spawns a non-blocking daily backup worker (interval & retention configurable via env).
pub fn spawn_daily_backup_worker(pool: SqlitePool) {
    let backup_dir =
        std::env::var("SELVY_BACKUP_DIR").unwrap_or_else(|_| "data/backups".to_string());
    let interval_hours: u64 = std::env::var("SELVY_BACKUP_INTERVAL_HOURS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(24)
        .max(1);
    let retention: usize = std::env::var("SELVY_BACKUP_RETENTION")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(14)
        .max(1);

    tokio::spawn(async move {
        loop {
            match run_verified_backup(&pool, &backup_dir, retention).await {
                Ok(path) => {
                    tracing::info!(backup_path = %path, retention, "Backup harian terverifikasi selesai");
                }
                Err(e) => {
                    tracing::error!(error = %e, "Backup harian otomatis gagal");
                }
            }
            tokio::time::sleep(Duration::from_secs(interval_hours * 3600)).await;
        }
    });
}
