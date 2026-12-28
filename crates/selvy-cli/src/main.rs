use anyhow::Context;
use clap::{Parser, Subcommand};
use selvy_domain::format_idr;
use selvy_infra::{
    AuthRepo, KkmExportPayload, backup_database, build_backup_snapshot, create_pool,
    import_kkm_payload, sync_backup_to_google_sheets,
};

#[derive(Parser)]
#[command(name = "selvy-cli", about = "PT. SILEM DELAPAN JAYA Operations CLI")]
struct Cli {
    #[arg(long, env = "DATABASE_URL", default_value = "sqlite://data/selvy.db")]
    database_url: String,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Jalankan migrasi SQL & pastikan akun OWNER awal tersedia
    Migrate {
        #[arg(long, env = "SELVY_ADMIN_USER", default_value = "admin")]
        admin_user: String,
        #[arg(long, env = "SELVY_ADMIN_PASSWORD", default_value = "SelvyKKM2026!")]
        admin_password: String,
    },
    /// Import data historis dari JSON export Google Sheet DASHBOARD - KKM
    ImportKkm {
        #[arg(value_name = "JSON_FILE")]
        file: String,
    },
    /// Sinkronkan laporan backup read-only ke Google Sheet pihak ke-3 sekarang
    SyncSheets,
    /// Export JSON snapshot 6 tab laporan backup (untuk inspeksi atau push via CLI)
    ExportSnapshot {
        #[arg(value_name = "OUTPUT_JSON")]
        output: String,
    },
    /// Tarik & sinkronkan raw data terbaru langsung dari Google Sheet (gabung item duplikat)
    SyncRawSheet {
        #[arg(long, env = "SELVY_RAW_SHEET_URL", default_value = selvy_infra::DEFAULT_RAW_SHEET_URL)]
        url: String,
    },
    /// Backup atomik database SQLite ke file tujuan (VACUUM INTO)
    BackupDb {
        #[arg(value_name = "OUTPUT_DB")]
        output: String,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()))
        .init();

    let cli = Cli::parse();
    let pool = create_pool(&cli.database_url).await?;

    match cli.command {
        Commands::Migrate {
            admin_user,
            admin_password,
        } => {
            let created = AuthRepo::ensure_default_owner(
                &pool,
                &admin_user,
                &admin_password,
                "Silvia Herwiana Liem",
            )
            .await?;
            println!(
                "Migrasi selesai. Akun OWNER awal: {}",
                if created {
                    format!("dibuat ({admin_user})")
                } else {
                    "sudah tersedia".to_string()
                }
            );
        }
        Commands::ImportKkm { file } => {
            let raw = std::fs::read_to_string(&file)
                .with_context(|| format!("Gagal membaca file {file}"))?;
            let payload: KkmExportPayload =
                serde_json::from_str(&raw).context("Format JSON export KKM tidak valid")?;
            let summary = import_kkm_payload(&pool, payload).await?;
            println!("=== HASIL MIGRASI DATA KKM ===");
            println!("Customer diimpor   : {}", summary.customers_imported);
            println!("Barang diimpor     : {}", summary.products_imported);
            println!("Order diimpor      : {}", summary.orders_imported);
            println!("Item baris diimpor : {}", summary.items_imported);
            println!("Pembayaran diimpor : {}", summary.payments_imported);
            println!(
                "Total Penjualan PO : {}",
                format_idr(summary.total_po_revenue)
            );
            println!(
                "Total Profit PO    : {}",
                format_idr(summary.total_po_profit)
            );
            println!(
                "Total Piutang (AR) : {}",
                format_idr(summary.total_unpaid_ar)
            );
        }
        Commands::SyncSheets => {
            let log = sync_backup_to_google_sheets(&pool).await?;
            println!(
                "Sync Google Sheets: status={} orders={} customers={} products={} duration={}ms err={}",
                log.status,
                log.orders_synced,
                log.customers_synced,
                log.products_synced,
                log.duration_ms,
                log.error_message
            );
        }
        Commands::ExportSnapshot { output } => {
            let snap = build_backup_snapshot(&pool).await?;
            std::fs::write(&output, serde_json::to_string_pretty(&snap)?)?;
            println!(
                "Snapshot backup diekspor ke {output} ({} orders, {} customers, {} products)",
                snap.orders_count, snap.customers_count, snap.products_count
            );
        }
        Commands::SyncRawSheet { url } => {
            let summary = selvy_infra::sync_from_raw_google_sheet(&pool, &url).await?;
            println!("=== HASIL SINKRONISASI RAW DATA GOOGLE SHEET ===");
            println!("Customer baru      : {}", summary.customers_imported);
            println!("Barang baru        : {}", summary.products_imported);
            println!("Duplikat digabung  : {}", summary.products_merged);
            println!("Order baru         : {}", summary.orders_imported);
            println!("Order diupdate     : {}", summary.orders_updated);
            println!("Item baris diimpor : {}", summary.items_imported);
            println!("Pembayaran diimpor : {}", summary.payments_imported);
            println!(
                "Total Penjualan PO : {}",
                format_idr(summary.total_po_revenue)
            );
            println!(
                "Total Profit PO    : {}",
                format_idr(summary.total_po_profit)
            );
            println!(
                "Total Piutang (AR) : {}",
                format_idr(summary.total_unpaid_ar)
            );
        }
        Commands::BackupDb { output } => {
            backup_database(&pool, &output).await?;
            println!("Backup atomik SQLite tersimpan di {output}");
        }
    }

    Ok(())
}
