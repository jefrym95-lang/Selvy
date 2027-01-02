use anyhow::{Context, anyhow};
use chrono::{NaiveDate, Utc};
use selvy_domain::{
    CreatePurchaseInput, CreatePurchaseItemInput, ProductPriceComparison, PublicRfqItemEntry,
    PublicRfqView, Purchase, PurchaseDetail, PurchaseItem, PurchasePayment,
    RecordPurchasePaymentInput, RfqItemComparison, Supplier, SupplierInquiry,
    SupplierInquiryDetail, SupplierInquiryInvite, SupplierInquiryItem, SupplierInquiryResponseItem,
    SupplierMatrixRow, SupplierPriceQuote, compute_bulk_quote_metrics,
};
use sqlx::{Row, SqlitePool};
use std::collections::HashMap;
use uuid::Uuid;

use crate::importer::{canonical_product_key, clean_product_display_name};
use crate::repo_master::{ProductRepo, SettingsRepo};

pub struct SupplierRepo;

impl SupplierRepo {
    pub async fn next_code(pool: &SqlitePool) -> anyhow::Result<String> {
        let rows = sqlx::query("SELECT code FROM suppliers")
            .fetch_all(pool)
            .await?;
        let mut max_num = 0i64;
        for r in rows {
            let code: String = r.get("code");
            if let Some(num_str) = code.strip_prefix("SUP-")
                && let Ok(n) = num_str.parse::<i64>()
            {
                max_num = max_num.max(n);
            }
        }
        Ok(format!("SUP-{:03}", max_num + 1))
    }

