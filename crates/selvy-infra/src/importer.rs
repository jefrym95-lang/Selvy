use anyhow::{Context, anyhow};
use chrono::{NaiveDate, Utc};
use selvy_domain::{OrderStatus, PaymentStatus, compute_line_amounts, compute_order_financials};
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use uuid::Uuid;

use crate::repo_master::{CustomerRepo, ProductRepo, SettingsRepo, normalize_unit};

pub const DEFAULT_RAW_SHEET_ID: &str = "1K5CzDTVcJzZiRJMU-ns5wwVNMuBEedYeU-pfK3oAps0";
pub const DEFAULT_RAW_SHEET_URL: &str = "https://docs.google.com/spreadsheets/d/1K5CzDTVcJzZiRJMU-ns5wwVNMuBEedYeU-pfK3oAps0/edit?usp=drive_link";

#[derive(Debug, Deserialize, Serialize)]
pub struct KkmExportPayload {
    pub customers: Vec<Vec<String>>,
    pub products: Vec<Vec<String>>,
    pub prospects: Vec<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct ImportSummary {
    pub customers_imported: usize,
    pub products_imported: usize,
    pub products_merged: usize,
    pub orders_imported: usize,
    pub orders_updated: usize,
    pub items_imported: usize,
    pub payments_imported: usize,
    pub total_po_revenue: i64,
    pub total_unpaid_ar: i64,
    pub total_po_profit: i64,
}

fn cell(row: &[String], idx: usize) -> &str {
    row.get(idx).map(|s| s.trim()).unwrap_or("")
}

/// Cleans product display name by collapsing repeated whitespace and stripping trailing punctuation.
pub fn clean_product_display_name(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_end_matches(['.', ',', ';', ':'])
        .trim()
        .to_uppercase()
}

/// Canonical deduplication key for product names (case-insensitive, collapsed whitespace, no trailing punctuation).
pub fn canonical_product_key(raw: &str) -> String {
    clean_product_display_name(raw).to_lowercase()
}

/// Parses Indonesian Rupiah string like "Rp6,200,000" or "Rp5,499,600" or "6200000.0" into integer IDR.
pub fn parse_idr(raw: &str) -> i64 {
    let s = raw.trim();
    if s.is_empty() {
        return 0;
    }
    // Handle float strings like "6200000.0" from Excel exports
    if let Ok(f) = s.parse::<f64>()
        && f.is_finite()
    {
        return f.round() as i64;
    }
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    cleaned.parse::<i64>().unwrap_or(0)
}

/// Parses DD-MM-YYYY or DD/MM/YYYY or YYYY-MM-DD (or with trailing time) into YYYY-MM-DD.
pub fn parse_sheet_date(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let date_part = s.split_whitespace().next().unwrap_or(s);
    for fmt in ["%d-%m-%Y", "%d/%m/%Y", "%Y-%m-%d", "%Y/%m/%d", "%d %B %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(date_part, fmt) {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }
    None
}

/// Extracts Google Spreadsheet ID from either a full Google Sheets URL or a bare ID.
pub fn extract_spreadsheet_id(url_or_id: &str) -> String {
    let s = url_or_id.trim();
    if let Some(pos) = s.find("/spreadsheets/d/") {
        let after = &s[pos + "/spreadsheets/d/".len()..];
        let id = after.split(['/', '?', '#']).next().unwrap_or("").trim();
        if !id.is_empty() {
            return id.to_string();
        }
    }
    if s.is_empty() {
        DEFAULT_RAW_SHEET_ID.to_string()
    } else {
        s.to_string()
    }
}

/// Minimal RFC-4180 CSV parser supporting quoted fields, escaped quotes, and multiline cells.
pub fn parse_csv_rows(input: &str) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur_field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur_field.push(ch);
            }
        } else {
            match ch {
                '"' if cur_field.is_empty() => {
                    in_quotes = true;
                }
                ',' => {
                    cur_row.push(std::mem::take(&mut cur_field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    cur_row.push(std::mem::take(&mut cur_field));
                    rows.push(std::mem::take(&mut cur_row));
                }
                '\n' => {
                    cur_row.push(std::mem::take(&mut cur_field));
                    rows.push(std::mem::take(&mut cur_row));
                }
                _ => cur_field.push(ch),
            }
        }
    }
    if !cur_field.is_empty() || !cur_row.is_empty() {
        cur_row.push(cur_field);
        rows.push(cur_row);
    }
    rows
}

