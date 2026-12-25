use anyhow::{Context, anyhow};
use chrono::{Datelike, Utc};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use selvy_domain::{SyncLog, format_bps_percent, format_idr};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::time::Instant;

use crate::repo_dashboard::DashboardRepo;
use crate::repo_master::{CustomerRepo, ProductRepo, SettingsRepo, SyncLogRepo};
use crate::repo_orders::{OrderFilter, OrderRepo};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupSheetTab {
    pub range: String,
    pub values: Vec<Vec<serde_json::Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupSnapshot {
    pub generated_at: String,
    pub orders_count: i64,
    pub customers_count: i64,
    pub products_count: i64,
    pub tabs: Vec<BackupSheetTab>,
}

#[derive(Debug, Deserialize)]
struct ServiceAccountKey {
    client_email: String,
    private_key: String,
    #[serde(default = "default_token_uri")]
    token_uri: String,
}

fn default_token_uri() -> String {
    "https://oauth2.googleapis.com/token".to_string()
}

#[derive(Debug, Serialize)]
struct JwtClaims<'a> {
    iss: &'a str,
    scope: &'a str,
    aud: &'a str,
    exp: usize,
    iat: usize,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
}

fn jstr(s: impl AsRef<str>) -> serde_json::Value {
    serde_json::Value::String(s.as_ref().to_string())
}

fn jnum(n: i64) -> serde_json::Value {
    serde_json::Value::Number(n.into())
}