    pub async fn list(pool: &SqlitePool, search: Option<&str>) -> anyhow::Result<Vec<Supplier>> {
        let rows = if let Some(q) = search.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.trim());
            sqlx::query(
                "SELECT id, code, name, phone, city, address, pic_name, notes, is_active, created_at, updated_at
                 FROM suppliers
                 WHERE is_active = 1 AND (name LIKE ? OR code LIKE ? OR city LIKE ? OR pic_name LIKE ?)
                 ORDER BY name ASC",
            )
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .fetch_all(pool)
            .await?
        } else {
            sqlx::query(
                "SELECT id, code, name, phone, city, address, pic_name, notes, is_active, created_at, updated_at
                 FROM suppliers WHERE is_active = 1 ORDER BY name ASC",
            )
            .fetch_all(pool)
            .await?
        };
        Ok(rows.into_iter().map(row_to_supplier).collect())
    }

    pub async fn get_by_id(pool: &SqlitePool, id: &str) -> anyhow::Result<Option<Supplier>> {
        let row = sqlx::query(
            "SELECT id, code, name, phone, city, address, pic_name, notes, is_active, created_at, updated_at
             FROM suppliers WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(pool)
        .await?;
        Ok(row.map(row_to_supplier))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert(
        pool: &SqlitePool,
        id: Option<&str>,
        code: Option<&str>,
        name: &str,
        phone: &str,
        city: &str,
        address: &str,
        pic_name: &str,
        notes: &str,
    ) -> anyhow::Result<Supplier> {
        let clean_name = name.trim();
        if clean_name.is_empty() {
            return Err(anyhow!("Nama supplier wajib diisi"));
        }
        let now = Utc::now().to_rfc3339();
        if let Some(existing_id) = id.filter(|s| !s.trim().is_empty()) {
            sqlx::query(
                "UPDATE suppliers SET name = ?, phone = ?, city = ?, address = ?, pic_name = ?, notes = ?, updated_at = ?
                 WHERE id = ?",
            )
            .bind(clean_name)
            .bind(phone.trim())
            .bind(city.trim())
            .bind(address.trim())
            .bind(pic_name.trim())
            .bind(notes.trim())
            .bind(&now)
            .bind(existing_id)
            .execute(pool)
            .await?;
            return Self::get_by_id(pool, existing_id)
                .await?
                .context("Supplier tidak ditemukan setelah update");
        }

        let new_id = Uuid::new_v4().to_string();
        let final_code = match code.map(|c| c.trim()).filter(|c| !c.is_empty()) {
            Some(c) => c.to_uppercase(),
            None => Self::next_code(pool).await?,
        };
        sqlx::query(
            "INSERT INTO suppliers (id, code, name, phone, city, address, pic_name, notes, is_active, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(&new_id)
        .bind(&final_code)
        .bind(clean_name)
        .bind(phone.trim())
        .bind(city.trim())
        .bind(address.trim())
        .bind(pic_name.trim())
        .bind(notes.trim())
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;

        Self::get_by_id(pool, &new_id)
            .await?
            .context("Supplier tidak ditemukan setelah insert")
    }

    pub async fn deactivate(pool: &SqlitePool, id: &str) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE suppliers SET is_active = 0, updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }
}

fn row_to_supplier(r: sqlx::sqlite::SqliteRow) -> Supplier {
    Supplier {
        id: r.get("id"),
        code: r.get("code"),
        name: r.get("name"),
        phone: r.get("phone"),
        city: r.get("city"),
        address: r.get("address"),
        pic_name: r.get("pic_name"),
        notes: r.get("notes"),
        is_active: r.get::<i64, _>("is_active") != 0,
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    }
}

#[derive(Debug, Clone, Default)]
pub struct PurchaseFilter {
    pub status: Option<String>,
    pub payment_status: Option<String>,
    pub search: Option<String>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub limit: i64,
}

pub struct PurchaseRepo;

impl PurchaseRepo {
    pub async fn next_purchase_no(pool: &SqlitePool, date: NaiveDate) -> anyhow::Result<String> {
        let (pfx, width) = SettingsRepo::get_company(pool)
            .await
            .map(|s| {
                (
                    selvy_domain::sanitize_prefix(&s.purchase_prefix, "PB"),
                    s.doc_seq_digits.clamp(3, 8) as usize,
                )
            })
            .unwrap_or_else(|_| ("PB".to_string(), 5));
        let year_prefix = format!("{pfx}-{}-", date.format("%Y"));
        let like_year = format!("{year_prefix}%");
        let existing: Vec<String> =
            sqlx::query_scalar("SELECT purchase_no FROM purchases WHERE purchase_no LIKE ?")
                .bind(&like_year)
                .fetch_all(pool)
                .await?;
        let mut max_seq = 0i64;
        for no in existing {
            if let Some(t) = no.strip_prefix(&year_prefix)
                && let Ok(n) = t.parse::<i64>()
            {
                max_seq = max_seq.max(n);
            }
        }
        Ok(format!("{year_prefix}{:0width$}", max_seq + 1))
    }

    pub async fn list(pool: &SqlitePool, f: &PurchaseFilter) -> anyhow::Result<Vec<Purchase>> {
        let mut sql = String::from(
            "SELECT id, purchase_no, purchase_date, supplier_id, supplier_name, supplier_invoice_no,
                    status, payment_status, subtotal_amount, tax_rate_bps, tax_amount, grand_total,
                    paid_amount, notes, created_by, created_at, updated_at
             FROM purchases WHERE 1=1",
        );
        let mut binds: Vec<String> = Vec::new();
        if let Some(st) = f
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "ALL")
        {
            sql.push_str(" AND status = ?");
            binds.push(st.to_string());
        }
        if let Some(ps) = f
            .payment_status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "ALL")
        {
            sql.push_str(" AND payment_status = ?");
            binds.push(ps.to_string());
        }
        if let Some(df) = f
            .date_from
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sql.push_str(" AND purchase_date >= ?");
            binds.push(df.to_string());
        }
        if let Some(dt) = f
            .date_to
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sql.push_str(" AND purchase_date <= ?");
            binds.push(dt.to_string());
        }
        if let Some(q) = f.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(
                " AND (purchase_no LIKE ? OR supplier_name LIKE ? OR supplier_invoice_no LIKE ? OR notes LIKE ?)",
            );
            let pat = format!("%{q}%");
            binds.push(pat.clone());
            binds.push(pat.clone());
            binds.push(pat.clone());
            binds.push(pat);
        }
        sql.push_str(" ORDER BY purchase_date DESC, created_at DESC");
        let limit = if f.limit <= 0 { 500 } else { f.limit };
        sql.push_str(&format!(" LIMIT {limit}"));

        let mut query = sqlx::query(&sql);
        for b in &binds {
            query = query.bind(b);
        }
        let rows = query.fetch_all(pool).await?;
        Ok(rows.into_iter().map(row_to_purchase).collect())
    }

    pub async fn get_detail(pool: &SqlitePool, id: &str) -> anyhow::Result<Option<PurchaseDetail>> {
        let row = sqlx::query(
            "SELECT id, purchase_no, purchase_date, supplier_id, supplier_name, supplier_invoice_no,
                    status, payment_status, subtotal_amount, tax_rate_bps, tax_amount, grand_total,
                    paid_amount, notes, created_by, created_at, updated_at
             FROM purchases WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(pool)
        .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let purchase = row_to_purchase(r);

        let item_rows = sqlx::query(
            "SELECT id, purchase_id, line_no, product_id, product_name_snapshot, unit_snapshot, qty, unit_cost, line_total, item_note
             FROM purchase_items WHERE purchase_id = ? ORDER BY line_no ASC",
        )
        .bind(id)
        .fetch_all(pool)
        .await?;
        let items = item_rows
            .into_iter()
            .map(|ir| PurchaseItem {
                id: ir.get("id"),
                purchase_id: ir.get("purchase_id"),
                line_no: ir.get("line_no"),
                product_id: ir.get("product_id"),
                product_name_snapshot: ir.get("product_name_snapshot"),
                unit_snapshot: ir.get("unit_snapshot"),
                qty: ir.get("qty"),
                unit_cost: ir.get("unit_cost"),
                line_total: ir.get("line_total"),
                item_note: ir.get("item_note"),
            })
            .collect();

        let pay_rows = sqlx::query(
            "SELECT id, purchase_id, payment_date, amount, method, reference_no, notes, created_by, created_at
             FROM purchase_payments WHERE purchase_id = ? ORDER BY payment_date DESC, created_at DESC",
        )
        .bind(id)
        .fetch_all(pool)
        .await?;
        let payments = pay_rows
            .into_iter()
            .map(|pr| PurchasePayment {
                id: pr.get("id"),
                purchase_id: pr.get("purchase_id"),
                payment_date: pr.get("payment_date"),
                amount: pr.get("amount"),
                method: pr.get("method"),
                reference_no: pr.get("reference_no"),
                notes: pr.get("notes"),
                created_by: pr.get("created_by"),
                created_at: pr.get("created_at"),
            })
            .collect();

        Ok(Some(PurchaseDetail {
            purchase,
            items,
            payments,
        }))
    }

    pub async fn create_purchase(
        pool: &SqlitePool,
        input: CreatePurchaseInput,
        actor_name: &str,
    ) -> anyhow::Result<PurchaseDetail> {
        if input.items.is_empty() {
            return Err(anyhow!("Minimal harus ada 1 item barang pembelian"));
        }
        let date = NaiveDate::parse_from_str(input.purchase_date.trim(), "%Y-%m-%d")
            .context("Format tanggal pembelian harus YYYY-MM-DD")?;

        let (supplier_id, supplier_name) = if let Some(sid) = input
            .supplier_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            if let Some(sup) = SupplierRepo::get_by_id(pool, sid).await? {
                (Some(sup.id), sup.name)
            } else {
                (None, input.supplier_name.trim().to_string())
            }
        } else {
            (None, input.supplier_name.trim().to_string())
        };

        if supplier_name.is_empty() {
            return Err(anyhow!("Nama supplier wajib diisi"));
        }

        let existing_products = ProductRepo::list(pool, None, 50_000)
            .await
            .unwrap_or_default();
        let mut prod_by_key: HashMap<String, (String, String)> = existing_products
            .into_iter()
            .map(|p| (canonical_product_key(&p.name), (p.id, p.name)))
            .collect();

        let mut normalized_items: Vec<CreatePurchaseItemInput> =
            Vec::with_capacity(input.items.len());
        let mut line_key_idx: HashMap<(String, String, i64, String), usize> = HashMap::new();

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
            let raw_unit = item.unit_code.trim().to_uppercase();
            let unit = if raw_unit.is_empty() {
                "PCS".to_string()
            } else {
                raw_unit
            };
            let _ = SettingsRepo::ensure_unit(pool, &unit).await;
            let key = canonical_product_key(&clean_name);

            if let Some((pid, pname)) = prod_by_key.get(&key) {
                if item
                    .product_id
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                {
                    item.product_id = Some(pid.clone());
                }
                item.product_name = pname.clone();
            } else if item
                .product_id
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            {
                let created = ProductRepo::upsert(
                    pool,
                    None,
                    None,
                    &clean_name,
                    &unit,
                    item.unit_cost.max(0),
                    item.unit_cost.max(0),
                )
                .await?;
                prod_by_key.insert(key.clone(), (created.id.clone(), created.name.clone()));
                item.product_id = Some(created.id);
                item.product_name = created.name;
            } else {
                item.product_name = clean_name;
            }
            item.unit_code = unit;

            let dedup_key = (
                key,
                item.unit_code.clone(),
                item.unit_cost,
                item.item_note.trim().to_string(),
            );
            if let Some(&existing_idx) = line_key_idx.get(&dedup_key) {
                normalized_items[existing_idx].qty += item.qty;
            } else {
                line_key_idx.insert(dedup_key, normalized_items.len());
                normalized_items.push(item);
            }
        }

        let mut subtotal: i64 = 0;
        let mut line_rows = Vec::with_capacity(normalized_items.len());
        for (idx, it) in normalized_items.into_iter().enumerate() {
            let line_total = (it.qty * it.unit_cost as f64).round() as i64;
            subtotal += line_total;
            line_rows.push((idx as i32 + 1, it, line_total));
        }

        let tax_amount = ((subtotal as i128 * input.tax_rate_bps as i128) / 10_000) as i64;
        let grand_total = subtotal + tax_amount;
        let status = if input.mark_received {
            "RECEIVED"
        } else {
            "ORDERED"
        };

        let purchase_id = Uuid::new_v4().to_string();
        let purchase_no = Self::next_purchase_no(pool, date).await?;
        let now = Utc::now().to_rfc3339();

        let mut tx = pool.begin().await?;
        sqlx::query(
            "INSERT INTO purchases (
                id, purchase_no, purchase_date, supplier_id, supplier_name, supplier_invoice_no,
                status, payment_status, subtotal_amount, tax_rate_bps, tax_amount, grand_total,
                paid_amount, notes, created_by, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, 'UNPAID', ?, ?, ?, ?, 0, ?, ?, ?, ?)",
        )
        .bind(&purchase_id)
        .bind(&purchase_no)
        .bind(date.format("%Y-%m-%d").to_string())
        .bind(&supplier_id)
        .bind(&supplier_name)
        .bind(input.supplier_invoice_no.trim())
        .bind(status)
        .bind(subtotal)
        .bind(input.tax_rate_bps)
        .bind(tax_amount)
        .bind(grand_total)
        .bind(input.notes.trim())
        .bind(actor_name)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        for (line_no, it, line_total) in &line_rows {
            sqlx::query(
                "INSERT INTO purchase_items (
                    id, purchase_id, line_no, product_id, product_name_snapshot, unit_snapshot, qty, unit_cost, line_total, item_note
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(&purchase_id)
            .bind(line_no)
            .bind(&it.product_id)
            .bind(it.product_name.trim().to_uppercase())
            .bind(&it.unit_code)
            .bind(it.qty)
            .bind(it.unit_cost)
            .bind(line_total)
            .bind(it.item_note.trim())
            .execute(&mut *tx)
            .await?;

            if input.mark_received
                && it.unit_cost > 0
                && let Some(pid) = it.product_id.as_deref()
            {
                sqlx::query("UPDATE products SET buy_price = ?, updated_at = ? WHERE id = ?")
                    .bind(it.unit_cost)
                    .bind(&now)
                    .bind(pid)
                    .execute(&mut *tx)
                    .await?;
            }
        }

        tx.commit().await?;

        if input.mark_received {
            let entry_date = date.format("%Y-%m-%d").to_string();
            for (_line_no, it, _lt) in &line_rows {
                if let Some(pid) = it.product_id.as_deref() {
                    let _ = crate::repo_stock::StockRepo::record_movement(
                        pool,
                        crate::repo_stock::StockMovementInput {
                            entry_date: entry_date.clone(),
                            product_id: pid.to_string(),
                            voucher_type: "PURCHASE_IN".to_string(),
                            voucher_id: purchase_id.clone(),
                            voucher_no: purchase_no.clone(),
                            qty_delta: it.qty,
                            unit_cost_override: Some(it.unit_cost),
                            reason: format!("Pembelian diterima dari {supplier_name}"),
                            notes: it.item_note.clone(),
                            actor_name: actor_name.to_string(),
                        },
                    )
                    .await;
                }
            }
        }

        Self::get_detail(pool, &purchase_id)
            .await?
            .context("Pembelian tidak ditemukan setelah disimpan")
    }

    pub async fn mark_received(pool: &SqlitePool, id: &str) -> anyhow::Result<()> {
        let detail = Self::get_detail(pool, id)
            .await?
            .context("Pembelian tidak ditemukan")?;
        if detail.purchase.status == "CANCELLED" {
            return Err(anyhow!(
                "Pembelian yang sudah dibatalkan tidak bisa diterima"
            ));
        }
        if detail.purchase.status == "RECEIVED" {
            return Ok(());
        }
        let now = Utc::now().to_rfc3339();
        let mut tx = pool.begin().await?;
        sqlx::query("UPDATE purchases SET status = 'RECEIVED', updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(id)
            .execute(&mut *tx)
            .await?;

        for it in &detail.items {
            if it.unit_cost > 0
                && let Some(pid) = it.product_id.as_deref()
            {
                sqlx::query("UPDATE products SET buy_price = ?, updated_at = ? WHERE id = ?")
                    .bind(it.unit_cost)
                    .bind(&now)
                    .bind(pid)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        tx.commit().await?;

        for it in &detail.items {
            if let Some(pid) = it.product_id.as_deref() {
                let _ = crate::repo_stock::StockRepo::record_movement(
                    pool,
                    crate::repo_stock::StockMovementInput {
                        entry_date: detail.purchase.purchase_date.clone(),
                        product_id: pid.to_string(),
                        voucher_type: "PURCHASE_IN".to_string(),
                        voucher_id: detail.purchase.id.clone(),
                        voucher_no: detail.purchase.purchase_no.clone(),
                        qty_delta: it.qty,
                        unit_cost_override: Some(it.unit_cost),
                        reason: format!("Barang diterima dari {}", detail.purchase.supplier_name),
                        notes: it.item_note.clone(),
                        actor_name: "Sistem Pembelian".to_string(),
                    },
                )
                .await;
            }
        }
        Ok(())
    }

    pub async fn record_payment(
        pool: &SqlitePool,
        id: &str,
        input: RecordPurchasePaymentInput,
        actor_name: &str,
    ) -> anyhow::Result<()> {
        if input.amount <= 0 {
            return Err(anyhow!("Nominal pembayaran harus lebih dari 0"));
        }
        let detail = Self::get_detail(pool, id)
            .await?
            .context("Pembelian tidak ditemukan")?;
        if detail.purchase.status == "CANCELLED" {
            return Err(anyhow!(
                "Tidak bisa mencatat pembayaran pada pembelian yang dibatalkan"
            ));
        }
        let date = NaiveDate::parse_from_str(input.payment_date.trim(), "%Y-%m-%d")
            .context("Format tanggal bayar harus YYYY-MM-DD")?;
        let new_paid = detail.purchase.paid_amount + input.amount;
        let pay_status = if new_paid >= detail.purchase.grand_total {
            "PAID"
        } else if new_paid > 0 {
            "PARTIAL"
        } else {
            "UNPAID"
        };
        let now = Utc::now().to_rfc3339();
        let mut tx = pool.begin().await?;
        sqlx::query(
            "INSERT INTO purchase_payments (id, purchase_id, payment_date, amount, method, reference_no, notes, created_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(id)
        .bind(date.format("%Y-%m-%d").to_string())
        .bind(input.amount)
        .bind(input.method.trim())
        .bind(input.reference_no.trim())
        .bind(input.notes.trim())
        .bind(actor_name)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE purchases SET paid_amount = ?, payment_status = ?, updated_at = ? WHERE id = ?",
        )
        .bind(new_paid)
        .bind(pay_status)
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn recalculate_payment_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        purchase_id: &str,
        now: &str,
    ) -> anyhow::Result<(i64, String)> {
        let grand_total: i64 = sqlx::query_scalar("SELECT grand_total FROM purchases WHERE id = ?")
            .bind(purchase_id)
            .fetch_optional(&mut **tx)
            .await?
            .context("Pembelian tidak ditemukan")?;

        let new_paid: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(amount), 0) FROM purchase_payments WHERE purchase_id = ?",
        )
        .bind(purchase_id)
        .fetch_one(&mut **tx)
        .await?;

        let pay_status = if new_paid >= grand_total && grand_total > 0 {
            "PAID"
        } else if new_paid > 0 {
            "PARTIAL"
        } else {
            "UNPAID"
        };

        sqlx::query(
            "UPDATE purchases SET paid_amount = ?, payment_status = ?, updated_at = ? WHERE id = ?",
        )
        .bind(new_paid)
        .bind(pay_status)
        .bind(now)
        .bind(purchase_id)
        .execute(&mut **tx)
        .await?;

        Ok((new_paid, pay_status.to_string()))
    }

    pub async fn update_payment(
        pool: &SqlitePool,
        purchase_id: &str,
        payment_id: &str,
        input: RecordPurchasePaymentInput,
    ) -> anyhow::Result<(i64, i64)> {
        if input.amount <= 0 {
            return Err(anyhow!("Nominal pembayaran harus lebih dari 0"));
        }
        let date = NaiveDate::parse_from_str(input.payment_date.trim(), "%Y-%m-%d")
            .context("Format tanggal bayar harus YYYY-MM-DD")?;
        let now = Utc::now().to_rfc3339();
        let mut tx = pool.begin().await?;

        let status: String = sqlx::query_scalar("SELECT status FROM purchases WHERE id = ?")
            .bind(purchase_id)
            .fetch_optional(&mut *tx)
            .await?
            .context("Pembelian tidak ditemukan")?;
        if status == "CANCELLED" {
            return Err(anyhow!(
                "Tidak bisa mengubah pembayaran pada pembelian yang dibatalkan"
            ));
        }

        let old_amount: i64 = sqlx::query_scalar(
            "SELECT amount FROM purchase_payments WHERE id = ? AND purchase_id = ?",
        )
        .bind(payment_id)
        .bind(purchase_id)
        .fetch_optional(&mut *tx)
        .await?
        .context("Data pembayaran supplier tidak ditemukan")?;

        sqlx::query(
            "UPDATE purchase_payments SET
                payment_date = ?, amount = ?, method = ?, reference_no = ?, notes = ?
             WHERE id = ? AND purchase_id = ?",
        )
        .bind(date.format("%Y-%m-%d").to_string())
        .bind(input.amount)
        .bind(input.method.trim().to_uppercase())
        .bind(input.reference_no.trim())
        .bind(input.notes.trim())
        .bind(payment_id)
        .bind(purchase_id)
        .execute(&mut *tx)
        .await?;

        let (new_paid, _) = Self::recalculate_payment_tx(&mut tx, purchase_id, &now).await?;
        tx.commit().await?;
        Ok((old_amount, new_paid))
    }

    pub async fn delete_payment(
        pool: &SqlitePool,
        purchase_id: &str,
        payment_id: &str,
    ) -> anyhow::Result<(i64, i64)> {
        let now = Utc::now().to_rfc3339();
        let mut tx = pool.begin().await?;

        let status: String = sqlx::query_scalar("SELECT status FROM purchases WHERE id = ?")
            .bind(purchase_id)
            .fetch_optional(&mut *tx)
            .await?
            .context("Pembelian tidak ditemukan")?;
        if status == "CANCELLED" {
            return Err(anyhow!(
                "Tidak bisa menghapus pembayaran pada pembelian yang dibatalkan"
            ));
        }

        let old_amount: i64 = sqlx::query_scalar(
            "SELECT amount FROM purchase_payments WHERE id = ? AND purchase_id = ?",
        )
        .bind(payment_id)
        .bind(purchase_id)
        .fetch_optional(&mut *tx)
        .await?
        .context("Data pembayaran supplier tidak ditemukan")?;

        sqlx::query("DELETE FROM purchase_payments WHERE id = ? AND purchase_id = ?")
            .bind(payment_id)
            .bind(purchase_id)
            .execute(&mut *tx)
            .await?;

        let (new_paid, _) = Self::recalculate_payment_tx(&mut tx, purchase_id, &now).await?;
        tx.commit().await?;
        Ok((old_amount, new_paid))
    }

    pub async fn cancel_purchase(pool: &SqlitePool, id: &str) -> anyhow::Result<()> {
        let detail = Self::get_detail(pool, id)
            .await?
            .context("Pembelian tidak ditemukan")?;
        if detail.purchase.status == "CANCELLED" {
            return Ok(());
        }
        if detail.purchase.paid_amount > 0 {
            return Err(anyhow!(
                "Pembelian yang sudah memiliki pembayaran tidak dapat dibatalkan"
            ));
        }
        let was_received = detail.purchase.status == "RECEIVED";
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE purchases SET status = 'CANCELLED', updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;

        if was_received {
            let today = Utc::now().format("%Y-%m-%d").to_string();
            for it in &detail.items {
                if let Some(pid) = it.product_id.as_deref() {
                    let _ = crate::repo_stock::StockRepo::record_movement(
                        pool,
                        crate::repo_stock::StockMovementInput {
                            entry_date: today.clone(),
                            product_id: pid.to_string(),
                            voucher_type: "PURCHASE_CANCEL".to_string(),
                            voucher_id: detail.purchase.id.clone(),
                            voucher_no: detail.purchase.purchase_no.clone(),
                            qty_delta: -it.qty,
                            unit_cost_override: Some(it.unit_cost),
                            reason: format!(
                                "Pembatalan pembelian dari {}",
                                detail.purchase.supplier_name
                            ),
                            notes: it.item_note.clone(),
                            actor_name: "Sistem Pembelian".to_string(),
                        },
                    )
                    .await;
                }
            }
        }
        Ok(())
    }
}

