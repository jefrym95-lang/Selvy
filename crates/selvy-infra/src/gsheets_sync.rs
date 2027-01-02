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
        vec![jstr("LAPORAN BACKUP READ-ONLY (PT. SILEM DELAPAN JAYA)")],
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

use base64::Engine;

/// Extracts a Google Drive folder ID from either a full Drive folder URL or a bare folder ID.
pub fn extract_drive_folder_id(url_or_id: &str) -> String {
    let s = url_or_id.trim();
    if s.is_empty() {
        return String::new();
    }
    if let Some(pos) = s.find("/folders/") {
        let after = &s[pos + "/folders/".len()..];
        let id = after
            .split(['/', '?', '#', '&'])
            .next()
            .unwrap_or("")
            .trim();
        if !id.is_empty() {
            return id.to_string();
        }
    }
    if let Some(pos) = s.find("id=") {
        let after = &s[pos + 3..];
        let id = after.split(['&', '#', '/']).next().unwrap_or("").trim();
        if !id.is_empty() {
            return id.to_string();
        }
    }
    s.to_string()
}

fn load_service_account_with_fallback(db_json: &str) -> anyhow::Result<Option<ServiceAccountKey>> {
    let candidate = if !db_json.trim().is_empty() {
        Some(db_json.trim().to_string())
    } else if let Ok(raw_json) = std::env::var("GOOGLE_SERVICE_ACCOUNT_JSON")
        && !raw_json.trim().is_empty()
    {
        Some(raw_json.trim().to_string())
    } else {
        None
    };

    let Some(trimmed) = candidate else {
        return Ok(None);
    };
    let content = if trimmed.starts_with('{') {
        trimmed
    } else {
        std::fs::read_to_string(&trimmed)
            .with_context(|| format!("Gagal membaca file service account: {trimmed}"))?
    };
    let sa: ServiceAccountKey =
        serde_json::from_str(&content).context("Format JSON Google Service Account tidak valid")?;
    Ok(Some(sa))
}

/// Returns the Service Account `client_email` (from DB settings or env) for display in Settings UI.
pub fn extract_service_account_email(db_json: &str) -> Option<String> {
    load_service_account_with_fallback(db_json)
        .ok()
        .flatten()
        .map(|sa| sa.client_email)
}

async fn fetch_google_access_token(
    client: &reqwest::Client,
    sa: &ServiceAccountKey,
    scope: &str,
) -> anyhow::Result<String> {
    let now = Utc::now().timestamp() as usize;
    let claims = JwtClaims {
        iss: &sa.client_email,
        scope,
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

async fn ensure_sheet_tabs_exist(
    client: &reqwest::Client,
    token: &str,
    sid: &str,
    tabs: &[BackupSheetTab],
) -> anyhow::Result<()> {
    let meta_url = format!(
        "https://sheets.googleapis.com/v4/spreadsheets/{sid}?fields=sheets.properties.title"
    );
    let meta_resp = client.get(&meta_url).bearer_auth(token).send().await?;
    if !meta_resp.status().is_success() {
        let txt = meta_resp.text().await.unwrap_or_default();
        return Err(anyhow!(
            "Tidak dapat mengakses Google Sheet (pastikan sudah di-Share sebagai Editor): {txt}"
        ));
    }
    let meta_json: serde_json::Value = meta_resp.json().await.unwrap_or_default();
    let existing: std::collections::HashSet<String> = meta_json["sheets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["properties"]["title"].as_str().map(str::to_string))
        .collect();

    let missing_reqs: Vec<serde_json::Value> = tabs
        .iter()
        .filter_map(|t| t.range.split('!').next())
        .filter(|name| !name.is_empty() && !existing.contains(*name))
        .map(|name| {
            serde_json::json!({
                "addSheet": { "properties": { "title": name } }
            })
        })
        .collect();

    if !missing_reqs.is_empty() {
        let batch_url = format!("https://sheets.googleapis.com/v4/spreadsheets/{sid}:batchUpdate");
        let add_resp = client
            .post(&batch_url)
            .bearer_auth(token)
            .json(&serde_json::json!({ "requests": missing_reqs }))
            .send()
            .await?;
        if !add_resp.status().is_success() {
            let txt = add_resp.text().await.unwrap_or_default();
            return Err(anyhow!("Gagal membuat tab baru di Google Sheet: {txt}"));
        }
    }
    Ok(())
}

async fn post_apps_script(
    client: &reqwest::Client,
    script_url: &str,
    payload: &serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let resp = client
        .post(script_url)
        .json(payload)
        .send()
        .await
        .context("Gagal menghubungi Google Apps Script Web App")?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!(
            "Google Apps Script HTTP {}: {}",
            status.as_u16(),
            body.chars().take(240).collect::<String>()
        ));
    }
    let parsed: serde_json::Value = serde_json::from_str(&body).map_err(|_| {
        anyhow!(
            "Respons Google Apps Script bukan JSON (pastikan akses Web App diset 'Anyone' / 'Siapa saja'): {}",
            body.chars().take(180).collect::<String>()
        )
    })?;
    if parsed.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let err = parsed
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Error tidak diketahui dari Google Apps Script");
        return Err(anyhow!("Google Apps Script menolak permintaan: {err}"));
    }
    Ok(parsed)
}