/// Builds the complete 6-tab read-only disaster-recovery report snapshot from SQLite.
pub async fn build_backup_snapshot(pool: &SqlitePool) -> anyhow::Result<BackupSnapshot> {
    let now = Utc::now();
    let wita_str = (now + chrono::Duration::hours(8))
        .format("%Y-%m-%d %H:%M:%S WITA")
        .to_string();

    let year = now.year();
    let month = now.month();
    let overview = DashboardRepo::get_overview(pool, year, month).await?;
    let orders = OrderRepo::list_orders(pool, &OrderFilter::default()).await?;
    let payments = OrderRepo::list_all_payments_with_order(pool).await?;
    let customers = CustomerRepo::list(pool, None).await?;
    let products = ProductRepo::list(pool, None, 10_000).await?;

    // Tab 1: RINGKASAN_DASHBOARD
    let mut dash_rows: Vec<Vec<serde_json::Value>> = vec![
        vec![jstr(
            "SELVY — LAPORAN BACKUP READ-ONLY (CV. KRISNA KARYA MANDIRI)",
        )],
        vec![
            jstr("TERAKHIR SINKRON"),
            jstr(&wita_str),
            jstr("SUMBER DATA"),
            jstr("SELVY SQL DATABASE (OTOMATIS)"),
        ],
        vec![],
        vec![
            jstr("KPI RINGKASAN TAHUNAN"),
            jstr(format!("TAHUN {year}")),
            jstr("NILAI"),
        ],
        vec![
            jstr("Total Transaksi PO"),
            jstr(""),
            jnum(overview.annual_tx_count),
        ],
        vec![
            jstr("Total Penjualan (Grand Total)"),
            jstr(format_idr(overview.annual_revenue)),
            jnum(overview.annual_revenue),
        ],
        vec![
            jstr("Total HPP (COGS)"),
            jstr(format_idr(overview.annual_cogs)),
            jnum(overview.annual_cogs),
        ],
        vec![
            jstr("Total Profit Bersih"),
            jstr(format_idr(overview.annual_profit)),
            jnum(overview.annual_profit),
        ],
        vec![
            jstr("Margin Keuntungan (%)"),
            jstr(format!("{:.2}%", overview.annual_margin_pct)),
        ],
        vec![
            jstr("Total Piutang Belum Lunas (AR)"),
            jstr(format_idr(overview.total_unpaid_ar)),
            jnum(overview.total_unpaid_ar),
        ],
        vec![],
        vec![
            jstr("BULAN"),
            jstr("TRANSAKSI PO"),
            jstr("PENJUALAN"),
            jstr("HPP (COGS)"),
            jstr("PROFIT"),
            jstr("MARGIN %"),
            jstr("PIUTANG BELUM LUNAS"),
        ],
    ];
    for m in &overview.monthly_performance {
        dash_rows.push(vec![
            jstr(&m.label),
            jnum(m.tx_count),
            jnum(m.revenue),
            jnum(m.cogs),
            jnum(m.profit),
            jstr(format!("{:.2}%", m.margin_pct)),
            jnum(m.unpaid_ar),
        ]);
    }

    // Tab 2: LAPORAN_ORDER
    let mut order_rows = vec![vec![
        jstr("Tgl Order"),
        jstr("No Penawaran"),
        jstr("No Invoice"),
        jstr("No Surat Jalan"),
        jstr("No PO Customer"),
        jstr("Customer"),
        jstr("Status Order"),
        jstr("Status Bayar"),
        jstr("Subtotal"),
        jstr("PPN %"),
        jstr("PPN (Rp)"),
        jstr("Grand Total"),
        jstr("DP (Rp)"),
        jstr("Terbayar"),
        jstr("Sisa Tagihan"),
        jstr("HPP"),
        jstr("Profit"),
        jstr("Catatan"),
    ]];
    for o in &orders {
        order_rows.push(vec![
            jstr(&o.order_date),
            jstr(&o.quotation_no),
            jstr(o.invoice_no.as_deref().unwrap_or("-")),
            jstr(o.do_no.as_deref().unwrap_or("-")),
            jstr(&o.po_number),
            jstr(&o.customer_name),
            jstr(o.status.label_id()),
            jstr(o.payment_status.label_id()),
            jnum(o.subtotal_amount),
            jstr(format_bps_percent(o.tax_rate_bps)),
            jnum(o.tax_amount),
            jnum(o.grand_total),
            jnum(o.dp_amount),
            jnum(o.paid_amount),
            jnum(o.remaining_amount),
            jnum(o.total_cogs),
            jnum(o.total_profit),
            jstr(&o.notes),
        ]);
    }

    // Tab 3: LAPORAN_PIUTANG (Unpaid / Partial AR)
    let mut ar_rows = vec![vec![
        jstr("Tgl Invoice"),
        jstr("No Invoice"),
        jstr("No PO"),
        jstr("Customer"),
        jstr("Status Bayar"),
        jstr("Grand Total"),
        jstr("DP / Terbayar"),
        jstr("Sisa Tagihan"),
        jstr("Umur (Hari)"),
        jstr("Kategori Aging"),
    ]];
    for r in &overview.overdue_receivables {
        if let Some(o) = orders.iter().find(|x| x.id == r.order_id) {
            ar_rows.push(vec![
                jstr(&r.ref_date),
                jstr(&r.doc_no),
                jstr(&o.po_number),
                jstr(&r.customer_name),
                jstr(o.payment_status.label_id()),
                jnum(o.grand_total),
                jnum(o.paid_amount),
                jnum(o.remaining_amount),
                jnum(r.days),
                jstr(&r.bucket),
            ]);
        }
    }

    // Tab 4: LAPORAN_PEMBAYARAN
    let mut pay_rows = vec![vec![
        jstr("Tanggal Bayar"),
        jstr("No Dokumen"),
        jstr("No PO"),
        jstr("Customer"),
        jstr("Tipe"),
        jstr("Metode"),
        jstr("Nominal"),
        jstr("Referensi"),
        jstr("Catatan"),
    ]];
    for (p, doc_no, cust_name, po_no) in &payments {
        pay_rows.push(vec![
            jstr(&p.payment_date),
            jstr(doc_no),
            jstr(po_no),
            jstr(cust_name),
            jstr(p.payment_type.as_str()),
            jstr(&p.method),
            jnum(p.amount),
            jstr(&p.reference_no),
            jstr(&p.notes),
        ]);
    }

    // Tab 5: MASTER_CUSTOMER
    let mut cust_rows = vec![vec![
        jstr("Kode"),
        jstr("Nama Customer"),
        jstr("Alamat"),
        jstr("Kota"),
        jstr("Telepon"),
        jstr("Nama PIC"),
        jstr("HP PIC"),
        jstr("Tgl Ulang Tahun"),
    ]];
    for c in &customers {
        cust_rows.push(vec![
            jstr(&c.code),
            jstr(&c.name),
            jstr(&c.address),
            jstr(&c.city),
            jstr(&c.phone),
            jstr(&c.pic_name),
            jstr(&c.pic_phone),
            jstr(c.pic_birthday.as_deref().unwrap_or("")),
        ]);
    }

    // Tab 6: MASTER_BARANG
    let mut prod_rows = vec![vec![
        jstr("SKU"),
        jstr("Nama Barang"),
        jstr("Unit"),
        jstr("Harga Jual"),
        jstr("Harga Beli (HPP)"),
        jstr("Profit"),
        jstr("Margin %"),
    ]];
    for p in &products {
        prod_rows.push(vec![
            jstr(&p.sku),
            jstr(&p.name),
            jstr(&p.unit_code),
            jnum(p.sell_price),
            jnum(p.buy_price),
            jnum(p.profit()),
            jstr(format!("{:.2}%", p.margin_percent())),
        ]);
    }

    Ok(BackupSnapshot {
        generated_at: wita_str,
        orders_count: orders.len() as i64,
        customers_count: customers.len() as i64,
        products_count: products.len() as i64,
        tabs: vec![
            BackupSheetTab {
                range: "RINGKASAN_DASHBOARD!A1".to_string(),
                values: dash_rows,
            },
            BackupSheetTab {
                range: "LAPORAN_ORDER!A1".to_string(),
                values: order_rows,
            },
            BackupSheetTab {
                range: "LAPORAN_PIUTANG!A1".to_string(),
                values: ar_rows,
            },
            BackupSheetTab {
                range: "LAPORAN_PEMBAYARAN!A1".to_string(),
                values: pay_rows,
            },
            BackupSheetTab {
                range: "MASTER_CUSTOMER!A1".to_string(),
                values: cust_rows,
            },
            BackupSheetTab {
                range: "MASTER_BARANG!A1".to_string(),
                values: prod_rows,
            },
        ],
    })
}

