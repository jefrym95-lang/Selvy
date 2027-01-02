use chrono::{NaiveDate, Utc};
use selvy_domain::{
    AgingSummaryRow, AiAskResponse, AiFaq, AiFaqSuggestion, AiTypoCorrection,
    SmartBusinessOverview, SmartCollectionItem, SmartCrmCustomer, SmartCustomerProfitability,
    SmartProductInsight, SmartRecommendation, SmartReorderPrediction, SmartRepeatReminder,
    aging_bucket, compute_margin_percent, format_idr,
};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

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

    // ==================== SQL FAQ KNOWLEDGE BASE & FUZZY TYPO ENGINE ====================

    pub async fn list_faqs(
        pool: &SqlitePool,
        include_inactive: bool,
    ) -> anyhow::Result<Vec<AiFaq>> {
        let sql = if include_inactive {
            "SELECT id, category, question, keywords, answer, live_metric, hit_count, is_active, created_at, updated_at
             FROM ai_faq
             ORDER BY is_active DESC, category ASC, hit_count DESC, question ASC"
        } else {
            "SELECT id, category, question, keywords, answer, live_metric, hit_count, is_active, created_at, updated_at
             FROM ai_faq
             WHERE is_active = 1
             ORDER BY category ASC, hit_count DESC, question ASC"
        };
        let rows = sqlx::query(sql).fetch_all(pool).await?;
        Ok(rows
            .into_iter()
            .map(|r| AiFaq {
                id: r.get("id"),
                category: r.get("category"),
                question: r.get("question"),
                keywords: r.get("keywords"),
                answer: r.get("answer"),
                live_metric: r.get("live_metric"),
                hit_count: r.get("hit_count"),
                is_active: r.get::<i64, _>("is_active") != 0,
                created_at: r.get("created_at"),
                updated_at: r.get("updated_at"),
            })
            .collect())
    }

    pub async fn create_faq(
        pool: &SqlitePool,
        category: &str,
        question: &str,
        keywords: &str,
        answer: &str,
        live_metric: &str,
    ) -> anyhow::Result<AiFaq> {
        let question = question.trim();
        let answer = answer.trim();
        if question.is_empty() || answer.is_empty() {
            anyhow::bail!("Pertanyaan dan jawaban FAQ wajib diisi.");
        }
        let cat = normalize_faq_category(category);
        let metric = normalize_live_metric(live_metric);
        let kw = keywords.trim();
        let id = format!("faq-{}", Uuid::new_v4());
        let now = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();

        sqlx::query(
            "INSERT INTO ai_faq (id, category, question, keywords, answer, live_metric, hit_count, is_active, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, 0, 1, ?, ?)",
        )
        .bind(&id)
        .bind(&cat)
        .bind(question)
        .bind(kw)
        .bind(answer)
        .bind(&metric)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;

        Ok(AiFaq {
            id,
            category: cat,
            question: question.to_string(),
            keywords: kw.to_string(),
            answer: answer.to_string(),
            live_metric: metric,
            hit_count: 0,
            is_active: true,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub async fn update_faq(
        pool: &SqlitePool,
        id: &str,
        category: &str,
        question: &str,
        keywords: &str,
        answer: &str,
        live_metric: &str,
    ) -> anyhow::Result<()> {
        let question = question.trim();
        let answer = answer.trim();
        if question.is_empty() || answer.is_empty() {
            anyhow::bail!("Pertanyaan dan jawaban FAQ wajib diisi.");
        }
        let cat = normalize_faq_category(category);
        let metric = normalize_live_metric(live_metric);
        let now = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let res = sqlx::query(
            "UPDATE ai_faq
             SET category = ?, question = ?, keywords = ?, answer = ?, live_metric = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(&cat)
        .bind(question)
        .bind(keywords.trim())
        .bind(answer)
        .bind(&metric)
        .bind(&now)
        .bind(id)
        .execute(pool)
        .await?;
        if res.rows_affected() == 0 {
            anyhow::bail!("Data FAQ tidak ditemukan.");
        }
        Ok(())
    }

    pub async fn toggle_faq(pool: &SqlitePool, id: &str) -> anyhow::Result<bool> {
        let cur: Option<i64> = sqlx::query_scalar("SELECT is_active FROM ai_faq WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await?;
        let Some(active) = cur else {
            anyhow::bail!("Data FAQ tidak ditemukan.");
        };
        let next = active == 0;
        let now = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
        sqlx::query("UPDATE ai_faq SET is_active = ?, updated_at = ? WHERE id = ?")
            .bind(if next { 1 } else { 0 })
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
        Ok(next)
    }

    pub async fn delete_faq(pool: &SqlitePool, id: &str) -> anyhow::Result<()> {
        let res = sqlx::query("DELETE FROM ai_faq WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await?;
        if res.rows_affected() == 0 {
            anyhow::bail!("Data FAQ tidak ditemukan.");
        }
        Ok(())
    }

    pub async fn ask_faq(
        pool: &SqlitePool,
        raw_question: &str,
        can_view_profit: bool,
    ) -> anyhow::Result<AiAskResponse> {
        let query = raw_question.trim();
        let faqs = Self::list_faqs(pool, false).await?;

        if query.is_empty() {
            let suggestions = faqs
                .iter()
                .take(4)
                .map(|f| AiFaqSuggestion {
                    id: f.id.clone(),
                    category: f.category.clone(),
                    question: f.question.clone(),
                    confidence_pct: 100,
                })
                .collect();
            return Ok(AiAskResponse {
                matched: false,
                confidence_pct: 0,
                faq_id: None,
                category: "UMUM".to_string(),
                matched_question: String::new(),
                answer: "Silakan ketik pertanyaan Anda seputar penjualan, piutang, hutang supplier, stok barang, rekening bank, atau panduan operasional. Anda juga dapat memilih salah satu pertanyaan cepat di bawah ini.".to_string(),
                live_sql_summary: String::new(),
                matched_keywords: Vec::new(),
                typo_corrections: Vec::new(),
                suggestions,
            });
        }

        let user_tokens = extract_query_tokens(query);
        let q_lower = query.to_ascii_lowercase();

        let mut scored: Vec<(f64, usize, Vec<String>, Vec<AiTypoCorrection>)> = faqs
            .iter()
            .enumerate()
            .map(|(idx, faq)| {
                let (score, kws, typos) = score_faq_entry(&q_lower, &user_tokens, faq);
                (score, idx, kws, typos)
            })
            .collect();

        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| faqs[b.1].hit_count.cmp(&faqs[a.1].hit_count))
        });

        let entity_sql = lookup_live_entity_sql(pool, &user_tokens, can_view_profit)
            .await
            .unwrap_or_default();

        if let Some((top_score, top_idx, matched_keywords, typo_corrections)) = scored.first() {
            let confidence_pct = ((*top_score * 100.0).round() as i32).clamp(0, 100);
            if *top_score >= 0.42 {
                let best = &faqs[*top_idx];
                let _ = sqlx::query("UPDATE ai_faq SET hit_count = hit_count + 1 WHERE id = ?")
                    .bind(&best.id)
                    .execute(pool)
                    .await;

                let mut live_sql_summary =
                    build_live_sql_summary(pool, &best.live_metric, can_view_profit)
                        .await
                        .unwrap_or_default();
                if !entity_sql.is_empty() {
                    if !live_sql_summary.is_empty() {
                        live_sql_summary.push_str("\n\n");
                    }
                    live_sql_summary.push_str(&entity_sql);
                }

                let suggestions = scored
                    .iter()
                    .skip(1)
                    .filter(|(s, _, _, _)| *s >= 0.22)
                    .take(3)
                    .map(|(s, idx, _, _)| AiFaqSuggestion {
                        id: faqs[*idx].id.clone(),
                        category: faqs[*idx].category.clone(),
                        question: faqs[*idx].question.clone(),
                        confidence_pct: ((*s * 100.0).round() as i32).clamp(0, 100),
                    })
                    .collect();

                return Ok(AiAskResponse {
                    matched: true,
                    confidence_pct,
                    faq_id: Some(best.id.clone()),
                    category: best.category.clone(),
                    matched_question: best.question.clone(),
                    answer: best.answer.clone(),
                    live_sql_summary,
                    matched_keywords: matched_keywords.clone(),
                    typo_corrections: typo_corrections.clone(),
                    suggestions,
                });
            }
        }

        // If no FAQ matched strongly, check if live SQL entity search found an exact product/customer match
        if !entity_sql.is_empty() {
            let suggestions = scored
                .iter()
                .take(3)
                .map(|(s, idx, _, _)| AiFaqSuggestion {
                    id: faqs[*idx].id.clone(),
                    category: faqs[*idx].category.clone(),
                    question: faqs[*idx].question.clone(),
                    confidence_pct: ((*s * 100.0).round() as i32).clamp(0, 100),
                })
                .collect();
            return Ok(AiAskResponse {
                matched: true,
                confidence_pct: 72,
                faq_id: None,
                category: "DATA SQL LIVE".to_string(),
                matched_question: format!("Pencarian Basis Data Live: \"{}\"", query),
                answer: "Kami menemukan data yang cocok langsung di basis data SQL perusahaan berdasarkan kata kunci pertanyaan Anda:".to_string(),
                live_sql_summary: entity_sql,
                matched_keywords: user_tokens.iter().map(|t| t.canonical.clone()).collect(),
                typo_corrections: Vec::new(),
                suggestions,
            });
        }

        // Polite fallback with closest FAQ suggestions
        let suggestions: Vec<AiFaqSuggestion> = scored
            .iter()
            .take(4)
            .map(|(s, idx, _, _)| AiFaqSuggestion {
                id: faqs[*idx].id.clone(),
                category: faqs[*idx].category.clone(),
                question: faqs[*idx].question.clone(),
                confidence_pct: ((*s * 100.0).round() as i32).clamp(0, 100),
            })
            .collect();

        Ok(AiAskResponse {
            matched: false,
            confidence_pct: scored
                .first()
                .map(|(s, _, _, _)| ((*s * 100.0).round() as i32).clamp(0, 100))
                .unwrap_or(0),
            faq_id: None,
            category: "REKOMENDASI".to_string(),
            matched_question: String::new(),
            answer: "Mohon maaf, kami belum menemukan jawaban yang persis cocok di basis data FAQ untuk pertanyaan tersebut. Silakan coba gunakan kata kunci yang lebih spesifik (misalnya: omzet, piutang, hutang supplier, stok habis, rekening bank, surat jalan) atau pilih pertanyaan yang paling mendekati di bawah ini.".to_string(),
            live_sql_summary: String::new(),
            matched_keywords: Vec::new(),
            typo_corrections: Vec::new(),
            suggestions,
        })
    }
}

fn normalize_faq_category(raw: &str) -> String {
    let cleaned = raw.trim().to_ascii_uppercase();
    match cleaned.as_str() {
        "PENJUALAN" | "KEUANGAN" | "PEMBELIAN" | "STOK" | "OPERASIONAL" | "PENGATURAN" | "UMUM" => {
            cleaned
        }
        "" => "UMUM".to_string(),
        _ => cleaned.chars().take(24).collect(),
    }
}

fn normalize_live_metric(raw: &str) -> String {
    match raw.trim().to_ascii_uppercase().as_str() {
        "SALES_THIS_MONTH" => "SALES_THIS_MONTH".to_string(),
        "AR_SUMMARY" => "AR_SUMMARY".to_string(),
        "AP_SUMMARY" => "AP_SUMMARY".to_string(),
        "STOCK_ALERT" => "STOCK_ALERT".to_string(),
        "TOP_CUSTOMERS" => "TOP_CUSTOMERS".to_string(),
        "TOP_PRODUCTS" => "TOP_PRODUCTS".to_string(),
        "BANK_ACCOUNTS" => "BANK_ACCOUNTS".to_string(),
        "DELIVERY_PENDING" => "DELIVERY_PENDING".to_string(),
        "CASH_SUMMARY" => "CASH_SUMMARY".to_string(),
        _ => String::new(),
    }
}

#[derive(Debug, Clone)]
struct QueryToken {
    raw: String,
    canonical: String,
}

fn canonicalize_indonesian_term(word: &str) -> &'static str {
    match word {
        "omset" | "omst" => "omzet",
        "bln" => "bulan",
        "thn" => "tahun",
        "tgl" => "tanggal",
        "hrg" | "hrga" => "harga",
        "brg" | "brng" => "barang",
        "byr" | "bayr" => "bayar",
        "blm" | "blum" => "belum",
        "sdh" | "udh" | "udah" => "sudah",
        "rek" | "norek" | "rekenng" | "rekeing" => "rekening",
        "bnk" => "bank",
        "sj" | "do" => "surat jalan",
        "inv" | "invoce" | "invos" => "invoice",
        "cust" | "pelangan" | "planggan" | "klien" | "konsumen" => "customer",
        "sup" | "suplier" | "suplayer" | "vendor" | "toko" => "supplier",
        "ttd" => "tanda tangan",
        "wa" => "whatsapp",
        "utang" | "hutng" | "htng" => "hutang",
        "piutng" | "tagihn" => "piutang",
        "stock" | "stck" | "stk" => "stok",
        "hbis" | "habs" => "habis",
        "untung" | "laba" | "cuan" => "profit",
        "gnti" => "ganti",
        "lgo" => "logo",
        "srat" | "srt" => "surat",
        "jlan" | "jln" => "jalan",
        "parsil" | "parsal" => "parsial",
        "penawran" | "pnawaran" => "penawaran",
        "pembelan" | "beli" => "pembelian",
        "penjualn" | "jual" => "penjualan",
        _ => "",
    }
}

fn is_stopword(w: &str) -> bool {
    matches!(
        w,
        "yang"
            | "yg"
            | "di"
            | "ke"
            | "dari"
            | "dan"
            | "atau"
            | "ini"
            | "itu"
            | "ada"
            | "apa"
            | "apakah"
            | "saya"
            | "aku"
            | "kami"
            | "kita"
            | "anda"
            | "bisa"
            | "bisakah"
            | "tolong"
            | "dong"
            | "ya"
            | "kah"
            | "nya"
            | "untuk"
            | "utk"
            | "dengan"
            | "dgn"
            | "pada"
            | "adalah"
            | "berapa"
            | "brp"
            | "gimana"
            | "gmna"
            | "bagaimana"
            | "bgmn"
            | "mau"
            | "ingin"
            | "cek"
            | "lihat"
            | "tampilkan"
            | "info"
            | "siapa"
            | "saja"
            | "aja"
            | "mana"
            | "saat"
            | "sekarang"
            | "masih"
    )
}

fn split_clean_words(text: &str) -> Vec<String> {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 2)
        .map(ToString::to_string)
        .collect()
}