/// Pushes a complete read-only backup snapshot to the configured Google Sheet via Apps Script Bridge or Service Account.
/// Automatically extracts Spreadsheet ID from full URLs and auto-creates missing tabs when switching to a fresh Sheet.
pub async fn sync_backup_to_google_sheets(pool: &SqlitePool) -> anyhow::Result<SyncLog> {
    let start = Instant::now();
    let settings = SettingsRepo::get_company(pool).await?;
    let sid = crate::importer::extract_spreadsheet_id(&settings.gsheets_backup_spreadsheet_id);

    if sid.is_empty() {
        return SyncLogRepo::record(
            pool,
            "",
            "SKIPPED",
            0,
            0,
            0,
            start.elapsed().as_millis() as i64,
            "URL / ID Google Sheet backup belum diisi di Pengaturan",
        )
        .await;
    }

    let script_url = settings.gdrive_apps_script_url.trim().to_string();
    let sa_opt = match load_service_account_with_fallback(&settings.gdrive_service_account_json) {
        Ok(sa) => sa,
        Err(e) => {
            if script_url.is_empty() {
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
            None
        }
    };

    if script_url.is_empty() && sa_opt.is_none() {
        return SyncLogRepo::record(
            pool,
            &sid,
            "SKIPPED",
            0,
            0,
            0,
            start.elapsed().as_millis() as i64,
            "Belum terhubung ke Google: isi URL Apps Script Web App (direkomendasikan) atau Service Account JSON di Pengaturan → Backup",
        )
        .await;
    }

    let snapshot = build_backup_snapshot(pool).await?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(45))
        .build()?;

    let result: anyhow::Result<String> = if !script_url.is_empty() {
        let tabs_payload: Vec<serde_json::Value> = snapshot
            .tabs
            .iter()
            .map(|t| {
                let title = t.range.split('!').next().unwrap_or("Sheet1");
                serde_json::json!({
                    "title": title,
                    "values": t.values
                })
            })
            .collect();
        let payload = serde_json::json!({
            "secret": settings.gdrive_apps_script_secret.trim(),
            "action": "sync_sheets",
            "spreadsheet_id": sid,
            "tabs": tabs_payload,
        });
        post_apps_script(&client, &script_url, &payload)
            .await
            .map(|_| "OK via Google Apps Script (6 tab diperbarui)".to_string())
    } else if let Some(sa) = sa_opt {
        async {
            let token = fetch_google_access_token(
                &client,
                &sa,
                "https://www.googleapis.com/auth/spreadsheets",
            )
            .await?;

            ensure_sheet_tabs_exist(&client, &token, &sid, &snapshot.tabs).await?;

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
            Ok("OK via Google Service Account (6 tab diperbarui)".to_string())
        }
        .await
    } else {
        Err(anyhow!("Tidak ada metode autentikasi Google yang aktif"))
    };

    let elapsed = start.elapsed().as_millis() as i64;
    match result {
        Ok(msg) => {
            SyncLogRepo::record(
                pool,
                &sid,
                "SUCCESS",
                snapshot.orders_count,
                snapshot.customers_count,
                snapshot.products_count,
                elapsed,
                &msg,
            )
            .await
        }
        Err(e) => SyncLogRepo::record(pool, &sid, "FAILED", 0, 0, 0, elapsed, &e.to_string()).await,
    }
}

