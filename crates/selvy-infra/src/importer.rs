use chrono::{NaiveDate, Utc};
use selvy_domain::{OrderStatus, PaymentStatus, compute_line_amounts, compute_order_financials};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

use crate::repo_master::{CustomerRepo, ProductRepo, SettingsRepo, normalize_unit};

#[derive(Debug, Deserialize)]
pub struct KkmExportPayload {
    pub customers: Vec<Vec<String>>,
    pub products: Vec<Vec<String>>,
    pub prospects: Vec<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct ImportSummary {
    pub customers_imported: usize,
    pub products_imported: usize,
    pub orders_imported: usize,
    pub items_imported: usize,
    pub payments_imported: usize,
    pub total_po_revenue: i64,
    pub total_unpaid_ar: i64,
    pub total_po_profit: i64,
}

fn cell(row: &[String], idx: usize) -> &str {
    row.get(idx).map(|s| s.trim()).unwrap_or("")
}

/// Parses Indonesian Rupiah string like "Rp6,200,000" or "Rp5,499,600" into integer IDR.
pub fn parse_idr(raw: &str) -> i64 {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    cleaned.parse::<i64>().unwrap_or(0)
}

/// Parses DD-MM-YYYY or DD/MM/YYYY or YYYY-MM-DD into YYYY-MM-DD.
pub fn parse_sheet_date(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    for fmt in ["%d-%m-%Y", "%d/%m/%Y", "%Y-%m-%d", "%d %B %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(s, fmt) {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }
    None
}

/// Imports normalized data from an exported DASHBOARD - KKM JSON payload.
pub async fn import_kkm_payload(
    pool: &SqlitePool,
    payload: KkmExportPayload,
) -> anyhow::Result<ImportSummary> {
    let mut customers_imported = 0usize;
    let mut customer_id_by_code: HashMap<String, String> = HashMap::new();
    let mut customer_id_by_name: HashMap<String, String> = HashMap::new();

    // 1. Import Customers (skip header row 0)
    for row in payload.customers.iter().skip(1) {
        let code = cell(row, 0).to_uppercase();
        let name = cell(row, 1);
        if code.is_empty() || name.is_empty() {
            continue;
        }
        let existing = CustomerRepo::get_by_code(pool, &code).await?;
        let cust = if let Some(c) = existing {
            c
        } else {
            let bday = parse_sheet_date(cell(row, 8));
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
        customer_id_by_name.insert(cust.name.to_lowercase(), cust.id.clone());
    }

    // 2. Import Products (skip header row 0)
    let mut products_imported = 0usize;
    let mut product_by_name: HashMap<String, (String, String, i64, i64)> = HashMap::new();

    for (idx, row) in payload.products.iter().skip(1).enumerate() {
        let name = cell(row, 1);
        if name.is_empty() {
            continue;
        }
        let key = name.to_lowercase();
        if product_by_name.contains_key(&key) {
            continue;
        }
        let sku_raw = cell(row, 0);
        let sku = if sku_raw.is_empty() {
            format!("PRD-{:04}", idx + 1)
        } else {
            sku_raw.to_uppercase()
        };
        let sell_price = parse_idr(cell(row, 2));
        let buy_price = parse_idr(cell(row, 3));
        let unit = normalize_unit(cell(row, 6));
        let _ = SettingsRepo::ensure_unit(pool, &unit).await?;

        let existing_id: Option<String> =
            sqlx::query_scalar("SELECT id FROM products WHERE LOWER(name) = LOWER(?) LIMIT 1")
                .bind(name)
                .fetch_optional(pool)
                .await?;

        let prod_id = if let Some(eid) = existing_id {
            eid
        } else {
            let p = ProductRepo::upsert(pool, None, Some(&sku), name, &unit, sell_price, buy_price)
                .await?;
            products_imported += 1;
            p.id
        };
        product_by_name.insert(key, (prod_id, unit, sell_price, buy_price));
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
    let mut items_imported = 0usize;
    let mut payments_imported = 0usize;
    let mut total_po_revenue = 0i64;
    let mut total_unpaid_ar = 0i64;
    let mut total_po_profit = 0i64;

    for (quotation_no, rows) in grouped {
        // Skip if already imported
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders WHERE quotation_no = ?")
            .bind(&quotation_no)
            .fetch_one(pool)
            .await?;
        if exists > 0 {
            continue;
        }

        let first = rows[0];
        let cust_name = cell(first, 0);
        let cust_code = cell(first, 11).to_uppercase();
        let customer_id = if let Some(id) = customer_id_by_code.get(&cust_code) {
            id.clone()
        } else if let Some(id) = customer_id_by_name.get(&cust_name.to_lowercase()) {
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
                    "Customer KKM"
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
            customer_id_by_name.insert(c.name.to_lowercase(), c.id.clone());
            customers_imported += 1;
            c.id
        };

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

        let mut subtotal = 0i64;
        let mut total_cogs = 0i64;
        let mut item_records = Vec::with_capacity(rows.len());

        for (i, r) in rows.iter().enumerate() {
            let prod_name = cell(r, 12);
            let qty: f64 = cell(r, 13)
                .replace(',', ".")
                .parse::<f64>()
                .unwrap_or(1.0)
                .max(0.01);
            let sheet_price = parse_idr(cell(r, 14));
            let sheet_cost = parse_idr(cell(r, 16));

            let (prod_id, unit, unit_price, unit_cost) =
                if let Some((pid, u, sp, bp)) = product_by_name.get(&prod_name.to_lowercase()) {
                    (
                        Some(pid.clone()),
                        u.clone(),
                        if sheet_price > 0 { sheet_price } else { *sp },
                        if sheet_cost > 0 { sheet_cost } else { *bp },
                    )
                } else {
                    (None, "PCS".to_string(), sheet_price, sheet_cost)
                };

            let (lt, lc, lp) = compute_line_amounts(qty, unit_price, unit_cost);
            subtotal += lt;
            total_cogs += lc;
            item_records.push((
                i as i32 + 1,
                prod_id,
                prod_name.to_string(),
                unit,
                qty,
                unit_price,
                unit_cost,
                lt,
                lc,
                lp,
            ));
        }

        let fin = compute_order_financials(subtotal, total_cogs, 0, 0, None);
        let paid_amount = if is_paid { fin.grand_total } else { 0 };
        let remaining_amount = fin.grand_total - paid_amount;
        let payment_status = PaymentStatus::from_amounts(fin.grand_total, paid_amount);
        let invoice_date = if has_po {
            po_received_at.clone().or_else(|| Some(order_date.clone()))
        } else {
            None
        };

        let order_id = Uuid::new_v4().to_string();
        let mut tx = pool.begin().await?;

        sqlx::query(
            "INSERT INTO orders (
                id, customer_id, order_date, quotation_no, quotation_sent_at,
                po_number, po_received_at, invoice_no, invoice_date, do_no,
                status, payment_status,
                subtotal_amount, tax_rate_bps, tax_amount, grand_total,
                dp_percent_bps, dp_amount, paid_amount, remaining_amount,
                total_cogs, total_profit, notes, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, ?, 0, 0, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&order_id)
        .bind(&customer_id)
        .bind(&order_date)
        .bind(&quotation_no)
        .bind(&quotation_sent_at)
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
            .bind(&pname)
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

        // Sync daily sequence counter so future orders on the same date never collide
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

    Ok(ImportSummary {
        customers_imported,
        products_imported,
        orders_imported,
        items_imported,
        payments_imported,
        total_po_revenue,
        total_unpaid_ar,
        total_po_profit,
    })
}