async fn fetch_sheet_csv(
    client: &reqwest::Client,
    spreadsheet_id: &str,
    sheet_name: &str,
) -> anyhow::Result<Vec<Vec<String>>> {
    let encoded_sheet = sheet_name.replace(' ', "%20");
    let url = format!(
        "https://docs.google.com/spreadsheets/d/{spreadsheet_id}/gviz/tq?tqx=out:csv&headers=1&sheet={encoded_sheet}"
    );
    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("Gagal menghubungi Google Sheet tab '{sheet_name}'"))?;
    if !resp.status().is_success() {
        return Err(anyhow!(
            "Google Sheet tab '{sheet_name}' mengembalikan HTTP {}. Pastikan akses sheet disetel 'Siapa saja yang memiliki link dapat melihat'.",
            resp.status()
        ));
    }
    let text = resp.text().await?;
    if text.trim_start().starts_with("<!DOCTYPE html") || text.trim_start().starts_with("<html") {
        return Err(anyhow!(
            "Google Sheet tab '{sheet_name}' mengembalikan halaman login HTML. Pastikan link sheet bersifat publik (Viewer)."
        ));
    }
    Ok(parse_csv_rows(&text))
}

/// Fetches the latest raw data directly from Google Sheets (`DATABASE CUSTOMER`, `DATABASE BARANG`, `DATABASE PROSPEK`)
/// and synchronizes it into SQLite, merging duplicate items and their transactions.
pub async fn sync_from_raw_google_sheet(
    pool: &SqlitePool,
    spreadsheet_url_or_id: &str,
) -> anyhow::Result<ImportSummary> {
    let sheet_id = extract_spreadsheet_id(spreadsheet_url_or_id);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent("PT-Silem-Delapan-Jaya-ERP/1.0")
        .build()?;

    let customers = fetch_sheet_csv(&client, &sheet_id, "DATABASE CUSTOMER").await?;
    let products = fetch_sheet_csv(&client, &sheet_id, "DATABASE BARANG").await?;
    let prospects = fetch_sheet_csv(&client, &sheet_id, "DATABASE PROSPEK").await?;

    import_kkm_payload(
        pool,
        KkmExportPayload {
            customers,
            products,
            prospects,
        },
    )
    .await
}

