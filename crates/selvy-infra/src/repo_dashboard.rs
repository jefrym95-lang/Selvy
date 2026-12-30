use chrono::{Datelike, NaiveDate, Utc};
use selvy_domain::{
    AgingSummaryRow, Customer, DashboardOverview, KpiCard, MonthlyFunnel, MonthlyPerformance,
    TopCustomer, TopProduct, aging_bucket, compute_growth_percent, compute_margin_percent,
};
use sqlx::{Row, SqlitePool};

use crate::repo_master::SyncLogRepo;

const MONTH_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "Mei", "Jun", "Jul", "Agu", "Sep", "Okt", "Nov", "Des",
];

pub struct DashboardRepo;

impl DashboardRepo {
    pub async fn get_overview(
        pool: &SqlitePool,
        year: i32,
        month: u32,
    ) -> anyhow::Result<DashboardOverview> {
        let month = month.clamp(1, 12);
        let curr_prefix = format!("{year:04}-{month:02}");
        let (prev_year, prev_month) = if month == 1 {
            (year - 1, 12)
        } else {
            (year, month - 1)
        };
        let prev_prefix = format!("{prev_year:04}-{prev_month:02}");

        let (curr_sales, curr_tx, curr_profit) =
            Self::month_sales_stats(pool, &curr_prefix).await?;
        let (prev_sales, prev_tx, prev_profit) =
            Self::month_sales_stats(pool, &prev_prefix).await?;

        let curr_prospects = Self::month_prospect_count(pool, &curr_prefix).await?;
        let prev_prospects = Self::month_prospect_count(pool, &prev_prefix).await?;

        let total_unpaid_ar: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(remaining_amount), 0)
             FROM orders
             WHERE status IN ('PO_RECEIVED', 'DELIVERING', 'DELIVERED', 'PAID')
               AND payment_status != 'PAID'",
        )
        .fetch_one(pool)
        .await?;

        // 12-Month Performance (Accurate COGS & Margin!)
        let mut monthly_performance = Vec::with_capacity(12);
        let mut annual_tx_count = 0i64;
        let mut annual_revenue = 0i64;
        let mut annual_cogs = 0i64;
        let mut annual_profit = 0i64;
        let mut annual_unpaid_ar = 0i64;

        for m in 1..=12u32 {
            let prefix = format!("{year:04}-{m:02}");
            let r = sqlx::query(
                "SELECT
                    COUNT(*) AS tx_count,
                    COALESCE(SUM(grand_total), 0) AS revenue,
                    COALESCE(SUM(total_cogs), 0) AS cogs,
                    COALESCE(SUM(total_profit), 0) AS profit,
                    COALESCE(SUM(CASE WHEN payment_status != 'PAID' THEN remaining_amount ELSE 0 END), 0) AS unpaid_ar
                 FROM orders
                 WHERE status IN ('PO_RECEIVED', 'DELIVERING', 'DELIVERED', 'PAID')
                   AND substr(COALESCE(invoice_date, order_date), 1, 7) = ?",
            )
            .bind(&prefix)
            .fetch_one(pool)
            .await?;

            let tx_count: i64 = r.get("tx_count");
            let revenue: i64 = r.get("revenue");
            let cogs: i64 = r.get("cogs");
            let profit: i64 = r.get("profit");
            let unpaid_ar: i64 = r.get("unpaid_ar");

            annual_tx_count += tx_count;
            annual_revenue += revenue;
            annual_cogs += cogs;
            annual_profit += profit;
            annual_unpaid_ar += unpaid_ar;

            monthly_performance.push(MonthlyPerformance {
                month: m,
                label: format!("{}-{:02}", MONTH_SHORT[(m - 1) as usize], year % 100),
                tx_count,
                revenue,
                cogs,
                profit,
                margin_pct: compute_margin_percent(revenue, profit),
                unpaid_ar,
            });
        }

        // 12-Month Conversion Funnel
        let mut monthly_funnel = Vec::with_capacity(12);
        for m in 1..=12u32 {
            let prefix = format!("{year:04}-{m:02}");
            let r = sqlx::query(
                "SELECT
                    COUNT(*) AS total_prospects,
                    SUM(CASE WHEN quotation_sent_at IS NOT NULL OR status IN ('QUOTATION_SENT','PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN 1 ELSE 0 END) AS sent_q,
                    SUM(CASE WHEN status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN 1 ELSE 0 END) AS po_rec,
                    SUM(CASE WHEN payment_status = 'PAID' AND status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN 1 ELSE 0 END) AS paid_cnt
                 FROM orders
                 WHERE status != 'CANCELLED'
                   AND substr(order_date, 1, 7) = ?",
            )
            .bind(&prefix)
            .fetch_one(pool)
            .await?;

            let total_prospects: i64 = r.get("total_prospects");
            let sent_quotations: i64 = r.get::<Option<i64>, _>("sent_q").unwrap_or(0);
            let po_received: i64 = r.get::<Option<i64>, _>("po_rec").unwrap_or(0);
            let paid_orders: i64 = r.get::<Option<i64>, _>("paid_cnt").unwrap_or(0);

            let pct = |n: i64| -> f64 {
                if total_prospects == 0 {
                    0.0
                } else {
                    (n as f64 / total_prospects as f64) * 100.0
                }
            };

            monthly_funnel.push(MonthlyFunnel {
                month: m,
                label: format!("{}-{:02}", MONTH_SHORT[(m - 1) as usize], year % 100),
                total_prospects,
                sent_quotations,
                sent_pct: pct(sent_quotations),
                po_received,
                po_pct: pct(po_received),
                paid_orders,
                paid_pct: pct(paid_orders),
            });
        }

        // Top 10 Products (for selected year, or month if filtered — we show selected year so always rich)
        let year_prefix = format!("{year:04}");
        let top_prod_rows = sqlx::query(
            "SELECT oi.product_name_snapshot AS product_name,
                    COALESCE(SUM(oi.qty), 0) AS total_qty,
                    COALESCE(SUM(oi.line_total), 0) AS total_revenue
             FROM order_items oi
             JOIN orders o ON o.id = oi.order_id
             WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
               AND substr(COALESCE(o.invoice_date, o.order_date), 1, 4) = ?
             GROUP BY oi.product_name_snapshot
             ORDER BY total_revenue DESC
             LIMIT 10",
        )
        .bind(&year_prefix)
        .fetch_all(pool)
        .await?;

        let top_products = top_prod_rows
            .into_iter()
            .map(|r| TopProduct {
                product_name: r.get("product_name"),
                total_qty: r.get("total_qty"),
                total_revenue: r.get("total_revenue"),
            })
            .collect();

        // Top 10 Customers
        let top_cust_rows = sqlx::query(
            "SELECT c.id AS customer_id, c.name AS customer_name,
                    COUNT(o.id) AS tx_count,
                    COALESCE(SUM(o.grand_total), 0) AS total_spend
             FROM orders o
             JOIN customers c ON c.id = o.customer_id
             WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
               AND substr(COALESCE(o.invoice_date, o.order_date), 1, 4) = ?
             GROUP BY c.id, c.name
             ORDER BY total_spend DESC
             LIMIT 10",
        )
        .bind(&year_prefix)
        .fetch_all(pool)
        .await?;

        let top_customers = top_cust_rows
            .into_iter()
            .map(|r| TopCustomer {
                customer_id: r.get("customer_id"),
                customer_name: r.get("customer_name"),
                tx_count: r.get("tx_count"),
                total_spend: r.get("total_spend"),
            })
            .collect();

        // Overdue Receivables (Aging Piutang) using each customer's own payment_terms_days (fallback to global default)
        let today = Utc::now().date_naive();
        let default_terms: i32 = sqlx::query_scalar::<_, i32>(
            "SELECT payment_terms_days FROM company_settings WHERE id = 1",
        )
        .fetch_optional(pool)
        .await?
        .unwrap_or(14);

        let ar_rows = sqlx::query(
            "SELECT o.id, o.customer_id, COALESCE(o.invoice_no, o.quotation_no) AS doc_no,
                    c.name AS customer_name,
                    COALESCE(o.invoice_date, o.order_date) AS ref_date,
                    o.remaining_amount AS amount,
                    c.payment_terms_days AS cust_terms
             FROM orders o
             JOIN customers c ON c.id = o.customer_id
             WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
               AND o.payment_status != 'PAID'
               AND o.remaining_amount > 0
             ORDER BY ref_date ASC",
        )
        .fetch_all(pool)
        .await?;

        let mut overdue_invoice_count = 0i64;
        let mut overdue_invoice_total = 0i64;
        let mut overdue_receivables: Vec<AgingSummaryRow> = ar_rows
            .into_iter()
            .map(|r| {
                let ref_date: String = r.get("ref_date");
                let amount: i64 = r.get("amount");
                let terms_days: i32 = r
                    .try_get::<Option<i32>, _>("cust_terms")
                    .ok()
                    .flatten()
                    .unwrap_or(default_terms)
                    .max(0);
                let parsed = NaiveDate::parse_from_str(&ref_date, "%Y-%m-%d").ok();
                let days = parsed.map(|d| (today - d).num_days().max(0)).unwrap_or(0);
                let due_dt = parsed.map(|d| d + chrono::Duration::days(terms_days as i64));
                let due_date = due_dt
                    .map(|d| d.format("%Y-%m-%d").to_string())
                    .unwrap_or_else(|| "-".to_string());
                let days_overdue = due_dt.map(|d| (today - d).num_days().max(0)).unwrap_or(0);
                if days_overdue > 0 {
                    overdue_invoice_count += 1;
                    overdue_invoice_total += amount;
                }
                AgingSummaryRow {
                    order_id: r.get("id"),
                    customer_id: r.get("customer_id"),
                    doc_no: r.get("doc_no"),
                    customer_name: r.get("customer_name"),
                    ref_date,
                    days,
                    bucket: aging_bucket(days).to_string(),
                    amount,
                    due_date,
                    terms_days,
                    days_overdue,
                }
            })
            .collect();
        overdue_receivables.sort_by(|a, b| {
            b.days_overdue
                .cmp(&a.days_overdue)
                .then_with(|| b.amount.cmp(&a.amount))
        });
        overdue_receivables.truncate(20);

        // Aging Prospects (Belum Terima PO)
        let prosp_rows = sqlx::query(
            "SELECT o.id, o.customer_id, o.quotation_no AS doc_no, c.name AS customer_name,
                    o.order_date AS ref_date, o.grand_total AS amount
             FROM orders o
             JOIN customers c ON c.id = o.customer_id
             WHERE o.status IN ('DRAFT', 'QUOTATION_SENT')
             ORDER BY o.order_date ASC
             LIMIT 20",
        )
        .fetch_all(pool)
        .await?;

        let aging_prospects = prosp_rows
            .into_iter()
            .map(|r| {
                let ref_date: String = r.get("ref_date");
                let days = NaiveDate::parse_from_str(&ref_date, "%Y-%m-%d")
                    .map(|d| (today - d).num_days().max(0))
                    .unwrap_or(0);
                AgingSummaryRow {
                    order_id: r.get("id"),
                    customer_id: r.get("customer_id"),
                    doc_no: r.get("doc_no"),
                    customer_name: r.get("customer_name"),
                    ref_date,
                    days,
                    bucket: aging_bucket(days).to_string(),
                    amount: r.get("amount"),
                    due_date: String::new(),
                    terms_days: 0,
                    days_overdue: 0,
                }
            })
            .collect();

        // Upcoming Birthdays (PIC Customer in current month)
        let month_mm = format!("{:02}", today.month());
        let bday_rows = sqlx::query(
            "SELECT id, code, name, address, district, city, phone, pic_name, pic_phone,
                    pic_birthday, birthday_note, payment_terms_days, is_active, created_at, updated_at
             FROM customers
             WHERE is_active = 1 AND pic_birthday IS NOT NULL AND pic_birthday != ''
               AND (substr(pic_birthday, 6, 2) = ? OR substr(pic_birthday, 4, 2) = ?)
             ORDER BY name ASC LIMIT 10",
        )
        .bind(&month_mm)
        .bind(&month_mm)
        .fetch_all(pool)
        .await?;

        let upcoming_birthdays = bday_rows
            .into_iter()
            .map(|r| Customer {
                id: r.get("id"),
                code: r.get("code"),
                name: r.get("name"),
                address: r.get("address"),
                district: r.get("district"),
                city: r.get("city"),
                phone: r.get("phone"),
                pic_name: r.get("pic_name"),
                pic_phone: r.get("pic_phone"),
                alt_phone: r.try_get("alt_phone").unwrap_or_default(),
                pic_birthday: r.get("pic_birthday"),
                birthday_note: r.get("birthday_note"),
                payment_terms_days: r.try_get("payment_terms_days").ok().flatten(),
                is_active: true,
                created_at: r.get("created_at"),
                updated_at: r.get("updated_at"),
            })
            .collect();

        // Fast-moving prioritized Stock Alerts (Habis / Menipis / Fast-Moving rendah, diurutkan paling laris teratas)
        let stock_alert_rows = sqlx::query(
            "WITH sales_vel AS (
                SELECT oi.product_id,
                       COUNT(DISTINCT oi.order_id) AS order_freq,
                       COALESCE(SUM(CAST(oi.qty AS REAL)), 0.0) AS sold_qty
                FROM order_items oi
                JOIN orders o ON o.id = oi.order_id
                WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
                  AND oi.product_id IS NOT NULL
                GROUP BY oi.product_id
             )
             SELECT p.id, p.sku, p.name, p.unit_code,
                    CAST(p.stock_qty AS REAL) AS stock_qty,
                    CAST(p.min_stock_qty AS REAL) AS min_stock_qty,
                    COALESCE(s.order_freq, 0) AS order_freq,
                    COALESCE(s.sold_qty, 0.0) AS sold_qty
             FROM products p
             LEFT JOIN sales_vel s ON s.product_id = p.id
             WHERE p.is_active = 1
               AND p.track_stock = 1
               AND (
                   CAST(p.stock_qty AS REAL) <= 0.0
                   OR (CAST(p.min_stock_qty AS REAL) > 0.0 AND CAST(p.stock_qty AS REAL) <= CAST(p.min_stock_qty AS REAL))
                   OR ((COALESCE(s.order_freq, 0) >= 2 OR COALESCE(s.sold_qty, 0.0) >= 5.0) AND CAST(p.stock_qty AS REAL) <= 5.0)
               )
             ORDER BY
               CASE WHEN COALESCE(s.order_freq, 0) >= 2 OR COALESCE(s.sold_qty, 0.0) >= 5.0 THEN 1 ELSE 0 END DESC,
               COALESCE(s.order_freq, 0) DESC,
               COALESCE(s.sold_qty, 0.0) DESC,
               CASE WHEN CAST(p.stock_qty AS REAL) <= 0.0 THEN 1 ELSE 0 END DESC,
               CAST(p.stock_qty AS REAL) ASC,
               p.name ASC
             LIMIT 20",
        )
        .fetch_all(pool)
        .await?;

        let stock_alerts: Vec<selvy_domain::StockAlertRow> = stock_alert_rows
            .into_iter()
            .map(|r| {
                let stock_qty: f64 = r.try_get::<f64, _>("stock_qty").unwrap_or(0.0);
                let min_stock_qty: f64 = r.try_get::<f64, _>("min_stock_qty").unwrap_or(0.0);
                let order_freq: i64 = r.get("order_freq");
                let sold_qty: f64 = r.try_get::<f64, _>("sold_qty").unwrap_or(0.0);
                let is_fast_moving = order_freq >= 2 || sold_qty >= 5.0;
                let status_code = if stock_qty <= 0.0 {
                    "OUT".to_string()
                } else {
                    "LOW".to_string()
                };
                selvy_domain::StockAlertRow {
                    product_id: r.get("id"),
                    sku: r.get("sku"),
                    product_name: r.get("name"),
                    unit_code: r.get("unit_code"),
                    stock_qty,
                    min_stock_qty,
                    order_freq,
                    sold_qty,
                    is_fast_moving,
                    status_code,
                }
            })
            .collect();

        let last_sync = SyncLogRepo::latest(pool).await?;

        Ok(DashboardOverview {
            year,
            month,
            sales: KpiCard {
                current: curr_sales,
                previous: prev_sales,
                growth_pct: compute_growth_percent(curr_sales, prev_sales),
            },
            transactions: KpiCard {
                current: curr_tx,
                previous: prev_tx,
                growth_pct: compute_growth_percent(curr_tx, prev_tx),
            },
            prospects: KpiCard {
                current: curr_prospects,
                previous: prev_prospects,
                growth_pct: compute_growth_percent(curr_prospects, prev_prospects),
            },
            profit: KpiCard {
                current: curr_profit,
                previous: prev_profit,
                growth_pct: compute_growth_percent(curr_profit, prev_profit),
            },
            total_unpaid_ar,
            overdue_invoice_count,
            overdue_invoice_total,
            monthly_performance,
            annual_tx_count,
            annual_revenue,
            annual_cogs,
            annual_profit,
            annual_margin_pct: compute_margin_percent(annual_revenue, annual_profit),
            annual_unpaid_ar,
            monthly_funnel,
            top_products,
            top_customers,
            overdue_receivables,
            aging_prospects,
            stock_alerts,
            upcoming_birthdays,
            last_sync,
        })
    }

    pub async fn get_overview_range(
        pool: &SqlitePool,
        date_from: Option<&str>,
        date_to: Option<&str>,
        prev_from: Option<&str>,
        prev_to: Option<&str>,
        chart_year: i32,
        display_month: u32,
    ) -> anyhow::Result<DashboardOverview> {
        let mut overview = Self::get_overview(pool, chart_year, display_month).await?;

        let df = date_from.filter(|s| !s.trim().is_empty());
        let dt = date_to.filter(|s| !s.trim().is_empty());
        let pf = prev_from.filter(|s| !s.trim().is_empty());
        let pt = prev_to.filter(|s| !s.trim().is_empty());

        let (curr_sales, curr_tx, curr_profit) = Self::range_sales_stats(pool, df, dt).await?;
        let curr_prospects = Self::range_prospect_count(pool, df, dt).await?;

        let (prev_sales, prev_tx, prev_profit, prev_prospects, has_prev) =
            if pf.is_some() || pt.is_some() {
                let (ps, ptx, pp) = Self::range_sales_stats(pool, pf, pt).await?;
                let ppr = Self::range_prospect_count(pool, pf, pt).await?;
                (ps, ptx, pp, ppr, true)
            } else {
                (0, 0, 0, 0, false)
            };

        overview.sales = KpiCard {
            current: curr_sales,
            previous: prev_sales,
            growth_pct: if has_prev {
                compute_growth_percent(curr_sales, prev_sales)
            } else {
                None
            },
        };
        overview.transactions = KpiCard {
            current: curr_tx,
            previous: prev_tx,
            growth_pct: if has_prev {
                compute_growth_percent(curr_tx, prev_tx)
            } else {
                None
            },
        };
        overview.prospects = KpiCard {
            current: curr_prospects,
            previous: prev_prospects,
            growth_pct: if has_prev {
                compute_growth_percent(curr_prospects, prev_prospects)
            } else {
                None
            },
        };
        overview.profit = KpiCard {
            current: curr_profit,
            previous: prev_profit,
            growth_pct: if has_prev {
                compute_growth_percent(curr_profit, prev_profit)
            } else {
                None
            },
        };

        // Top 10 Products & Customers scoped to selected date range (or all-time if df & dt are None)
        let mut tp_qb = sqlx::QueryBuilder::new(
            "SELECT oi.product_name_snapshot AS product_name,
                    COALESCE(SUM(oi.qty), 0) AS total_qty,
                    COALESCE(SUM(oi.line_total), 0) AS total_revenue
             FROM order_items oi
             JOIN orders o ON o.id = oi.order_id
             WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')",
        );
        if let Some(d) = df {
            tp_qb
                .push(" AND COALESCE(o.invoice_date, o.order_date) >= ")
                .push_bind(d);
        }
        if let Some(d) = dt {
            tp_qb
                .push(" AND COALESCE(o.invoice_date, o.order_date) <= ")
                .push_bind(d);
        }
        tp_qb.push(" GROUP BY oi.product_name_snapshot ORDER BY total_revenue DESC LIMIT 10");
        let tp_rows = tp_qb.build().fetch_all(pool).await?;
        overview.top_products = tp_rows
            .into_iter()
            .map(|r| TopProduct {
                product_name: r.get("product_name"),
                total_qty: r.get("total_qty"),
                total_revenue: r.get("total_revenue"),
            })
            .collect();

        let mut tc_qb = sqlx::QueryBuilder::new(
            "SELECT c.id AS customer_id, c.name AS customer_name,
                    COUNT(o.id) AS tx_count,
                    COALESCE(SUM(o.grand_total), 0) AS total_spend
             FROM orders o
             JOIN customers c ON c.id = o.customer_id
             WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')",
        );
        if let Some(d) = df {
            tc_qb
                .push(" AND COALESCE(o.invoice_date, o.order_date) >= ")
                .push_bind(d);
        }
        if let Some(d) = dt {
            tc_qb
                .push(" AND COALESCE(o.invoice_date, o.order_date) <= ")
                .push_bind(d);
        }
        tc_qb.push(" GROUP BY c.id, c.name ORDER BY total_spend DESC LIMIT 10");
        let tc_rows = tc_qb.build().fetch_all(pool).await?;
        overview.top_customers = tc_rows
            .into_iter()
            .map(|r| TopCustomer {
                customer_id: r.get("customer_id"),
                customer_name: r.get("customer_name"),
                tx_count: r.get("tx_count"),
                total_spend: r.get("total_spend"),
            })
            .collect();

        Ok(overview)
    }

    async fn range_sales_stats(
        pool: &SqlitePool,
        date_from: Option<&str>,
        date_to: Option<&str>,
    ) -> anyhow::Result<(i64, i64, i64)> {
        let mut qb = sqlx::QueryBuilder::new(
            "SELECT
                COALESCE(SUM(grand_total), 0) AS revenue,
                COUNT(*) AS tx_count,
                COALESCE(SUM(total_profit), 0) AS profit
             FROM orders
             WHERE status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')",
        );
        if let Some(d) = date_from {
            qb.push(" AND COALESCE(invoice_date, order_date) >= ")
                .push_bind(d);
        }
        if let Some(d) = date_to {
            qb.push(" AND COALESCE(invoice_date, order_date) <= ")
                .push_bind(d);
        }
        let r = qb.build().fetch_one(pool).await?;
        Ok((r.get("revenue"), r.get("tx_count"), r.get("profit")))
    }

    async fn range_prospect_count(
        pool: &SqlitePool,
        date_from: Option<&str>,
        date_to: Option<&str>,
    ) -> anyhow::Result<i64> {
        let mut qb =
            sqlx::QueryBuilder::new("SELECT COUNT(*) FROM orders WHERE status != 'CANCELLED'");
        if let Some(d) = date_from {
            qb.push(" AND order_date >= ").push_bind(d);
        }
        if let Some(d) = date_to {
            qb.push(" AND order_date <= ").push_bind(d);
        }
        let cnt: i64 = qb.build_query_scalar().fetch_one(pool).await?;
        Ok(cnt)
    }

    async fn month_sales_stats(pool: &SqlitePool, ym: &str) -> anyhow::Result<(i64, i64, i64)> {
        let r = sqlx::query(
            "SELECT
                COALESCE(SUM(grand_total), 0) AS revenue,
                COUNT(*) AS tx_count,
                COALESCE(SUM(total_profit), 0) AS profit
             FROM orders
             WHERE status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
               AND substr(COALESCE(invoice_date, order_date), 1, 7) = ?",
        )
        .bind(ym)
        .fetch_one(pool)
        .await?;
        Ok((r.get("revenue"), r.get("tx_count"), r.get("profit")))
    }

    async fn month_prospect_count(pool: &SqlitePool, ym: &str) -> anyhow::Result<i64> {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM orders WHERE status != 'CANCELLED' AND substr(order_date, 1, 7) = ?",
        )
        .bind(ym)
        .fetch_one(pool)
        .await?;
        Ok(cnt)
    }
}
