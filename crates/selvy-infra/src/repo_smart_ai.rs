use chrono::{NaiveDate, Utc};
use selvy_domain::{
    AgingSummaryRow, SmartBusinessOverview, SmartCollectionItem, SmartCrmCustomer,
    SmartCustomerProfitability, SmartProductInsight, SmartRecommendation, SmartReorderPrediction,
    SmartRepeatReminder, aging_bucket, compute_margin_percent, format_idr,
};
use sqlx::{Row, SqlitePool};

pub struct SmartAiRepo;

impl SmartAiRepo {
    pub async fn get_overview(
        pool: &SqlitePool,
        date_from: Option<&str>,
        date_to: Option<&str>,
        can_view_profit: bool,
    ) -> anyhow::Result<SmartBusinessOverview> {
        let df = date_from.map(str::trim).filter(|s| !s.is_empty());
        let dt = date_to.map(str::trim).filter(|s| !s.is_empty());
        let today = (Utc::now() + chrono::Duration::hours(8)).date_naive();

        // 1. Overall KPI & Conversion metrics for selected period
        let mut kpi_qb = sqlx::QueryBuilder::new(
            "SELECT
                COUNT(*) AS total_non_cancel,
                SUM(CASE WHEN status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN 1 ELSE 0 END) AS po_cnt,
                COALESCE(SUM(CASE WHEN status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN grand_total ELSE 0 END), 0) AS revenue,
                COALESCE(SUM(CASE WHEN status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN total_cogs ELSE 0 END), 0) AS cogs,
                COALESCE(SUM(CASE WHEN status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN total_profit ELSE 0 END), 0) AS profit,
                COALESCE(SUM(CASE WHEN status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN paid_amount ELSE 0 END), 0) AS paid_sum,
                COALESCE(SUM(CASE WHEN status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') AND payment_status != 'PAID' THEN remaining_amount ELSE 0 END), 0) AS unpaid_ar,
                SUM(CASE WHEN status IN ('DRAFT','QUOTATION_SENT') THEN 1 ELSE 0 END) AS open_cnt,
                COALESCE(SUM(CASE WHEN status IN ('DRAFT','QUOTATION_SENT') THEN grand_total ELSE 0 END), 0) AS open_val
             FROM orders
             WHERE status != 'CANCELLED'",
        );
        if let Some(d) = df {
            kpi_qb
                .push(" AND COALESCE(invoice_date, order_date) >= ")
                .push_bind(d);
        }
        if let Some(d) = dt {
            kpi_qb
                .push(" AND COALESCE(invoice_date, order_date) <= ")
                .push_bind(d);
        }
        let kpi = kpi_qb.build().fetch_one(pool).await?;

        let total_non_cancel: i64 = kpi.get("total_non_cancel");
        let po_cnt: i64 = kpi.get::<Option<i64>, _>("po_cnt").unwrap_or(0);
        let total_revenue: i64 = kpi.get("revenue");
        let total_cogs: i64 = kpi.get("cogs");
        let total_profit: i64 = kpi.get("profit");
        let paid_sum: i64 = kpi.get("paid_sum");
        let total_unpaid_ar: i64 = kpi.get("unpaid_ar");
        let open_pipeline_count: i64 = kpi.get::<Option<i64>, _>("open_cnt").unwrap_or(0);
        let open_pipeline_value: i64 = kpi.get("open_val");

        let conversion_rate_pct = if total_non_cancel > 0 {
            (po_cnt as f64 / total_non_cancel as f64) * 100.0
        } else {
            0.0
        };
        let collection_rate_pct = if total_revenue > 0 {
            ((paid_sum as f64 / total_revenue as f64) * 100.0).min(100.0)
        } else {
            100.0
        };
        let avg_margin_pct = compute_margin_percent(total_revenue, total_profit);

        // 2. Recent monthly revenue series for weighted moving-average forecast
        let m_rows = sqlx::query(
            "SELECT substr(COALESCE(invoice_date, order_date), 1, 7) AS ym,
                    COALESCE(SUM(grand_total), 0) AS rev
             FROM orders
             WHERE status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
             GROUP BY ym
             ORDER BY ym DESC
             LIMIT 6",
        )
        .fetch_all(pool)
        .await?;
        let recent_revs: Vec<i64> = m_rows.into_iter().map(|r| r.get::<i64, _>("rev")).collect();
        let projected_next_month_revenue = if recent_revs.is_empty() {
            0
        } else {
            let mut w_sum = 0.0f64;
            let mut w_tot = 0.0f64;
            for (idx, rev) in recent_revs.iter().take(4).enumerate() {
                let w = (4 - idx) as f64; // heavier weight on latest months
                w_sum += (*rev as f64) * w;
                w_tot += w;
            }
            if w_tot > 0.0 {
                (w_sum / w_tot).round() as i64
            } else {
                0
            }
        };
        let projected_pipeline_closing = ((open_pipeline_value as f64)
            * (conversion_rate_pct.clamp(15.0, 90.0) / 100.0))
            .round() as i64;

        // 3. Smart CRM (Customer RFM & Churn Risk)
        let mut crm_qb = sqlx::QueryBuilder::new(
            "SELECT c.id, c.code, c.name, c.city, c.pic_name,
                    COALESCE(NULLIF(c.pic_phone, ''), c.phone) AS contact_phone,
                    COUNT(o.id) AS total_orders,
                    SUM(CASE WHEN o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN 1 ELSE 0 END) AS po_count,
                    COALESCE(SUM(CASE WHEN o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN o.grand_total ELSE 0 END), 0) AS total_spend,
                    COALESCE(SUM(CASE WHEN o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') AND o.payment_status != 'PAID' THEN o.remaining_amount ELSE 0 END), 0) AS unpaid_ar,
                    COALESCE(MAX(o.order_date), '') AS last_order_date
             FROM customers c
             LEFT JOIN orders o ON o.customer_id = c.id AND o.status != 'CANCELLED'",
        );
        if let Some(d) = df {
            crm_qb.push(" AND o.order_date >= ").push_bind(d);
        }
        if let Some(d) = dt {
            crm_qb.push(" AND o.order_date <= ").push_bind(d);
        }
        crm_qb.push(" WHERE c.is_active = 1 GROUP BY c.id, c.code, c.name, c.city, c.pic_name, contact_phone ORDER BY total_spend DESC, total_orders DESC");
        let crm_rows = crm_qb.build().fetch_all(pool).await?;

        let mut crm_customers = Vec::with_capacity(crm_rows.len());
        let mut buyers_count = 0usize;
        let mut repeat_buyers = 0usize;
        let mut vip_count = 0usize;
        let mut churn_risk_count = 0usize;

        // Average spend among active buyers for VIP threshold
        let mut spend_list: Vec<i64> = crm_rows
            .iter()
            .map(|r| r.get::<i64, _>("total_spend"))
            .filter(|&s| s > 0)
            .collect();
        spend_list.sort_unstable();
        let vip_threshold = if spend_list.is_empty() {
            10_000_000
        } else {
            spend_list[(spend_list.len() * 3) / 4].max(5_000_000)
        };

        for r in crm_rows {
            let total_orders: i64 = r.get("total_orders");
            let po_count: i64 = r.get::<Option<i64>, _>("po_count").unwrap_or(0);
            let total_spend: i64 = r.get("total_spend");
            let unpaid_ar: i64 = r.get("unpaid_ar");
            let last_order_date: String = r.get("last_order_date");
            if po_count > 0 {
                buyers_count += 1;
            }
            if po_count >= 2 {
                repeat_buyers += 1;
            }
            let days_since_last = if last_order_date.is_empty() {
                999
            } else {
                NaiveDate::parse_from_str(&last_order_date, "%Y-%m-%d")
                    .map(|d| (today - d).num_days().max(0))
                    .unwrap_or(0)
            };
            let avg_order_value = if po_count > 0 {
                total_spend / po_count
            } else {
                0
            };

            let (segment, segment_label, recommendation) = if po_count == 0 {
                (
                    "PROSPECT",
                    "Prospek / Belum PO",
                    if total_orders > 0 {
                        "Follow-up penawaran terbuka & tawarkan penyesuaian harga khusus."
                    } else {
                        "Kirim katalog produk unggulan untuk membuka transaksi pertama."
                    },
                )
            } else if days_since_last >= 45 && total_spend >= vip_threshold / 2 {
                churn_risk_count += 1;
                (
                    "CHURN_RISK",
                    "Berisiko Churn",
                    "Sudah lama tidak repeat order — segera hubungi PIC & cek kebutuhan stok berkala.",
                )
            } else if total_spend >= vip_threshold || po_count >= 4 {
                vip_count += 1;
                (
                    "VIP_LOYAL",
                    "VIP / Loyal",
                    if unpaid_ar > 0 {
                        "Pelanggan utama: jaga SLA pengiriman sambil kawal pelunasan piutang aktif."
                    } else {
                        "Kunci loyalitas dengan kontrak harga khusus & tawarkan cross-sell produk margin tinggi."
                    },
                )
            } else {
                (
                    "GROWING",
                    "Berkembang",
                    "Dorong frekuensi repeat order lewat penawaran paket rutin bulanan.",
                )
            };

            if total_orders > 0 || crm_customers.len() < 40 {
                crm_customers.push(SmartCrmCustomer {
                    customer_id: r.get("id"),
                    customer_code: r.get("code"),
                    customer_name: r.get("name"),
                    city: r.get("city"),
                    pic_name: r.get("pic_name"),
                    pic_phone: r.get("contact_phone"),
                    po_count,
                    total_orders,
                    total_spend,
                    avg_order_value,
                    unpaid_ar,
                    last_order_date: if last_order_date.is_empty() {
                        "-".to_string()
                    } else {
                        last_order_date
                    },
                    days_since_last: if days_since_last == 999 {
                        0
                    } else {
                        days_since_last
                    },
                    segment: segment.to_string(),
                    segment_label: segment_label.to_string(),
                    recommendation: recommendation.to_string(),
                });
            }
        }

        let repeat_customer_pct = if buyers_count > 0 {
            (repeat_buyers as f64 / buyers_count as f64) * 100.0
        } else {
            0.0
        };

        let top3_spend: i64 = crm_customers.iter().take(3).map(|c| c.total_spend).sum();
        let top3_concentration_pct = if total_revenue > 0 {
            (top3_spend as f64 / total_revenue as f64) * 100.0
        } else {
            0.0
        };

        // 4. Smart Produk & Margin Analysis
        let mut prod_qb = sqlx::QueryBuilder::new(
            "SELECT oi.product_name_snapshot AS product_name,
                    MAX(oi.unit_snapshot) AS unit_code,
                    COALESCE(SUM(oi.qty), 0) AS total_qty,
                    COUNT(DISTINCT oi.order_id) AS order_freq,
                    COALESCE(SUM(oi.line_total), 0) AS total_revenue,
                    COALESCE(SUM(oi.line_cogs), 0) AS total_cogs,
                    COALESCE(SUM(oi.line_profit), 0) AS total_profit
             FROM order_items oi
             JOIN orders o ON o.id = oi.order_id
             WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')",
        );
        if let Some(d) = df {
            prod_qb
                .push(" AND COALESCE(o.invoice_date, o.order_date) >= ")
                .push_bind(d);
        }
        if let Some(d) = dt {
            prod_qb
                .push(" AND COALESCE(o.invoice_date, o.order_date) <= ")
                .push_bind(d);
        }
        prod_qb.push(" GROUP BY oi.product_name_snapshot ORDER BY total_revenue DESC LIMIT 50");
        let prod_rows = prod_qb.build().fetch_all(pool).await?;

        let mut product_insights = Vec::with_capacity(prod_rows.len());
        let mut star_product_count = 0usize;
        let mut low_margin_product_count = 0usize;
        let prod_rev_total: i64 = prod_rows
            .iter()
            .map(|r| r.get::<i64, _>("total_revenue"))
            .sum::<i64>()
            .max(1);

        for r in prod_rows {
            let rev: i64 = r.get("total_revenue");
            let cogs: i64 = r.get("total_cogs");
            let profit: i64 = r.get("total_profit");
            let freq: i64 = r.get("order_freq");
            let margin_pct = compute_margin_percent(rev, profit);
            let share_pct = (rev as f64 / prod_rev_total as f64) * 100.0;

            let (tier, tier_label, recommendation) = if !can_view_profit {
                if share_pct >= 5.0 || freq >= 3 {
                    star_product_count += 1;
                    (
                        "STAR",
                        "Produk Bintang",
                        "Jaga ketersediaan stok & jadikan produk utama untuk penawaran kontrak tahunan.",
                    )
                } else if freq >= 2 {
                    (
                        "ACTIVE",
                        "Produk Aktif",
                        "Pastikan pasokan stabil dan tawarkan secara berkala ke pelanggan eksisting.",
                    )
                } else {
                    (
                        "SLOW_MOVING",
                        "Perlu Dorongan Penjualan",
                        "Tawarkan dalam paket bundling bersama produk terlaris.",
                    )
                }
            } else if margin_pct < 10.0 && rev > 0 {
                low_margin_product_count += 1;
                (
                    "VOLUME_LOW_MARGIN",
                    "Margin Tipis (<10%)",
                    "Evaluasi ulang harga jual atau negosiasi HPP supplier agar laba tidak tergerus.",
                )
            } else if share_pct >= 5.0 || freq >= 3 {
                star_product_count += 1;
                (
                    "STAR",
                    "Produk Bintang",
                    "Jaga ketersediaan stok & jadikan produk utama untuk penawaran kontrak tahunan.",
                )
            } else if margin_pct >= 20.0 {
                (
                    "HIGH_MARGIN_POTENTIAL",
                    "Margin Tinggi (Potensial)",
                    "Dorong sebagai produk upsell/cross-sell ke customer VIP untuk mendongkrak profit.",
                )
            } else {
                (
                    "SLOW_MOVING",
                    "Perlu Dorongan Penjualan",
                    "Tawarkan dalam paket bundling bersama produk terlaris.",
                )
            };

            product_insights.push(SmartProductInsight {
                product_name: r.get("product_name"),
                unit_code: r.get("unit_code"),
                total_qty: r.get("total_qty"),
                order_freq: freq,
                total_revenue: rev,
                total_cogs: if can_view_profit { cogs } else { 0 },
                total_profit: if can_view_profit { profit } else { 0 },
                margin_pct: if can_view_profit { margin_pct } else { 0.0 },
                revenue_share_pct: share_pct,
                tier: tier.to_string(),
                tier_label: tier_label.to_string(),
                recommendation: recommendation.to_string(),
            });
        }

        // 5. Hot Prospects (Open quotations sorted by value)
        let hot_rows = sqlx::query(
            "SELECT o.id, o.customer_id, o.quotation_no AS doc_no, c.name AS customer_name,
                    o.order_date AS ref_date, o.grand_total AS amount
             FROM orders o
             JOIN customers c ON c.id = o.customer_id
             WHERE o.status IN ('DRAFT', 'QUOTATION_SENT')
             ORDER BY o.grand_total DESC, o.order_date ASC
             LIMIT 15",
        )
        .fetch_all(pool)
        .await?;
        let hot_prospects: Vec<AgingSummaryRow> = hot_rows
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

        // 6. Smart Collection Queue (Unpaid AR prioritized by per-customer payment terms & amount)
        let default_terms: i32 = sqlx::query_scalar::<_, i32>(
            "SELECT payment_terms_days FROM company_settings WHERE id = 1",
        )
        .fetch_optional(pool)
        .await?
        .unwrap_or(14);
        let col_rows = sqlx::query(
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
             ORDER BY o.remaining_amount DESC, ref_date ASC
             LIMIT 20",
        )
        .fetch_all(pool)
        .await?;

        let mut overdue_30_sum = 0i64;
        let mut overdue_30_cnt = 0usize;
        let mut collection_queue: Vec<SmartCollectionItem> = col_rows
            .into_iter()
            .map(|r| {
                let ref_date: String = r.get("ref_date");
                let amount: i64 = r.get("amount");
                let terms_days = r
                    .try_get::<Option<i32>, _>("cust_terms")
                    .ok()
                    .flatten()
                    .unwrap_or(default_terms)
                    .max(0);
                let days_late = NaiveDate::parse_from_str(&ref_date, "%Y-%m-%d")
                    .map(|d| {
                        let due = d + chrono::Duration::days(terms_days as i64);
                        (today - due).num_days().max(0)
                    })
                    .unwrap_or(0);
                if days_late > 0 {
                    overdue_30_sum += amount;
                    overdue_30_cnt += 1;
                }
                let (risk_level, recommendation) = if days_late > 14 {
                    (
                        "KRITIS",
                        "Lewat jatuh tempo >14 hari — eskalasi penagihan ke PIC/manajemen & tahan kredit PO baru.",
                    )
                } else if days_late > 0 {
                    (
                        "WASPADA",
                        "Sudah melewati jatuh tempo customer — segera kirim pengingat invoice via WhatsApp.",
                    )
                } else {
                    ("NORMAL", "Belum jatuh tempo — pantau sesuai termin customer.")
                };
                SmartCollectionItem {
                    order_id: r.get("id"),
                    customer_id: r.get("customer_id"),
                    doc_no: r.get("doc_no"),
                    customer_name: r.get("customer_name"),
                    ref_date,
                    days_overdue: days_late,
                    remaining_amount: amount,
                    risk_level: risk_level.to_string(),
                    recommendation: recommendation.to_string(),
                }
            })
            .collect();
        collection_queue.sort_by(|a, b| {
            b.days_overdue
                .cmp(&a.days_overdue)
                .then_with(|| b.remaining_amount.cmp(&a.remaining_amount))
        });

        // 7. Compute Business Health Score (0-100)
        let s_conv = (conversion_rate_pct / 75.0).min(1.0) * 25.0;
        let s_coll = (collection_rate_pct / 95.0).min(1.0) * 30.0;
        let s_margin = (avg_margin_pct / 20.0).min(1.0) * 25.0;
        let s_repeat = (repeat_customer_pct / 60.0).min(1.0) * 20.0;
        let health_score = (s_conv + s_coll + s_margin + s_repeat).round() as i32;
        let health_label = if health_score >= 80 {
            "Sangat Sehat"
        } else if health_score >= 60 {
            "Baik — Ada Ruang Optimasi"
        } else if health_score >= 40 {
            "Perlu Perhatian"
        } else {
            "Kritis — Butuh Tindakan Cepat"
        }
        .to_string();

        // 8. Build Prioritized Actionable Recommendations
        let mut recommendations = Vec::new();
        if overdue_30_cnt > 0 {
            recommendations.push(SmartRecommendation {
                priority: "URGENT".into(),
                category: "KEUANGAN".into(),
                title: format!("Tagih {overdue_30_cnt} Invoice Jatuh Tempo (>30 Hari)"),
                description: format!(
                    "Terdapat piutang melewati 30 hari senilai {}. Mempercepat penagihan langsung memperbaiki arus kas operasional.",
                    format_idr(overdue_30_sum)
                ),
                impact_label: format!("Arus kas +{}", format_idr(overdue_30_sum)),
                action_url: "/orders?payment=UNPAID".into(),
                action_label: "Buka Daftar Piutang".into(),
            });
        }
        if open_pipeline_count > 0 {
            recommendations.push(SmartRecommendation {
                priority: "OPPORTUNITY".into(),
                category: "CRM".into(),
                title: format!("Follow-Up {open_pipeline_count} Prospek Terbuka Bernilai Besar"),
                description: format!(
                    "Total nilai penawaran belum PO mencapai {}. Dengan rasio konversi saat ini ({:.1}%), potensi closing diperkirakan {}.",
                    format_idr(open_pipeline_value),
                    conversion_rate_pct,
                    format_idr(projected_pipeline_closing)
                ),
                impact_label: format!("Potensi +{}", format_idr(projected_pipeline_closing)),
                action_url: "/orders?status=QUOTATION_SENT".into(),
                action_label: "Follow-Up Prospek".into(),
            });
        }
        if churn_risk_count > 0 {
            recommendations.push(SmartRecommendation {
                priority: "URGENT".into(),
                category: "CRM".into(),
                title: format!("Aktifkan Kembali {churn_risk_count} Pelanggan Berisiko Churn"),
                description: "Beberapa pelanggan yang sebelumnya rutin bertransaksi sudah >45 hari belum memesan kembali. Hubungi PIC dengan penawaran harga khusus.".into(),
                impact_label: "Jaga retensi omzet".into(),
                action_url: "/customers".into(),
                action_label: "Atur Harga Khusus".into(),
            });
        }
        if can_view_profit && low_margin_product_count > 0 {
            recommendations.push(SmartRecommendation {
                priority: "STRATEGY".into(),
                category: "PRODUK".into(),
                title: format!("Audit Margin {low_margin_product_count} Produk (<10%)"),
                description: "Produk dengan margin tipis berisiko menggerus laba bersih saat biaya logistik naik. Pertimbangkan penyesuaian harga default atau negosiasi HPP.".into(),
                impact_label: "Kenaikan profit bersih".into(),
                action_url: "/products".into(),
                action_label: "Cek Master Barang".into(),
            });
        }
        if top3_concentration_pct >= 55.0 {
            recommendations.push(SmartRecommendation {
                priority: "STRATEGY".into(),
                category: "PERTUMBUHAN".into(),
                title: format!(
                    "Diversifikasi Pelanggan (Top 3 = {:.1}% Omzet)",
                    top3_concentration_pct
                ),
                description: "Ketergantungan omzet pada 3 pelanggan teratas cukup tinggi. Perluas akuisisi prospek baru agar bisnis lebih tahan guncangan.".into(),
                impact_label: "Kurangi risiko bisnis".into(),
                action_url: "/orders/new".into(),
                action_label: "Buat Penawaran Baru".into(),
            });
        }

        // 8. 6-Card Customer Funnel + Repeat Reminders + AI Reorder Predictions + Customer Profitability
        let cust_stats_rows = sqlx::query(
            "SELECT c.id, c.name, COALESCE(NULLIF(c.pic_phone, ''), c.phone) AS contact_phone,
                    COUNT(o.id) AS total_orders,
                    SUM(CASE WHEN o.status IN ('DRAFT','QUOTATION_SENT') THEN 1 ELSE 0 END) AS open_quotes,
                    SUM(CASE WHEN o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN 1 ELSE 0 END) AS po_cnt,
                    SUM(CASE WHEN o.payment_status = 'PAID' THEN 1 ELSE 0 END) AS paid_cnt,
                    COALESCE(SUM(CASE WHEN o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN o.grand_total ELSE 0 END), 0) AS spend,
                    COALESCE(SUM(CASE WHEN o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN o.total_profit ELSE 0 END), 0) AS profit,
                    COALESCE(MIN(CASE WHEN o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN o.order_date END), '') AS first_po_date,
                    COALESCE(MAX(CASE WHEN o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN o.order_date END), '') AS last_po_date,
                    COALESCE((
                        SELECT oi.product_name_snapshot
                        FROM order_items oi
                        JOIN orders o2 ON o2.id = oi.order_id
                        WHERE o2.customer_id = c.id AND o2.status != 'CANCELLED'
                        ORDER BY o2.order_date DESC, oi.line_no ASC
                        LIMIT 1
                    ), '') AS last_item_name
             FROM customers c
             LEFT JOIN orders o ON o.customer_id = c.id AND o.status != 'CANCELLED'
             WHERE c.is_active = 1
             GROUP BY c.id",
        )
        .fetch_all(pool)
        .await?;

        let mut funnel_total_customers = 0usize;
        let mut funnel_leads = 0usize;
        let mut funnel_prospects = 0usize;
        let mut funnel_closing_paid = 0usize;
        let mut funnel_active_90d = 0usize;
        let mut funnel_dormant_90d = 0usize;

        let mut repeat_reminders: Vec<SmartRepeatReminder> = Vec::new();
        let mut reorder_predictions: Vec<SmartReorderPrediction> = Vec::new();
        let mut customer_profitability: Vec<SmartCustomerProfitability> = Vec::new();

        for r in cust_stats_rows {
            funnel_total_customers += 1;
            let cid: String = r.get("id");
            let cname: String = r.get("name");
            let phone: String = r.get("contact_phone");
            let total_orders: i64 = r.get("total_orders");
            let open_quotes: i64 = r.get::<Option<i64>, _>("open_quotes").unwrap_or(0);
            let po_cnt: i64 = r.get::<Option<i64>, _>("po_cnt").unwrap_or(0);
            let paid_cnt: i64 = r.get::<Option<i64>, _>("paid_cnt").unwrap_or(0);
            let spend: i64 = r.get("spend");
            let profit: i64 = r.get("profit");
            let first_po: String = r.get("first_po_date");
            let last_po: String = r.get("last_po_date");
            let last_item: String = r.get("last_item_name");

            if total_orders == 0 {
                funnel_leads += 1;
            }
            if open_quotes > 0 && po_cnt == 0 {
                funnel_prospects += 1;
            }
            if paid_cnt > 0 {
                funnel_closing_paid += paid_cnt as usize;
            }

            let days_since = if last_po.is_empty() {
                999
            } else {
                NaiveDate::parse_from_str(&last_po, "%Y-%m-%d")
                    .map(|d| (today - d).num_days().max(0))
                    .unwrap_or(999)
            };

            if po_cnt > 0 {
                if days_since <= 90 {
                    funnel_active_90d += 1;
                } else {
                    funnel_dormant_90d += 1;
                }

                if (30..=180).contains(&days_since) {
                    repeat_reminders.push(SmartRepeatReminder {
                        customer_id: cid.clone(),
                        customer_name: cname.clone(),
                        contact_phone: phone.clone(),
                        last_item_name: if last_item.is_empty() {
                            "Produk sebelumnya".to_string()
                        } else {
                            last_item.clone()
                        },
                        last_order_date: last_po.clone(),
                        days_since,
                    });
                }

                if po_cnt >= 2 {
                    let span = match (
                        NaiveDate::parse_from_str(&first_po, "%Y-%m-%d"),
                        NaiveDate::parse_from_str(&last_po, "%Y-%m-%d"),
                    ) {
                        (Ok(d1), Ok(d2)) => (d2 - d1).num_days().max(15),
                        _ => 45,
                    };
                    let avg_cycle = (span / (po_cnt - 1).max(1)).clamp(14, 180);
                    reorder_predictions.push(SmartReorderPrediction {
                        customer_id: cid.clone(),
                        customer_name: cname.clone(),
                        contact_phone: phone.clone(),
                        avg_cycle_days: avg_cycle,
                        days_since,
                        is_overdue: days_since > avg_cycle,
                        last_item_name: last_item.clone(),
                    });
                }

                if spend > 0 {
                    customer_profitability.push(SmartCustomerProfitability {
                        customer_id: cid,
                        customer_name: cname,
                        total_spend: spend,
                        total_profit: if can_view_profit { profit } else { 0 },
                        margin_pct: if can_view_profit {
                            compute_margin_percent(spend, profit)
                        } else {
                            0.0
                        },
                    });
                }
            }
        }

        repeat_reminders.sort_by_key(|a| std::cmp::Reverse(a.days_since));
        reorder_predictions.sort_by(|a, b| {
            b.is_overdue
                .cmp(&a.is_overdue)
                .then_with(|| b.days_since.cmp(&a.days_since))
        });
        customer_profitability.sort_by(|a, b| {
            if can_view_profit {
                b.total_profit
                    .cmp(&a.total_profit)
                    .then_with(|| b.total_spend.cmp(&a.total_spend))
            } else {
                b.total_spend.cmp(&a.total_spend)
            }
        });

        Ok(SmartBusinessOverview {
            health_score,
            health_label,
            conversion_rate_pct,
            collection_rate_pct,
            repeat_customer_pct,
            avg_margin_pct: if can_view_profit { avg_margin_pct } else { 0.0 },
            total_revenue,
            total_cogs: if can_view_profit { total_cogs } else { 0 },
            total_profit: if can_view_profit { total_profit } else { 0 },
            total_unpaid_ar,
            open_pipeline_value,
            open_pipeline_count,
            projected_next_month_revenue,
            projected_pipeline_closing,
            top3_concentration_pct,
            vip_count,
            churn_risk_count,
            star_product_count,
            low_margin_product_count,
            funnel_total_customers,
            funnel_leads,
            funnel_prospects,
            funnel_closing_paid,
            funnel_active_90d,
            funnel_dormant_90d,
            recommendations,
            crm_customers,
            product_insights,
            hot_prospects,
            collection_queue,
            repeat_reminders,
            reorder_predictions,
            customer_profitability,
        })
    }
}
