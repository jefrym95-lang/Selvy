use anyhow::{Context, anyhow};
use chrono::{NaiveDate, Utc};
use selvy_domain::{
    StockAdjustment, StockAdjustmentDetail, StockAdjustmentItem, StockLedgerEntry,
    StockOverviewSummary,
};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::repo_master::AuditRepo;

#[derive(Debug, Clone)]
pub struct StockMovementInput {
    pub entry_date: String,
    pub product_id: String,
    pub voucher_type: String,
    pub voucher_id: String,
    pub voucher_no: String,
    pub qty_delta: f64,
    pub unit_cost_override: Option<i64>,
    pub reason: String,
    pub notes: String,
    pub actor_name: String,
}

#[derive(Debug, Clone)]
pub struct CreateStockAdjustmentItemInput {
    pub product_id: String,
    /// When `is_absolute_opname` is true (mode OPNAME), this is the physical counted qty on hand;
    /// otherwise this is the delta quantity (positive value; sign is applied based on adjustment_type).
    pub input_qty: f64,
    pub item_note: String,
}

#[derive(Debug, Clone)]
pub struct CreateStockAdjustmentInput {
    pub adjustment_date: String,
    pub adjustment_type: String, // OPENING | OPNAME | INCREASE | DECREASE | DAMAGED | LOST | RETURN
    pub reason: String,
    pub notes: String,
    pub items: Vec<CreateStockAdjustmentItemInput>,
}

#[derive(Debug, Clone, Default)]
pub struct StockLedgerFilter {
    pub product_id: Option<String>,
    pub voucher_type: Option<String>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub search: Option<String>,
    pub limit: i64,
}

pub struct StockRepo;

fn voucher_href_for(voucher_type: &str, voucher_id: &str) -> String {
    match voucher_type {
        "PURCHASE_IN" | "PURCHASE_CANCEL" => format!("/purchases/{voucher_id}"),
        "DELIVERY_OUT" | "DELIVERY_REVERSAL" => format!("/orders/{voucher_id}"),
        "OPENING" | "OPNAME" | "ADJUSTMENT_IN" | "ADJUSTMENT_OUT" => {
            if voucher_id.starts_with("prod:") {
                "/products".to_string()
            } else {
                format!("/stock/adjustments/{voucher_id}")
            }
        }
        _ => "/stock".to_string(),
    }
}

impl StockRepo {
    pub async fn next_adjustment_no(pool: &SqlitePool, date: NaiveDate) -> anyhow::Result<String> {
        let width = crate::repo_master::SettingsRepo::get_company(pool)
            .await
            .map(|s| s.doc_seq_digits.clamp(3, 8) as usize)
            .unwrap_or(5);
        let prefix = format!("ADJ-{}-", date.format("%Y"));
        let rows =
            sqlx::query("SELECT adjustment_no FROM stock_adjustments WHERE adjustment_no LIKE ?")
                .bind(format!("{prefix}%"))
                .fetch_all(pool)
                .await?;
        let mut max_seq = 0i64;
        for r in rows {
            let no: String = r.get("adjustment_no");
            if let Some(tail) = no.strip_prefix(&prefix)
                && let Ok(n) = tail.parse::<i64>()
            {
                max_seq = max_seq.max(n);
            }
        }
        Ok(format!("{prefix}{:0width$}", max_seq + 1))
    }