fn extract_query_tokens(text: &str) -> Vec<QueryToken> {
    let raw_words = split_clean_words(text);
    let mut filtered: Vec<QueryToken> = Vec::new();
    for w in &raw_words {
        if is_stopword(w) {
            continue;
        }
        let mapped = canonicalize_indonesian_term(w);
        if mapped.is_empty() {
            filtered.push(QueryToken {
                raw: w.clone(),
                canonical: w.clone(),
            });
        } else {
            for part in mapped.split_whitespace() {
                filtered.push(QueryToken {
                    raw: w.clone(),
                    canonical: part.to_string(),
                });
            }
        }
    }
    if filtered.is_empty() {
        for w in raw_words {
            filtered.push(QueryToken {
                raw: w.clone(),
                canonical: w,
            });
        }
    }
    filtered
}

/// Optimal String Alignment (Damerau-Levenshtein) distance for typo tolerance
/// including transpositions (e.g. `rekeing` <-> `rekening`, `invoce` <-> `invoice`).
fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let n = a_chars.len();
    let m = b_chars.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate().take(n + 1) {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate().take(m + 1) {
        *cell = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            let mut val = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1
                && j > 1
                && a_chars[i - 1] == b_chars[j - 2]
                && a_chars[i - 2] == b_chars[j - 1]
            {
                val = val.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = val;
        }
    }
    d[n][m]
}