/// Uploads an atomic, integrity-verified SQLite database backup (`.db`) to the configured Google Drive Folder.
/// Supports both Google Apps Script Web App (recommended for personal Gmail Drive 15 GB quota)
/// and Google Drive API v3 via Service Account (for Workspace Shared Drives).
pub async fn backup_database_to_gdrive(pool: &SqlitePool) -> anyhow::Result<SyncLog> {
    let start = Instant::now();
    let settings = SettingsRepo::get_company(pool).await?;
    let folder_id = extract_drive_folder_id(&settings.gdrive_backup_folder_id);
    let target_label = if folder_id.is_empty() {
        "GDRIVE_DB:root".to_string()
    } else {
        format!("GDRIVE_DB:{folder_id}")
    };

    let script_url = settings.gdrive_apps_script_url.trim().to_string();
    let sa_opt = load_service_account_with_fallback(&settings.gdrive_service_account_json)
        .ok()
        .flatten();

    if script_url.is_empty() && sa_opt.is_none() {
        return SyncLogRepo::record(
            pool,
            &target_label,
            "SKIPPED",
            0,
            0,
            0,
            start.elapsed().as_millis() as i64,
            "Belum terhubung ke Google Drive: isi URL Apps Script Web App (direkomendasikan) atau Service Account JSON di Pengaturan → Backup",
        )
        .await;
    }

    let backup_dir =
        std::env::var("SELVY_BACKUP_DIR").unwrap_or_else(|_| "data/backups".to_string());
    let local_path = match crate::db::run_verified_backup(pool, &backup_dir, 14).await {
        Ok(p) => p,
        Err(e) => {
            return SyncLogRepo::record(
                pool,
                &target_label,
                "FAILED",
                0,
                0,
                0,
                start.elapsed().as_millis() as i64,
                &format!("Gagal membuat snapshot SQLite lokal: {e}"),
            )
            .await;
        }
    };

    let bytes = match std::fs::read(&local_path) {
        Ok(b) => b,
        Err(e) => {
            return SyncLogRepo::record(
                pool,
                &target_label,
                "FAILED",
                0,
                0,
                0,
                start.elapsed().as_millis() as i64,
                &format!("Gagal membaca file backup lokal: {e}"),
            )
            .await;
        }
    };
    let size_kb = (bytes.len() as i64).max(1) / 1024;
    let stamp = (Utc::now() + chrono::Duration::hours(8)).format("%Y%m%d-%H%M%S");
    let filename = format!("selvy-db-{stamp}.db");
    let retention = settings.gdrive_db_backup_retention.clamp(1, 90);

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(90))
        .build()?;

    let result: anyhow::Result<String> = if !script_url.is_empty() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let payload = serde_json::json!({
            "secret": settings.gdrive_apps_script_secret.trim(),
            "action": "backup_db",
            "folder_id": folder_id,
            "filename": filename,
            "mime_type": "application/x-sqlite3",
            "retention": retention,
            "content_base64": b64,
        });
        post_apps_script(&client, &script_url, &payload)
            .await
            .map(|_| {
                format!("Backup DB berhasil diunggah ke Google Drive: {filename} ({size_kb} KB)")
            })
    } else if let Some(sa) = sa_opt {
        async {
            if folder_id.is_empty() {
                return Err(anyhow!(
                    "URL / ID Folder Google Drive tujuan backup database wajib diisi"
                ));
            }
            let token = fetch_google_access_token(
                &client,
                &sa,
                "https://www.googleapis.com/auth/drive",
            )
            .await?;

            let boundary = format!("selvy_boundary_{}", uuid::Uuid::new_v4().simple());
            let meta = serde_json::json!({
                "name": filename,
                "parents": [folder_id]
            })
            .to_string();

            let mut body: Vec<u8> = Vec::with_capacity(bytes.len() + 512);
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n--{boundary}\r\nContent-Type: application/x-sqlite3\r\n\r\n"
                )
                .as_bytes(),
            );
            body.extend_from_slice(&bytes);
            body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

            let upload_url =
                "https://www.googleapis.com/upload/drive/v3/files?uploadType=multipart&supportsAllDrives=true";
            let resp = client
                .post(upload_url)
                .bearer_auth(&token)
                .header(
                    reqwest::header::CONTENT_TYPE,
                    format!("multipart/related; boundary={boundary}"),
                )
                .body(body)
                .send()
                .await
                .context("Gagal mengunggah file backup ke Google Drive API")?;

            if !resp.status().is_success() {
                let txt = resp.text().await.unwrap_or_default();
                if txt.contains("storageQuotaExceeded") {
                    return Err(anyhow!(
                        "Google Drive pribadi tidak memberi kuota upload untuk Service Account. Gunakan metode Google Apps Script Web App (1 menit, gratis) di Pengaturan → Backup agar memakai kuota Google Drive 15 GB Anda."
                    ));
                }
                return Err(anyhow!("Upload Google Drive API gagal: {txt}"));
            }
            Ok(format!(
                "Backup DB berhasil diunggah ke Google Drive: {filename} ({size_kb} KB)"
            ))
        }
        .await
    } else {
        Err(anyhow!(
            "Tidak ada metode autentikasi Google Drive yang aktif"
        ))
    };

    let elapsed = start.elapsed().as_millis() as i64;
    match result {
        Ok(msg) => {
            SyncLogRepo::record(pool, &target_label, "SUCCESS", 0, 0, 0, elapsed, &msg).await
        }
        Err(e) => {
            SyncLogRepo::record(
                pool,
                &target_label,
                "FAILED",
                0,
                0,
                0,
                elapsed,
                &e.to_string(),
            )
            .await
        }
    }
}

/// Spawns a lightweight background worker that periodically mirrors SQL reports to Google Sheet
/// and (when enabled) uploads verified SQLite `.db` backups to Google Drive every 6 hours.
pub fn spawn_backup_sync_worker(pool: SqlitePool) {
    tokio::spawn(async move {
        let mut last_gdrive_db_backup: Option<Instant> = None;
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
                    if s.gdrive_db_backup_enabled {
                        let due = last_gdrive_db_backup
                            .map(|t| t.elapsed() >= std::time::Duration::from_secs(6 * 3600))
                            .unwrap_or(true);
                        if due {
                            match backup_database_to_gdrive(&pool).await {
                                Ok(log) => {
                                    if log.status == "SUCCESS" {
                                        last_gdrive_db_backup = Some(Instant::now());
                                    }
                                    tracing::info!(
                                        status = %log.status,
                                        msg = %log.error_message,
                                        "Background Google Drive DB backup selesai"
                                    );
                                }
                                Err(e) => {
                                    tracing::warn!(error = %e, "Background Google Drive DB backup gagal");
                                }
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