    /// Appends one immutable Stock Ledger entry and atomically updates `products.stock_qty`.
    /// Silently skips non-tracked service items (`track_stock = 0`) or zero-delta entries.
    pub async fn record_movement(
        pool: &SqlitePool,
        input: StockMovementInput,
    ) -> anyhow::Result<Option<f64>> {
        if input.qty_delta.abs() < 0.00001 {
            return Ok(None);
        }
        let Some(row) = sqlx::query(
            "SELECT name, unit_code, buy_price, CAST(stock_qty AS REAL) AS stock_qty, track_stock
             FROM products WHERE id = ?",
        )
        .bind(&input.product_id)
        .fetch_optional(pool)
        .await?
        else {
            return Ok(None);
        };

        let track_stock: i64 = row.get("track_stock");
        if track_stock == 0 {
            return Ok(None);
        }

        let prod_name: String = row.get("name");
        let unit_code: String = row.get("unit_code");
        let buy_price: i64 = row.get("buy_price");
        let current_qty: f64 = row.try_get::<f64, _>("stock_qty").unwrap_or(0.0);
        let qty_after = ((current_qty + input.qty_delta) * 10_000.0).round() / 10_000.0;
        let unit_cost = input.unit_cost_override.unwrap_or(buy_price).max(0);
        let value_delta = (input.qty_delta * unit_cost as f64).round() as i64;
        let now = Utc::now().to_rfc3339();
        let entry_date = if input.entry_date.trim().is_empty() {
            Utc::now().format("%Y-%m-%d").to_string()
        } else {
            input.entry_date.trim().to_string()
        };

        let mut tx = pool.begin().await?;
        sqlx::query(
            "INSERT INTO stock_ledger_entries (
                id, entry_date, product_id, product_name_snapshot, unit_snapshot,
                voucher_type, voucher_id, voucher_no, qty_delta, qty_after,
                unit_cost, value_delta, reason, notes, actor_name, created_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&entry_date)
        .bind(&input.product_id)
        .bind(&prod_name)
        .bind(&unit_code)
        .bind(&input.voucher_type)
        .bind(&input.voucher_id)
        .bind(&input.voucher_no)
        .bind(input.qty_delta)
        .bind(qty_after)
        .bind(unit_cost)
        .bind(value_delta)
        .bind(input.reason.trim())
        .bind(input.notes.trim())
        .bind(input.actor_name.trim())
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        sqlx::query("UPDATE products SET stock_qty = ?, updated_at = ? WHERE id = ?")
            .bind(qty_after)
            .bind(&now)
            .bind(&input.product_id)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(Some(qty_after))
    }