fn word_similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let max_len = a.len().max(b.len());
    if max_len == 0 {
        return 0.0;
    }
    let min_len = a.len().min(b.len());
    if min_len >= 4 && (b.starts_with(a) || a.starts_with(b)) {
        return 0.90;
    }
    let dist = damerau_levenshtein(a, b);
    // Allow 1 edit on 3..=4-char words, 2 edits on 5..=8-char words, etc.
    let sim = 1.0 - (dist as f64 / max_len as f64);
    if min_len <= 3 && dist > 1 {
        return 0.0;
    }
    sim.max(0.0)
}

fn score_faq_entry(
    q_lower: &str,
    user_tokens: &[QueryToken],
    faq: &AiFaq,
) -> (f64, Vec<String>, Vec<AiTypoCorrection>) {
    if user_tokens.is_empty() {
        return (0.0, Vec::new(), Vec::new());
    }

    let kw_phrases: Vec<String> = faq
        .keywords
        .split([',', ';', '|'])
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let kw_words: Vec<String> = kw_phrases
        .iter()
        .flat_map(|p| split_clean_words(p))
        .collect();
    let q_words: Vec<String> = split_clean_words(&faq.question)
        .into_iter()
        .filter(|w| !is_stopword(w))
        .collect();
    let ans_words: Vec<String> = split_clean_words(&faq.answer)
        .into_iter()
        .filter(|w| !is_stopword(w) && w.len() >= 4)
        .collect();

    let mut matched_keywords: Vec<String> = Vec::new();
    let mut typo_corrections: Vec<AiTypoCorrection> = Vec::new();
    let mut token_score_sum = 0.0f64;
    let mut strong_hits = 0usize;

    for tok in user_tokens {
        let mut best_sim = 0.0f64;
        let mut best_target = String::new();
        let mut best_weight = 1.0f64;

        // 1. Check curated FAQ keywords (highest priority)
        for kw in &kw_words {
            let s = word_similarity(&tok.canonical, kw);
            if s > best_sim {
                best_sim = s;
                best_target = kw.clone();
                best_weight = 1.0;
            }
        }
        // 2. Check FAQ question tokens
        for qw in &q_words {
            let s = word_similarity(&tok.canonical, qw) * 0.96;
            if s > best_sim {
                best_sim = s;
                best_target = qw.clone();
                best_weight = 0.96;
            }
        }
        // 3. Light fallback on exact/near-exact words in answer
        if best_sim < 0.72 {
            for aw in &ans_words {
                let s = word_similarity(&tok.canonical, aw) * 0.70;
                if s > best_sim {
                    best_sim = s;
                    best_target = aw.clone();
                    best_weight = 0.70;
                }
            }
        }

        let effective_sim = best_sim / best_weight.max(0.01);
        if effective_sim >= 0.70 && best_sim >= 0.52 {
            strong_hits += 1;
            token_score_sum += best_sim;
            if !best_target.is_empty() && !matched_keywords.contains(&best_target) {
                matched_keywords.push(best_target.clone());
            }
            if tok.raw != best_target
                && !best_target.is_empty()
                && !typo_corrections
                    .iter()
                    .any(|t| t.original == tok.raw && t.corrected == best_target)
            {
                typo_corrections.push(AiTypoCorrection {
                    original: tok.raw.clone(),
                    corrected: best_target,
                });
            }
        }
    }

    if strong_hits == 0 {
        return (0.0, matched_keywords, typo_corrections);
    }

    let token_coverage = token_score_sum / (user_tokens.len() as f64);

    // Phrase bonus if a multi-word keyword or exact phrase appears in user query
    let mut phrase_bonus = 0.0f64;
    for phrase in &kw_phrases {
        if phrase.len() >= 4 && q_lower.contains(phrase) {
            phrase_bonus = (phrase_bonus + 0.16).min(0.28);
            if !matched_keywords.contains(phrase) {
                matched_keywords.push(phrase.clone());
            }
        }
    }
    // Bonus when multiple distinct keywords match the same FAQ
    let multi_hit_bonus = if strong_hits >= 3 {
        0.14
    } else if strong_hits == 2 {
        0.08
    } else {
        0.0
    };
    // Exact question match boost
    let exact_q_bonus = if faq.question.to_ascii_lowercase().contains(q_lower) && q_lower.len() >= 6
    {
        0.20
    } else {
        0.0
    };

    let final_score =
        (token_coverage * 0.84 + phrase_bonus + multi_hit_bonus + exact_q_bonus).clamp(0.0, 1.0);
    (final_score, matched_keywords, typo_corrections)
}

