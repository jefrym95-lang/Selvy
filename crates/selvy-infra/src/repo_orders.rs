use std::collections::HashMap;

use anyhow::{Context, anyhow};
use chrono::{NaiveDate, Utc};
use selvy_domain::{
    CreateOrderInput, CreateOrderItemInput, Order, OrderDetail, OrderItem, OrderStatus, Payment,
    PaymentStatus, PaymentType, RecordPaymentInput, compute_line_amounts, compute_order_financials,
    format_compact_number_digits, is_compact_doc_number, swap_document_prefix,
};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::importer::{canonical_product_key, clean_product_display_name};
use crate::repo_master::{AuditRepo, CustomerRepo, ProductRepo, SettingsRepo, normalize_unit};

#[derive(Debug, Default, Clone)]
pub struct OrderFilter {
    pub status: Option<String>,
    pub payment_status: Option<String>,
    pub customer_id: Option<String>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub search: Option<String>,
    pub po_only: bool,
    pub stage: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

pub struct OrderRepo;

impl OrderRepo {
    async fn doc_seq_digits(tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>) -> i32 {
        sqlx::query_scalar::<_, i32>("SELECT doc_seq_digits FROM company_settings WHERE id = 1")
            .fetch_optional(&mut **tx)
            .await
            .ok()
            .flatten()
            .unwrap_or(5)
            .clamp(3, 8)
    }

    /// Atomically allocates the next sequence number for a given key (e.g. `QUO-2026`, `DO-2026`).
    pub async fn next_daily_sequence(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        seq_key: &str,
    ) -> anyhow::Result<i32> {
        let seq: i32 = sqlx::query_scalar(
            "INSERT INTO document_sequences (doc_date, last_seq) VALUES (?, 1)
             ON CONFLICT(doc_date) DO UPDATE SET last_seq = last_seq + 1
             RETURNING last_seq",
        )
        .bind(seq_key)
        .fetch_one(&mut **tx)
        .await?;
        Ok(seq)
    }

    async fn next_unique_quotation_no(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        prefix: &str,
        date: NaiveDate,
    ) -> anyhow::Result<String> {
        let digits = Self::doc_seq_digits(tx).await;
        let key = format!("QUO-{}", date.format("%Y"));
        for _ in 0..5000 {
            let seq = Self::next_daily_sequence(tx, &key).await?;
            let cand = format_compact_number_digits(prefix, date, seq, digits);
            let exists: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM orders WHERE quotation_no = ? LIMIT 1")
                    .bind(&cand)
                    .fetch_optional(&mut **tx)
                    .await?;
            if exists.is_none() {
                return Ok(cand);
            }
        }
        Err(anyhow!("Gagal membuat nomor penawaran unik"))
    }

    async fn next_unique_invoice_no(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        prefix: &str,
        date: NaiveDate,
        preferred: Option<&str>,
    ) -> anyhow::Result<String> {
        if let Some(pref) = preferred.filter(|p| is_compact_doc_number(p)) {
            let exists: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM orders WHERE invoice_no = ? LIMIT 1")
                    .bind(pref)
                    .fetch_optional(&mut **tx)
                    .await?;
            if exists.is_none() {
                return Ok(pref.to_string());
            }
        }
        let digits = Self::doc_seq_digits(tx).await;
        let key = format!("INV-{}", date.format("%Y"));
        for _ in 0..5000 {
            let seq = Self::next_daily_sequence(tx, &key).await?;
            let cand = format_compact_number_digits(prefix, date, seq, digits);
            let exists: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM orders WHERE invoice_no = ? LIMIT 1")
                    .bind(&cand)
                    .fetch_optional(&mut **tx)
                    .await?;
            if exists.is_none() {
                return Ok(cand);
            }
        }
        Err(anyhow!("Gagal membuat nomor invoice unik"))
    }

    async fn do_no_exists(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        candidate: &str,
    ) -> anyhow::Result<bool> {
        let in_batches: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM delivery_orders WHERE do_no = ? LIMIT 1")
                .bind(candidate)
                .fetch_optional(&mut **tx)
                .await?;
        if in_batches.is_some() {
            return Ok(true);
        }
        let token_like = format!("%,{},%", candidate.trim());
        let in_orders: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM orders
             WHERE do_no = ?
                OR (',' || REPLACE(COALESCE(do_no, ''), ' ', '') || ',') LIKE ?
             LIMIT 1",
        )
        .bind(candidate)
        .bind(&token_like)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(in_orders.is_some())
    }

    async fn next_unique_do_no(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        prefix: &str,
        date: NaiveDate,
        preferred: Option<&str>,
    ) -> anyhow::Result<String> {
        if let Some(pref) = preferred.filter(|p| is_compact_doc_number(p))
            && !Self::do_no_exists(tx, pref).await?
        {
            return Ok(pref.to_string());
        }
        let digits = Self::doc_seq_digits(tx).await;
        let key = format!("DO-{}", date.format("%Y"));
        for _ in 0..5000 {
            let seq = Self::next_daily_sequence(tx, &key).await?;
            let cand = format_compact_number_digits(prefix, date, seq, digits);
            if !Self::do_no_exists(tx, &cand).await? {
                return Ok(cand);
            }
        }
        Err(anyhow!("Gagal membuat nomor surat jalan unik"))
    }

    async fn po_number_exists(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        candidate: &str,
    ) -> anyhow::Result<bool> {
        let found: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM orders WHERE po_number = ? LIMIT 1")
                .bind(candidate)
                .fetch_optional(&mut **tx)
                .await?;
        Ok(found.is_some())
    }

    async fn next_unique_po_no(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        date: NaiveDate,
    ) -> anyhow::Result<String> {
        let digits = Self::doc_seq_digits(tx).await;
        let key = format!("PO-{}", date.format("%Y"));
        for _ in 0..5000 {
            let seq = Self::next_daily_sequence(tx, &key).await?;
            let cand = format_compact_number_digits("PO", date, seq, digits);
            if !Self::po_number_exists(tx, &cand).await? {
                return Ok(cand);
            }
        }
        Err(anyhow!("Gagal membuat nomor PO otomatis unik"))
    }

    pub async fn create_order(
        pool: &SqlitePool,
        input: CreateOrderInput,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        if input.items.is_empty() {
            return Err(anyhow!("Minimal harus ada 1 item barang dalam penawaran"));
        }

        let customer = CustomerRepo::get_by_id(pool, &input.customer_id)
            .await?
            .context("Customer tidak ditemukan")?;
        let settings = SettingsRepo::get_company(pool).await?;
        let order_date = NaiveDate::parse_from_str(input.order_date.trim(), "%Y-%m-%d")
            .context("Format tanggal order harus YYYY-MM-DD")?;

        let existing_products = ProductRepo::list(pool, None, 50_000)
            .await
            .unwrap_or_default();
        let mut prod_by_key: std::collections::HashMap<String, (String, String)> =
            existing_products
                .into_iter()
                .map(|p| (canonical_product_key(&p.name), (p.id, p.name)))
                .collect();

        let mut normalized_items: Vec<selvy_domain::CreateOrderItemInput> =
            Vec::with_capacity(input.items.len());
        let mut line_key_idx: std::collections::HashMap<(String, String, i64, String), usize> =
            std::collections::HashMap::new();

        for (idx, mut item) in input.items.into_iter().enumerate() {
            let clean_name = clean_product_display_name(&item.product_name);
            if clean_name.is_empty() {
                return Err(anyhow!(
                    "Nama barang pada baris {} tidak boleh kosong",
                    idx + 1
                ));
            }
            if item.qty <= 0.0 {
                return Err(anyhow!("Qty pada baris {} harus lebih dari 0", idx + 1));
            }
            let unit = normalize_unit(&item.unit_code);
            let _ = SettingsRepo::ensure_unit(pool, &unit).await;
            let key = canonical_product_key(&clean_name);

            let has_pid = item
                .product_id
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);

            if !has_pid {
                if let Some((pid, cname)) = prod_by_key.get(&key) {
                    item.product_id = Some(pid.clone());
                    item.product_name = cname.clone();
                } else {
                    let created = ProductRepo::upsert(
                        pool,
                        None,
                        None,
                        &clean_name,
                        &unit,
                        item.unit_price.max(0),
                        item.unit_cost.max(0),
                    )
                    .await?;
                    prod_by_key.insert(key.clone(), (created.id.clone(), created.name.clone()));
                    item.product_id = Some(created.id);
                    item.product_name = created.name;
                }
            } else {
                item.product_name = clean_name;
            }
            if item.unit_cost <= 0
                && let Some(pid) = item.product_id.as_deref()
                && let Ok(Some(bp)) =
                    sqlx::query_scalar::<_, i64>("SELECT buy_price FROM products WHERE id = ?")
                        .bind(pid)
                        .fetch_optional(pool)
                        .await
            {
                item.unit_cost = bp.max(0);
            }
            item.unit_code = unit.clone();

            let merge_key = (
                key,
                unit,
                item.unit_price.max(0),
                item.item_note.trim().to_string(),
            );
            if let Some(&pos) = line_key_idx.get(&merge_key) {
                normalized_items[pos].qty += item.qty;
            } else {
                line_key_idx.insert(merge_key, normalized_items.len());
                normalized_items.push(item);
            }
        }

        let mut subtotal = 0i64;
        let mut total_cogs = 0i64;
        let mut computed_items = Vec::with_capacity(normalized_items.len());
        for (idx, item) in normalized_items.into_iter().enumerate() {
            let (line_total, line_cogs, line_profit) =
                compute_line_amounts(item.qty, item.unit_price.max(0), item.unit_cost.max(0));
            subtotal += line_total;
            total_cogs += line_cogs;
            computed_items.push((idx as i32 + 1, item, line_total, line_cogs, line_profit));
        }

        let fin = compute_order_financials(
            subtotal,
            total_cogs,
            input.tax_rate_bps,
            input.dp_percent_bps,
            input.explicit_dp_amount,
        );

        let now = Utc::now().to_rfc3339();
        let order_id = Uuid::new_v4().to_string();

        let mut tx = pool.begin().await?;
        let quotation_no =
            Self::next_unique_quotation_no(&mut tx, &settings.quotation_prefix, order_date).await?;
        let public_token = Uuid::new_v4().simple().to_string();