    pub async fn update_product_stock_settings(
        pool: &SqlitePool,
        product_id: &str,
        min_stock_qty: f64,
        track_stock: bool,
    ) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE products SET min_stock_qty = ?, track_stock = ?, updated_at = ? WHERE id = ?",
        )
        .bind(min_stock_qty.max(0.0))
        .bind(if track_stock { 1 } else { 0 })
        .bind(&now)
        .bind(product_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Creates a Stock Adjustment / Stock Opname document and writes immutable ledger entries for each item.
    pub async fn create_adjustment(
        pool: &SqlitePool,
        input: CreateStockAdjustmentInput,
        actor_id: Option<&str>,
        actor_name: &str,
    ) -> anyhow::Result<StockAdjustmentDetail> {
        let adj_type = match input.adjustment_type.trim().to_uppercase().as_str() {
            "OPENING" => "OPENING",
            "OPNAME" => "OPNAME",
            "INCREASE" => "INCREASE",
            "DECREASE" => "DECREASE",
            "DAMAGED" => "DAMAGED",
            "LOST" => "LOST",
            "RETURN" => "RETURN",
            other => {
                return Err(anyhow!("Jenis penyesuaian stok tidak valid: {other}"));
            }
        };
        if input.items.is_empty() {
            return Err(anyhow!(
                "Minimal harus ada 1 barang pada dokumen Stock Adjustment"
            ));
        }

        let date = NaiveDate::parse_from_str(input.adjustment_date.trim(), "%Y-%m-%d")
            .unwrap_or_else(|_| Utc::now().date_naive());
        let adj_date = date.format("%Y-%m-%d").to_string();
        let adj_no = Self::next_adjustment_no(pool, date).await?;
        let adj_id = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();

        let is_opname = adj_type == "OPNAME";
        let is_negative_type = matches!(adj_type, "DECREASE" | "DAMAGED" | "LOST");
        let ledger_voucher_type = match adj_type {
            "OPENING" => "OPENING",
            "OPNAME" => "OPNAME",
            "INCREASE" | "RETURN" => "ADJUSTMENT_IN",
            _ => "ADJUSTMENT_OUT",
        };

        let mut tx = pool.begin().await?;

        sqlx::query(
            "INSERT INTO stock_adjustments (
                id, adjustment_no, adjustment_date, adjustment_type, reason, notes,
                total_items, total_value_impact, created_by, created_at
             ) VALUES (?, ?, ?, ?, ?, ?, 0, 0, ?, ?)",
        )
        .bind(&adj_id)
        .bind(&adj_no)
        .bind(&adj_date)
        .bind(adj_type)
        .bind(input.reason.trim())
        .bind(input.notes.trim())
        .bind(actor_name)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        let mut created_items: Vec<StockAdjustmentItem> = Vec::new();
        let mut total_value_impact: i64 = 0;

        for it in input.items {
            let pid = it.product_id.trim();
            if pid.is_empty() {
                continue;
            }
            let row = sqlx::query(
                "SELECT sku, name, unit_code, buy_price, CAST(stock_qty AS REAL) AS stock_qty
                 FROM products WHERE id = ? AND is_active = 1",
            )
            .bind(pid)
            .fetch_optional(&mut *tx)
            .await?
            .with_context(|| format!("Produk tidak ditemukan ({pid})"))?;

            let sku: String = row.get("sku");
            let pname: String = row.get("name");
            let unit: String = row.get("unit_code");
            let unit_cost: i64 = row.get("buy_price");
            let qty_before: f64 = row.try_get::<f64, _>("stock_qty").unwrap_or(0.0);

            let qty_delta = if is_opname {
                // Physical counted stock on hand -> exact delta = counted - system
                if it.input_qty < 0.0 {
                    return Err(anyhow!(
                        "Stok fisik hasil opname untuk '{}' tidak boleh negatif",
                        pname
                    ));
                }
                ((it.input_qty - qty_before) * 10_000.0).round() / 10_000.0
            } else {
                let mag = it.input_qty.abs();
                if mag < 0.00001 {
                    continue;
                }
                if is_negative_type { -mag } else { mag }
            };

            // For non-opname skip 0 delta; for opname keep line if delta != 0
            if qty_delta.abs() < 0.00001 {
                continue;
            }

            let qty_after = ((qty_before + qty_delta) * 10_000.0).round() / 10_000.0;
            let value_impact = (qty_delta * unit_cost.max(0) as f64).round() as i64;
            total_value_impact += value_impact;

            let line_no = created_items.len() as i32 + 1;
            let adj_item_id = Uuid::new_v4().to_string();

            sqlx::query(
                "INSERT INTO stock_adjustment_items (
                    id, adjustment_id, line_no, product_id, product_name_snapshot, unit_snapshot,
                    qty_before, qty_delta, qty_after, unit_cost, value_impact, item_note
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&adj_item_id)
            .bind(&adj_id)
            .bind(line_no)
            .bind(pid)
            .bind(&pname)
            .bind(&unit)
            .bind(qty_before)
            .bind(qty_delta)
            .bind(qty_after)
            .bind(unit_cost.max(0))
            .bind(value_impact)
            .bind(it.item_note.trim())
            .execute(&mut *tx)
            .await?;

            // Append immutable Stock Ledger entry
            let effective_vtype = if is_opname {
                "OPNAME"
            } else {
                ledger_voucher_type
            };
            sqlx::query(
                "INSERT INTO stock_ledger_entries (
                    id, entry_date, product_id, product_name_snapshot, unit_snapshot,
                    voucher_type, voucher_id, voucher_no, qty_delta, qty_after,
                    unit_cost, value_delta, reason, notes, actor_name, created_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(&adj_date)
            .bind(pid)
            .bind(&pname)
            .bind(&unit)
            .bind(effective_vtype)
            .bind(&adj_id)
            .bind(&adj_no)
            .bind(qty_delta)
            .bind(qty_after)
            .bind(unit_cost.max(0))
            .bind(value_impact)
            .bind(input.reason.trim())
            .bind(if it.item_note.trim().is_empty() {
                input.notes.trim()
            } else {
                it.item_note.trim()
            })
            .bind(actor_name)
            .bind(&now)
            .execute(&mut *tx)
            .await?;

            // Update materialized stock_qty on product (and ensure track_stock = 1)
            sqlx::query(
                "UPDATE products SET stock_qty = ?, track_stock = 1, updated_at = ? WHERE id = ?",
            )
            .bind(qty_after)
            .bind(&now)
            .bind(pid)
            .execute(&mut *tx)
            .await?;

            created_items.push(StockAdjustmentItem {
                id: adj_item_id,
                adjustment_id: adj_id.clone(),
                line_no,
                product_id: pid.to_string(),
                product_sku: sku,
                product_name_snapshot: pname,
                unit_snapshot: unit,
                qty_before,
                qty_delta,
                qty_after,
                unit_cost: unit_cost.max(0),
                value_impact,
                item_note: it.item_note.trim().to_string(),
            });
        }

        if created_items.is_empty() {
            return Err(anyhow!(
                "Tidak ada perubahan stok untuk disimpan (seluruh selisih bernilai 0)"
            ));
        }

        sqlx::query(
            "UPDATE stock_adjustments SET total_items = ?, total_value_impact = ? WHERE id = ?",
        )
        .bind(created_items.len() as i64)
        .bind(total_value_impact)
        .bind(&adj_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        let _ = AuditRepo::log(
            pool,
            "STOCK_ADJUSTMENT",
            &adj_id,
            "CREATE_STOCK_ADJUSTMENT",
            actor_id,
            actor_name,
            serde_json::json!({
                "adjustment_no": adj_no,
                "adjustment_type": adj_type,
                "total_items": created_items.len(),
                "reason": input.reason.trim(),
            }),
        )
        .await;

        Ok(StockAdjustmentDetail {
            adjustment: StockAdjustment {
                id: adj_id,
                adjustment_no: adj_no,
                adjustment_date: adj_date,
                adjustment_type: adj_type.to_string(),
                reason: input.reason.trim().to_string(),
                notes: input.notes.trim().to_string(),
                total_items: created_items.len() as i64,
                total_value_impact,
                created_by: actor_name.to_string(),
                created_at: now,
            },
            items: created_items,
        })
    }

    pub async fn list_adjustments(
        pool: &SqlitePool,
        limit: i64,
    ) -> anyhow::Result<Vec<StockAdjustment>> {
        let rows = sqlx::query(
            "SELECT id, adjustment_no, adjustment_date, adjustment_type, reason, notes,
                    total_items, total_value_impact, created_by, created_at
             FROM stock_adjustments
             ORDER BY adjustment_date DESC, created_at DESC
             LIMIT ?",
        )
        .bind(limit.clamp(1, 1_000))
        .fetch_all(pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| StockAdjustment {
                id: r.get("id"),
                adjustment_no: r.get("adjustment_no"),
                adjustment_date: r.get("adjustment_date"),
                adjustment_type: r.get("adjustment_type"),
                reason: r.get("reason"),
                notes: r.get("notes"),
                total_items: r.get("total_items"),
                total_value_impact: r.get("total_value_impact"),
                created_by: r.get("created_by"),
                created_at: r.get("created_at"),
            })
            .collect())
    }

    pub async fn get_adjustment_detail(
        pool: &SqlitePool,
        id: &str,
    ) -> anyhow::Result<Option<StockAdjustmentDetail>> {
        let Some(r) = sqlx::query(
            "SELECT id, adjustment_no, adjustment_date, adjustment_type, reason, notes,
                    total_items, total_value_impact, created_by, created_at
             FROM stock_adjustments WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(pool)
        .await?
        else {
            return Ok(None);
        };

        let adjustment = StockAdjustment {
            id: r.get("id"),
            adjustment_no: r.get("adjustment_no"),
            adjustment_date: r.get("adjustment_date"),
            adjustment_type: r.get("adjustment_type"),
            reason: r.get("reason"),
            notes: r.get("notes"),
            total_items: r.get("total_items"),
            total_value_impact: r.get("total_value_impact"),
            created_by: r.get("created_by"),
            created_at: r.get("created_at"),
        };

        let item_rows = sqlx::query(
            "SELECT i.id, i.adjustment_id, i.line_no, i.product_id, COALESCE(p.sku, '') AS product_sku,
                    i.product_name_snapshot, i.unit_snapshot,
                    CAST(i.qty_before AS REAL) AS qty_before,
                    CAST(i.qty_delta AS REAL) AS qty_delta,
                    CAST(i.qty_after AS REAL) AS qty_after,
                    i.unit_cost, i.value_impact, i.item_note
             FROM stock_adjustment_items i
             LEFT JOIN products p ON p.id = i.product_id
             WHERE i.adjustment_id = ?
             ORDER BY i.line_no ASC",
        )
        .bind(id)
        .fetch_all(pool)
        .await?;

        let items = item_rows
            .into_iter()
            .map(|ir| StockAdjustmentItem {
                id: ir.get("id"),
                adjustment_id: ir.get("adjustment_id"),
                line_no: ir.get("line_no"),
                product_id: ir.get("product_id"),
                product_sku: ir.get("product_sku"),
                product_name_snapshot: ir.get("product_name_snapshot"),
                unit_snapshot: ir.get("unit_snapshot"),
                qty_before: ir.try_get::<f64, _>("qty_before").unwrap_or(0.0),
                qty_delta: ir.try_get::<f64, _>("qty_delta").unwrap_or(0.0),
                qty_after: ir.try_get::<f64, _>("qty_after").unwrap_or(0.0),
                unit_cost: ir.get("unit_cost"),
                value_impact: ir.get("value_impact"),
                item_note: ir.get("item_note"),
            })
            .collect();

        Ok(Some(StockAdjustmentDetail { adjustment, items }))
    }

    pub async fn list_ledger(
        pool: &SqlitePool,
        filter: &StockLedgerFilter,
    ) -> anyhow::Result<Vec<StockLedgerEntry>> {
        let mut qb = sqlx::QueryBuilder::new(
            "SELECT l.id, l.entry_date, l.product_id, COALESCE(p.sku, '') AS product_sku,
                    l.product_name_snapshot, l.unit_snapshot, l.voucher_type, l.voucher_id,
                    l.voucher_no, CAST(l.qty_delta AS REAL) AS qty_delta,
                    CAST(l.qty_after AS REAL) AS qty_after, l.unit_cost, l.value_delta,
                    l.reason, l.notes, l.actor_name, l.created_at
             FROM stock_ledger_entries l
             LEFT JOIN products p ON p.id = l.product_id
             WHERE 1 = 1",
        );

        if let Some(ref pid) = filter.product_id
            && !pid.trim().is_empty()
        {
            qb.push(" AND l.product_id = ").push_bind(pid.trim());
        }
        if let Some(ref vt) = filter.voucher_type
            && !vt.trim().is_empty()
        {
            qb.push(" AND l.voucher_type = ").push_bind(vt.trim());
        }
        if let Some(ref df) = filter.date_from
            && !df.trim().is_empty()
        {
            qb.push(" AND l.entry_date >= ").push_bind(df.trim());
        }
        if let Some(ref dt) = filter.date_to
            && !dt.trim().is_empty()
        {
            qb.push(" AND l.entry_date <= ").push_bind(dt.trim());
        }
        if let Some(ref q) = filter.search
            && !q.trim().is_empty()
        {
            let pat = format!("%{}%", q.trim());
            qb.push(" AND (l.product_name_snapshot LIKE ")
                .push_bind(pat.clone())
                .push(" OR l.voucher_no LIKE ")
                .push_bind(pat.clone())
                .push(" OR l.reason LIKE ")
                .push_bind(pat.clone())
                .push(" OR l.notes LIKE ")
                .push_bind(pat)
                .push(")");
        }

        let lim = if filter.limit > 0 {
            filter.limit.clamp(1, 2_000)
        } else {
            200
        };
        qb.push(" ORDER BY l.entry_date DESC, l.created_at DESC LIMIT ")
            .push_bind(lim);

        let rows = qb.build().fetch_all(pool).await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let vtype: String = r.get("voucher_type");
                let vid: String = r.get("voucher_id");
                let href = voucher_href_for(&vtype, &vid);
                StockLedgerEntry {
                    id: r.get("id"),
                    entry_date: r.get("entry_date"),
                    product_id: r.get("product_id"),
                    product_sku: r.get("product_sku"),
                    product_name_snapshot: r.get("product_name_snapshot"),
                    unit_snapshot: r.get("unit_snapshot"),
                    voucher_type: vtype,
                    voucher_id: vid,
                    voucher_no: r.get("voucher_no"),
                    voucher_href: href,
                    qty_delta: r.try_get::<f64, _>("qty_delta").unwrap_or(0.0),
                    qty_after: r.try_get::<f64, _>("qty_after").unwrap_or(0.0),
                    unit_cost: r.get("unit_cost"),
                    value_delta: r.get("value_delta"),
                    reason: r.get("reason"),
                    notes: r.get("notes"),
                    actor_name: r.get("actor_name"),
                    created_at: r.get("created_at"),
                }
            })
            .collect())
    }

    pub async fn summary(pool: &SqlitePool) -> anyhow::Result<StockOverviewSummary> {
        let rows = sqlx::query(
            "SELECT CAST(stock_qty AS REAL) AS stock_qty,
                    CAST(min_stock_qty AS REAL) AS min_stock_qty,
                    buy_price, track_stock
             FROM products
             WHERE is_active = 1",
        )
        .fetch_all(pool)
        .await?;

        let mut s = StockOverviewSummary::default();
        for r in rows {
            let track: i64 = r.get("track_stock");
            if track == 0 {
                continue;
            }
            let qty: f64 = r.try_get::<f64, _>("stock_qty").unwrap_or(0.0);
            let min_qty: f64 = r.try_get::<f64, _>("min_stock_qty").unwrap_or(0.0);
            let buy_price: i64 = r.get("buy_price");
            s.total_tracked_skus += 1;
            if qty > 0.0 {
                s.total_qty_on_hand += qty;
                if buy_price > 0 {
                    s.total_valuation += (qty * buy_price as f64).round() as i64;
                }
            }
            if qty <= 0.0001 {
                s.out_of_stock_count += 1;
            } else if min_qty > 0.0 && qty <= min_qty + 0.0001 {
                s.low_stock_count += 1;
            } else {
                s.healthy_stock_count += 1;
            }
        }
        s.total_adjustments = sqlx::query_scalar("SELECT COUNT(*) FROM stock_adjustments")
            .fetch_one(pool)
            .await
            .unwrap_or(0);
        Ok(s)
    }

    /// Reconciles `products.stock_qty` directly from the immutable `stock_ledger_entries` sum.
    pub async fn reconcile_product_stock(
        pool: &SqlitePool,
        product_id: &str,
    ) -> anyhow::Result<f64> {
        let sum: f64 = sqlx::query_scalar(
            "SELECT CAST(COALESCE(SUM(qty_delta), 0.0) AS REAL) FROM stock_ledger_entries WHERE product_id = ?",
        )
        .bind(product_id)
        .fetch_one(pool)
        .await?;
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE products SET stock_qty = ?, updated_at = ? WHERE id = ?")
            .bind(sum)
            .bind(&now)
            .bind(product_id)
            .execute(pool)
            .await?;
        Ok(sum)
    }
}