async fn build_live_sql_summary(
    pool: &SqlitePool,
    live_metric: &str,
    can_view_profit: bool,
) -> anyhow::Result<String> {
    let today_wita = (Utc::now() + chrono::Duration::hours(8)).date_naive();
    let ym_prefix = today_wita.format("%Y-%m").to_string();

    match live_metric {
        "SALES_THIS_MONTH" => {
            let row = sqlx::query(
                "SELECT
                    COUNT(*) AS cnt,
                    COALESCE(SUM(grand_total), 0) AS rev,
                    COALESCE(SUM(total_profit), 0) AS prof,
                    COALESCE(SUM(paid_amount), 0) AS paid,
                    COALESCE(SUM(CASE WHEN payment_status != 'PAID' THEN remaining_amount ELSE 0 END), 0) AS unpaid
                 FROM orders
                 WHERE status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
                   AND substr(COALESCE(invoice_date, order_date), 1, 7) = ?",
            )
            .bind(&ym_prefix)
            .fetch_one(pool)
            .await?;
            let cnt: i64 = row.get("cnt");
            let rev: i64 = row.get("rev");
            let prof: i64 = row.get("prof");
            let paid: i64 = row.get("paid");
            let unpaid: i64 = row.get("unpaid");
            let mut out = format!(
                "Data SQL Live Bulan {}:\n• Jumlah Transaksi PO/Invoice: {} order\n• Total Omzet Penjualan: {}\n• Sudah Dibayar Customer: {}\n• Sisa Belum Terbayar: {}",
                ym_prefix,
                cnt,
                format_idr(rev),
                format_idr(paid),
                format_idr(unpaid)
            );
            if can_view_profit {
                let margin = compute_margin_percent(rev, prof);
                out.push_str(&format!(
                    "\n• Estimasi Profit Bersih: {} (Margin {:.1}%)",
                    format_idr(prof),
                    margin
                ));
            }
            Ok(out)
        }
        "AR_SUMMARY" => {
            let agg = sqlx::query(
                "SELECT COUNT(*) AS cnt, COALESCE(SUM(remaining_amount), 0) AS total_ar
                 FROM orders
                 WHERE status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
                   AND payment_status != 'PAID'
                   AND remaining_amount > 0",
            )
            .fetch_one(pool)
            .await?;
            let cnt: i64 = agg.get("cnt");
            let total_ar: i64 = agg.get("total_ar");
            if cnt == 0 {
                return Ok(
                    "Data SQL Live Piutang:\n• Semua tagihan Invoice/PO saat ini sudah LUNAS (Rp 0)."
                        .to_string(),
                );
            }
            let top = sqlx::query(
                "SELECT COALESCE(NULLIF(o.invoice_no, ''), o.quotation_no) AS doc_no,
                        c.name AS customer_name, o.remaining_amount, COALESCE(o.invoice_date, o.order_date) AS ref_date
                 FROM orders o
                 JOIN customers c ON c.id = o.customer_id
                 WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
                   AND o.payment_status != 'PAID'
                   AND o.remaining_amount > 0
                 ORDER BY o.remaining_amount DESC
                 LIMIT 5",
            )
            .fetch_all(pool)
            .await?;
            let mut out = format!(
                "Data SQL Live Piutang Belum Lunas:\n• Total Invoice Belum Lunas: {} dokumen\n• Total Sisa Piutang: {}\n• Top Tagihan Terbesar:",
                cnt,
                format_idr(total_ar)
            );
            for r in top {
                let doc: String = r.get("doc_no");
                let cust: String = r.get("customer_name");
                let rem: i64 = r.get("remaining_amount");
                let dt: String = r.get("ref_date");
                out.push_str(&format!(
                    "\n  - {} ({}) — {} [Tgl {}]",
                    cust,
                    doc,
                    format_idr(rem),
                    dt
                ));
            }
            Ok(out)
        }
        "AP_SUMMARY" => {
            let agg = sqlx::query(
                "SELECT COUNT(*) AS cnt, COALESCE(SUM(grand_total - paid_amount), 0) AS total_ap
                 FROM purchases
                 WHERE status != 'CANCELLED'
                   AND payment_status != 'PAID'
                   AND (grand_total - paid_amount) > 0",
            )
            .fetch_one(pool)
            .await?;
            let cnt: i64 = agg.get("cnt");
            let total_ap: i64 = agg.get("total_ap");
            if cnt == 0 {
                return Ok(
                    "Data SQL Live Hutang Supplier:\n• Tidak ada hutang pembelian yang belum lunas (Rp 0)."
                        .to_string(),
                );
            }
            let top = sqlx::query(
                "SELECT purchase_no, supplier_name, (grand_total - paid_amount) AS rem, purchase_date
                 FROM purchases
                 WHERE status != 'CANCELLED'
                   AND payment_status != 'PAID'
                   AND (grand_total - paid_amount) > 0
                 ORDER BY rem DESC
                 LIMIT 5",
            )
            .fetch_all(pool)
            .await?;
            let mut out = format!(
                "Data SQL Live Hutang Supplier:\n• Jumlah Pembelian Belum Lunas: {} transaksi\n• Total Sisa Hutang: {}\n• Daftar Prioritas:",
                cnt,
                format_idr(total_ap)
            );
            for r in top {
                let pno: String = r.get("purchase_no");
                let sup: String = r.get("supplier_name");
                let rem: i64 = r.get("rem");
                let dt: String = r.get("purchase_date");
                out.push_str(&format!(
                    "\n  - {} ({}) — {} [Tgl {}]",
                    sup,
                    pno,
                    format_idr(rem),
                    dt
                ));
            }
            Ok(out)
        }
        "STOCK_ALERT" => {
            let rows = sqlx::query(
                "SELECT name, unit_code, stock_qty, min_stock_qty
                 FROM products
                 WHERE is_active = 1 AND track_stock = 1 AND stock_qty <= min_stock_qty
                 ORDER BY stock_qty ASC, name ASC
                 LIMIT 8",
            )
            .fetch_all(pool)
            .await?;
            if rows.is_empty() {
                return Ok(
                    "Data SQL Live Stok:\n• Seluruh produk terpantau dalam kondisi stok aman di atas batas minimum."
                        .to_string(),
                );
            }
            let mut out = format!(
                "Data SQL Live Peringatan Stok ({} item teratas perlu perhatian):",
                rows.len()
            );
            for r in rows {
                let name: String = r.get("name");
                let unit: String = r.get("unit_code");
                let qty: f64 = r.get("stock_qty");
                let min_q: f64 = r.get("min_stock_qty");
                let status = if qty <= 0.0 { "HABIS" } else { "MENIPIS" };
                out.push_str(&format!(
                    "\n  - [{}] {} — Sisa {:.2} {} (Min: {:.2})",
                    status, name, qty, unit, min_q
                ));
            }
            Ok(out)
        }
        "TOP_CUSTOMERS" => {
            let rows = sqlx::query(
                "SELECT c.name AS customer_name, COUNT(*) AS cnt, COALESCE(SUM(o.grand_total), 0) AS spend
                 FROM orders o
                 JOIN customers c ON c.id = o.customer_id
                 WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
                 GROUP BY o.customer_id, c.name
                 ORDER BY spend DESC
                 LIMIT 5",
            )
            .fetch_all(pool)
            .await?;
            if rows.is_empty() {
                return Ok("Data SQL Live Customer:\n• Belum ada transaksi PO/Invoice.".to_string());
            }
            let mut out = "Data SQL Live Top 5 Customer:".to_string();
            for (idx, r) in rows.iter().enumerate() {
                let name: String = r.get("customer_name");
                let cnt: i64 = r.get("cnt");
                let spend: i64 = r.get("spend");
                out.push_str(&format!(
                    "\n  {}. {} — {} ({} order)",
                    idx + 1,
                    name,
                    format_idr(spend),
                    cnt
                ));
            }
            Ok(out)
        }
        "TOP_PRODUCTS" => {
            let rows = sqlx::query(
                "SELECT oi.product_name_snapshot, oi.unit_snapshot,
                        COALESCE(SUM(oi.qty), 0) AS total_qty,
                        COALESCE(SUM(oi.line_total), 0) AS rev
                 FROM order_items oi
                 JOIN orders o ON o.id = oi.order_id
                 WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
                 GROUP BY oi.product_name_snapshot, oi.unit_snapshot
                 ORDER BY rev DESC
                 LIMIT 5",
            )
            .fetch_all(pool)
            .await?;
            if rows.is_empty() {
                return Ok(
                    "Data SQL Live Produk:\n• Belum ada penjualan produk tercatat.".to_string(),
                );
            }
            let mut out = "Data SQL Live Top 5 Produk Terlaris:".to_string();
            for (idx, r) in rows.iter().enumerate() {
                let name: String = r.get("product_name_snapshot");
                let unit: String = r.get("unit_snapshot");
                let qty: f64 = r.get("total_qty");
                let rev: i64 = r.get("rev");
                out.push_str(&format!(
                    "\n  {}. {} — {:.2} {} (Omzet {})",
                    idx + 1,
                    name,
                    qty,
                    unit,
                    format_idr(rev)
                ));
            }
            Ok(out)
        }
        "BANK_ACCOUNTS" => {
            let rows = sqlx::query(
                "SELECT bank_name, account_number, account_holder
                 FROM bank_accounts
                 WHERE is_active = 1
                 ORDER BY sort_order ASC, bank_name ASC",
            )
            .fetch_all(pool)
            .await?;
            if rows.is_empty() {
                return Ok(
                    "Data SQL Live Rekening:\n• Belum ada rekening bank aktif terdaftar."
                        .to_string(),
                );
            }
            let mut out = "Data SQL Live Rekening Bank Aktif:".to_string();
            for r in rows {
                let b: String = r.get("bank_name");
                let num: String = r.get("account_number");
                let holder: String = r.get("account_holder");
                out.push_str(&format!("\n  - {} | No. Rek: {} | a.n. {}", b, num, holder));
            }
            Ok(out)
        }
        "DELIVERY_PENDING" => {
            let rows = sqlx::query(
                "SELECT o.quotation_no, c.name AS customer_name, o.status, o.order_date
                 FROM orders o
                 JOIN customers c ON c.id = o.customer_id
                 WHERE o.status IN ('PO_RECEIVED', 'DELIVERING')
                 ORDER BY o.order_date ASC
                 LIMIT 6",
            )
            .fetch_all(pool)
            .await?;
            if rows.is_empty() {
                return Ok(
                    "Data SQL Live Pengiriman:\n• Tidak ada pesanan PO yang tertunda pengirimannya."
                        .to_string(),
                );
            }
            let mut out = format!(
                "Data SQL Live Pesanan Menunggu/Proses Pengiriman ({} teratas):",
                rows.len()
            );
            for r in rows {
                let qno: String = r.get("quotation_no");
                let cust: String = r.get("customer_name");
                let st: String = r.get("status");
                let dt: String = r.get("order_date");
                out.push_str(&format!("\n  - {} — {} [{} | Tgl {}]", qno, cust, st, dt));
            }
            Ok(out)
        }
        "CASH_SUMMARY" => {
            let cash_in: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(amount), 0) FROM payments")
                .fetch_one(pool)
                .await
                .unwrap_or(0);
            let sup_out: i64 =
                sqlx::query_scalar("SELECT COALESCE(SUM(amount), 0) FROM purchase_payments")
                    .fetch_one(pool)
                    .await
                    .unwrap_or(0);
            let exp_out: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(amount), 0) FROM expenses")
                .fetch_one(pool)
                .await
                .unwrap_or(0);
            let cash_out = sup_out + exp_out;
            let net = cash_in - cash_out;
            Ok(format!(
                "Data SQL Live Arus Kas (Sepanjang Waktu):\n• Total Kas Masuk (Pembayaran Customer): {}\n• Total Kas Keluar (Supplier {} + Biaya {}): {}\n• Saldo Kas Bersih: {}",
                format_idr(cash_in),
                format_idr(sup_out),
                format_idr(exp_out),
                format_idr(cash_out),
                format_idr(net)
            ))
        }
        _ => Ok(String::new()),
    }
}