fn row_to_purchase(r: sqlx::sqlite::SqliteRow) -> Purchase {
    let grand_total: i64 = r.get("grand_total");
    let paid_amount: i64 = r.get("paid_amount");
    Purchase {
        id: r.get("id"),
        purchase_no: r.get("purchase_no"),
        purchase_date: r.get("purchase_date"),
        supplier_id: r.get("supplier_id"),
        supplier_name: r.get("supplier_name"),
        supplier_invoice_no: r.get("supplier_invoice_no"),
        status: r.get("status"),
        payment_status: r.get("payment_status"),
        subtotal_amount: r.get("subtotal_amount"),
        tax_rate_bps: r.get("tax_rate_bps"),
        tax_amount: r.get("tax_amount"),
        grand_total,
        paid_amount,
        remaining_amount: (grand_total - paid_amount).max(0),
        notes: r.get("notes"),
        created_by: r.get("created_by"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    }
}

pub struct SupplierQuoteRepo;

impl SupplierQuoteRepo {
    pub async fn upsert(
        pool: &SqlitePool,
        product_id: &str,
        supplier_id: Option<&str>,
        supplier_name: &str,
        unit_price: i64,
        notes: &str,
        updated_by: &str,
    ) -> anyhow::Result<()> {
        Self::upsert_with_bulk(
            pool,
            product_id,
            supplier_id,
            supplier_name,
            unit_price,
            0.0,
            0,
            0,
            notes,
            updated_by,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_with_bulk(
        pool: &SqlitePool,
        product_id: &str,
        supplier_id: Option<&str>,
        supplier_name: &str,
        unit_price: i64,
        bulk_min_qty: f64,
        bulk_discount_bps: i32,
        bulk_discount_amount: i64,
        notes: &str,
        updated_by: &str,
    ) -> anyhow::Result<()> {
        let pid = product_id.trim();
        if pid.is_empty() {
            return Err(anyhow!("Barang wajib dipilih"));
        }
        if unit_price <= 0 {
            return Err(anyhow!("Harga beli dari toko/supplier harus lebih dari 0"));
        }
        let prod_exists: Option<String> =
            sqlx::query_scalar("SELECT id FROM products WHERE id = ? AND is_active = 1")
                .bind(pid)
                .fetch_optional(pool)
                .await?;
        if prod_exists.is_none() {
            return Err(anyhow!("Produk tidak ditemukan atau tidak aktif"));
        }

        let resolved_sup_id = if let Some(sid) =
            supplier_id.map(|s| s.trim()).filter(|s| !s.is_empty())
        {
            let exists: Option<String> =
                sqlx::query_scalar("SELECT id FROM suppliers WHERE id = ?")
                    .bind(sid)
                    .fetch_optional(pool)
                    .await?;
            exists.context("Supplier tidak ditemukan")?
        } else {
            let sname = supplier_name.trim();
            if sname.is_empty() {
                return Err(anyhow!("Pilih toko/supplier atau ketik nama toko baru"));
            }
            let existing: Option<String> = sqlx::query_scalar(
                "SELECT id FROM suppliers WHERE LOWER(TRIM(name)) = LOWER(TRIM(?)) LIMIT 1",
            )
            .bind(sname)
            .fetch_optional(pool)
            .await?;
            if let Some(eid) = existing {
                eid
            } else {
                let sup = SupplierRepo::upsert(pool, None, None, sname, "", "", "", "", "").await?;
                sup.id
            }
        };

        let clean_min_qty = if bulk_min_qty > 0.0 {
            bulk_min_qty
        } else {
            0.0
        };
        let clean_bps = bulk_discount_bps.clamp(0, 10_000);
        let clean_disc_amt = bulk_discount_amount.max(0);
        let now = Utc::now().to_rfc3339();
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO supplier_price_quotes
             (id, product_id, supplier_id, unit_price, bulk_min_qty, bulk_discount_bps, bulk_discount_amount, notes, updated_by, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(product_id, supplier_id) DO UPDATE SET
                unit_price = excluded.unit_price,
                bulk_min_qty = excluded.bulk_min_qty,
                bulk_discount_bps = excluded.bulk_discount_bps,
                bulk_discount_amount = excluded.bulk_discount_amount,
                notes = excluded.notes,
                updated_by = excluded.updated_by,
                updated_at = excluded.updated_at",
        )
        .bind(&id)
        .bind(pid)
        .bind(&resolved_sup_id)
        .bind(unit_price)
        .bind(clean_min_qty)
        .bind(clean_bps)
        .bind(clean_disc_amt)
        .bind(notes.trim())
        .bind(updated_by.trim())
        .bind(&now)
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn delete(pool: &SqlitePool, id: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM supplier_price_quotes WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Returns ALL active suppliers merged with their quote (if any) for a given product,
    /// computed at `sim_qty` so bulk-qty discounts automatically determine the cheapest store.
    pub async fn list_matrix_for_product(
        pool: &SqlitePool,
        product_id: &str,
        unit_code: &str,
        sim_qty: f64,
    ) -> anyhow::Result<Vec<SupplierMatrixRow>> {
        let suppliers = SupplierRepo::list(pool, None).await?;
        let rows = sqlx::query(
            "SELECT id, supplier_id, unit_price,
                    CAST(bulk_min_qty AS REAL) AS bulk_min_qty,
                    bulk_discount_bps, bulk_discount_amount,
                    notes, updated_by
             FROM supplier_price_quotes
             WHERE product_id = ?",
        )
        .bind(product_id)
        .fetch_all(pool)
        .await?;

        struct SavedQ {
            id: String,
            unit_price: i64,
            bulk_min_qty: f64,
            bulk_discount_bps: i32,
            bulk_discount_amount: i64,
            notes: String,
            updated_by: String,
        }
        let mut by_sup: HashMap<String, SavedQ> = HashMap::new();
        for r in rows {
            by_sup.insert(
                r.get::<String, _>("supplier_id"),
                SavedQ {
                    id: r.get("id"),
                    unit_price: r.get("unit_price"),
                    bulk_min_qty: r.try_get::<f64, _>("bulk_min_qty").unwrap_or(0.0),
                    bulk_discount_bps: r.get("bulk_discount_bps"),
                    bulk_discount_amount: r.get("bulk_discount_amount"),
                    notes: r.get("notes"),
                    updated_by: r.get("updated_by"),
                },
            );
        }

        let mut matrix: Vec<SupplierMatrixRow> = Vec::with_capacity(suppliers.len());
        for s in suppliers {
            if let Some(q) = by_sup.remove(&s.id) {
                let (bulk_unit_price, has_bulk, label, bulk_applied, eff_price, eff_total) =
                    compute_bulk_quote_metrics(
                        q.unit_price,
                        q.bulk_min_qty,
                        q.bulk_discount_bps,
                        q.bulk_discount_amount,
                        unit_code,
                        sim_qty,
                    );
                let pct_str = if q.bulk_discount_bps <= 0 {
                    String::new()
                } else if q.bulk_discount_bps % 100 == 0 {
                    format!("{}", q.bulk_discount_bps / 100)
                } else {
                    format!("{:.2}", q.bulk_discount_bps as f64 / 100.0)
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_string()
                };
                matrix.push(SupplierMatrixRow {
                    supplier_id: s.id,
                    supplier_code: s.code,
                    supplier_name: s.name,
                    supplier_phone: s.phone,
                    supplier_city: s.city,
                    quote_id: Some(q.id),
                    unit_price: q.unit_price,
                    bulk_min_qty: q.bulk_min_qty,
                    bulk_discount_bps: q.bulk_discount_bps,
                    bulk_discount_pct_str: pct_str,
                    bulk_discount_amount: q.bulk_discount_amount,
                    bulk_unit_price,
                    has_bulk_discount: has_bulk,
                    bulk_discount_label: label,
                    bulk_applied,
                    effective_price: eff_price,
                    effective_total: eff_total,
                    is_cheapest: false,
                    diff_from_cheapest: 0,
                    notes: q.notes,
                    updated_by: q.updated_by,
                });
            } else {
                matrix.push(SupplierMatrixRow {
                    supplier_id: s.id,
                    supplier_code: s.code,
                    supplier_name: s.name,
                    supplier_phone: s.phone,
                    supplier_city: s.city,
                    quote_id: None,
                    unit_price: 0,
                    bulk_min_qty: 0.0,
                    bulk_discount_bps: 0,
                    bulk_discount_pct_str: String::new(),
                    bulk_discount_amount: 0,
                    bulk_unit_price: 0,
                    has_bulk_discount: false,
                    bulk_discount_label: String::new(),
                    bulk_applied: false,
                    effective_price: 0,
                    effective_total: 0,
                    is_cheapest: false,
                    diff_from_cheapest: 0,
                    notes: String::new(),
                    updated_by: String::new(),
                });
            }
        }

        // Quoted stores first sorted by effective_price ASC, then unquoted stores alphabetically
        matrix.sort_by(|a, b| {
            let a_has = a.unit_price > 0;
            let b_has = b.unit_price > 0;
            b_has
                .cmp(&a_has)
                .then_with(|| {
                    if a_has {
                        a.effective_price.cmp(&b.effective_price)
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| a.supplier_name.cmp(&b.supplier_name))
        });

        if let Some(min_eff) = matrix
            .iter()
            .filter(|m| m.unit_price > 0)
            .map(|m| m.effective_price)
            .min()
        {
            for m in &mut matrix {
                if m.unit_price > 0 {
                    m.is_cheapest = m.effective_price == min_eff;
                    m.diff_from_cheapest = (m.effective_price - min_eff).max(0);
                }
            }
        }

        Ok(matrix)
    }

    pub async fn list_comparisons(
        pool: &SqlitePool,
        search: Option<&str>,
    ) -> anyhow::Result<Vec<ProductPriceComparison>> {
        Self::list_comparisons_for_qty(pool, search, 1.0).await
    }

    pub async fn list_comparisons_for_qty(
        pool: &SqlitePool,
        search: Option<&str>,
        sim_qty: f64,
    ) -> anyhow::Result<Vec<ProductPriceComparison>> {
        let q_str = search.map(|s| s.trim()).filter(|s| !s.is_empty());
        let rows = if let Some(s) = q_str {
            let pat = format!("%{s}%");
            sqlx::query(
                "SELECT q.id, q.product_id, p.name AS product_name, p.sku AS product_sku, p.unit_code,
                        q.supplier_id, s.name AS supplier_name, q.unit_price,
                        CAST(q.bulk_min_qty AS REAL) AS bulk_min_qty,
                        q.bulk_discount_bps, q.bulk_discount_amount,
                        q.notes, q.updated_by, q.updated_at
                 FROM supplier_price_quotes q
                 JOIN products p ON p.id = q.product_id
                 JOIN suppliers s ON s.id = q.supplier_id
                 WHERE p.is_active = 1
                   AND (p.name LIKE ? OR p.sku LIKE ? OR s.name LIKE ?)
                 ORDER BY p.name ASC, q.unit_price ASC, s.name ASC",
            )
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .fetch_all(pool)
            .await?
        } else {
            sqlx::query(
                "SELECT q.id, q.product_id, p.name AS product_name, p.sku AS product_sku, p.unit_code,
                        q.supplier_id, s.name AS supplier_name, q.unit_price,
                        CAST(q.bulk_min_qty AS REAL) AS bulk_min_qty,
                        q.bulk_discount_bps, q.bulk_discount_amount,
                        q.notes, q.updated_by, q.updated_at
                 FROM supplier_price_quotes q
                 JOIN products p ON p.id = q.product_id
                 JOIN suppliers s ON s.id = q.supplier_id
                 WHERE p.is_active = 1
                 ORDER BY p.name ASC, q.unit_price ASC, s.name ASC",
            )
            .fetch_all(pool)
            .await?
        };

        let mut grouped: Vec<ProductPriceComparison> = Vec::new();
        let mut idx_map: HashMap<String, usize> = HashMap::new();

        for r in rows {
            let pid: String = r.get("product_id");
            let unit_code: String = r.get("unit_code");
            let unit_price: i64 = r.get("unit_price");
            let bulk_min_qty: f64 = r.try_get::<f64, _>("bulk_min_qty").unwrap_or(0.0);
            let bulk_discount_bps: i32 = r.get("bulk_discount_bps");
            let bulk_discount_amount: i64 = r.get("bulk_discount_amount");
            let (bulk_unit_price, has_bulk, label, _applied, eff_price, eff_total) =
                compute_bulk_quote_metrics(
                    unit_price,
                    bulk_min_qty,
                    bulk_discount_bps,
                    bulk_discount_amount,
                    &unit_code,
                    sim_qty,
                );
            let quote = SupplierPriceQuote {
                id: r.get("id"),
                product_id: pid.clone(),
                product_name: r.get("product_name"),
                product_sku: r.get("product_sku"),
                unit_code,
                supplier_id: r.get("supplier_id"),
                supplier_name: r.get("supplier_name"),
                unit_price,
                bulk_min_qty,
                bulk_discount_bps,
                bulk_discount_amount,
                bulk_unit_price,
                has_bulk_discount: has_bulk,
                bulk_discount_label: label,
                effective_price: eff_price,
                effective_total: eff_total,
                notes: r.get("notes"),
                updated_by: r.get("updated_by"),
                updated_at: r.get("updated_at"),
                is_cheapest: false,
                diff_from_cheapest: 0,
            };
            if let Some(&idx) = idx_map.get(&pid) {
                grouped[idx].quotes.push(quote);
            } else {
                let idx = grouped.len();
                idx_map.insert(pid.clone(), idx);
                grouped.push(ProductPriceComparison {
                    product_id: pid,
                    product_name: quote.product_name.clone(),
                    product_sku: quote.product_sku.clone(),
                    unit_code: quote.unit_code.clone(),
                    quotes: vec![quote],
                    cheapest_quote: None,
                    highest_price: 0,
                    potential_savings: 0,
                });
            }
        }

        for comp in &mut grouped {
            comp.quotes.sort_by(|a, b| {
                a.effective_price
                    .cmp(&b.effective_price)
                    .then_with(|| a.supplier_name.cmp(&b.supplier_name))
            });
            if let (Some(min_q), Some(max_q)) = (
                comp.quotes.iter().map(|q| q.effective_price).min(),
                comp.quotes.iter().map(|q| q.effective_price).max(),
            ) {
                for q in &mut comp.quotes {
                    q.is_cheapest = q.effective_price == min_q;
                    q.diff_from_cheapest = (q.effective_price - min_q).max(0);
                }
                comp.cheapest_quote = comp.quotes.first().cloned();
                comp.highest_price = max_q;
                comp.potential_savings = (max_q - min_q).max(0);
            }
        }

        Ok(grouped)
    }

    pub async fn list_by_supplier(
        pool: &SqlitePool,
        supplier_id: &str,
    ) -> anyhow::Result<Vec<SupplierPriceQuote>> {
        let rows = sqlx::query(
            "SELECT q.id, q.product_id, p.name AS product_name, p.sku AS product_sku, p.unit_code,
                    q.supplier_id, s.name AS supplier_name, q.unit_price,
                    CAST(q.bulk_min_qty AS REAL) AS bulk_min_qty,
                    q.bulk_discount_bps, q.bulk_discount_amount,
                    q.notes, q.updated_by, q.updated_at
             FROM supplier_price_quotes q
             JOIN products p ON p.id = q.product_id
             JOIN suppliers s ON s.id = q.supplier_id
             WHERE q.supplier_id = ? AND p.is_active = 1
             ORDER BY p.name ASC",
        )
        .bind(supplier_id)
        .fetch_all(pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let unit_code: String = r.get("unit_code");
            let unit_price: i64 = r.get("unit_price");
            let bulk_min_qty: f64 = r.try_get::<f64, _>("bulk_min_qty").unwrap_or(0.0);
            let bulk_discount_bps: i32 = r.get("bulk_discount_bps");
            let bulk_discount_amount: i64 = r.get("bulk_discount_amount");
            let (bulk_unit_price, has_bulk, label, _applied, eff_price, eff_total) =
                compute_bulk_quote_metrics(
                    unit_price,
                    bulk_min_qty,
                    bulk_discount_bps,
                    bulk_discount_amount,
                    &unit_code,
                    1.0,
                );
            out.push(SupplierPriceQuote {
                id: r.get("id"),
                product_id: r.get("product_id"),
                product_name: r.get("product_name"),
                product_sku: r.get("product_sku"),
                unit_code,
                supplier_id: r.get("supplier_id"),
                supplier_name: r.get("supplier_name"),
                unit_price,
                bulk_min_qty,
                bulk_discount_bps,
                bulk_discount_amount,
                bulk_unit_price,
                has_bulk_discount: has_bulk,
                bulk_discount_label: label,
                effective_price: eff_price,
                effective_total: eff_total,
                notes: r.get("notes"),
                updated_by: r.get("updated_by"),
                updated_at: r.get("updated_at"),
                is_cheapest: false,
                diff_from_cheapest: 0,
            });
        }
        Ok(out)
    }
}

#[derive(Debug, Clone)]
pub struct CreateInquiryItemInput {
    pub product_id: Option<String>,
    pub product_name: String,
    pub unit_code: String,
    pub requested_qty: f64,
    pub item_note: String,
}

#[derive(Debug, Clone)]
pub struct CreateInquiryInput {
    pub title: String,
    pub inquiry_date: String,
    pub deadline_date: String,
    pub notes: String,
    pub items: Vec<CreateInquiryItemInput>,
    pub supplier_ids: Vec<String>,
    pub invite_all_suppliers: bool,
}

#[derive(Debug, Clone)]
pub struct SubmitRfqItemInput {
    pub inquiry_item_id: String,
    pub unit_price: i64,
    pub bulk_min_qty: f64,
    pub bulk_discount_bps: i32,
    pub bulk_discount_amount: i64,
    pub notes: String,
}

#[derive(Debug, Clone)]
pub struct SubmitRfqResponseInput {
    pub supplier_pic_name: String,
    pub supplier_notes: String,
    pub items: Vec<SubmitRfqItemInput>,
}

#[derive(Debug, Clone)]
pub struct SubmittedRfqSummary {
    pub inquiry_id: String,
    pub rfq_no: String,
    pub supplier_id: String,
    pub supplier_name: String,
    pub quoted_items_count: usize,
    pub synced_quotes_count: usize,
}

fn clean_wa_phone_rfq(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        String::new()
    } else if let Some(rest) = digits.strip_prefix('0') {
        format!("62{rest}")
    } else if digits.starts_with("62") {
        digits
    } else {
        format!("62{digits}")
    }
}

fn encode_wa_text_rfq(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

pub struct SupplierInquiryRepo;

impl SupplierInquiryRepo {
    pub async fn next_rfq_no(pool: &SqlitePool, date: NaiveDate) -> anyhow::Result<String> {
        let width = SettingsRepo::get_company(pool)
            .await
            .map(|s| s.doc_seq_digits.clamp(3, 8) as usize)
            .unwrap_or(5);
        let prefix = format!("RFQ-{}-", date.format("%Y"));
        let rows = sqlx::query("SELECT rfq_no FROM supplier_inquiries WHERE rfq_no LIKE ?")
            .bind(format!("{prefix}%"))
            .fetch_all(pool)
            .await?;
        let mut max_seq = 0i64;
        for r in rows {
            let no: String = r.get("rfq_no");
            if let Some(tail) = no.strip_prefix(&prefix)
                && let Ok(n) = tail.parse::<i64>()
            {
                max_seq = max_seq.max(n);
            }
        }
        Ok(format!("{prefix}{:0width$}", max_seq + 1))
    }

    pub async fn create_inquiry(
        pool: &SqlitePool,
        input: CreateInquiryInput,
        actor_name: &str,
    ) -> anyhow::Result<String> {
        let title = input.title.trim();
        if title.is_empty() {
            return Err(anyhow!("Judul permintaan harga (RFQ) wajib diisi"));
        }
        if input.items.is_empty() {
            return Err(anyhow!("Minimal harus ada 1 item barang pada inquiry"));
        }

        let date = NaiveDate::parse_from_str(input.inquiry_date.trim(), "%Y-%m-%d")
            .unwrap_or_else(|_| Utc::now().date_naive());
        let rfq_no = Self::next_rfq_no(pool, date).await?;
        let now = Utc::now().to_rfc3339();
        let inquiry_id = Uuid::new_v4().to_string();

        // Resolve supplier IDs to invite
        let mut target_supplier_ids: Vec<String> = if input.invite_all_suppliers {
            SupplierRepo::list(pool, None)
                .await?
                .into_iter()
                .map(|s| s.id)
                .collect()
        } else {
            input
                .supplier_ids
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        target_supplier_ids.sort();
        target_supplier_ids.dedup();
        if target_supplier_ids.is_empty() {
            return Err(anyhow!(
                "Pilih minimal 1 supplier (atau centang Semua Supplier Aktif)"
            ));
        }

        // Normalize / auto-create products in Master Barang (ALL CAPS) so submitted quotes sync directly
        let existing_prods = ProductRepo::list(pool, None, 10_000).await?;
        let mut prod_by_key: HashMap<String, (String, String)> = HashMap::new();
        for p in existing_prods {
            prod_by_key.insert(canonical_product_key(&p.name), (p.id, p.name));
        }

        let mut prepared_items: Vec<(i32, Option<String>, String, String, f64, String)> =
            Vec::new();
        for (idx, it) in input.items.into_iter().enumerate() {
            let clean_name = clean_product_display_name(&it.product_name);
            if clean_name.is_empty() {
                continue;
            }
            let unit = SettingsRepo::ensure_unit(pool, &it.unit_code).await?;
            let qty = if it.requested_qty > 0.0 {
                it.requested_qty
            } else {
                1.0
            };
            let key = canonical_product_key(&clean_name);
            let (pid, final_name) =
                if let Some(ex_pid) = it.product_id.as_deref().filter(|s| !s.trim().is_empty()) {
                    (Some(ex_pid.to_string()), clean_name)
                } else if let Some((found_id, found_name)) = prod_by_key.get(&key) {
                    (Some(found_id.clone()), found_name.clone())
                } else {
                    let created =
                        ProductRepo::upsert(pool, None, None, &clean_name, &unit, 0, 0).await?;
                    prod_by_key.insert(key, (created.id.clone(), created.name.clone()));
                    (Some(created.id), created.name)
                };
            prepared_items.push((
                idx as i32 + 1,
                pid,
                final_name,
                unit,
                qty,
                it.item_note.trim().to_string(),
            ));
        }
        if prepared_items.is_empty() {
            return Err(anyhow!("Minimal harus ada 1 nama barang yang valid"));
        }

        let mut tx = pool.begin().await?;
        sqlx::query(
            "INSERT INTO supplier_inquiries (
                id, rfq_no, title, inquiry_date, deadline_date, status, notes, created_by, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, 'OPEN', ?, ?, ?, ?)",
        )
        .bind(&inquiry_id)
        .bind(&rfq_no)
        .bind(title)
        .bind(date.format("%Y-%m-%d").to_string())
        .bind(input.deadline_date.trim())
        .bind(input.notes.trim())
        .bind(actor_name)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        for (line_no, pid, pname, unit, qty, note) in prepared_items {
            sqlx::query(
                "INSERT INTO supplier_inquiry_items (
                    id, inquiry_id, line_no, product_id, product_name_snapshot, unit_snapshot, requested_qty, item_note
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(&inquiry_id)
            .bind(line_no)
            .bind(pid)
            .bind(pname)
            .bind(unit)
            .bind(qty)
            .bind(note)
            .execute(&mut *tx)
            .await?;
        }

        for sid in target_supplier_ids {
            let invite_id = Uuid::new_v4().to_string();
            let token = Uuid::new_v4().simple().to_string();
            sqlx::query(
                "INSERT OR IGNORE INTO supplier_inquiry_invites (
                    id, inquiry_id, supplier_id, public_token, status, submitted_at,
                    supplier_pic_name, supplier_notes, created_at, updated_at
                ) VALUES (?, ?, ?, ?, 'PENDING', '', '', '', ?, ?)",
            )
            .bind(&invite_id)
            .bind(&inquiry_id)
            .bind(&sid)
            .bind(&token)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(inquiry_id)
    }

    pub async fn add_invite(
        pool: &SqlitePool,
        inquiry_id: &str,
        supplier_id: &str,
    ) -> anyhow::Result<String> {
        let now = Utc::now().to_rfc3339();
        if let Some(existing) = sqlx::query_scalar::<_, String>(
            "SELECT public_token FROM supplier_inquiry_invites WHERE inquiry_id = ? AND supplier_id = ?",
        )
        .bind(inquiry_id)
        .bind(supplier_id)
        .fetch_optional(pool)
        .await?
        {
            return Ok(existing);
        }
        let invite_id = Uuid::new_v4().to_string();
        let token = Uuid::new_v4().simple().to_string();
        sqlx::query(
            "INSERT INTO supplier_inquiry_invites (
                id, inquiry_id, supplier_id, public_token, status, submitted_at,
                supplier_pic_name, supplier_notes, created_at, updated_at
            ) VALUES (?, ?, ?, ?, 'PENDING', '', '', '', ?, ?)",
        )
        .bind(&invite_id)
        .bind(inquiry_id)
        .bind(supplier_id)
        .bind(&token)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;
        Ok(token)
    }

    pub async fn set_status(
        pool: &SqlitePool,
        inquiry_id: &str,
        status: &str,
    ) -> anyhow::Result<()> {
        let normalized = match status.trim().to_uppercase().as_str() {
            "CLOSED" => "CLOSED",
            _ => "OPEN",
        };
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE supplier_inquiries SET status = ?, updated_at = ? WHERE id = ?")
            .bind(normalized)
            .bind(&now)
            .bind(inquiry_id)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn list(pool: &SqlitePool) -> anyhow::Result<Vec<SupplierInquiry>> {
        let rows = sqlx::query(
            "SELECT q.id, q.rfq_no, q.title, q.inquiry_date, q.deadline_date, q.status,
                    q.notes, q.created_by, q.created_at, q.updated_at,
                    (SELECT COUNT(*) FROM supplier_inquiry_items i WHERE i.inquiry_id = q.id) AS item_count,
                    (SELECT COUNT(*) FROM supplier_inquiry_invites v WHERE v.inquiry_id = q.id) AS invite_count,
                    (SELECT COUNT(*) FROM supplier_inquiry_invites v WHERE v.inquiry_id = q.id AND v.status = 'SUBMITTED') AS response_count
             FROM supplier_inquiries q
             ORDER BY q.created_at DESC",
        )
        .fetch_all(pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| SupplierInquiry {
                id: r.get("id"),
                rfq_no: r.get("rfq_no"),
                title: r.get("title"),
                inquiry_date: r.get("inquiry_date"),
                deadline_date: r.get("deadline_date"),
                status: r.get("status"),
                notes: r.get("notes"),
                created_by: r.get("created_by"),
                item_count: r.get("item_count"),
                invite_count: r.get("invite_count"),
                response_count: r.get("response_count"),
                created_at: r.get("created_at"),
                updated_at: r.get("updated_at"),
            })
            .collect())
    }

    pub async fn get_detail(
        pool: &SqlitePool,
        inquiry_id: &str,
        base_url: &str,
        company_name: &str,
    ) -> anyhow::Result<Option<SupplierInquiryDetail>> {
        let row = sqlx::query(
            "SELECT q.id, q.rfq_no, q.title, q.inquiry_date, q.deadline_date, q.status,
                    q.notes, q.created_by, q.created_at, q.updated_at,
                    (SELECT COUNT(*) FROM supplier_inquiry_items i WHERE i.inquiry_id = q.id) AS item_count,
                    (SELECT COUNT(*) FROM supplier_inquiry_invites v WHERE v.inquiry_id = q.id) AS invite_count,
                    (SELECT COUNT(*) FROM supplier_inquiry_invites v WHERE v.inquiry_id = q.id AND v.status = 'SUBMITTED') AS response_count
             FROM supplier_inquiries q
             WHERE q.id = ?",
        )
        .bind(inquiry_id)
        .fetch_optional(pool)
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };

        let inquiry = SupplierInquiry {
            id: r.get("id"),
            rfq_no: r.get("rfq_no"),
            title: r.get("title"),
            inquiry_date: r.get("inquiry_date"),
            deadline_date: r.get("deadline_date"),
            status: r.get("status"),
            notes: r.get("notes"),
            created_by: r.get("created_by"),
            item_count: r.get("item_count"),
            invite_count: r.get("invite_count"),
            response_count: r.get("response_count"),
            created_at: r.get("created_at"),
            updated_at: r.get("updated_at"),
        };

        let item_rows = sqlx::query(
            "SELECT id, inquiry_id, line_no, product_id, product_name_snapshot, unit_snapshot,
                    CAST(requested_qty AS REAL) AS requested_qty, item_note
             FROM supplier_inquiry_items
             WHERE inquiry_id = ?
             ORDER BY line_no ASC",
        )
        .bind(inquiry_id)
        .fetch_all(pool)
        .await?;

        let items: Vec<SupplierInquiryItem> = item_rows
            .into_iter()
            .map(|ir| SupplierInquiryItem {
                id: ir.get("id"),
                inquiry_id: ir.get("inquiry_id"),
                line_no: ir.get("line_no"),
                product_id: ir.get("product_id"),
                product_name_snapshot: ir.get("product_name_snapshot"),
                unit_snapshot: ir.get("unit_snapshot"),
                requested_qty: ir.try_get::<f64, _>("requested_qty").unwrap_or(1.0),
                item_note: ir.get("item_note"),
            })
            .collect();

        let resp_rows = sqlx::query(
            "SELECT r.id, r.invite_id, r.inquiry_item_id, v.supplier_id, s.name AS supplier_name,
                    r.unit_price, CAST(r.bulk_min_qty AS REAL) AS bulk_min_qty,
                    r.bulk_discount_bps, r.bulk_discount_amount, r.notes, r.updated_at
             FROM supplier_inquiry_responses r
             JOIN supplier_inquiry_invites v ON v.id = r.invite_id
             JOIN suppliers s ON s.id = v.supplier_id
             WHERE v.inquiry_id = ?",
        )
        .bind(inquiry_id)
        .fetch_all(pool)
        .await?;

        let mut item_by_id: HashMap<String, &SupplierInquiryItem> = HashMap::new();
        for it in &items {
            item_by_id.insert(it.id.clone(), it);
        }

        let mut offers_by_item: HashMap<String, Vec<SupplierInquiryResponseItem>> = HashMap::new();
        let mut total_by_invite: HashMap<String, (i64, usize)> = HashMap::new();

        for rr in resp_rows {
            let invite_id: String = rr.get("invite_id");
            let item_id: String = rr.get("inquiry_item_id");
            let unit_price: i64 = rr.get("unit_price");
            if unit_price <= 0 {
                continue;
            }
            let Some(item_ref) = item_by_id.get(&item_id) else {
                continue;
            };
            let bulk_min_qty: f64 = rr.try_get::<f64, _>("bulk_min_qty").unwrap_or(0.0);
            let bulk_discount_bps: i32 = rr.get("bulk_discount_bps");
            let bulk_discount_amount: i64 = rr.get("bulk_discount_amount");
            let (bulk_unit_price, has_bulk, label, bulk_applied, eff_price, eff_total) =
                compute_bulk_quote_metrics(
                    unit_price,
                    bulk_min_qty,
                    bulk_discount_bps,
                    bulk_discount_amount,
                    &item_ref.unit_snapshot,
                    item_ref.requested_qty,
                );
            let pct_str = if bulk_discount_bps > 0 {
                if bulk_discount_bps % 100 == 0 {
                    format!("{}", bulk_discount_bps / 100)
                } else {
                    format!("{:.2}", bulk_discount_bps as f64 / 100.0)
                }
            } else {
                String::new()
            };
            let entry = total_by_invite.entry(invite_id.clone()).or_insert((0, 0));
            entry.0 += eff_total;
            entry.1 += 1;

            offers_by_item
                .entry(item_id.clone())
                .or_default()
                .push(SupplierInquiryResponseItem {
                    id: rr.get("id"),
                    invite_id,
                    inquiry_item_id: item_id,
                    supplier_id: rr.get("supplier_id"),
                    supplier_name: rr.get("supplier_name"),
                    unit_price,
                    bulk_min_qty,
                    bulk_discount_bps,
                    bulk_discount_pct_str: pct_str,
                    bulk_discount_amount,
                    bulk_unit_price,
                    has_bulk_discount: has_bulk,
                    bulk_discount_label: label,
                    bulk_applied,
                    effective_price: eff_price,
                    effective_total: eff_total,
                    is_cheapest: false,
                    diff_from_cheapest: 0,
                    notes: rr.get("notes"),
                    updated_at: rr.get("updated_at"),
                });
        }

        let mut comparisons = Vec::with_capacity(items.len());
        for it in &items {
            let mut offers = offers_by_item.remove(&it.id).unwrap_or_default();
            offers.sort_by(|a, b| {
                a.effective_price
                    .cmp(&b.effective_price)
                    .then_with(|| a.supplier_name.cmp(&b.supplier_name))
            });
            if let Some(min_eff) = offers.iter().map(|o| o.effective_price).min() {
                for o in &mut offers {
                    o.is_cheapest = o.effective_price == min_eff;
                    o.diff_from_cheapest = (o.effective_price - min_eff).max(0);
                }
            }
            let cheapest_offer = offers.first().cloned();
            comparisons.push(RfqItemComparison {
                item: it.clone(),
                offers,
                cheapest_offer,
            });
        }

        let clean_base = base_url.trim_end_matches('/');
        let items_summary: String = items
            .iter()
            .take(8)
            .map(|it| {
                let qtxt = if (it.requested_qty - it.requested_qty.round()).abs() < 0.001 {
                    format!("{}", it.requested_qty.round() as i64)
                } else {
                    format!("{:.2}", it.requested_qty)
                };
                format!(
                    "{}. {} ({} {})",
                    it.line_no, it.product_name_snapshot, qtxt, it.unit_snapshot
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let inv_rows = sqlx::query(
            "SELECT v.id, v.inquiry_id, v.supplier_id, s.code AS supplier_code, s.name AS supplier_name,
                    s.phone AS supplier_phone, s.city AS supplier_city, v.public_token,
                    v.status, v.submitted_at, v.supplier_pic_name, v.supplier_notes
             FROM supplier_inquiry_invites v
             JOIN suppliers s ON s.id = v.supplier_id
             WHERE v.inquiry_id = ?
             ORDER BY CASE WHEN v.status = 'SUBMITTED' THEN 0 ELSE 1 END, s.name ASC",
        )
        .bind(inquiry_id)
        .fetch_all(pool)
        .await?;

        let invites: Vec<SupplierInquiryInvite> = inv_rows
            .into_iter()
            .map(|vr| {
                let inv_id: String = vr.get("id");
                let token: String = vr.get("public_token");
                let sup_name: String = vr.get("supplier_name");
                let sup_phone: String = vr.get("supplier_phone");
                let public_url = format!("{clean_base}/rfq/{token}");
                let (tot_amt, quoted_cnt) = total_by_invite.get(&inv_id).copied().unwrap_or((0, 0));
                let deadline_line = if inquiry.deadline_date.trim().is_empty() {
                    String::new()
                } else {
                    let dl_fmt = NaiveDate::parse_from_str(inquiry.deadline_date.trim(), "%Y-%m-%d")
                        .map(selvy_domain::format_date_id)
                        .unwrap_or_else(|_| inquiry.deadline_date.clone());
                    format!("\nBatas waktu pengisian: {dl_fmt}")
                };
                let msg = format!(
                    "Halo {sup_name},\n\nKami dari {company_name} mengundang Anda untuk memberikan penawaran harga resmi ({rfq_no} — {title}):\n\n{items_summary}{deadline_line}\n\nSilakan isi harga & diskon qty (jika ada) langsung melalui link online berikut:\n{public_url}\n\nTerima kasih atas kerja samanya.",
                    rfq_no = inquiry.rfq_no,
                    title = inquiry.title,
                );
                let wa_num = clean_wa_phone_rfq(&sup_phone);
                let wa_url = if wa_num.is_empty() {
                    format!("https://wa.me/?text={}", encode_wa_text_rfq(&msg))
                } else {
                    format!("https://wa.me/{wa_num}?text={}", encode_wa_text_rfq(&msg))
                };
                SupplierInquiryInvite {
                    id: inv_id,
                    inquiry_id: vr.get("inquiry_id"),
                    supplier_id: vr.get("supplier_id"),
                    supplier_code: vr.get("supplier_code"),
                    supplier_name: sup_name,
                    supplier_phone: sup_phone,
                    supplier_city: vr.get("supplier_city"),
                    public_token: token,
                    public_url,
                    status: vr.get("status"),
                    submitted_at: vr.get("submitted_at"),
                    supplier_pic_name: vr.get("supplier_pic_name"),
                    supplier_notes: vr.get("supplier_notes"),
                    total_quoted_amount: tot_amt,
                    quoted_item_count: quoted_cnt,
                    wa_url,
                }
            })
            .collect();

        Ok(Some(SupplierInquiryDetail {
            inquiry,
            items,
            invites,
            comparisons,
        }))
    }

    /// Loads the isolated public supplier portal for a single unique supplier token.
    /// NEVER queries or exposes any other supplier or internal price comparisons.
    pub async fn get_public_by_token(
        pool: &SqlitePool,
        token: &str,
    ) -> anyhow::Result<Option<PublicRfqView>> {
        let tok = token.trim();
        if tok.is_empty() {
            return Ok(None);
        }
        let row = sqlx::query(
            "SELECT v.id AS invite_id, v.inquiry_id, v.supplier_id, v.public_token,
                    v.status AS invite_status, v.submitted_at, v.supplier_pic_name, v.supplier_notes,
                    s.name AS supplier_name, s.city AS supplier_city,
                    q.rfq_no, q.title, q.inquiry_date, q.deadline_date, q.status AS inq_status,
                    q.notes AS inq_notes, q.created_by, q.created_at, q.updated_at
             FROM supplier_inquiry_invites v
             JOIN suppliers s ON s.id = v.supplier_id
             JOIN supplier_inquiries q ON q.id = v.inquiry_id
             WHERE v.public_token = ?
             LIMIT 1",
        )
        .bind(tok)
        .fetch_optional(pool)
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };

        let invite_id: String = r.get("invite_id");
        let inquiry_id: String = r.get("inquiry_id");

        let item_rows = sqlx::query(
            "SELECT i.id AS inquiry_item_id, i.line_no, i.product_name_snapshot, i.unit_snapshot,
                    CAST(i.requested_qty AS REAL) AS requested_qty, i.item_note,
                    COALESCE(resp.unit_price, 0) AS unit_price,
                    CAST(COALESCE(resp.bulk_min_qty, 0) AS REAL) AS bulk_min_qty,
                    COALESCE(resp.bulk_discount_bps, 0) AS bulk_discount_bps,
                    COALESCE(resp.bulk_discount_amount, 0) AS bulk_discount_amount,
                    COALESCE(resp.notes, '') AS resp_notes
             FROM supplier_inquiry_items i
             LEFT JOIN supplier_inquiry_responses resp
               ON resp.inquiry_item_id = i.id AND resp.invite_id = ?
             WHERE i.inquiry_id = ?
             ORDER BY i.line_no ASC",
        )
        .bind(&invite_id)
        .bind(&inquiry_id)
        .fetch_all(pool)
        .await?;

        let mut items = Vec::with_capacity(item_rows.len());
        for ir in item_rows {
            let bps: i32 = ir.get("bulk_discount_bps");
            let pct_str = if bps > 0 {
                if bps % 100 == 0 {
                    format!("{}", bps / 100)
                } else {
                    format!("{:.2}", bps as f64 / 100.0)
                }
            } else {
                String::new()
            };
            items.push(PublicRfqItemEntry {
                inquiry_item_id: ir.get("inquiry_item_id"),
                line_no: ir.get("line_no"),
                product_name: ir.get("product_name_snapshot"),
                unit_code: ir.get("unit_snapshot"),
                requested_qty: ir.try_get::<f64, _>("requested_qty").unwrap_or(1.0),
                item_note: ir.get("item_note"),
                unit_price: ir.get("unit_price"),
                bulk_min_qty: ir.try_get::<f64, _>("bulk_min_qty").unwrap_or(0.0),
                bulk_discount_pct_str: pct_str,
                bulk_discount_amount: ir.get("bulk_discount_amount"),
                notes: ir.get("resp_notes"),
            });
        }

        let inquiry = SupplierInquiry {
            id: inquiry_id,
            rfq_no: r.get("rfq_no"),
            title: r.get("title"),
            inquiry_date: r.get("inquiry_date"),
            deadline_date: r.get("deadline_date"),
            status: r.get("inq_status"),
            notes: r.get("inq_notes"),
            created_by: r.get("created_by"),
            item_count: items.len() as i64,
            invite_count: 1,
            response_count: 0,
            created_at: r.get("created_at"),
            updated_at: r.get("updated_at"),
        };

        Ok(Some(PublicRfqView {
            inquiry,
            invite_id,
            supplier_id: r.get("supplier_id"),
            supplier_name: r.get("supplier_name"),
            supplier_city: r.get("supplier_city"),
            public_token: r.get("public_token"),
            invite_status: r.get("invite_status"),
            submitted_at: r.get("submitted_at"),
            supplier_pic_name: r.get("supplier_pic_name"),
            supplier_notes: r.get("supplier_notes"),
            items,
        }))
    }

    /// Saves a supplier's online price submission AND automatically syncs all quoted prices
    /// (including bulk qty discounts) into `supplier_price_quotes` for internal comparison.
    pub async fn submit_public_response(
        pool: &SqlitePool,
        token: &str,
        input: SubmitRfqResponseInput,
    ) -> anyhow::Result<SubmittedRfqSummary> {
        let tok = token.trim();
        let row = sqlx::query(
            "SELECT v.id AS invite_id, v.inquiry_id, v.supplier_id, s.name AS supplier_name,
                    q.rfq_no, q.status AS inq_status
             FROM supplier_inquiry_invites v
             JOIN suppliers s ON s.id = v.supplier_id
             JOIN supplier_inquiries q ON q.id = v.inquiry_id
             WHERE v.public_token = ?
             LIMIT 1",
        )
        .bind(tok)
        .fetch_optional(pool)
        .await?
        .context("Link permintaan harga tidak valid atau tidak ditemukan")?;

        let inq_status: String = row.get("inq_status");
        if inq_status != "OPEN" {
            return Err(anyhow!(
                "Permintaan harga ini sudah ditutup dan tidak menerima penawaran baru"
            ));
        }

        let invite_id: String = row.get("invite_id");
        let inquiry_id: String = row.get("inquiry_id");
        let supplier_id: String = row.get("supplier_id");
        let supplier_name: String = row.get("supplier_name");
        let rfq_no: String = row.get("rfq_no");

        let valid_items =
            sqlx::query("SELECT id, product_id FROM supplier_inquiry_items WHERE inquiry_id = ?")
                .bind(&inquiry_id)
                .fetch_all(pool)
                .await?;
        let mut prod_by_item: HashMap<String, Option<String>> = HashMap::new();
        for vr in valid_items {
            prod_by_item.insert(vr.get("id"), vr.get("product_id"));
        }

        let now = Utc::now().to_rfc3339();
        let mut quoted_items_count = 0usize;
        let mut to_sync: Vec<(String, i64, f64, i32, i64, String)> = Vec::new();

        let mut tx = pool.begin().await?;
        for it in input.items {
            let Some(opt_pid) = prod_by_item.get(&it.inquiry_item_id) else {
                continue;
            };
            let price = it.unit_price.max(0);
            let min_qty = if it.bulk_min_qty > 0.0 {
                it.bulk_min_qty
            } else {
                0.0
            };
            let disc_bps = it.bulk_discount_bps.clamp(0, 10_000);
            let disc_amt = it.bulk_discount_amount.max(0);
            let clean_note = it.notes.trim().to_string();

            if price > 0 {
                quoted_items_count += 1;
                if let Some(pid) = opt_pid {
                    to_sync.push((
                        pid.clone(),
                        price,
                        min_qty,
                        disc_bps,
                        disc_amt,
                        clean_note.clone(),
                    ));
                }
            }

            sqlx::query(
                "INSERT INTO supplier_inquiry_responses (
                    id, invite_id, inquiry_item_id, unit_price,
                    bulk_min_qty, bulk_discount_bps, bulk_discount_amount, notes, updated_at
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(invite_id, inquiry_item_id) DO UPDATE SET
                    unit_price = excluded.unit_price,
                    bulk_min_qty = excluded.bulk_min_qty,
                    bulk_discount_bps = excluded.bulk_discount_bps,
                    bulk_discount_amount = excluded.bulk_discount_amount,
                    notes = excluded.notes,
                    updated_at = excluded.updated_at",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(&invite_id)
            .bind(&it.inquiry_item_id)
            .bind(price)
            .bind(min_qty)
            .bind(disc_bps)
            .bind(disc_amt)
            .bind(&clean_note)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }

        if quoted_items_count == 0 {
            return Err(anyhow!(
                "Harap isi minimal 1 harga barang sebelum mengirim penawaran"
            ));
        }

        sqlx::query(
            "UPDATE supplier_inquiry_invites
             SET status = 'SUBMITTED', submitted_at = ?, supplier_pic_name = ?,
                 supplier_notes = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(&now)
        .bind(input.supplier_pic_name.trim())
        .bind(input.supplier_notes.trim())
        .bind(&now)
        .bind(&invite_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        // Automatically sync submitted supplier prices & bulk qty discounts into internal price comparison DB
        let updated_by = format!("Portal Supplier ({supplier_name})");
        let mut synced_quotes_count = 0usize;
        for (pid, price, min_qty, disc_bps, disc_amt, note) in to_sync {
            let sync_note = if note.is_empty() {
                format!("Dari {rfq_no}")
            } else {
                format!("{note} ({rfq_no})")
            };
            if SupplierQuoteRepo::upsert_with_bulk(
                pool,
                &pid,
                Some(&supplier_id),
                &supplier_name,
                price,
                min_qty,
                disc_bps,
                disc_amt,
                &sync_note,
                &updated_by,
            )
            .await
            .is_ok()
            {
                synced_quotes_count += 1;
            }
        }

        Ok(SubmittedRfqSummary {
            inquiry_id,
            rfq_no,
            supplier_id,
            supplier_name,
            quoted_items_count,
            synced_quotes_count,
        })
    }
}