/// Deduplicates products in the SQLite `products` table by canonical normalized name,
/// keeps 1 survivor product (with the highest `sell_price`), and merges all linked
/// `order_items` and `customer_product_prices` into that single canonical product.
pub async fn deduplicate_existing_products(pool: &SqlitePool) -> anyhow::Result<usize> {
    let rows = sqlx::query(
        "SELECT id, name, unit_code, sell_price, buy_price, created_at
         FROM products
         WHERE is_active = 1
         ORDER BY sell_price DESC, created_at ASC",
    )
    .fetch_all(pool)
    .await?;

    struct ProdRow {
        id: String,
        name: String,
        sell_price: i64,
        buy_price: i64,
    }

    let mut groups: BTreeMap<String, Vec<ProdRow>> = BTreeMap::new();
    for r in rows {
        let name: String = r.get("name");
        let key = canonical_product_key(&name);
        if key.is_empty() {
            continue;
        }
        groups.entry(key).or_default().push(ProdRow {
            id: r.get("id"),
            name,
            sell_price: r.get("sell_price"),
            buy_price: r.get("buy_price"),
        });
    }

    let mut merged_count = 0usize;
    let now = Utc::now().to_rfc3339();

    let mut canonical_map: HashMap<String, (String, String)> = HashMap::new();

    fn display_name_score(name: &str) -> u8 {
        let mut score = 0u8;
        let has_upper = name.chars().any(|c| c.is_ascii_uppercase());
        let has_lower = name.chars().any(|c| c.is_ascii_lowercase());
        if has_upper && has_lower {
            score += 3;
        }
        if name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            score += 2;
        }
        score
    }

    for (key, group) in groups {
        let survivor = &group[0];
        let clean_name = group
            .iter()
            .map(|p| clean_product_display_name(&p.name))
            .max_by_key(|n| display_name_score(n))
            .unwrap_or_else(|| clean_product_display_name(&survivor.name));
        let max_sell = group.iter().map(|p| p.sell_price).max().unwrap_or(0);
        let best_buy = group
            .iter()
            .map(|p| p.buy_price)
            .find(|&b| b > 0)
            .unwrap_or(0);

        if survivor.name != clean_name
            || survivor.sell_price != max_sell
            || (best_buy > 0 && survivor.buy_price == 0)
        {
            sqlx::query(
                "UPDATE products SET name = ?, sell_price = ?, buy_price = ?, updated_at = ? WHERE id = ?",
            )
            .bind(&clean_name)
            .bind(max_sell)
            .bind(if survivor.buy_price > 0 { survivor.buy_price } else { best_buy })
            .bind(&now)
            .bind(&survivor.id)
            .execute(pool)
            .await?;
        }

        canonical_map.insert(key, (survivor.id.clone(), clean_name.clone()));

        for dup in group.iter().skip(1) {
            // Re-point order_items to survivor product
            sqlx::query(
                "UPDATE order_items SET product_id = ?, product_name_snapshot = ? WHERE product_id = ?",
            )
            .bind(&survivor.id)
            .bind(&clean_name)
            .bind(&dup.id)
            .execute(pool)
            .await?;

            // Merge customer_product_prices safely without violating UNIQUE(customer_id, product_id)
            let cp_rows = sqlx::query(
                "SELECT id, customer_id FROM customer_product_prices WHERE product_id = ?",
            )
            .bind(&dup.id)
            .fetch_all(pool)
            .await?;
            for cp in cp_rows {
                let cp_id: String = cp.get("id");
                let cust_id: String = cp.get("customer_id");
                let already: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM customer_product_prices WHERE customer_id = ? AND product_id = ?",
                )
                .bind(&cust_id)
                .bind(&survivor.id)
                .fetch_one(pool)
                .await?;
                if already > 0 {
                    sqlx::query("DELETE FROM customer_product_prices WHERE id = ?")
                        .bind(&cp_id)
                        .execute(pool)
                        .await?;
                } else {
                    sqlx::query("UPDATE customer_product_prices SET product_id = ? WHERE id = ?")
                        .bind(&survivor.id)
                        .bind(&cp_id)
                        .execute(pool)
                        .await?;
                }
            }

            let _ = sqlx::query(
                "UPDATE stock_ledger_entries SET product_id = ?, product_name_snapshot = ? WHERE product_id = ?",
            )
            .bind(&survivor.id)
            .bind(&clean_name)
            .bind(&dup.id)
            .execute(pool)
            .await;
            let _ = sqlx::query(
                "UPDATE stock_adjustment_items SET product_id = ?, product_name_snapshot = ? WHERE product_id = ?",
            )
            .bind(&survivor.id)
            .bind(&clean_name)
            .bind(&dup.id)
            .execute(pool)
            .await;

            sqlx::query("DELETE FROM products WHERE id = ?")
                .bind(&dup.id)
                .execute(pool)
                .await?;
            let _ = crate::repo_stock::StockRepo::reconcile_product_stock(pool, &survivor.id).await;
            merged_count += 1;
        }
    }

    // Link any previously unlinked order_items whose snapshot name matches a canonical master product
    let unlinked =
        sqlx::query("SELECT id, product_name_snapshot FROM order_items WHERE product_id IS NULL")
            .fetch_all(pool)
            .await?;
    for r in unlinked {
        let oid: String = r.get("id");
        let snap: String = r.get("product_name_snapshot");
        let key = canonical_product_key(&snap);
        if let Some((pid, cname)) = canonical_map.get(&key) {
            sqlx::query(
                "UPDATE order_items SET product_id = ?, product_name_snapshot = ? WHERE id = ?",
            )
            .bind(pid)
            .bind(cname)
            .bind(&oid)
            .execute(pool)
            .await?;
        }
    }

    Ok(merged_count)
}