async fn lookup_live_entity_sql(
    pool: &SqlitePool,
    tokens: &[QueryToken],
    can_view_profit: bool,
) -> anyhow::Result<String> {
    let generic_words = [
        "omzet",
        "penjualan",
        "piutang",
        "tagihan",
        "hutang",
        "supplier",
        "pembelian",
        "stok",
        "persediaan",
        "habis",
        "menipis",
        "customer",
        "pelanggan",
        "produk",
        "barang",
        "rekening",
        "bank",
        "transfer",
        "surat",
        "jalan",
        "invoice",
        "penawaran",
        "pembayaran",
        "kas",
        "saldo",
        "profit",
        "margin",
        "harga",
        "cara",
        "buat",
        "edit",
        "hapus",
        "backup",
        "logo",
        "stempel",
        "tanda",
        "tangan",
        "bulan",
        "tahun",
        "belum",
        "bayar",
        "lunas",
        "terbaik",
        "terlaris",
        "laris",
        "jatuh",
        "tempo",
        "aktif",
        "nonaktif",
    ];

    let specific_terms: Vec<&str> = tokens
        .iter()
        .filter(|t| {
            t.canonical.len() >= 3
                && !generic_words.contains(&t.canonical.as_str())
                && !generic_words.contains(&t.raw.as_str())
        })
        .map(|t| t.raw.as_str())
        .take(3)
        .collect();

    if specific_terms.is_empty() {
        return Ok(String::new());
    }

    let mut sections: Vec<String> = Vec::new();
    let pat = format!("%{}%", specific_terms[0]);

    // Check matching products in SQLite
    let prod_rows = sqlx::query(
        "SELECT name, unit_code, sell_price, buy_price, stock_qty
         FROM products
         WHERE is_active = 1 AND (LOWER(name) LIKE ? OR LOWER(sku) LIKE ?)
         ORDER BY name ASC
         LIMIT 5",
    )
    .bind(&pat)
    .bind(&pat)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    if !prod_rows.is_empty() {
        let mut block = format!("Data Produk SQL Cocok (\"{}\"):", specific_terms[0]);
        for r in prod_rows {
            let name: String = r.get("name");
            let unit: String = r.get("unit_code");
            let sell: i64 = r.get("sell_price");
            let buy: i64 = r.get("buy_price");
            let stock: f64 = r.get("stock_qty");
            if can_view_profit {
                block.push_str(&format!(
                    "\n  - {} | Stok: {:.2} {} | Harga Jual: {} | Modal: {}",
                    name,
                    stock,
                    unit,
                    format_idr(sell),
                    format_idr(buy)
                ));
            } else {
                block.push_str(&format!(
                    "\n  - {} | Stok: {:.2} {} | Harga Jual: {}",
                    name,
                    stock,
                    unit,
                    format_idr(sell)
                ));
            }
        }
        sections.push(block);
    }

    // Check matching customers in SQLite
    let cust_rows = sqlx::query(
        "SELECT c.name, c.phone,
                COALESCE((SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.id AND o.status != 'CANCELLED'), 0) AS ord_cnt,
                COALESCE((SELECT SUM(o.remaining_amount) FROM orders o WHERE o.customer_id = c.id AND o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') AND o.payment_status != 'PAID'), 0) AS unpaid
         FROM customers c
         WHERE c.is_active = 1 AND LOWER(c.name) LIKE ?
         ORDER BY c.name ASC
         LIMIT 4",
    )
    .bind(&pat)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    if !cust_rows.is_empty() {
        let mut block = format!("Data Customer SQL Cocok (\"{}\"):", specific_terms[0]);
        for r in cust_rows {
            let name: String = r.get("name");
            let phone: String = r.get("phone");
            let cnt: i64 = r.get("ord_cnt");
            let unpaid: i64 = r.get("unpaid");
            block.push_str(&format!(
                "\n  - {} (HP: {}) | Total Order: {} | Sisa Piutang: {}",
                name,
                if phone.is_empty() { "-" } else { &phone },
                cnt,
                format_idr(unpaid)
            ));
        }
        sections.push(block);
    }

    Ok(sections.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_faq(id: &str, category: &str, question: &str, keywords: &str) -> AiFaq {
        AiFaq {
            id: id.to_string(),
            category: category.to_string(),
            question: question.to_string(),
            keywords: keywords.to_string(),
            answer: "Jawaban profesional contoh.".to_string(),
            live_metric: String::new(),
            hit_count: 0,
            is_active: true,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn test_damerau_levenshtein_typo_tolerance() {
        assert_eq!(damerau_levenshtein("piutang", "piutng"), 1);
        assert_eq!(damerau_levenshtein("rekening", "rekeing"), 1);
        assert_eq!(damerau_levenshtein("invoice", "invoce"), 1);
        assert!(word_similarity("piutng", "piutang") >= 0.85);
        assert!(word_similarity("stempell", "stempel") >= 0.85);
    }

    #[test]
    fn test_fuzzy_faq_matches_typos_and_slang() {
        let faq_ar = sample_faq(
            "faq-ar",
            "KEUANGAN",
            "Siapa customer yang memiliki piutang belum dibayar?",
            "piutang, tagihan, belum bayar, jatuh tempo, ar",
        );
        let faq_bank = sample_faq(
            "faq-bank",
            "KEUANGAN",
            "Apa daftar rekening bank perusahaan untuk transfer?",
            "rekening, bank, transfer, bca, mandiri",
        );

        let q1 = "piutng yg blm byr";
        let t1 = extract_query_tokens(q1);
        let (s_ar, _, typos) = score_faq_entry(q1, &t1, &faq_ar);
        let (s_bank, _, _) = score_faq_entry(q1, &t1, &faq_bank);
        assert!(s_ar >= 0.70, "expected high AR match score, got {s_ar}");
        assert!(s_ar > s_bank);
        assert!(
            typos
                .iter()
                .any(|t| t.original == "piutng" && t.corrected == "piutang")
        );

        let q2 = "rekenng bnk trnsfer";
        let t2 = extract_query_tokens(q2);
        let (s_bank2, _, _) = score_faq_entry(q2, &t2, &faq_bank);
        assert!(
            s_bank2 >= 0.65,
            "expected high bank match score, got {s_bank2}"
        );
    }
}