fn load_service_account() -> anyhow::Result<Option<ServiceAccountKey>> {
    if let Ok(raw_json) = std::env::var("GOOGLE_SERVICE_ACCOUNT_JSON")
        && !raw_json.trim().is_empty()
    {
        let trimmed = raw_json.trim();
        let content = if trimmed.starts_with('{') {
            trimmed.to_string()
        } else {
            std::fs::read_to_string(trimmed)
                .with_context(|| format!("Gagal membaca file service account: {trimmed}"))?
        };
        let sa: ServiceAccountKey = serde_json::from_str(&content)
            .context("Format JSON Google Service Account tidak valid")?;
        return Ok(Some(sa));
    }
    Ok(None)
}

async fn fetch_google_access_token(
    client: &reqwest::Client,
    sa: &ServiceAccountKey,
) -> anyhow::Result<String> {
    let now = Utc::now().timestamp() as usize;
    let claims = JwtClaims {
        iss: &sa.client_email,
        scope: "https://www.googleapis.com/auth/spreadsheets",
        aud: &sa.token_uri,
        iat: now,
        exp: now + 3600,
    };

    let key = EncodingKey::from_rsa_pem(sa.private_key.as_bytes())
        .context("Private key RSA pada Google Service Account tidak valid")?;
    let assertion = encode(&Header::new(Algorithm::RS256), &claims, &key)
        .context("Gagal membuat JWT assertion Google OAuth2")?;

    let resp = client
        .post(&sa.token_uri)
        .form(&[
            ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
            ("assertion", assertion.as_str()),
        ])
        .send()
        .await
        .context("Gagal menghubungi Google OAuth2 token endpoint")?;

    if !resp.status().is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(anyhow!("Google OAuth2 error: {body}"));
    }
    let token: TokenResponse = resp.json().await?;
    Ok(token.access_token)
}

