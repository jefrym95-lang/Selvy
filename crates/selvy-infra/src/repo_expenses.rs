use anyhow::{Context, anyhow};
use chrono::{NaiveDate, Utc};
use selvy_domain::{CreateExpenseInput, Expense};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::repo_master::SettingsRepo;

pub struct ExpenseRepo;

impl ExpenseRepo {
    pub async fn next_no(pool: &SqlitePool, date: NaiveDate) -> anyhow::Result<String> {
        let pfx = SettingsRepo::get_company(pool)
            .await
            .map(|s| selvy_domain::sanitize_prefix(&s.expense_prefix, "BY"))
            .unwrap_or_else(|_| "BY".to_string());
        let short_prefix = format!("{pfx}-{}-", date.format("%y%m"));
        let legacy_prefix = format!("{pfx}-{}-", date.format("%Y%m"));
        let like_short = format!("{short_prefix}%");
        let like_legacy = format!("{legacy_prefix}%");
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT expense_no FROM expenses WHERE expense_no LIKE ? OR expense_no LIKE ?",
        )
        .bind(&like_short)
        .bind(&like_legacy)
        .fetch_all(pool)
        .await?;
        let mut max_seq = 0i64;
        for no in rows {
            let tail = no
                .strip_prefix(&short_prefix)
                .or_else(|| no.strip_prefix(&legacy_prefix));
            if let Some(t) = tail
                && let Ok(n) = t.parse::<i64>()
            {
                max_seq = max_seq.max(n);
            }
        }
        Ok(format!("{short_prefix}{:03}", max_seq + 1))
    }

    pub async fn list(
        pool: &SqlitePool,
        category: Option<&str>,
        search: Option<&str>,
        date_from: Option<&str>,
        date_to: Option<&str>,
        limit: i64,
    ) -> anyhow::Result<Vec<Expense>> {
        let mut sql = String::from(
            "SELECT id, expense_no, expense_date, category, description, amount,
                    payment_method, reference_no, notes, created_by, created_at, updated_at
             FROM expenses WHERE 1=1",
        );
        let mut binds: Vec<String> = Vec::new();
        if let Some(cat) = category
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "ALL")
        {
            sql.push_str(" AND category = ?");
            binds.push(cat.to_string());
        }
        if let Some(df) = date_from.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND expense_date >= ?");
            binds.push(df.to_string());
        }
        if let Some(dt) = date_to.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND expense_date <= ?");
            binds.push(dt.to_string());
        }
        if let Some(q) = search.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(
                " AND (expense_no LIKE ? OR category LIKE ? OR description LIKE ? OR notes LIKE ?)",
            );
            let pat = format!("%{q}%");
            binds.push(pat.clone());
            binds.push(pat.clone());
            binds.push(pat.clone());
            binds.push(pat);
        }
        sql.push_str(" ORDER BY expense_date DESC, created_at DESC");
        let lim = if limit <= 0 { 500 } else { limit };
        sql.push_str(&format!(" LIMIT {lim}"));

        let mut query = sqlx::query(&sql);
        for b in &binds {
            query = query.bind(b);
        }
        let rows = query.fetch_all(pool).await?;
        Ok(rows.into_iter().map(row_to_expense).collect())
    }

    pub async fn get_by_id(pool: &SqlitePool, id: &str) -> anyhow::Result<Option<Expense>> {
        let row = sqlx::query(
            "SELECT id, expense_no, expense_date, category, description, amount,
                    payment_method, reference_no, notes, created_by, created_at, updated_at
             FROM expenses WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(pool)
        .await?;
        Ok(row.map(row_to_expense))
    }

    pub async fn upsert(
        pool: &SqlitePool,
        input: CreateExpenseInput,
        actor_name: &str,
    ) -> anyhow::Result<Expense> {
        let desc = input.description.trim();
        if desc.is_empty() {
            return Err(anyhow!("Deskripsi biaya wajib diisi"));
        }
        if input.amount <= 0 {
            return Err(anyhow!("Nominal biaya harus lebih dari 0"));
        }
        let date = NaiveDate::parse_from_str(input.expense_date.trim(), "%Y-%m-%d")
            .context("Format tanggal biaya harus YYYY-MM-DD")?;
        let cat = if input.category.trim().is_empty() {
            "Operasional Umum"
        } else {
            input.category.trim()
        };
        let now = Utc::now().to_rfc3339();

        if let Some(eid) = input.id.as_deref().filter(|s| !s.trim().is_empty()) {
            sqlx::query(
                "UPDATE expenses
                 SET expense_date = ?, category = ?, description = ?, amount = ?,
                     payment_method = ?, reference_no = ?, notes = ?, updated_at = ?
                 WHERE id = ?",
            )
            .bind(date.format("%Y-%m-%d").to_string())
            .bind(cat)
            .bind(desc)
            .bind(input.amount)
            .bind(input.payment_method.trim())
            .bind(input.reference_no.trim())
            .bind(input.notes.trim())
            .bind(&now)
            .bind(eid)
            .execute(pool)
            .await?;
            return Self::get_by_id(pool, eid)
                .await?
                .context("Biaya tidak ditemukan setelah update");
        }

        let new_id = Uuid::new_v4().to_string();
        let no = Self::next_no(pool, date).await?;
        sqlx::query(
            "INSERT INTO expenses (
                id, expense_no, expense_date, category, description, amount,
                payment_method, reference_no, notes, created_by, created_at, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&new_id)
        .bind(&no)
        .bind(date.format("%Y-%m-%d").to_string())
        .bind(cat)
        .bind(desc)
        .bind(input.amount)
        .bind(input.payment_method.trim())
        .bind(input.reference_no.trim())
        .bind(input.notes.trim())
        .bind(actor_name)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;

        Self::get_by_id(pool, &new_id)
            .await?
            .context("Biaya tidak ditemukan setelah insert")
    }

    pub async fn delete(pool: &SqlitePool, id: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM expenses WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }
}

fn row_to_expense(r: sqlx::sqlite::SqliteRow) -> Expense {
    Expense {
        id: r.get("id"),
        expense_no: r.get("expense_no"),
        expense_date: r.get("expense_date"),
        category: r.get("category"),
        description: r.get("description"),
        amount: r.get("amount"),
        payment_method: r.get("payment_method"),
        reference_no: r.get("reference_no"),
        notes: r.get("notes"),
        created_by: r.get("created_by"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    }
}