/// Imports normalized data from an exported raw Google Sheet payload, deduplicating
/// duplicate product names and merging their transactions.
pub async fn import_kkm_payload(
    pool: &SqlitePool,
    payload: KkmExportPayload,
) -> anyhow::Result<ImportSummary> {
    // First clean up any pre-existing duplicates in the DB
    let mut products_merged = deduplicate_existing_products(pool).await?;

    let mut customers_imported = 0usize;
    let mut customer_id_by_code: HashMap<String, String> = HashMap::new();
    let mut customer_id_by_name: HashMap<String, String> = HashMap::new();

    // 1. Import / Update Customers (skip header row 0)
    for row in payload.customers.iter().skip(1) {
        let code = cell(row, 0).to_uppercase();
        let name = cell(row, 1);
        if code.is_empty() || name.is_empty() {
            continue;
        }
        let existing = CustomerRepo::get_by_code(pool, &code).await?;
        let bday = parse_sheet_date(cell(row, 8));
        let cust = if let Some(c) = existing {
            // Update missing address/phone/PIC info if sheet has newer details
            CustomerRepo::upsert(
                pool,
                Some(&c.id),
                Some(&code),
                name,
                if cell(row, 2).is_empty() {
                    &c.address
                } else {
                    cell(row, 2)
                },
                if cell(row, 3).is_empty() {
                    &c.district
                } else {
                    cell(row, 3)
                },
                if cell(row, 4).is_empty() {
                    &c.city
                } else {
                    cell(row, 4)
                },
                if cell(row, 5).is_empty() {
                    &c.phone
                } else {
                    cell(row, 5)
                },
                if cell(row, 6).is_empty() {
                    &c.pic_name
                } else {
                    cell(row, 6)
                },
                if cell(row, 7).is_empty() {
                    &c.pic_phone
                } else {
                    cell(row, 7)
                },
                bday.as_deref().or(c.pic_birthday.as_deref()),
                if cell(row, 9).is_empty() {
                    &c.birthday_note
                } else {
                    cell(row, 9)
                },
            )
            .await?
        } else {
            let c = CustomerRepo::upsert(
                pool,
                None,
                Some(&code),
                name,
                cell(row, 2),
                cell(row, 3),
                cell(row, 4),
                cell(row, 5),
                cell(row, 6),
                cell(row, 7),
                bday.as_deref(),
                cell(row, 9),
            )
            .await?;
            customers_imported += 1;
            c
        };
        customer_id_by_code.insert(cust.code.to_uppercase(), cust.id.clone());
        customer_id_by_name.insert(cust.name.trim().to_lowercase(), cust.id.clone());
    }

    // 2. Import Products — deduplicate by canonical name (keeping highest sell_price)
    struct AggProd {
        display_name: String,
        sku: String,
        unit: String,
        sell_price: i64,
        buy_price: i64,
    }
    let mut agg_products: BTreeMap<String, AggProd> = BTreeMap::new();
    for (idx, row) in payload.products.iter().skip(1).enumerate() {
        let raw_name = cell(row, 1);
        if raw_name.is_empty() {
            continue;
        }
        let key = canonical_product_key(raw_name);
        if key.is_empty() {
            continue;
        }
        let clean_name = clean_product_display_name(raw_name);
        let sku_raw = cell(row, 0);
        let sku = if sku_raw.is_empty() {
            format!("PRD-{:04}", idx + 1)
        } else {
            sku_raw.to_uppercase()
        };
        let sell_price = parse_idr(cell(row, 2));
        let buy_price = parse_idr(cell(row, 3));
        let unit = normalize_unit(cell(row, 6));

        if let Some(existing) = agg_products.get_mut(&key) {
            products_merged += 1;
            let cur_mixed = existing
                .display_name
                .chars()
                .any(|c| c.is_ascii_uppercase())
                && existing
                    .display_name
                    .chars()
                    .any(|c| c.is_ascii_lowercase());
            let new_mixed = clean_name.chars().any(|c| c.is_ascii_uppercase())
                && clean_name.chars().any(|c| c.is_ascii_lowercase());
            if new_mixed && !cur_mixed {
                existing.display_name = clean_name;
            }
            if sell_price > existing.sell_price {
                existing.sell_price = sell_price;
            }
            if buy_price > 0 && (existing.buy_price == 0 || buy_price > existing.buy_price) {
                existing.buy_price = buy_price;
            }
            if existing.unit == "PCS" && unit != "PCS" {
                existing.unit = unit;
            }
        } else {
            agg_products.insert(
                key,
                AggProd {
                    display_name: clean_name,
                    sku,
                    unit,
                    sell_price,
                    buy_price,
                },
            );
        }
    }

    // Load all existing active products indexed by canonical key
    let existing_prods = ProductRepo::list(pool, None, 50_000).await?;
    let mut product_by_key: HashMap<String, (String, String, String, i64, i64)> = HashMap::new();
    for p in existing_prods {
        let key = canonical_product_key(&p.name);
        product_by_key.insert(key, (p.id, p.name, p.unit_code, p.sell_price, p.buy_price));
    }

    let mut products_imported = 0usize;
    for (key, agg) in agg_products {
        let _ = SettingsRepo::ensure_unit(pool, &agg.unit).await?;
        if let Some((eid, ename, eunit, esell, ebuy)) = product_by_key.get_mut(&key) {
            let best_sell = (*esell).max(agg.sell_price);
            let best_buy = if agg.buy_price > 0 {
                agg.buy_price
            } else {
                *ebuy
            };
            if best_sell != *esell || best_buy != *ebuy {
                let _ =
                    ProductRepo::upsert(pool, Some(eid), None, ename, eunit, best_sell, best_buy)
                        .await?;
                *esell = best_sell;
                *ebuy = best_buy;
            }
        } else {
            let p = ProductRepo::upsert(
                pool,
                None,
                Some(&agg.sku),
                &agg.display_name,
                &agg.unit,
                agg.sell_price,
                agg.buy_price,
            )
            .await?;
            products_imported += 1;
            product_by_key.insert(key, (p.id, p.name, p.unit_code, p.sell_price, p.buy_price));
        }
    }

    // 3. Group DATABASE PROSPEK rows by NO PENAWARAN (col E = index 4)
    let mut grouped: BTreeMap<String, Vec<&Vec<String>>> = BTreeMap::new();
    for row in payload.prospects.iter().skip(1) {
        let q_no = cell(row, 4);
        let item_name = cell(row, 12);
        if q_no.is_empty() || item_name.is_empty() {
            continue;
        }
        grouped.entry(q_no.to_string()).or_default().push(row);
    }

    let now = Utc::now().to_rfc3339();
    let mut orders_imported = 0usize;
    let mut orders_updated = 0usize;
    let mut items_imported = 0usize;
    let mut payments_imported = 0usize;
    let mut total_po_revenue = 0i64;
    let mut total_unpaid_ar = 0i64;
    let mut total_po_profit = 0i64;

    for (quotation_no, rows) in grouped {
        let first = rows[0];
        let cust_name = cell(first, 0);
        let cust_code = cell(first, 11).to_uppercase();
        let order_date =
            parse_sheet_date(cell(first, 1)).unwrap_or_else(|| "2026-01-01".to_string());
        let sent_status = cell(first, 2).to_uppercase();
        let quotation_sent_at = parse_sheet_date(cell(first, 3));
        let po_status = cell(first, 5).to_uppercase();
        let po_number = cell(first, 6).to_string();
        let po_received_at = parse_sheet_date(cell(first, 7));
        let invoice_no = {
            let s = cell(first, 8);
            if s.is_empty() {
                None
            } else {
                Some(s.to_string())
            }
        };
        let do_no = {
            let s = cell(first, 9);
            if s.is_empty() {
                None
            } else {
                Some(s.to_string())
            }
        };
        let pay_status_str = cell(first, 19).to_uppercase();
        let pay_date = parse_sheet_date(cell(first, 20));
        let pay_note = cell(first, 21).to_string();

        let has_po = po_status == "SUDAH TERIMA" || invoice_no.is_some();
        let is_paid = has_po && (pay_status_str == "TERBAYAR" || pay_date.is_some());

        let status = if is_paid {
            OrderStatus::Paid
        } else if has_po {
            OrderStatus::PoReceived
        } else if sent_status == "SUDAH KIRIM" || quotation_sent_at.is_some() {
            OrderStatus::QuotationSent
        } else {
            OrderStatus::Draft
        };

        let invoice_date = if has_po {
            po_received_at.clone().or_else(|| Some(order_date.clone()))
        } else {
            None
        };

        // Check if already imported — if yes, sync progressed PO/payment status cleanly
        let existing_order: Option<(String, String, String, i64, i64)> = sqlx::query_as(
            "SELECT id, status, payment_status, grand_total, paid_amount FROM orders WHERE quotation_no = ? LIMIT 1",
        )
        .bind(&quotation_no)
        .fetch_optional(pool)
        .await?;

        if let Some((oid, ex_status, ex_pay_status, ex_grand, ex_paid)) = existing_order {
            let mut changed = false;
            if has_po
                && !matches!(
                    ex_status.as_str(),
                    "PO_RECEIVED" | "DELIVERING" | "DELIVERED" | "PAID"
                )
            {
                sqlx::query(
                    "UPDATE orders
                     SET po_number = ?, po_received_at = ?, invoice_no = COALESCE(invoice_no, ?),
                         invoice_date = COALESCE(invoice_date, ?), do_no = COALESCE(do_no, ?),
                         approval_status = 'APPROVED', status = ?, updated_at = ?
                     WHERE id = ?",
                )
                .bind(&po_number)
                .bind(&po_received_at)
                .bind(&invoice_no)
                .bind(&invoice_date)
                .bind(&do_no)
                .bind(status.as_str())
                .bind(&now)
                .bind(&oid)
                .execute(pool)
                .await?;
                changed = true;
            }
            if is_paid && ex_pay_status != "PAID" && ex_grand > ex_paid {
                let rem = ex_grand - ex_paid;
                let method = if pay_note.to_uppercase().contains("TUNAI") {
                    "TUNAI"
                } else {
                    "TRANSFER"
                };
                let pdate = pay_date
                    .clone()
                    .or(invoice_date.clone())
                    .unwrap_or_else(|| order_date.clone());
                sqlx::query(
                    "INSERT INTO payments (
                        id, order_id, payment_date, amount, payment_type, method,
                        reference_no, notes, created_at
                     ) VALUES (?, ?, ?, ?, 'FULL', ?, '', ?, ?)",
                )
                .bind(Uuid::new_v4().to_string())
                .bind(&oid)
                .bind(&pdate)
                .bind(rem)
                .bind(method)
                .bind(&pay_note)
                .bind(&now)
                .execute(pool)
                .await?;
                sqlx::query(
                    "UPDATE orders SET paid_amount = grand_total, remaining_amount = 0,
                                       payment_status = 'PAID', status = 'PAID', updated_at = ?
                     WHERE id = ?",
                )
                .bind(&now)
                .bind(&oid)
                .execute(pool)
                .await?;
                payments_imported += 1;
                changed = true;
            }
            if changed {
                orders_updated += 1;
            }
            continue;
        }

        let customer_id = if let Some(id) = customer_id_by_code.get(&cust_code) {
            id.clone()
        } else if let Some(id) = customer_id_by_name.get(&cust_name.trim().to_lowercase()) {
            id.clone()
        } else {
            let c = CustomerRepo::upsert(
                pool,
                None,
                if cust_code.is_empty() {
                    None
                } else {
                    Some(&cust_code)
                },
                if cust_name.is_empty() {
                    "Customer Baru"
                } else {
                    cust_name
                },
                "",
                "",
                "",
                "",
                "",
                "",
                None,
                "",
            )
            .await?;
            customer_id_by_code.insert(c.code.to_uppercase(), c.id.clone());
            customer_id_by_name.insert(c.name.trim().to_lowercase(), c.id.clone());
            customers_imported += 1;
            c.id
        };

        // Merge duplicate item lines within the same order & auto-create missing items in Master Barang
        struct MergedItem {
            prod_id: String,
            prod_name: String,
            unit: String,
            qty: f64,
            unit_price: i64,
            unit_cost: i64,
        }
        let mut merged_lines: Vec<MergedItem> = Vec::with_capacity(rows.len());
        let mut line_index_by_key: HashMap<(String, i64), usize> = HashMap::new();

        for r in &rows {
            let raw_prod_name = cell(r, 12);
            let key = canonical_product_key(raw_prod_name);
            let clean_name = clean_product_display_name(raw_prod_name);
            let qty: f64 = cell(r, 13)
                .replace(',', ".")
                .parse::<f64>()
                .unwrap_or(1.0)
                .max(0.01);
            let sheet_price = parse_idr(cell(r, 14));
            let sheet_cost = parse_idr(cell(r, 16));

            let (prod_id, canonical_name, unit, unit_price, unit_cost) =
                if let Some((pid, cname, u, sp, bp)) = product_by_key.get(&key) {
                    (
                        pid.clone(),
                        cname.clone(),
                        u.clone(),
                        if sheet_price > 0 { sheet_price } else { *sp },
                        if sheet_cost > 0 { sheet_cost } else { *bp },
                    )
                } else {
                    // Auto-add missing item into Master Barang!
                    let p = ProductRepo::upsert(
                        pool,
                        None,
                        None,
                        &clean_name,
                        "PCS",
                        sheet_price,
                        sheet_cost,
                    )
                    .await?;
                    products_imported += 1;
                    product_by_key.insert(
                        key.clone(),
                        (
                            p.id.clone(),
                            p.name.clone(),
                            p.unit_code.clone(),
                            p.sell_price,
                            p.buy_price,
                        ),
                    );
                    (p.id, p.name, p.unit_code, sheet_price, sheet_cost)
                };

            let merge_key = (key, unit_price);
            if let Some(&idx) = line_index_by_key.get(&merge_key) {
                merged_lines[idx].qty += qty;
                if merged_lines[idx].unit_cost == 0 && unit_cost > 0 {
                    merged_lines[idx].unit_cost = unit_cost;
                }
            } else {
                line_index_by_key.insert(merge_key, merged_lines.len());
                merged_lines.push(MergedItem {
                    prod_id,
                    prod_name: canonical_name,
                    unit,
                    qty,
                    unit_price,
                    unit_cost,
                });
            }
        }

        let mut subtotal = 0i64;
        let mut total_cogs = 0i64;
        let mut item_records = Vec::with_capacity(merged_lines.len());
        for (i, m) in merged_lines.into_iter().enumerate() {
            let (lt, lc, lp) = compute_line_amounts(m.qty, m.unit_price, m.unit_cost);
            subtotal += lt;
            total_cogs += lc;
            item_records.push((
                i as i32 + 1,
                Some(m.prod_id),
                m.prod_name,
                m.unit,
                m.qty,
                m.unit_price,
                m.unit_cost,
                lt,
                lc,
                lp,
            ));
        }

        let fin = compute_order_financials(subtotal, total_cogs, 0, 0, None);
        let paid_amount = if is_paid { fin.grand_total } else { 0 };
        let remaining_amount = fin.grand_total - paid_amount;
        let payment_status = PaymentStatus::from_amounts(fin.grand_total, paid_amount);
        let approval_status = if has_po || status == OrderStatus::QuotationSent {
            "APPROVED"
        } else {
            "PENDING_OWNER"
        };
        let public_token = Uuid::new_v4().simple().to_string();

        let order_id = Uuid::new_v4().to_string();
        let mut tx = pool.begin().await?;

        sqlx::query(
            "INSERT INTO orders (
                id, customer_id, order_date, quotation_no, quotation_sent_at,
                approval_status, public_token,
                po_number, po_received_at, invoice_no, invoice_date, do_no,
                status, payment_status,
                subtotal_amount, tax_rate_bps, tax_amount, grand_total,
                dp_percent_bps, dp_amount, paid_amount, remaining_amount,
                total_cogs, total_profit, notes, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, ?, 0, 0, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&order_id)
        .bind(&customer_id)
        .bind(&order_date)
        .bind(&quotation_no)
        .bind(&quotation_sent_at)
        .bind(approval_status)
        .bind(&public_token)
        .bind(&po_number)
        .bind(&po_received_at)
        .bind(&invoice_no)
        .bind(&invoice_date)
        .bind(&do_no)
        .bind(status.as_str())
        .bind(payment_status.as_str())
        .bind(fin.subtotal_amount)
        .bind(fin.grand_total)
        .bind(paid_amount)
        .bind(remaining_amount)
        .bind(fin.total_cogs)
        .bind(fin.total_profit)
        .bind(&pay_note)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        for (line_no, pid, pname, unit, qty, up, uc, lt, lc, lp) in item_records {
            sqlx::query(
                "INSERT INTO order_items (
                    id, order_id, product_id, line_no, product_name_snapshot, unit_snapshot,
                    qty, unit_price_snapshot, unit_cost_snapshot,
                    line_total, line_cogs, line_profit, item_note
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '')",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(&order_id)
            .bind(&pid)
            .bind(line_no)
            .bind(pname.trim().to_uppercase())
            .bind(&unit)
            .bind(qty)
            .bind(up)
            .bind(uc)
            .bind(lt)
            .bind(lc)
            .bind(lp)
            .execute(&mut *tx)
            .await?;
            items_imported += 1;
        }

        if is_paid && paid_amount > 0 {
            let method = if pay_note.to_uppercase().contains("TUNAI") {
                "TUNAI"
            } else {
                "TRANSFER"
            };
            let pdate = pay_date
                .or(invoice_date.clone())
                .unwrap_or_else(|| order_date.clone());
            sqlx::query(
                "INSERT INTO payments (
                    id, order_id, payment_date, amount, payment_type, method,
                    reference_no, notes, created_at
                 ) VALUES (?, ?, ?, ?, 'FULL', ?, '', ?, ?)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(&order_id)
            .bind(&pdate)
            .bind(paid_amount)
            .bind(method)
            .bind(&pay_note)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            payments_imported += 1;
        }

        sqlx::query(
            "INSERT INTO document_sequences (doc_date, last_seq) VALUES (?, 1)
             ON CONFLICT(doc_date) DO UPDATE SET last_seq = last_seq + 1",
        )
        .bind(&order_date)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        orders_imported += 1;

        if has_po {
            total_po_revenue += fin.grand_total;
            total_po_profit += fin.total_profit;
            if !is_paid {
                total_unpaid_ar += remaining_amount;
            }
        }
    }

    // Final deduplication pass to guarantee zero duplicates
    products_merged += deduplicate_existing_products(pool).await?;

    Ok(ImportSummary {
        customers_imported,
        products_imported,
        products_merged,
        orders_imported,
        orders_updated,
        items_imported,
        payments_imported,
        total_po_revenue,
        total_unpaid_ar,
        total_po_profit,
    })
}