/// Pushes a complete read-only backup snapshot to the configured Google Sheet via Service Account.
/// Never throws unhandled errors into request paths: logs failure to `sync_logs` so SQL ops continue unaffected.
pub async fn sync_backup_to_google_sheets(pool: &SqlitePool) -> anyhow::Result<SyncLog> {
    let start = Instant::now();
    let settings = SettingsRepo::get_company(pool).await?;
    let sid = settings.gsheets_backup_spreadsheet_id.trim().to_string();

    if sid.is_empty() {
        return SyncLogRepo::record(
            pool,
            "",
            "SKIPPED",
            0,
            0,
            0,
            start.elapsed().as_millis() as i64,
            "Spreadsheet ID backup belum diisi di Pengaturan",
        )
        .await;
    }

    let sa = match load_service_account() {
        Ok(Some(sa)) => sa,
        Ok(None) => {
            return SyncLogRepo::record(
                pool,
                &sid,
                "SKIPPED",
                0,
                0,
                0,
                start.elapsed().as_millis() as i64,
                "Env GOOGLE_SERVICE_ACCOUNT_JSON belum dikonfigurasi di server hosting",
            )
            .await;
        }
        Err(e) => {
            return SyncLogRepo::record(
                pool,
                &sid,
                "FAILED",
                0,
                0,
                0,
                start.elapsed().as_millis() as i64,
                &e.to_string(),
            )
            .await;
        }
    };

    let snapshot = build_backup_snapshot(pool).await?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()?;

    let result: anyhow::Result<()> = async {
        let token = fetch_google_access_token(&client, &sa).await?;

        // 1. Clear all 6 backup tabs first so stale deleted rows disappear cleanly
        let clear_url =
            format!("https://sheets.googleapis.com/v4/spreadsheets/{sid}/values:batchClear");
        let clear_ranges: Vec<String> = snapshot
            .tabs
            .iter()
            .map(|t| format!("{}!A:Z", t.range.split('!').next().unwrap_or("")))
            .collect();
        let clear_resp = client
            .post(&clear_url)
            .bearer_auth(&token)
            .json(&serde_json::json!({ "ranges": clear_ranges }))
            .send()
            .await?;
        if !clear_resp.status().is_success() {
            let txt = clear_resp.text().await.unwrap_or_default();
            return Err(anyhow!("Google Sheets batchClear gagal: {txt}"));
        }

        // 2. Push fresh snapshot via batchUpdate
        let update_url =
            format!("https://sheets.googleapis.com/v4/spreadsheets/{sid}/values:batchUpdate");
        let payload = serde_json::json!({
            "valueInputOption": "USER_ENTERED",
            "data": snapshot.tabs.iter().map(|t| serde_json::json!({
                "range": t.range,
                "majorDimension": "ROWS",
                "values": t.values
            })).collect::<Vec<_>>()
        });
        let upd_resp = client
            .post(&update_url)
            .bearer_auth(&token)
            .json(&payload)
            .send()
            .await?;
        if !upd_resp.status().is_success() {
            let txt = upd_resp.text().await.unwrap_or_default();
            return Err(anyhow!("Google Sheets batchUpdate gagal: {txt}"));
        }
        Ok(())
    }
    .await;

    let elapsed = start.elapsed().as_millis() as i64;
    match result {
        Ok(()) => {
            SyncLogRepo::record(
                pool,
                &sid,
                "SUCCESS",
                snapshot.orders_count,
                snapshot.customers_count,
                snapshot.products_count,
                elapsed,
                "",
            )
            .await
        }
        Err(e) => SyncLogRepo::record(pool, &sid, "FAILED", 0, 0, 0, elapsed, &e.to_string()).await,
    }
}

/// Spawns a lightweight background worker that periodically mirrors SQL reports to the backup Google Sheet.
pub fn spawn_backup_sync_worker(pool: SqlitePool) {
    tokio::spawn(async move {
        loop {
            let interval = match SettingsRepo::get_company(&pool).await {
                Ok(s) => {
                    if s.gsheets_sync_enabled {
                        match sync_backup_to_google_sheets(&pool).await {
                            Ok(log) => {
                                tracing::info!(
                                    status = %log.status,
                                    orders = log.orders_synced,
                                    duration_ms = log.duration_ms,
                                    "Background Google Sheets backup sync selesai"
                                );
                            }
                            Err(e) => {
                                tracing::warn!(error = %e, "Background Google Sheets backup sync gagal");
                            }
                        }
                    }
                    s.gsheets_sync_interval_secs.max(60) as u64
                }
                Err(_) => 300,
            };
            tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
        }
    });
}