        sqlx::query(
            "INSERT INTO orders (
                id, customer_id, order_date, quotation_no,
                approval_status, public_token,
                status, payment_status,
                subtotal_amount, tax_rate_bps, tax_amount, grand_total,
                dp_percent_bps, dp_amount, paid_amount, remaining_amount,
                total_cogs, total_profit, notes, created_by, created_at, updated_at
             ) VALUES (?, ?, ?, ?, 'PENDING_OWNER', ?, 'DRAFT', 'UNPAID', ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&order_id)
        .bind(&customer.id)
        .bind(input.order_date.trim())
        .bind(&quotation_no)
        .bind(&public_token)
        .bind(fin.subtotal_amount)
        .bind(fin.tax_rate_bps)
        .bind(fin.tax_amount)
        .bind(fin.grand_total)
        .bind(fin.dp_percent_bps)
        .bind(fin.dp_amount)
        .bind(fin.grand_total)
        .bind(fin.total_cogs)
        .bind(fin.total_profit)
        .bind(input.notes.trim())
        .bind(actor_id)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        for (line_no, item, line_total, line_cogs, line_profit) in computed_items {
            sqlx::query(
                "INSERT INTO order_items (
                    id, order_id, product_id, line_no, product_name_snapshot, unit_snapshot,
                    qty, unit_price_snapshot, unit_cost_snapshot,
                    line_total, line_cogs, line_profit, item_note
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(&order_id)
            .bind(item.product_id.as_deref().filter(|s| !s.is_empty()))
            .bind(line_no)
            .bind(item.product_name.trim().to_uppercase())
            .bind(normalize_unit(&item.unit_code))
            .bind(item.qty)
            .bind(item.unit_price.max(0))
            .bind(item.unit_cost.max(0))
            .bind(line_total)
            .bind(line_cogs)
            .bind(line_profit)
            .bind(item.item_note.trim())
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            &order_id,
            "CREATE_ORDER",
            actor_id,
            actor_name,
            serde_json::json!({
                "quotation_no": quotation_no,
                "customer": customer.name,
                "grand_total": fin.grand_total,
                "tax_rate_bps": fin.tax_rate_bps,
                "dp_amount": fin.dp_amount,
            }),
        )
        .await;

        Self::get_detail(pool, &order_id)
            .await?
            .context("Order tidak ditemukan setelah dibuat")
    }

    /// Updates PPN (tax_rate_bps), DP (dp_percent_bps / explicit_dp_amount), and notes on an order.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_financial_terms(
        pool: &SqlitePool,
        order_id: &str,
        tax_rate_bps: i32,
        dp_percent_bps: i32,
        explicit_dp_amount: Option<i64>,
        notes: Option<&str>,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        let detail = Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")?;
        if detail.order.status == OrderStatus::Cancelled {
            return Err(anyhow!("Tidak bisa mengubah order yang sudah dibatalkan"));
        }

        let fin = compute_order_financials(
            detail.order.subtotal_amount,
            detail.order.total_cogs,
            tax_rate_bps,
            dp_percent_bps,
            explicit_dp_amount,
        );
        let remaining = (fin.grand_total - detail.order.paid_amount).max(0);
        let payment_status = PaymentStatus::from_amounts(fin.grand_total, detail.order.paid_amount);
        let now = Utc::now().to_rfc3339();

        sqlx::query(
            "UPDATE orders SET
                tax_rate_bps = ?, tax_amount = ?, grand_total = ?,
                dp_percent_bps = ?, dp_amount = ?, remaining_amount = ?,
                payment_status = ?, notes = COALESCE(?, notes), updated_at = ?
             WHERE id = ?",
        )
        .bind(fin.tax_rate_bps)
        .bind(fin.tax_amount)
        .bind(fin.grand_total)
        .bind(fin.dp_percent_bps)
        .bind(fin.dp_amount)
        .bind(remaining)
        .bind(payment_status.as_str())
        .bind(notes.map(|s| s.trim()))
        .bind(&now)
        .bind(order_id)
        .execute(pool)
        .await?;

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "UPDATE_TERMS_PPN_DP",
            actor_id,
            actor_name,
            serde_json::json!({
                "tax_rate_bps": fin.tax_rate_bps,
                "tax_amount": fin.tax_amount,
                "dp_percent_bps": fin.dp_percent_bps,
                "dp_amount": fin.dp_amount,
                "grand_total": fin.grand_total,
            }),
        )
        .await;

        Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    /// Replaces items on a quotation (or unpaid order for Owner), recalculates totals & COGS,
    /// auto-creates any new product in Master Barang, and optionally resets Owner approval.
    pub async fn replace_order_items(
        pool: &SqlitePool,
        order_id: &str,
        raw_items: Vec<CreateOrderItemInput>,
        reset_approval_to_pending: bool,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        if raw_items.is_empty() {
            return Err(anyhow!("Order minimal harus memiliki 1 item barang"));
        }
        let detail = Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")?;
        if detail.order.status == OrderStatus::Cancelled {
            return Err(anyhow!("Tidak bisa mengedit item order yang sudah batal"));
        }

        let existing_products = ProductRepo::list(pool, None, 10_000).await?;
        let mut prod_by_key: HashMap<String, (String, String, i64)> = HashMap::new();
        for p in existing_products {
            let k = canonical_product_key(&p.name);
            prod_by_key.entry(k).or_insert((p.id, p.name, p.buy_price));
        }

        // Preserve prior unit_cost snapshot and order_item ID by canonical product name
        let mut prev_cost_by_key: HashMap<String, i64> = HashMap::new();
        let mut prev_id_by_key: HashMap<String, Vec<String>> = HashMap::new();
        for prev in &detail.items {
            let pk = canonical_product_key(&prev.product_name_snapshot);
            prev_cost_by_key
                .entry(pk.clone())
                .or_insert(prev.unit_cost_snapshot);
            prev_id_by_key.entry(pk).or_default().push(prev.id.clone());
        }

        let mut normalized_items: Vec<CreateOrderItemInput> = Vec::with_capacity(raw_items.len());
        let mut line_key_idx: HashMap<(String, String, i64, String), usize> = HashMap::new();

        for mut item in raw_items {
            if item.qty <= 0.0 {
                return Err(anyhow!(
                    "Qty barang '{}' harus lebih dari 0",
                    item.product_name
                ));
            }
            let clean_name = clean_product_display_name(&item.product_name);
            if clean_name.is_empty() {
                return Err(anyhow!("Nama barang tidak boleh kosong"));
            }
            let unit = if item.unit_code.trim().is_empty() {
                "PCS".to_string()
            } else {
                item.unit_code.trim().to_uppercase()
            };
            let key = canonical_product_key(&clean_name);

            let has_pid = item
                .product_id
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);

            if !has_pid {
                if let Some((pid, cname, bp)) = prod_by_key.get(&key) {
                    item.product_id = Some(pid.clone());
                    item.product_name = cname.clone();
                    if item.unit_cost <= 0 {
                        item.unit_cost = prev_cost_by_key
                            .get(&key)
                            .copied()
                            .filter(|&c| c > 0)
                            .unwrap_or(*bp);
                    }
                } else {
                    let created = ProductRepo::upsert(
                        pool,
                        None,
                        None,
                        &clean_name,
                        &unit,
                        item.unit_price.max(0),
                        item.unit_cost.max(0),
                    )
                    .await?;
                    prod_by_key.insert(
                        key.clone(),
                        (created.id.clone(), created.name.clone(), created.buy_price),
                    );
                    item.product_id = Some(created.id);
                    item.product_name = created.name;
                }
            } else {
                item.product_name = clean_name;
                if item.unit_cost <= 0 {
                    if let Some(&prev_c) = prev_cost_by_key.get(&key).filter(|&&c| c > 0) {
                        item.unit_cost = prev_c;
                    } else if let Some(pid) = item.product_id.as_deref()
                        && let Ok(Some(bp)) = sqlx::query_scalar::<_, i64>(
                            "SELECT buy_price FROM products WHERE id = ?",
                        )
                        .bind(pid)
                        .fetch_optional(pool)
                        .await
                    {
                        item.unit_cost = bp.max(0);
                    }
                }
            }
            item.unit_code = unit.clone();

            let merge_key = (
                key,
                unit,
                item.unit_price.max(0),
                item.item_note.trim().to_string(),
            );
            if let Some(&pos) = line_key_idx.get(&merge_key) {
                normalized_items[pos].qty += item.qty;
            } else {
                line_key_idx.insert(merge_key, normalized_items.len());
                normalized_items.push(item);
            }
        }

        let mut subtotal = 0i64;
        let mut total_cogs = 0i64;
        let mut computed_items = Vec::with_capacity(normalized_items.len());
        for (idx, item) in normalized_items.into_iter().enumerate() {
            let (line_total, line_cogs, line_profit) =
                compute_line_amounts(item.qty, item.unit_price.max(0), item.unit_cost.max(0));
            subtotal += line_total;
            total_cogs += line_cogs;
            computed_items.push((idx as i32 + 1, item, line_total, line_cogs, line_profit));
        }

        let fin = compute_order_financials(
            subtotal,
            total_cogs,
            detail.order.tax_rate_bps,
            detail.order.dp_percent_bps,
            None,
        );
        let remaining = (fin.grand_total - detail.order.paid_amount).max(0);
        let payment_status = PaymentStatus::from_amounts(fin.grand_total, detail.order.paid_amount);
        let now = Utc::now().to_rfc3339();

        let mut tx = pool.begin().await?;
        sqlx::query("DELETE FROM order_items WHERE order_id = ?")
            .bind(order_id)
            .execute(&mut *tx)
            .await?;

        for (line_no, item, line_total, line_cogs, line_profit) in &computed_items {
            let pk = canonical_product_key(&item.product_name);
            let reused_id = prev_id_by_key
                .get_mut(&pk)
                .and_then(|ids| {
                    if ids.is_empty() {
                        None
                    } else {
                        Some(ids.remove(0))
                    }
                })
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            sqlx::query(
                "INSERT INTO order_items (
                    id, order_id, product_id, line_no, product_name_snapshot, unit_snapshot,
                    qty, unit_price_snapshot, unit_cost_snapshot,
                    line_total, line_cogs, line_profit, item_note
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(reused_id)
            .bind(order_id)
            .bind(item.product_id.as_deref())
            .bind(line_no)
            .bind(item.product_name.trim().to_uppercase())
            .bind(item.unit_code.trim())
            .bind(item.qty)
            .bind(item.unit_price.max(0))
            .bind(item.unit_cost.max(0))
            .bind(line_total)
            .bind(line_cogs)
            .bind(line_profit)
            .bind(item.item_note.trim())
            .execute(&mut *tx)
            .await?;
        }

        let next_status = if detail.order.status == OrderStatus::Paid && remaining > 0 {
            if detail.order.delivered_at.is_some() {
                OrderStatus::Delivered.as_str()
            } else if !detail.deliveries.is_empty() {
                OrderStatus::Delivering.as_str()
            } else {
                OrderStatus::PoReceived.as_str()
            }
        } else {
            detail.order.status.as_str()
        };

        if reset_approval_to_pending {
            sqlx::query(
                "UPDATE orders SET
                    status = ?,
                    subtotal_amount = ?, tax_amount = ?, grand_total = ?,
                    dp_amount = ?, remaining_amount = ?, payment_status = ?,
                    total_cogs = ?, total_profit = ?,
                    approval_status = 'PENDING_OWNER', approved_by = '', approved_at = NULL,
                    updated_at = ?
                 WHERE id = ?",
            )
            .bind(next_status)
            .bind(fin.subtotal_amount)
            .bind(fin.tax_amount)
            .bind(fin.grand_total)
            .bind(fin.dp_amount)
            .bind(remaining)
            .bind(payment_status.as_str())
            .bind(fin.total_cogs)
            .bind(fin.total_profit)
            .bind(&now)
            .bind(order_id)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "UPDATE orders SET
                    status = ?,
                    subtotal_amount = ?, tax_amount = ?, grand_total = ?,
                    dp_amount = ?, remaining_amount = ?, payment_status = ?,
                    total_cogs = ?, total_profit = ?, updated_at = ?
                 WHERE id = ?",
            )
            .bind(next_status)
            .bind(fin.subtotal_amount)
            .bind(fin.tax_amount)
            .bind(fin.grand_total)
            .bind(fin.dp_amount)
            .bind(remaining)
            .bind(payment_status.as_str())
            .bind(fin.total_cogs)
            .bind(fin.total_profit)
            .bind(&now)
            .bind(order_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "EDIT_ORDER_ITEMS",
            actor_id,
            actor_name,
            serde_json::json!({
                "items_count": computed_items.len(),
                "old_grand_total": detail.order.grand_total,
                "new_grand_total": fin.grand_total,
                "approval_reset": reset_approval_to_pending,
            }),
        )
        .await;

        Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    pub async fn mark_quotation_sent(
        pool: &SqlitePool,
        order_id: &str,
        sent_date: &str,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        let detail = Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")?;
        detail
            .order
            .status
            .validate_transition(OrderStatus::QuotationSent)?;

        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE orders SET status = 'QUOTATION_SENT', quotation_sent_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(sent_date.trim())
        .bind(&now)
        .bind(order_id)
        .execute(pool)
        .await?;

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "QUOTATION_SENT",
            actor_id,
            actor_name,
            serde_json::json!({ "sent_date": sent_date }),
        )
        .await;

        Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    pub async fn record_po_received(
        pool: &SqlitePool,
        order_id: &str,
        po_number: &str,
        po_received_at: &str,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        let detail = Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")?;
        detail
            .order
            .status
            .validate_transition(OrderStatus::PoReceived)?;

        let settings = SettingsRepo::get_company(pool).await?;
        let po_date = NaiveDate::parse_from_str(po_received_at.trim(), "%Y-%m-%d")
            .or_else(|_| NaiveDate::parse_from_str(detail.order.order_date.trim(), "%Y-%m-%d"))
            .unwrap_or_else(|_| Utc::now().date_naive());
        let mut tx = pool.begin().await?;

        let (final_po_no, is_auto_po) = if po_number.trim().is_empty() {
            (Self::next_unique_po_no(&mut tx, po_date).await?, true)
        } else {
            (po_number.trim().to_string(), false)
        };

        let invoice_no = match detail
            .order
            .invoice_no
            .clone()
            .filter(|s| !s.trim().is_empty())
        {
            Some(existing) => existing,
            None => {
                let preferred = if is_compact_doc_number(&detail.order.quotation_no) {
                    Some(swap_document_prefix(
                        &detail.order.quotation_no,
                        &settings.invoice_prefix,
                    ))
                } else {
                    None
                };
                Self::next_unique_invoice_no(
                    &mut tx,
                    &settings.invoice_prefix,
                    po_date,
                    preferred.as_deref(),
                )
                .await?
            }
        };

        let do_no = match detail.order.do_no.clone().filter(|s| !s.trim().is_empty()) {
            Some(existing) => existing,
            None => Self::next_unique_do_no(&mut tx, &settings.do_prefix, po_date, None).await?,
        };

        let sent_at = detail
            .order
            .quotation_sent_at
            .clone()
            .unwrap_or_else(|| po_received_at.trim().to_string());
        let now = Utc::now().to_rfc3339();

        sqlx::query(
            "UPDATE orders SET
                status = 'PO_RECEIVED',
                quotation_sent_at = ?,
                po_number = ?,
                po_received_at = ?,
                invoice_no = ?,
                invoice_date = ?,
                do_no = ?,
                updated_at = ?
             WHERE id = ?",
        )
        .bind(&sent_at)
        .bind(&final_po_no)
        .bind(po_received_at.trim())
        .bind(&invoice_no)
        .bind(po_received_at.trim())
        .bind(&do_no)
        .bind(&now)
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "PO_RECEIVED",
            actor_id,
            actor_name,
            serde_json::json!({
                "po_number": final_po_no,
                "auto_generated": is_auto_po,
                "po_received_at": po_received_at.trim(),
                "invoice_no": invoice_no,
                "do_no": do_no,
            }),
        )
        .await;

        Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    pub async fn update_po_number(
        pool: &SqlitePool,
        order_id: &str,
        new_po_number: &str,
        po_received_at: Option<&str>,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        let detail = Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")?;
        if !detail.order.status.has_po() {
            return Err(anyhow!(
                "Nomor PO hanya dapat diedit setelah order berstatus PO"
            ));
        }

        let old_po_no = detail.order.po_number.clone();
        let old_po_date = detail.order.po_received_at.clone().unwrap_or_default();
        let new_date_str = po_received_at
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(old_po_date.as_str())
            .to_string();
        let parsed_date = NaiveDate::parse_from_str(&new_date_str, "%Y-%m-%d")
            .or_else(|_| NaiveDate::parse_from_str(detail.order.order_date.trim(), "%Y-%m-%d"))
            .unwrap_or_else(|_| Utc::now().date_naive());

        let mut tx = pool.begin().await?;
        let (final_po_no, is_auto_po) = if new_po_number.trim().is_empty() {
            (Self::next_unique_po_no(&mut tx, parsed_date).await?, true)
        } else {
            (new_po_number.trim().to_string(), false)
        };
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE orders SET po_number = ?, po_received_at = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&final_po_no)
        .bind(if new_date_str.is_empty() {
            None
        } else {
            Some(new_date_str.as_str())
        })
        .bind(&now)
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "UPDATE_PO_NUMBER",
            actor_id,
            actor_name,
            serde_json::json!({
                "old_po_number": old_po_no,
                "new_po_number": final_po_no,
                "old_po_date": old_po_date,
                "new_po_date": new_date_str,
                "auto_generated": is_auto_po,
            }),
        )
        .await;

        Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    pub async fn list_po_history(
        pool: &SqlitePool,
        order_id: &str,
    ) -> anyhow::Result<Vec<(String, String, String, String, String)>> {
        let rows = sqlx::query(
            "SELECT action, actor_name, detail_json, created_at
             FROM audit_logs
             WHERE entity_type = 'ORDER' AND entity_id = ?
               AND action IN ('PO_RECEIVED', 'UPDATE_PO_NUMBER')
             ORDER BY created_at DESC",
        )
        .bind(order_id)
        .fetch_all(pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let action: String = r.get("action");
            let actor: String = r.get("actor_name");
            let payload_str: String = r.get("detail_json");
            let created_at: String = r.get("created_at");
            let payload: serde_json::Value =
                serde_json::from_str(&payload_str).unwrap_or(serde_json::Value::Null);
            let label = if action == "PO_RECEIVED" {
                let auto = payload
                    .get("auto_generated")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if auto {
                    "PO Awal (Otomatis)".to_string()
                } else {
                    "PO Awal".to_string()
                }
            } else {
                "Edit Nomor PO".to_string()
            };
            let old_po = payload
                .get("old_po_number")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let new_po = payload
                .get("new_po_number")
                .or_else(|| payload.get("po_number"))
                .and_then(|v| v.as_str())
                .unwrap_or("-")
                .to_string();
            out.push((created_at, label, old_po, new_po, actor));
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_delivery(
        pool: &SqlitePool,
        order_id: &str,
        do_no: Option<&str>,
        delivery_date: Option<&str>,
        delivered_at: Option<&str>,
        sender_name: &str,
        receiver_name: &str,
        delivery_notes: &str,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        let detail = Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")?;
        if !detail.order.status.has_po() {
            return Err(anyhow!("Pengiriman hanya bisa dicatat setelah PO diterima"));
        }

        let clean_deliv_date = delivery_date.map(str::trim).filter(|s| !s.is_empty());
        let clean_delivered_at = delivered_at.map(str::trim).filter(|s| !s.is_empty());
        let new_status = if detail.order.status == OrderStatus::Paid {
            OrderStatus::Paid
        } else if clean_delivered_at.is_some() {
            OrderStatus::Delivered
        } else {
            OrderStatus::Delivering
        };

        let explicit_do = do_no.map(str::trim).filter(|s| !s.is_empty());
        let existing_do = detail
            .order
            .do_no
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut tx = pool.begin().await?;
        let final_do_no = if let Some(custom) = explicit_do {
            custom.to_string()
        } else if let Some(existing) = existing_do {
            existing.to_string()
        } else {
            let settings = SettingsRepo::get_company(pool).await?;
            let d = clean_deliv_date
                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                .or_else(|| NaiveDate::parse_from_str(&detail.order.order_date, "%Y-%m-%d").ok())
                .unwrap_or_else(|| Utc::now().date_naive());
            Self::next_unique_do_no(&mut tx, &settings.do_prefix, d, None).await?
        };

        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE orders SET
                status = ?,
                do_no = ?,
                delivery_date = COALESCE(?, delivery_date),
                delivered_at = ?,
                sender_name = ?,
                receiver_name = ?,
                delivery_notes = ?,
                updated_at = ?
             WHERE id = ?",
        )
        .bind(new_status.as_str())
        .bind(&final_do_no)
        .bind(clean_deliv_date)
        .bind(clean_delivered_at)
        .bind(sender_name.trim())
        .bind(receiver_name.trim())
        .bind(delivery_notes.trim())
        .bind(&now)
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "UPDATE_DELIVERY",
            actor_id,
            actor_name,
            serde_json::json!({
                "do_no": final_do_no,
                "status": new_status.as_str(),
                "delivery_date": clean_deliv_date,
                "delivered_at": clean_delivered_at,
                "sender_name": sender_name.trim(),
                "receiver_name": receiver_name.trim(),
            }),
        )
        .await;

        Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    /// Deletes/clears the main (non-partial) delivery record on an order and reverts status to PO_RECEIVED (unless PAID).
    pub async fn delete_main_delivery(
        pool: &SqlitePool,
        order_id: &str,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        let detail = Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")?;
        if !detail.deliveries.is_empty() {
            return Err(anyhow!(
                "Order ini memiliki surat jalan parsial. Hapus masing-masing tahap surat jalan pada daftar Histori."
            ));
        }

        let new_status = if detail.order.status == OrderStatus::Paid {
            OrderStatus::Paid
        } else if detail.order.status.has_po() {
            OrderStatus::PoReceived
        } else {
            detail.order.status
        };

        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE orders SET
                status = ?,
                do_no = NULL,
                delivery_date = NULL,
                delivered_at = NULL,
                sender_name = '',
                receiver_name = '',
                delivery_notes = '',
                updated_at = ?
             WHERE id = ?",
        )
        .bind(new_status.as_str())
        .bind(&now)
        .bind(order_id)
        .execute(pool)
        .await?;

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "DELETE_MAIN_DELIVERY",
            actor_id,
            actor_name,
            serde_json::json!({
                "deleted_do_no": detail.order.do_no,
                "previous_status": detail.order.status.as_str(),
                "new_status": new_status.as_str(),
            }),
        )
        .await;

        Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    /// Superadmin-only override to edit quotation_no, do_no, and invoice_no directly with uniqueness checks.
    pub async fn superadmin_update_doc_numbers(
        pool: &SqlitePool,
        order_id: &str,
        quotation_no: &str,
        do_no: Option<&str>,
        invoice_no: Option<&str>,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        let detail = Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")?;

        let new_q = quotation_no.trim();
        if new_q.is_empty() {
            return Err(anyhow!("Nomor Penawaran tidak boleh kosong"));
        }
        let new_do = do_no.map(str::trim).filter(|s| !s.is_empty());
        let new_inv = invoice_no.map(str::trim).filter(|s| !s.is_empty());

        let mut tx = pool.begin().await?;

        let q_dup: Option<String> =
            sqlx::query_scalar("SELECT id FROM orders WHERE quotation_no = ? AND id != ? LIMIT 1")
                .bind(new_q)
                .bind(order_id)
                .fetch_optional(&mut *tx)
                .await?;
        if q_dup.is_some() {
            return Err(anyhow!(
                "Nomor Penawaran '{new_q}' sudah dipakai order lain"
            ));
        }

        if let Some(inv) = new_inv {
            let inv_dup: Option<String> = sqlx::query_scalar(
                "SELECT id FROM orders WHERE invoice_no = ? AND id != ? LIMIT 1",
            )
            .bind(inv)
            .bind(order_id)
            .fetch_optional(&mut *tx)
            .await?;
            if inv_dup.is_some() {
                return Err(anyhow!("Nomor Invoice '{inv}' sudah dipakai order lain"));
            }
        }

        // If the order has a single partial delivery batch and no comma in new_do, keep that batch's do_no synced
        if detail.deliveries.len() == 1
            && let Some(d_str) = new_do
            && !d_str.contains(',')
        {
            let batch_id = &detail.deliveries[0].delivery.id;
            let do_dup: Option<String> = sqlx::query_scalar(
                "SELECT id FROM delivery_orders WHERE do_no = ? AND id != ? LIMIT 1",
            )
            .bind(d_str)
            .bind(batch_id)
            .fetch_optional(&mut *tx)
            .await?;
            if do_dup.is_some() {
                return Err(anyhow!(
                    "Nomor Surat Jalan '{d_str}' sudah dipakai surat jalan lain"
                ));
            }
            sqlx::query("UPDATE delivery_orders SET do_no = ?, updated_at = ? WHERE id = ?")
                .bind(d_str)
                .bind(Utc::now().to_rfc3339())
                .bind(batch_id)
                .execute(&mut *tx)
                .await?;
        }

        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE orders SET
                quotation_no = ?,
                do_no = ?,
                invoice_no = ?,
                updated_at = ?
             WHERE id = ?",
        )
        .bind(new_q)
        .bind(new_do)
        .bind(new_inv)
        .bind(&now)
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "SUPERADMIN_EDIT_DOC_NUMBERS",
            actor_id,
            actor_name,
            serde_json::json!({
                "old_quotation_no": detail.order.quotation_no,
                "new_quotation_no": new_q,
                "old_do_no": detail.order.do_no,
                "new_do_no": new_do,
                "old_invoice_no": detail.order.invoice_no,
                "new_invoice_no": new_inv,
            }),
        )
        .await;

        Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    pub async fn record_payment(
        pool: &SqlitePool,
        input: RecordPaymentInput,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        if input.amount <= 0 {
            return Err(anyhow!("Nominal pembayaran harus lebih dari Rp0"));
        }

        let idem_key = input
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let now = Utc::now().to_rfc3339();
        let pay_id = Uuid::new_v4().to_string();

        let mut tx = pool.begin().await?;

        if let Some(ref key) = idem_key {
            let existing: Option<String> =
                sqlx::query_scalar("SELECT id FROM payments WHERE idempotency_key = ? LIMIT 1")
                    .bind(key)
                    .fetch_optional(&mut *tx)
                    .await?;
            if existing.is_some() {
                tx.commit().await?;
                return Self::get_detail(pool, &input.order_id)
                    .await?
                    .context("Order tidak ditemukan");
            }
        }

        let order_row = sqlx::query("SELECT grand_total, status FROM orders WHERE id = ?")
            .bind(&input.order_id)
            .fetch_optional(&mut *tx)
            .await?
            .context("Order tidak ditemukan")?;

        let grand_total: i64 = order_row.get("grand_total");
        let status_str: String = order_row.get("status");
        let current_status = OrderStatus::parse(&status_str)?;
        if current_status == OrderStatus::Cancelled {
            return Err(anyhow!(
                "Tidak bisa mencatat pembayaran untuk order yang dibatalkan"
            ));
        }

        sqlx::query(
            "INSERT INTO payments (
                id, order_id, payment_date, amount, payment_type, method,
                bank_account_id, reference_no, notes, recorded_by, created_at, idempotency_key
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&pay_id)
        .bind(&input.order_id)
        .bind(input.payment_date.trim())
        .bind(input.amount)
        .bind(input.payment_type.as_str())
        .bind(input.method.trim().to_uppercase())
        .bind(input.bank_account_id.as_deref().filter(|s| !s.is_empty()))
        .bind(input.reference_no.trim())
        .bind(input.notes.trim())
        .bind(actor_id)
        .bind(&now)
        .bind(idem_key.as_deref())
        .execute(&mut *tx)
        .await?;

        let total_paid: i64 =
            sqlx::query_scalar("SELECT COALESCE(SUM(amount), 0) FROM payments WHERE order_id = ?")
                .bind(&input.order_id)
                .fetch_one(&mut *tx)
                .await?;

        let remaining = (grand_total - total_paid).max(0);
        let payment_status = PaymentStatus::from_amounts(grand_total, total_paid);
        let new_order_status = if payment_status == PaymentStatus::Paid && current_status.has_po() {
            OrderStatus::Paid
        } else {
            current_status
        };

        sqlx::query(
            "UPDATE orders SET
                paid_amount = ?, remaining_amount = ?, payment_status = ?, status = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(total_paid)
        .bind(remaining)
        .bind(payment_status.as_str())
        .bind(new_order_status.as_str())
        .bind(&now)
        .bind(&input.order_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "PAYMENT",
            &input.order_id,
            "RECORD_PAYMENT",
            actor_id,
            actor_name,
            serde_json::json!({
                "payment_id": pay_id,
                "amount": input.amount,
                "payment_type": input.payment_type.as_str(),
                "method": input.method.trim().to_uppercase(),
                "total_paid": total_paid,
                "remaining": remaining,
            }),
        )
        .await;

        Self::get_detail(pool, &input.order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    async fn recalculate_order_payment_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        order_id: &str,
        now: &str,
    ) -> anyhow::Result<(i64, i64)> {
        let order_row = sqlx::query("SELECT grand_total, status FROM orders WHERE id = ?")
            .bind(order_id)
            .fetch_optional(&mut **tx)
            .await?
            .context("Order tidak ditemukan")?;

        let grand_total: i64 = order_row.get("grand_total");
        let status_str: String = order_row.get("status");
        let current_status = OrderStatus::parse(&status_str)?;

        let total_paid: i64 =
            sqlx::query_scalar("SELECT COALESCE(SUM(amount), 0) FROM payments WHERE order_id = ?")
                .bind(order_id)
                .fetch_one(&mut **tx)
                .await?;

        let remaining = (grand_total - total_paid).max(0);
        let payment_status = PaymentStatus::from_amounts(grand_total, total_paid);

        let new_order_status = if current_status == OrderStatus::Cancelled {
            OrderStatus::Cancelled
        } else if payment_status == PaymentStatus::Paid && current_status.has_po() {
            OrderStatus::Paid
        } else if current_status == OrderStatus::Paid {
            // Payment was reduced or deleted so order is no longer fully paid; restore accurate delivery/PO status
            let tot_q: f64 = sqlx::query_scalar(
                "SELECT COALESCE(SUM(CAST(qty AS REAL)), 0.0) FROM order_items WHERE order_id = ?",
            )
            .bind(order_id)
            .fetch_one(&mut **tx)
            .await
            .unwrap_or(0.0);
            let del_q: f64 = sqlx::query_scalar(
                "SELECT COALESCE(SUM(CAST(doi.qty_delivered AS REAL)), 0.0)
                 FROM delivery_order_items doi
                 JOIN delivery_orders d ON d.id = doi.delivery_order_id
                 WHERE d.order_id = ?",
            )
            .bind(order_id)
            .fetch_one(&mut **tx)
            .await
            .unwrap_or(0.0);
            let do_cnt: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM delivery_orders WHERE order_id = ?")
                    .bind(order_id)
                    .fetch_one(&mut **tx)
                    .await
                    .unwrap_or(0);
            if tot_q > 0.0001 && del_q + 0.0001 >= tot_q {
                OrderStatus::Delivered
            } else if del_q > 0.0001 || do_cnt > 0 {
                OrderStatus::Delivering
            } else {
                OrderStatus::PoReceived
            }
        } else {
            current_status
        };

        sqlx::query(
            "UPDATE orders SET
                paid_amount = ?, remaining_amount = ?, payment_status = ?, status = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(total_paid)
        .bind(remaining)
        .bind(payment_status.as_str())
        .bind(new_order_status.as_str())
        .bind(now)
        .bind(order_id)
        .execute(&mut **tx)
        .await?;

        Ok((total_paid, remaining))
    }

    pub async fn update_payment(
        pool: &SqlitePool,
        order_id: &str,
        payment_id: &str,
        input: RecordPaymentInput,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        if input.amount <= 0 {
            return Err(anyhow!("Nominal pembayaran harus lebih dari Rp0"));
        }
        let date = NaiveDate::parse_from_str(input.payment_date.trim(), "%Y-%m-%d")
            .context("Format tanggal bayar harus YYYY-MM-DD")?;
        let now = Utc::now().to_rfc3339();
        let mut tx = pool.begin().await?;

        let order_status: String = sqlx::query_scalar("SELECT status FROM orders WHERE id = ?")
            .bind(order_id)
            .fetch_optional(&mut *tx)
            .await?
            .context("Order tidak ditemukan")?;
        if order_status == "CANCELLED" {
            return Err(anyhow!(
                "Tidak bisa mengubah pembayaran pada order yang dibatalkan"
            ));
        }

        let old_row = sqlx::query(
            "SELECT payment_date, amount, payment_type, method, reference_no
             FROM payments WHERE id = ? AND order_id = ?",
        )
        .bind(payment_id)
        .bind(order_id)
        .fetch_optional(&mut *tx)
        .await?
        .context("Data pembayaran tidak ditemukan")?;
        let old_amount: i64 = old_row.get("amount");
        let old_date: String = old_row.get("payment_date");

        sqlx::query(
            "UPDATE payments SET
                payment_date = ?, amount = ?, payment_type = ?, method = ?,
                bank_account_id = ?, reference_no = ?, notes = ?
             WHERE id = ? AND order_id = ?",
        )
        .bind(date.format("%Y-%m-%d").to_string())
        .bind(input.amount)
        .bind(input.payment_type.as_str())
        .bind(input.method.trim().to_uppercase())
        .bind(input.bank_account_id.as_deref().filter(|s| !s.is_empty()))
        .bind(input.reference_no.trim())
        .bind(input.notes.trim())
        .bind(payment_id)
        .bind(order_id)
        .execute(&mut *tx)
        .await?;

        let (total_paid, remaining) =
            Self::recalculate_order_payment_tx(&mut tx, order_id, &now).await?;
        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "PAYMENT",
            order_id,
            "UPDATE_PAYMENT",
            actor_id,
            actor_name,
            serde_json::json!({
                "payment_id": payment_id,
                "old_amount": old_amount,
                "new_amount": input.amount,
                "old_date": old_date,
                "new_date": date.format("%Y-%m-%d").to_string(),
                "total_paid": total_paid,
                "remaining": remaining,
            }),
        )
        .await;

        Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    pub async fn delete_payment(
        pool: &SqlitePool,
        order_id: &str,
        payment_id: &str,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        let now = Utc::now().to_rfc3339();
        let mut tx = pool.begin().await?;

        let order_status: String = sqlx::query_scalar("SELECT status FROM orders WHERE id = ?")
            .bind(order_id)
            .fetch_optional(&mut *tx)
            .await?
            .context("Order tidak ditemukan")?;
        if order_status == "CANCELLED" {
            return Err(anyhow!(
                "Tidak bisa menghapus pembayaran pada order yang dibatalkan"
            ));
        }

        let old_row = sqlx::query(
            "SELECT payment_date, amount, payment_type, method, reference_no
             FROM payments WHERE id = ? AND order_id = ?",
        )
        .bind(payment_id)
        .bind(order_id)
        .fetch_optional(&mut *tx)
        .await?
        .context("Data pembayaran tidak ditemukan")?;
        let old_amount: i64 = old_row.get("amount");
        let old_date: String = old_row.get("payment_date");

        sqlx::query("DELETE FROM payments WHERE id = ? AND order_id = ?")
            .bind(payment_id)
            .bind(order_id)
            .execute(&mut *tx)
            .await?;

        let (total_paid, remaining) =
            Self::recalculate_order_payment_tx(&mut tx, order_id, &now).await?;
        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "PAYMENT",
            order_id,
            "DELETE_PAYMENT",
            actor_id,
            actor_name,
            serde_json::json!({
                "payment_id": payment_id,
                "deleted_amount": old_amount,
                "deleted_date": old_date,
                "total_paid": total_paid,
                "remaining": remaining,
            }),
        )
        .await;

        Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    pub async fn cancel_order(
        pool: &SqlitePool,
        order_id: &str,
        reason: &str,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<OrderDetail> {
        let mut tx = pool.begin().await?;
        let row = sqlx::query("SELECT status, paid_amount, notes FROM orders WHERE id = ?")
            .bind(order_id)
            .fetch_optional(&mut *tx)
            .await?
            .context("Order tidak ditemukan")?;

        let status_str: String = row.get("status");
        let paid_amount: i64 = row.get("paid_amount");
        let existing_notes: String = row.get("notes");

        let current_status = OrderStatus::parse(&status_str)?;
        current_status.validate_transition(OrderStatus::Cancelled)?;

        if paid_amount > 0 {
            return Err(anyhow!(
                "Order sudah memiliki pembayaran tercatat (Rp {paid_amount}). Lakukan refund/reversal terlebih dahulu sebelum membatalkan."
            ));
        }

        let now = Utc::now().to_rfc3339();
        let note = if reason.trim().is_empty() {
            existing_notes
        } else if existing_notes.is_empty() {
            format!("BATAL: {}", reason.trim())
        } else {
            format!("{existing_notes} | BATAL: {}", reason.trim())
        };

        sqlx::query(
            "UPDATE orders SET status = 'CANCELLED', notes = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&note)
        .bind(&now)
        .bind(order_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "CANCEL_ORDER",
            actor_id,
            actor_name,
            serde_json::json!({ "reason": reason.trim() }),
        )
        .await;

        Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")
    }

    /// Permanently deletes a wrong quotation that has NOT received a PO and has no payments/deliveries.
    pub async fn delete_quotation(
        pool: &SqlitePool,
        order_id: &str,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<String> {
        let detail = Self::get_detail(pool, order_id)
            .await?
            .context("Penawaran tidak ditemukan")?;
        if detail.order.status.has_po() {
            return Err(anyhow!(
                "Order yang sudah menerima PO / terbit Invoice tidak dapat dihapus. Gunakan menu Batalkan Order."
            ));
        }
        if detail.order.paid_amount > 0 || !detail.payments.is_empty() {
            return Err(anyhow!(
                "Order yang sudah memiliki pembayaran tidak dapat dihapus."
            ));
        }
        if !detail.deliveries.is_empty() {
            return Err(anyhow!(
                "Order yang sudah memiliki Surat Jalan tidak dapat dihapus."
            ));
        }

        let qno = detail.order.quotation_no.clone();
        let cname = detail.order.customer_name.clone();
        let mut tx = pool.begin().await?;
        sqlx::query("DELETE FROM order_items WHERE order_id = ?")
            .bind(order_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM orders WHERE id = ?")
            .bind(order_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "DELETE_QUOTATION",
            actor_id,
            actor_name,
            serde_json::json!({
                "quotation_no": qno,
                "customer": cname,
            }),
        )
        .await;

        Ok(qno)
    }

    pub async fn list_orders(
        pool: &SqlitePool,
        filter: &OrderFilter,
    ) -> anyhow::Result<Vec<Order>> {
        let mut qb = sqlx::QueryBuilder::new(
            "SELECT o.id, o.customer_id, c.code AS customer_code, c.name AS customer_name,
                    c.city AS customer_city, c.address AS customer_address,
                    o.order_date, o.quotation_no, o.quotation_sent_at,
                    o.approval_status, o.approved_by, o.approved_at, o.approval_notes, o.public_token,
                    o.po_number, o.po_received_at,
                    o.invoice_no, o.invoice_date, o.do_no, o.delivery_date, o.delivered_at,
                    o.sender_name, o.receiver_name, o.delivery_notes, o.status, o.payment_status,
                    o.subtotal_amount, o.tax_rate_bps, o.tax_amount, o.grand_total,
                    o.dp_percent_bps, o.dp_amount, o.paid_amount, o.remaining_amount,
                    o.total_cogs, o.total_profit, o.notes, o.created_at, o.updated_at,
                    COALESCE(c.payment_terms_days, (SELECT payment_terms_days FROM company_settings WHERE id = 1), 14) AS payment_terms_days,
                    (SELECT COUNT(*) FROM order_items oi WHERE oi.order_id = o.id) AS item_count
             FROM orders o
             JOIN customers c ON c.id = o.customer_id
             WHERE 1 = 1",
        );

        if let Some(status) = filter.status.as_deref().filter(|s| !s.is_empty()) {
            qb.push(" AND o.status = ").push_bind(status);
        }
        if let Some(ps) = filter.payment_status.as_deref().filter(|s| !s.is_empty()) {
            qb.push(" AND o.payment_status = ").push_bind(ps);
        }
        if let Some(cid) = filter.customer_id.as_deref().filter(|s| !s.is_empty()) {
            qb.push(" AND o.customer_id = ").push_bind(cid);
        }
        if filter.po_only {
            qb.push(" AND o.status IN ('PO_RECEIVED', 'DELIVERING', 'DELIVERED', 'PAID')");
        }
        if let Some(st) = filter.stage.as_deref() {
            match st {
                "quotation" => {
                    qb.push(
                        " AND o.status NOT IN ('PO_RECEIVED', 'DELIVERING', 'DELIVERED', 'PAID')",
                    );
                }
                "po" => {
                    qb.push(
                        " AND (o.approval_status = 'APPROVED' OR o.status IN ('PO_RECEIVED', 'DELIVERING', 'DELIVERED', 'PAID'))",
                    );
                }
                _ => {}
            }
        }
        if let Some(df) = filter.date_from.as_deref().filter(|s| !s.is_empty()) {
            if filter.po_only {
                qb.push(" AND COALESCE(o.invoice_date, o.order_date) >= ")
                    .push_bind(df);
            } else {
                qb.push(" AND o.order_date >= ").push_bind(df);
            }
        }
        if let Some(dt) = filter.date_to.as_deref().filter(|s| !s.is_empty()) {
            if filter.po_only {
                qb.push(" AND COALESCE(o.invoice_date, o.order_date) <= ")
                    .push_bind(dt);
            } else {
                qb.push(" AND o.order_date <= ").push_bind(dt);
            }
        }
        if let Some(q) = filter.search.as_deref().filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.trim());
            qb.push(" AND (o.quotation_no LIKE ")
                .push_bind(pat.clone())
                .push(" OR COALESCE(o.invoice_no,'') LIKE ")
                .push_bind(pat.clone())
                .push(" OR COALESCE(o.do_no,'') LIKE ")
                .push_bind(pat.clone())
                .push(" OR o.po_number LIKE ")
                .push_bind(pat.clone())
                .push(" OR c.name LIKE ")
                .push_bind(pat)
                .push(")");
        }

        qb.push(" ORDER BY o.order_date DESC, o.quotation_no DESC");
        if let Some(lim) = filter.limit {
            qb.push(" LIMIT ").push_bind(lim);
            if let Some(off) = filter.offset.filter(|&o| o > 0) {
                qb.push(" OFFSET ").push_bind(off);
            }
        }

        let rows = qb.build().fetch_all(pool).await?;
        Ok(rows.into_iter().map(row_to_order).collect())
    }

    pub async fn count_orders(pool: &SqlitePool, filter: &OrderFilter) -> anyhow::Result<i64> {
        let mut qb = sqlx::QueryBuilder::new(
            "SELECT COUNT(*)
             FROM orders o
             JOIN customers c ON c.id = o.customer_id
             WHERE 1 = 1",
        );

        if let Some(status) = filter.status.as_deref().filter(|s| !s.is_empty()) {
            qb.push(" AND o.status = ").push_bind(status);
        }
        if let Some(ps) = filter.payment_status.as_deref().filter(|s| !s.is_empty()) {
            qb.push(" AND o.payment_status = ").push_bind(ps);
        }
        if let Some(cid) = filter.customer_id.as_deref().filter(|s| !s.is_empty()) {
            qb.push(" AND o.customer_id = ").push_bind(cid);
        }
        if filter.po_only {
            qb.push(" AND o.status IN ('PO_RECEIVED', 'DELIVERING', 'DELIVERED', 'PAID')");
        }
        if let Some(st) = filter.stage.as_deref() {
            match st {
                "quotation" => {
                    qb.push(
                        " AND o.status NOT IN ('PO_RECEIVED', 'DELIVERING', 'DELIVERED', 'PAID')",
                    );
                }
                "po" => {
                    qb.push(
                        " AND (o.approval_status = 'APPROVED' OR o.status IN ('PO_RECEIVED', 'DELIVERING', 'DELIVERED', 'PAID'))",
                    );
                }
                _ => {}
            }
        }
        if let Some(df) = filter.date_from.as_deref().filter(|s| !s.is_empty()) {
            if filter.po_only {
                qb.push(" AND COALESCE(o.invoice_date, o.order_date) >= ")
                    .push_bind(df);
            } else {
                qb.push(" AND o.order_date >= ").push_bind(df);
            }
        }
        if let Some(dt) = filter.date_to.as_deref().filter(|s| !s.is_empty()) {
            if filter.po_only {
                qb.push(" AND COALESCE(o.invoice_date, o.order_date) <= ")
                    .push_bind(dt);
            } else {
                qb.push(" AND o.order_date <= ").push_bind(dt);
            }
        }
        if let Some(q) = filter.search.as_deref().filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.trim());
            qb.push(" AND (o.quotation_no LIKE ")
                .push_bind(pat.clone())
                .push(" OR COALESCE(o.invoice_no,'') LIKE ")
                .push_bind(pat.clone())
                .push(" OR COALESCE(o.do_no,'') LIKE ")
                .push_bind(pat.clone())
                .push(" OR o.po_number LIKE ")
                .push_bind(pat.clone())
                .push(" OR c.name LIKE ")
                .push_bind(pat)
                .push(")");
        }

        let count: i64 = qb.build_query_scalar().fetch_one(pool).await?;
        Ok(count)
    }

    pub async fn get_detail(
        pool: &SqlitePool,
        order_id: &str,
    ) -> anyhow::Result<Option<OrderDetail>> {
        let row = sqlx::query(
            "SELECT o.id, o.customer_id, c.code AS customer_code, c.name AS customer_name,
                    c.city AS customer_city, c.address AS customer_address,
                    o.order_date, o.quotation_no, o.quotation_sent_at,
                    o.approval_status, o.approved_by, o.approved_at, o.approval_notes, o.public_token,
                    o.po_number, o.po_received_at,
                    o.invoice_no, o.invoice_date, o.do_no, o.delivery_date, o.delivered_at,
                    o.sender_name, o.receiver_name, o.delivery_notes, o.status, o.payment_status,
                    o.subtotal_amount, o.tax_rate_bps, o.tax_amount, o.grand_total,
                    o.dp_percent_bps, o.dp_amount, o.paid_amount, o.remaining_amount,
                    o.total_cogs, o.total_profit, o.notes, o.created_at, o.updated_at,
                    COALESCE(c.payment_terms_days, (SELECT payment_terms_days FROM company_settings WHERE id = 1), 14) AS payment_terms_days,
                    (SELECT COUNT(*) FROM order_items oi WHERE oi.order_id = o.id) AS item_count
             FROM orders o
             JOIN customers c ON c.id = o.customer_id
             WHERE o.id = ?",
        )
        .bind(order_id)
        .fetch_optional(pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let order = row_to_order(row);

        let item_rows = sqlx::query(
            "SELECT id, order_id, product_id, line_no, product_name_snapshot, unit_snapshot,
                    qty, unit_price_snapshot, unit_cost_snapshot,
                    line_total, line_cogs, line_profit, item_note
             FROM order_items WHERE order_id = ? ORDER BY line_no ASC",
        )
        .bind(order_id)
        .fetch_all(pool)
        .await?;

        // Load partial deliveries (Surat Jalan Parsial)
        let deliv_rows = sqlx::query(
            "SELECT id, order_id, batch_no, do_no, delivery_date, delivered_at,
                    sender_name, receiver_name, notes, created_by, created_at
             FROM delivery_orders
             WHERE order_id = ?
             ORDER BY batch_no ASC, created_at ASC",
        )
        .bind(order_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let mut delivered_by_item: HashMap<String, f64> = HashMap::new();
        let mut deliveries = Vec::with_capacity(deliv_rows.len());
        for dr in deliv_rows {
            let did: String = dr.get("id");
            let di_rows = sqlx::query(
                "SELECT id, delivery_order_id, order_item_id, product_name_snapshot,
                        unit_snapshot, qty_delivered, item_note
                 FROM delivery_order_items
                 WHERE delivery_order_id = ?
                 ORDER BY rowid ASC",
            )
            .bind(&did)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            let mut d_items = Vec::with_capacity(di_rows.len());
            for dir in di_rows {
                let oi_id: String = dir.get("order_item_id");
                let qd: f64 = dir.get("qty_delivered");
                *delivered_by_item.entry(oi_id.clone()).or_insert(0.0) += qd;
                d_items.push(selvy_domain::DeliveryOrderItem {
                    id: dir.get("id"),
                    delivery_order_id: dir.get("delivery_order_id"),
                    order_item_id: oi_id,
                    product_name_snapshot: dir.get("product_name_snapshot"),
                    unit_snapshot: dir.get("unit_snapshot"),
                    qty_delivered: qd,
                    item_note: dir.get("item_note"),
                });
            }
            deliveries.push(selvy_domain::DeliveryOrderDetail {
                delivery: selvy_domain::DeliveryOrder {
                    id: did,
                    order_id: dr.get("order_id"),
                    batch_no: dr.get("batch_no"),
                    do_no: dr.get("do_no"),
                    delivery_date: dr.get("delivery_date"),
                    delivered_at: dr.get("delivered_at"),
                    sender_name: dr.try_get("sender_name").unwrap_or_default(),
                    receiver_name: dr.get("receiver_name"),
                    notes: dr.get("notes"),
                    created_by: dr.get("created_by"),
                    created_at: dr.get("created_at"),
                },
                items: d_items,
            });
        }

        let items = item_rows
            .into_iter()
            .map(|r| {
                let id: String = r.get("id");
                let qd = delivered_by_item.get(&id).copied().unwrap_or(0.0);
                OrderItem {
                    id,
                    order_id: r.get("order_id"),
                    product_id: r.get("product_id"),
                    line_no: r.get("line_no"),
                    product_name_snapshot: r.get("product_name_snapshot"),
                    unit_snapshot: r.get("unit_snapshot"),
                    qty: r.get("qty"),
                    qty_delivered: qd,
                    unit_price_snapshot: r.get("unit_price_snapshot"),
                    unit_cost_snapshot: r.get("unit_cost_snapshot"),
                    line_total: r.get("line_total"),
                    line_cogs: r.get("line_cogs"),
                    line_profit: r.get("line_profit"),
                    item_note: r.get("item_note"),
                }
            })
            .collect();

        let pay_rows = sqlx::query(
            "SELECT id, order_id, payment_date, amount, payment_type, method,
                    bank_account_id, reference_no, notes, created_at
             FROM payments WHERE order_id = ? ORDER BY payment_date ASC, created_at ASC",
        )
        .bind(order_id)
        .fetch_all(pool)
        .await?;

        let payments = pay_rows
            .into_iter()
            .map(|r| {
                let pt_str: String = r.get("payment_type");
                Payment {
                    id: r.get("id"),
                    order_id: r.get("order_id"),
                    payment_date: r.get("payment_date"),
                    amount: r.get("amount"),
                    payment_type: PaymentType::parse(&pt_str).unwrap_or(PaymentType::Full),
                    method: r.get("method"),
                    bank_account_id: r.get("bank_account_id"),
                    reference_no: r.get("reference_no"),
                    notes: r.get("notes"),
                    created_at: r.get("created_at"),
                }
            })
            .collect();

        Ok(Some(OrderDetail {
            order,
            items,
            payments,
            deliveries,
        }))
    }

    pub async fn create_partial_delivery(
        pool: &SqlitePool,
        order_id: &str,
        input: selvy_domain::CreatePartialDeliveryInput,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<selvy_domain::DeliveryOrderDetail> {
        let detail = Self::get_detail(pool, order_id)
            .await?
            .context("Order tidak ditemukan")?;
        if !detail.order.status.has_po() || detail.order.status == OrderStatus::Cancelled {
            return Err(anyhow!(
                "Surat Jalan Parsial hanya dapat dibuat setelah PO diterima"
            ));
        }

        let item_map: HashMap<String, &OrderItem> =
            detail.items.iter().map(|i| (i.id.clone(), i)).collect();
        let mut to_ship = Vec::new();
        for req in input.items {
            if req.qty_delivered <= 0.0 {
                continue;
            }
            let Some(oi) = item_map.get(&req.order_item_id) else {
                return Err(anyhow!("Item order tidak ditemukan"));
            };
            let rem = oi.qty_remaining();
            if req.qty_delivered > rem + 0.0001 {
                return Err(anyhow!(
                    "Qty kirim untuk '{}' ({}) melebihi sisa yang belum dikirim ({})",
                    oi.product_name_snapshot,
                    req.qty_delivered,
                    rem
                ));
            }
            to_ship.push(((*oi).clone(), req.qty_delivered, req.item_note));
        }
        if to_ship.is_empty() {
            return Err(anyhow!(
                "Isi minimal 1 barang dengan Qty kirim lebih dari 0"
            ));
        }

        let settings = SettingsRepo::get_company(pool).await?;
        let deliv_date = NaiveDate::parse_from_str(input.delivery_date.trim(), "%Y-%m-%d")
            .or_else(|_| NaiveDate::parse_from_str(detail.order.order_date.trim(), "%Y-%m-%d"))
            .unwrap_or_else(|_| Utc::now().date_naive());
        let deliv_id = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let delivered_at = input
            .delivered_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut tx = pool.begin().await?;
        let next_batch: i32 = sqlx::query_scalar::<_, i64>(
            "SELECT COALESCE(MAX(batch_no), 0) + 1 FROM delivery_orders WHERE order_id = ?",
        )
        .bind(order_id)
        .fetch_one(&mut *tx)
        .await? as i32;

        // Every Surat Jalan (including partial batches) receives its own official compact SJ number.
        // Batch #1 reuses the order's initial compact SJ number if reserved and unused by any batch;
        // Batch #2, #3, ... derive sequentially from the order's base SJ number ({BASE}-2, {BASE}-3, ...)
        // so Tahap 1, Tahap 2, Tahap 3 of the same order are always strictly sequential.
        let batch_do_no = if next_batch == 1 {
            let existing_first = detail
                .order
                .do_no
                .as_deref()
                .map(str::trim)
                .filter(|s| is_compact_doc_number(s));
            if let Some(first_do) = existing_first {
                let already_used: Option<i64> =
                    sqlx::query_scalar("SELECT 1 FROM delivery_orders WHERE do_no = ? LIMIT 1")
                        .bind(first_do)
                        .fetch_optional(&mut *tx)
                        .await?;
                if already_used.is_none() {
                    first_do.to_string()
                } else {
                    Self::next_unique_do_no(&mut tx, &settings.do_prefix, deliv_date, None).await?
                }
            } else {
                Self::next_unique_do_no(&mut tx, &settings.do_prefix, deliv_date, None).await?
            }
        } else {
            Self::next_unique_do_no(&mut tx, &settings.do_prefix, deliv_date, None).await?
        };

        sqlx::query(
            "INSERT INTO delivery_orders (
                id, order_id, batch_no, do_no, delivery_date, delivered_at,
                sender_name, receiver_name, notes, created_by, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&deliv_id)
        .bind(order_id)
        .bind(next_batch)
        .bind(&batch_do_no)
        .bind(input.delivery_date.trim())
        .bind(&delivered_at)
        .bind(input.sender_name.trim())
        .bind(input.receiver_name.trim())
        .bind(input.notes.trim())
        .bind(actor_name)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        let mut created_items = Vec::with_capacity(to_ship.len());
        let mut shipped_now: HashMap<String, f64> = HashMap::new();
        for (oi, qty_deliv, note) in to_ship {
            let di_id = Uuid::new_v4().to_string();
            let note_trim = note.trim().to_string();
            sqlx::query(
                "INSERT INTO delivery_order_items (
                    id, delivery_order_id, order_item_id, product_name_snapshot,
                    unit_snapshot, qty_delivered, item_note
                ) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&di_id)
            .bind(&deliv_id)
            .bind(&oi.id)
            .bind(&oi.product_name_snapshot)
            .bind(&oi.unit_snapshot)
            .bind(qty_deliv)
            .bind(&note_trim)
            .execute(&mut *tx)
            .await?;

            *shipped_now.entry(oi.id.clone()).or_insert(0.0) += qty_deliv;
            created_items.push(selvy_domain::DeliveryOrderItem {
                id: di_id,
                delivery_order_id: deliv_id.clone(),
                order_item_id: oi.id,
                product_name_snapshot: oi.product_name_snapshot,
                unit_snapshot: oi.unit_snapshot,
                qty_delivered: qty_deliv,
                item_note: note_trim,
            });
        }

        // Determine if all order items are now fully delivered
        let all_shipped = detail.items.iter().all(|oi| {
            let add = shipped_now.get(&oi.id).copied().unwrap_or(0.0);
            oi.qty_delivered + add + 0.0001 >= oi.qty
        });

        let next_status = if detail.order.status == OrderStatus::Paid {
            OrderStatus::Paid
        } else if all_shipped && delivered_at.is_some() {
            OrderStatus::Delivered
        } else {
            OrderStatus::Delivering
        };

        // Sync orders.do_no so it records all Surat Jalan numbers (e.g. "DO-2612-001, DO-2612-002")
        let all_do_nos: Vec<String> = sqlx::query_scalar(
            "SELECT do_no FROM delivery_orders WHERE order_id = ? ORDER BY batch_no ASC",
        )
        .bind(order_id)
        .fetch_all(&mut *tx)
        .await?;
        let combined_do_no = all_do_nos.join(", ");

        sqlx::query(
            "UPDATE orders SET
                status = ?,
                do_no = ?,
                delivery_date = COALESCE(NULLIF(?, ''), delivery_date),
                delivered_at = CASE WHEN ? THEN COALESCE(?, delivered_at) ELSE delivered_at END,
                sender_name = CASE WHEN ? != '' THEN ? ELSE sender_name END,
                receiver_name = CASE WHEN ? != '' THEN ? ELSE receiver_name END,
                updated_at = ?
             WHERE id = ?",
        )
        .bind(next_status.as_str())
        .bind(&combined_do_no)
        .bind(input.delivery_date.trim())
        .bind(all_shipped && delivered_at.is_some())
        .bind(&delivered_at)
        .bind(input.sender_name.trim())
        .bind(input.sender_name.trim())
        .bind(input.receiver_name.trim())
        .bind(input.receiver_name.trim())
        .bind(&now)
        .bind(order_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        // Record immutable stock-out ledger entries for every shipped item linked to a product
        let oi_prod_map: HashMap<String, (Option<String>, i64)> = detail
            .items
            .iter()
            .map(|oi| {
                (
                    oi.id.clone(),
                    (oi.product_id.clone(), oi.unit_cost_snapshot),
                )
            })
            .collect();
        for di in &created_items {
            if let Some((Some(pid), cost)) = oi_prod_map.get(&di.order_item_id) {
                let _ = crate::repo_stock::StockRepo::record_movement(
                    pool,
                    crate::repo_stock::StockMovementInput {
                        entry_date: input.delivery_date.trim().to_string(),
                        product_id: pid.clone(),
                        voucher_type: "DELIVERY_OUT".to_string(),
                        voucher_id: order_id.to_string(),
                        voucher_no: batch_do_no.clone(),
                        qty_delta: -di.qty_delivered,
                        unit_cost_override: Some(*cost),
                        reason: format!("Pengiriman ke {}", detail.order.customer_name),
                        notes: di.item_note.clone(),
                        actor_name: actor_name.to_string(),
                    },
                )
                .await;
            }
        }

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "PARTIAL_DELIVERY_CREATED",
            actor_id,
            actor_name,
            serde_json::json!({
                "delivery_id": deliv_id,
                "do_no": batch_do_no,
                "batch_no": next_batch,
                "sender_name": input.sender_name.trim(),
                "items_count": created_items.len(),
                "all_shipped": all_shipped,
            }),
        )
        .await;

        Ok(selvy_domain::DeliveryOrderDetail {
            delivery: selvy_domain::DeliveryOrder {
                id: deliv_id,
                order_id: order_id.to_string(),
                batch_no: next_batch,
                do_no: batch_do_no,
                delivery_date: input.delivery_date.trim().to_string(),
                delivered_at,
                sender_name: input.sender_name.trim().to_string(),
                receiver_name: input.receiver_name.trim().to_string(),
                notes: input.notes.trim().to_string(),
                created_by: actor_name.to_string(),
                created_at: now,
            },
            items: created_items,
        })
    }

    pub async fn confirm_partial_delivery(
        pool: &SqlitePool,
        order_id: &str,
        delivery_id: &str,
        delivered_at: &str,
        receiver_name: &str,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339();
        let d_at = delivered_at.trim();
        let recv = receiver_name.trim();
        sqlx::query(
            "UPDATE delivery_orders
             SET delivered_at = ?, receiver_name = CASE WHEN ? != '' THEN ? ELSE receiver_name END
             WHERE id = ? AND order_id = ?",
        )
        .bind(d_at)
        .bind(recv)
        .bind(recv)
        .bind(delivery_id)
        .bind(order_id)
        .execute(pool)
        .await?;

        if let Some(detail) = Self::get_detail(pool, order_id).await? {
            let all_shipped = !detail.has_remaining_delivery();
            let all_confirmed = !detail.deliveries.is_empty()
                && detail.deliveries.iter().all(|d| {
                    d.delivery
                        .delivered_at
                        .as_deref()
                        .is_some_and(|s| !s.is_empty())
                });
            if all_shipped && all_confirmed && detail.order.status != OrderStatus::Paid {
                sqlx::query(
                    "UPDATE orders SET status = 'DELIVERED', delivered_at = ?, receiver_name = CASE WHEN ? != '' THEN ? ELSE receiver_name END, updated_at = ? WHERE id = ?",
                )
                .bind(d_at)
                .bind(recv)
                .bind(recv)
                .bind(&now)
                .bind(order_id)
                .execute(pool)
                .await?;
            }
        }

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "PARTIAL_DELIVERY_CONFIRMED",
            actor_id,
            actor_name,
            serde_json::json!({
                "delivery_id": delivery_id,
                "delivered_at": d_at,
                "receiver_name": recv,
            }),
        )
        .await;
        Ok(())
    }

    async fn sync_order_delivery_summary(pool: &SqlitePool, order_id: &str) -> anyhow::Result<()> {
        let Some(detail) = Self::get_detail(pool, order_id).await? else {
            return Ok(());
        };
        let now = Utc::now().to_rfc3339();

        // Re-sequence batch_no cleanly (1..=N) in order of creation/batch_no
        for (idx, d) in detail.deliveries.iter().enumerate() {
            let expected_batch = idx as i32 + 1;
            if d.delivery.batch_no != expected_batch {
                sqlx::query("UPDATE delivery_orders SET batch_no = ? WHERE id = ?")
                    .bind(expected_batch)
                    .bind(&d.delivery.id)
                    .execute(pool)
                    .await?;
            }
        }

        if detail.deliveries.is_empty() {
            let next_status = if detail.order.status == OrderStatus::Paid {
                OrderStatus::Paid
            } else if detail.order.status.has_po() {
                OrderStatus::PoReceived
            } else {
                detail.order.status
            };
            sqlx::query(
                "UPDATE orders
                 SET status = ?, do_no = NULL, delivery_date = NULL, delivered_at = NULL, updated_at = ?
                 WHERE id = ?",
            )
            .bind(next_status.as_str())
            .bind(&now)
            .bind(order_id)
            .execute(pool)
            .await?;
            return Ok(());
        }

        let combined_do_no = detail
            .deliveries
            .iter()
            .map(|d| d.delivery.do_no.as_str())
            .collect::<Vec<_>>()
            .join(", ");

        let all_shipped = !detail.has_remaining_delivery();
        let all_confirmed = detail.deliveries.iter().all(|d| {
            d.delivery
                .delivered_at
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
        });

        let latest = detail.deliveries.last().expect("non-empty deliveries");
        let latest_delivery_date = latest.delivery.delivery_date.clone();
        let latest_delivered_at = if all_shipped && all_confirmed {
            detail
                .deliveries
                .iter()
                .filter_map(|d| d.delivery.delivered_at.as_deref())
                .filter(|s| !s.trim().is_empty())
                .max()
                .map(ToString::to_string)
        } else {
            None
        };

        let next_status = if detail.order.status == OrderStatus::Paid {
            OrderStatus::Paid
        } else if all_shipped && all_confirmed {
            OrderStatus::Delivered
        } else {
            OrderStatus::Delivering
        };

        sqlx::query(
            "UPDATE orders
             SET status = ?, do_no = ?, delivery_date = ?, delivered_at = ?,
                 sender_name = CASE WHEN ? != '' THEN ? ELSE sender_name END,
                 receiver_name = CASE WHEN ? != '' THEN ? ELSE receiver_name END,
                 updated_at = ?
             WHERE id = ?",
        )
        .bind(next_status.as_str())
        .bind(&combined_do_no)
        .bind(&latest_delivery_date)
        .bind(&latest_delivered_at)
        .bind(latest.delivery.sender_name.trim())
        .bind(latest.delivery.sender_name.trim())
        .bind(latest.delivery.receiver_name.trim())
        .bind(latest.delivery.receiver_name.trim())
        .bind(&now)
        .bind(order_id)
        .execute(pool)
        .await?;

        Ok(())
    }

    pub async fn update_partial_delivery(
        pool: &SqlitePool,
        order_id: &str,
        delivery_id: &str,
        input: selvy_domain::UpdatePartialDeliveryInput,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<()> {
        let detail = Self::get_detail(pool, order_id)
            .await?
            .ok_or_else(|| anyhow!("Order tidak ditemukan"))?;
        let existing = detail
            .deliveries
            .iter()
            .find(|d| d.delivery.id == delivery_id)
            .ok_or_else(|| anyhow!("Surat Jalan tidak ditemukan pada order ini"))?;

        let new_do_no = if input.do_no.trim().is_empty() {
            existing.delivery.do_no.clone()
        } else {
            input.do_no.trim().to_string()
        };
        if new_do_no != existing.delivery.do_no {
            let dup: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM delivery_orders WHERE do_no = ? AND id != ?",
            )
            .bind(&new_do_no)
            .bind(delivery_id)
            .fetch_one(pool)
            .await?;
            if dup > 0 {
                return Err(anyhow!(
                    "Nomor Surat Jalan '{}' sudah digunakan oleh Surat Jalan lain",
                    new_do_no
                ));
            }
        }

        // Compute already-delivered qty on OTHER batches (excluding this delivery_id)
        let mut other_delivered_by_oi: HashMap<String, f64> = HashMap::new();
        for d in &detail.deliveries {
            if d.delivery.id == delivery_id {
                continue;
            }
            for di in &d.items {
                *other_delivered_by_oi
                    .entry(di.order_item_id.clone())
                    .or_insert(0.0) += di.qty_delivered;
            }
        }

        let mut item_by_id: HashMap<String, &OrderItem> = HashMap::new();
        for oi in &detail.items {
            item_by_id.insert(oi.id.clone(), oi);
        }

        let mut prepared: Vec<(String, String, String, f64, String)> = Vec::new();
        let mut requested_by_oi: HashMap<String, f64> = HashMap::new();
        for it in &input.items {
            if it.qty_delivered <= 0.0001 {
                continue;
            }
            let Some(oi) = item_by_id.get(&it.order_item_id) else {
                continue;
            };
            let other = other_delivered_by_oi.get(&oi.id).copied().unwrap_or(0.0);
            let acc = requested_by_oi.entry(oi.id.clone()).or_insert(0.0);
            *acc += it.qty_delivered;
            let max_allowed = (oi.qty - other).max(0.0);
            if *acc > max_allowed + 0.0001 {
                return Err(anyhow!(
                    "Qty kirim '{}' ({:.2}) melebihi sisa order yang tersedia ({:.2})",
                    oi.product_name_snapshot,
                    *acc,
                    max_allowed
                ));
            }
            prepared.push((
                oi.id.clone(),
                oi.product_name_snapshot.clone(),
                oi.unit_snapshot.clone(),
                it.qty_delivered,
                it.item_note.trim().to_string(),
            ));
        }
        if prepared.is_empty() {
            return Err(anyhow!(
                "Minimal 1 item harus memiliki qty kirim > 0 (atau gunakan tombol Hapus Surat Jalan)"
            ));
        }

        let delivery_date = if input.delivery_date.trim().is_empty() {
            existing.delivery.delivery_date.clone()
        } else {
            input.delivery_date.trim().to_string()
        };
        let delivered_at = input
            .delivered_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let mut tx = pool.begin().await?;
        sqlx::query(
            "UPDATE delivery_orders
             SET do_no = ?, delivery_date = ?, delivered_at = ?,
                 sender_name = ?, receiver_name = ?, notes = ?
             WHERE id = ? AND order_id = ?",
        )
        .bind(&new_do_no)
        .bind(&delivery_date)
        .bind(&delivered_at)
        .bind(input.sender_name.trim())
        .bind(input.receiver_name.trim())
        .bind(input.notes.trim())
        .bind(delivery_id)
        .bind(order_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query("DELETE FROM delivery_order_items WHERE delivery_order_id = ?")
            .bind(delivery_id)
            .execute(&mut *tx)
            .await?;

        let prev_by_oi: HashMap<String, f64> = existing
            .items
            .iter()
            .map(|di| (di.order_item_id.clone(), di.qty_delivered))
            .collect();

        for (oi_id, pname, unit, qty, note) in &prepared {
            sqlx::query(
                "INSERT INTO delivery_order_items (
                    id, delivery_order_id, order_item_id, product_name_snapshot,
                    unit_snapshot, qty_delivered, item_note
                 ) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(delivery_id)
            .bind(oi_id)
            .bind(pname)
            .bind(unit)
            .bind(*qty)
            .bind(note)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Self::sync_order_delivery_summary(pool, order_id).await?;

        // Reconcile immutable stock ledger for any qty delta changed in this Surat Jalan edit
        let mut new_by_oi: HashMap<String, f64> = HashMap::new();
        for (oi_id, _, _, qty, _) in &prepared {
            *new_by_oi.entry(oi_id.clone()).or_insert(0.0) += *qty;
        }
        let mut all_oi_ids: std::collections::HashSet<String> =
            prev_by_oi.keys().cloned().collect();
        all_oi_ids.extend(new_by_oi.keys().cloned());
        for oi_id in all_oi_ids {
            let old_q = prev_by_oi.get(&oi_id).copied().unwrap_or(0.0);
            let new_q = new_by_oi.get(&oi_id).copied().unwrap_or(0.0);
            let diff_shipped = new_q - old_q; // positive = shipped MORE -> stock goes DOWN (-diff)
            if diff_shipped.abs() > 0.0001
                && let Some(oi) = item_by_id.get(&oi_id)
                && let Some(ref pid) = oi.product_id
            {
                let vtype = if diff_shipped > 0.0 {
                    "DELIVERY_OUT"
                } else {
                    "DELIVERY_REVERSAL"
                };
                let _ = crate::repo_stock::StockRepo::record_movement(
                    pool,
                    crate::repo_stock::StockMovementInput {
                        entry_date: delivery_date.clone(),
                        product_id: pid.clone(),
                        voucher_type: vtype.to_string(),
                        voucher_id: order_id.to_string(),
                        voucher_no: new_do_no.clone(),
                        qty_delta: -diff_shipped,
                        unit_cost_override: Some(oi.unit_cost_snapshot),
                        reason: format!("Revisi Surat Jalan ({})", detail.order.customer_name),
                        notes: format!("Qty SJ diubah {:.2} → {:.2}", old_q, new_q),
                        actor_name: actor_name.to_string(),
                    },
                )
                .await;
            }
        }

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "PARTIAL_DELIVERY_UPDATED",
            actor_id,
            actor_name,
            serde_json::json!({
                "delivery_id": delivery_id,
                "old_do_no": existing.delivery.do_no,
                "new_do_no": new_do_no,
                "delivery_date": delivery_date,
                "sender_name": input.sender_name.trim(),
                "receiver_name": input.receiver_name.trim(),
            }),
        )
        .await;

        Ok(())
    }

    pub async fn delete_partial_delivery(
        pool: &SqlitePool,
        order_id: &str,
        delivery_id: &str,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<String> {
        let detail = Self::get_detail(pool, order_id)
            .await?
            .ok_or_else(|| anyhow!("Order tidak ditemukan"))?;
        let existing = detail
            .deliveries
            .iter()
            .find(|d| d.delivery.id == delivery_id)
            .ok_or_else(|| anyhow!("Surat Jalan tidak ditemukan pada order ini"))?
            .clone();
        let do_no = existing.delivery.do_no.clone();

        sqlx::query("DELETE FROM delivery_order_items WHERE delivery_order_id = ?")
            .bind(delivery_id)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM delivery_orders WHERE id = ? AND order_id = ?")
            .bind(delivery_id)
            .bind(order_id)
            .execute(pool)
            .await?;

        Self::sync_order_delivery_summary(pool, order_id).await?;

        // Reverse stock-out for every item on the deleted Surat Jalan
        let oi_prod_map: HashMap<String, (Option<String>, i64)> = detail
            .items
            .iter()
            .map(|oi| {
                (
                    oi.id.clone(),
                    (oi.product_id.clone(), oi.unit_cost_snapshot),
                )
            })
            .collect();
        let today = Utc::now().format("%Y-%m-%d").to_string();
        for di in &existing.items {
            if let Some((Some(pid), cost)) = oi_prod_map.get(&di.order_item_id) {
                let _ = crate::repo_stock::StockRepo::record_movement(
                    pool,
                    crate::repo_stock::StockMovementInput {
                        entry_date: today.clone(),
                        product_id: pid.clone(),
                        voucher_type: "DELIVERY_REVERSAL".to_string(),
                        voucher_id: order_id.to_string(),
                        voucher_no: do_no.clone(),
                        qty_delta: di.qty_delivered,
                        unit_cost_override: Some(*cost),
                        reason: format!("Hapus Surat Jalan ({})", detail.order.customer_name),
                        notes: format!("Stok dikembalikan dari penghapusan {do_no}"),
                        actor_name: actor_name.to_string(),
                    },
                )
                .await;
            }
        }

        let _ = AuditRepo::log(
            pool,
            "ORDER",
            order_id,
            "PARTIAL_DELIVERY_DELETED",
            actor_id,
            actor_name,
            serde_json::json!({
                "delivery_id": delivery_id,
                "do_no": do_no,
            }),
        )
        .await;

        Ok(do_no)
    }

    pub async fn list_all_payments_with_order(
        pool: &SqlitePool,
    ) -> anyhow::Result<Vec<(Payment, String, String, String)>> {
        let rows = sqlx::query(
            "SELECT p.id, p.order_id, p.payment_date, p.amount, p.payment_type, p.method,
                    p.bank_account_id, p.reference_no, p.notes, p.created_at,
                    COALESCE(o.invoice_no, o.quotation_no) AS doc_no,
                    c.name AS customer_name,
                    o.po_number
             FROM payments p
             JOIN orders o ON o.id = p.order_id
             JOIN customers c ON c.id = o.customer_id
             ORDER BY p.payment_date DESC, p.created_at DESC",
        )
        .fetch_all(pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let pt_str: String = r.get("payment_type");
                let payment = Payment {
                    id: r.get("id"),
                    order_id: r.get("order_id"),
                    payment_date: r.get("payment_date"),
                    amount: r.get("amount"),
                    payment_type: PaymentType::parse(&pt_str).unwrap_or(PaymentType::Full),
                    method: r.get("method"),
                    bank_account_id: r.get("bank_account_id"),
                    reference_no: r.get("reference_no"),
                    notes: r.get("notes"),
                    created_at: r.get("created_at"),
                };
                (
                    payment,
                    r.get("doc_no"),
                    r.get("customer_name"),
                    r.get("po_number"),
                )
            })
            .collect())
    }

    pub async fn set_quotation_approval(
        pool: &SqlitePool,
        order_id: &str,
        approved: bool,
        approver_name: &str,
        notes: &str,
    ) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339();
        let status = if approved { "APPROVED" } else { "REJECTED" };
        sqlx::query(
            "UPDATE orders
             SET approval_status = ?, approved_by = ?, approved_at = ?, approval_notes = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(status)
        .bind(approver_name.trim())
        .bind(&now)
        .bind(notes.trim())
        .bind(&now)
        .bind(order_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn get_detail_by_public_token(
        pool: &SqlitePool,
        token: &str,
    ) -> anyhow::Result<Option<OrderDetail>> {
        let order_id: Option<String> =
            sqlx::query_scalar("SELECT id FROM orders WHERE public_token = ? LIMIT 1")
                .bind(token.trim())
                .fetch_optional(pool)
                .await?;
        match order_id {
            Some(id) => Self::get_detail(pool, &id).await,
            None => Ok(None),
        }
    }
}

fn row_to_order(r: sqlx::sqlite::SqliteRow) -> Order {
    let status_str: String = r.get("status");
    let ps_str: String = r.get("payment_status");
    Order {
        id: r.get("id"),
        customer_id: r.get("customer_id"),
        customer_code: r.get("customer_code"),
        customer_name: r.get("customer_name"),
        customer_city: r.get("customer_city"),
        customer_address: r.get("customer_address"),
        order_date: r.get("order_date"),
        quotation_no: r.get("quotation_no"),
        quotation_sent_at: r.get("quotation_sent_at"),
        approval_status: r
            .try_get("approval_status")
            .unwrap_or_else(|_| "APPROVED".to_string()),
        approved_by: r.try_get("approved_by").unwrap_or_default(),
        approved_at: r.try_get("approved_at").unwrap_or(None),
        approval_notes: r.try_get("approval_notes").unwrap_or_default(),
        public_token: r.try_get("public_token").unwrap_or_default(),
        po_number: r.get("po_number"),
        po_received_at: r.get("po_received_at"),
        invoice_no: r.get("invoice_no"),
        invoice_date: r.get("invoice_date"),
        do_no: r.get("do_no"),
        delivery_date: r.get("delivery_date"),
        delivered_at: r.get("delivered_at"),
        sender_name: r.try_get("sender_name").unwrap_or_default(),
        receiver_name: r.get("receiver_name"),
        delivery_notes: r.get("delivery_notes"),
        status: OrderStatus::parse(&status_str).unwrap_or(OrderStatus::Draft),
        payment_status: PaymentStatus::parse(&ps_str),
        subtotal_amount: r.get("subtotal_amount"),
        tax_rate_bps: r.get("tax_rate_bps"),
        tax_amount: r.get("tax_amount"),
        grand_total: r.get("grand_total"),
        dp_percent_bps: r.get("dp_percent_bps"),
        dp_amount: r.get("dp_amount"),
        paid_amount: r.get("paid_amount"),
        remaining_amount: r.get("remaining_amount"),
        total_cogs: r.get("total_cogs"),
        total_profit: r.get("total_profit"),
        notes: r.get("notes"),
        payment_terms_days: r.try_get::<i32, _>("payment_terms_days").unwrap_or(14),
        item_count: r.get("item_count"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    }
}
