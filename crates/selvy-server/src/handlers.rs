use axum::{
    Form, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use axum_extra::extract::{
    CookieJar,
    cookie::{Cookie, SameSite},
};
use chrono::{Datelike, NaiveDate, Utc};
use selvy_domain::{
    ALL_PERMISSIONS, CompanySettings, CreateExpenseInput, CreateOrderInput, CreateOrderItemInput,
    CreatePurchaseInput, CreatePurchaseItemInput, PaymentType, RecordPaymentInput,
    RecordPurchasePaymentInput, format_date_id, format_idr, parse_percent_to_bps,
};
use selvy_infra::{
    AuditRepo, AuthRepo, CreateInquiryInput, CreateInquiryItemInput, CreateStockAdjustmentInput,
    CreateStockAdjustmentItemInput, CustomerPriceRepo, CustomerRepo, DashboardRepo, ExpenseRepo,
    OrderFilter, OrderRepo, ProductRepo, PurchaseFilter, PurchaseRepo, PushRepo, RoleRepo,
    SettingsRepo, SmartAiRepo, StockLedgerFilter, StockMovementInput, StockRepo,
    SubmitRfqItemInput, SubmitRfqResponseInput, SupplierInquiryRepo, SupplierQuoteRepo,
    SupplierRepo, SyncLogRepo, export_orders_xlsx_filtered, generate_delivery_order_pdf,
    generate_invoice_pdf, generate_quotation_pdf, sync_backup_to_google_sheets,
};
use serde::Deserialize;

use crate::auth_mw::{AppState, AuthUser, SESSION_COOKIE_NAME};
use crate::security::is_cookie_secure;
use crate::views::*;

async fn load_company(pool: &sqlx::SqlitePool) -> Result<CompanySettings, Response> {
    SettingsRepo::get_company(pool).await.map_err(|e| {
        tracing::error!(error = %e, "Gagal memuat konfigurasi perusahaan");
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Terjadi kesalahan internal saat memuat konfigurasi.",
        )
            .into_response()
    })
}

fn bps_to_input_str(bps: i32) -> String {
    if bps % 100 == 0 {
        format!("{}", bps / 100)
    } else {
        format!("{:.2}", bps as f64 / 100.0)
    }
}

fn today_wita_str() -> String {
    (Utc::now() + chrono::Duration::hours(8))
        .format("%Y-%m-%d")
        .to_string()
}

// ==================== HEALTH & METRICS ====================

pub async fn health_live() -> impl IntoResponse {
    (StatusCode::OK, Json(serde_json::json!({ "status": "ok" })))
}

pub async fn health_ready(State(state): State<AppState>) -> impl IntoResponse {
    match sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(&state.pool)
        .await
    {
        Ok(_) => (
            StatusCode::OK,
            Json(serde_json::json!({ "status": "ready", "db": "sqlite_wal_ok" })),
        ),
        Err(e) => {
            tracing::error!(error = %e, "Readiness probe failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({ "status": "error" })),
            )
        }
    }
}

pub async fn prometheus_metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
    jar: CookieJar,
) -> Response {
    let mut authorized = false;
    if let Ok(expected) = std::env::var("SELVY_METRICS_TOKEN")
        && !expected.trim().is_empty()
        && let Some(auth) = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
        && let Some(bearer) = auth.strip_prefix("Bearer ")
        && bearer.trim() == expected.trim()
    {
        authorized = true;
    }

    if !authorized
        && let Some(cookie) = jar.get(SESSION_COOKIE_NAME)
        && let Ok(Some(user)) = AuthRepo::get_user_by_session(&state.pool, cookie.value()).await
    {
        if user.can_manage_settings() {
            authorized = true;
        } else {
            return (StatusCode::FORBIDDEN, "Forbidden").into_response();
        }
    }

    if !authorized {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }

    let orders_total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders")
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
    let customers_total: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM customers WHERE is_active = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);
    let products_total: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM products WHERE is_active = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);
    let unpaid_ar: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(remaining_amount), 0) FROM orders WHERE payment_status != 'PAID' AND status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    let body = format!(
        "# TYPE app_orders_total gauge\napp_orders_total {orders_total}\n# TYPE app_customers_total gauge\napp_customers_total {customers_total}\n# TYPE app_products_total gauge\napp_products_total {products_total}\n# TYPE app_unpaid_ar_idr gauge\napp_unpaid_ar_idr {unpaid_ar}\n"
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        body,
    )
        .into_response()
}

// ==================== AUTH ====================

pub async fn login_page(State(state): State<AppState>) -> impl IntoResponse {
    let company = SettingsRepo::get_company(&state.pool).await.ok();
    HtmlTemplate(LoginTemplate {
        error: None,
        company_name: company
            .as_ref()
            .map(|s| s.company_name.clone())
            .unwrap_or_else(|| "PT. SILEM DELAPAN JAYA".to_string()),
        theme_palette: company
            .as_ref()
            .map(|s| s.theme_palette.clone())
            .unwrap_or_else(|| "cobalt-navy".to_string()),
        theme_custom_primary: company.map(|s| s.theme_custom_primary).unwrap_or_default(),
    })
}

#[derive(Deserialize)]
pub struct LoginForm {
    pub username: String,
    pub password: String,
}

fn client_ip_key(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(|s| format!("ip:{}", s.trim()))
        .unwrap_or_else(|| "ip:direct".to_string())
}

pub async fn login_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<LoginForm>,
) -> Response {
    let ip_key = client_ip_key(&headers);
    let user_key = format!("user:{}", form.username.trim().to_ascii_lowercase());

    if let Err(wait) = state
        .rate_limiter
        .check(&user_key)
        .and_then(|_| state.rate_limiter.check(&ip_key))
    {
        let company = SettingsRepo::get_company(&state.pool).await.ok();
        return (
            StatusCode::TOO_MANY_REQUESTS,
            HtmlTemplate(LoginTemplate {
                error: Some(format!(
                    "Terlalu banyak percobaan login gagal. Coba lagi dalam {wait} detik."
                )),
                company_name: company
                    .as_ref()
                    .map(|s| s.company_name.clone())
                    .unwrap_or_else(|| "PT. SILEM DELAPAN JAYA".to_string()),
                theme_palette: company
                    .as_ref()
                    .map(|s| s.theme_palette.clone())
                    .unwrap_or_else(|| "cobalt-navy".to_string()),
                theme_custom_primary: company.map(|s| s.theme_custom_primary).unwrap_or_default(),
            }),
        )
            .into_response();
    }

    match AuthRepo::authenticate(&state.pool, &form.username, &form.password).await {
        Ok(Some(user)) => match AuthRepo::create_session(&state.pool, &user.id, 72).await {
            Ok(token) => {
                state.rate_limiter.reset(&user_key);
                state.rate_limiter.reset(&ip_key);
                let mut cookie = Cookie::new(SESSION_COOKIE_NAME, token);
                cookie.set_path("/");
                cookie.set_http_only(true);
                cookie.set_same_site(SameSite::Lax);
                cookie.set_secure(is_cookie_secure());
                let _ = AuditRepo::log(
                    &state.pool,
                    "AUTH",
                    &user.id,
                    "LOGIN",
                    Some(&user.id),
                    &user.full_name,
                    serde_json::json!({ "username": user.username }),
                )
                .await;
                (jar.add(cookie), Redirect::to("/")).into_response()
            }
            Err(e) => {
                tracing::error!(error = %e, "Gagal membuat sesi");
                Redirect::to("/login").into_response()
            }
        },
        _ => {
            state.rate_limiter.record_failure(&user_key);
            state.rate_limiter.record_failure(&ip_key);
            let company = SettingsRepo::get_company(&state.pool).await.ok();
            (
                StatusCode::UNAUTHORIZED,
                HtmlTemplate(LoginTemplate {
                    error: Some("Username atau password salah.".to_string()),
                    company_name: company
                        .as_ref()
                        .map(|s| s.company_name.clone())
                        .unwrap_or_else(|| "PT. SILEM DELAPAN JAYA".to_string()),
                    theme_palette: company
                        .as_ref()
                        .map(|s| s.theme_palette.clone())
                        .unwrap_or_else(|| "cobalt-navy".to_string()),
                    theme_custom_primary: company
                        .map(|s| s.theme_custom_primary)
                        .unwrap_or_default(),
                }),
            )
                .into_response()
        }
    }
}

pub async fn logout(State(state): State<AppState>, jar: CookieJar) -> impl IntoResponse {
    if let Some(c) = jar.get(SESSION_COOKIE_NAME) {
        let _ = AuthRepo::delete_session(&state.pool, c.value()).await;
    }
    let mut removal = Cookie::from(SESSION_COOKIE_NAME);
    removal.set_path("/");
    (jar.remove(removal), Redirect::to("/login"))
}

// ==================== DASHBOARD ====================

struct ResolvedPeriod {
    preset: String,
    date_from: Option<String>,
    date_to: Option<String>,
    prev_from: Option<String>,
    prev_to: Option<String>,
    chart_year: i32,
    display_month: u32,
    label: String,
}

fn month_bounds(year: i32, month: u32) -> (String, String) {
    let m = month.clamp(1, 12);
    let start = NaiveDate::from_ymd_opt(year, m, 1).unwrap_or_else(|| Utc::now().date_naive());
    let next = if m == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, m + 1, 1)
    }
    .unwrap_or(start);
    let end = next - chrono::Duration::days(1);
    (
        start.format("%Y-%m-%d").to_string(),
        end.format("%Y-%m-%d").to_string(),
    )
}

fn resolve_period(
    preset_raw: Option<&str>,
    df_raw: Option<&str>,
    dt_raw: Option<&str>,
    year_legacy: Option<i32>,
    month_legacy: Option<u32>,
    default_preset: &str,
) -> ResolvedPeriod {
    let now = Utc::now() + chrono::Duration::hours(8);
    let cur_y = now.year();
    let cur_m = now.month();

    let df_clean = df_raw.map(str::trim).filter(|s| !s.is_empty());
    let dt_clean = dt_raw.map(str::trim).filter(|s| !s.is_empty());

    let preset = match preset_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => p.to_string(),
        None if df_clean.is_some() || dt_clean.is_some() => "custom".to_string(),
        None if year_legacy.is_some() || month_legacy.is_some() => "legacy_ym".to_string(),
        None => default_preset.to_string(),
    };

    match preset.as_str() {
        "this_month" => {
            let (df, dt) = month_bounds(cur_y, cur_m);
            let (py, pm) = if cur_m == 1 {
                (cur_y - 1, 12)
            } else {
                (cur_y, cur_m - 1)
            };
            let (pf, pt) = month_bounds(py, pm);
            ResolvedPeriod {
                preset: "this_month".into(),
                date_from: Some(df),
                date_to: Some(dt),
                prev_from: Some(pf),
                prev_to: Some(pt),
                chart_year: cur_y,
                display_month: cur_m,
                label: format!("Bulan Ini ({cur_m:02}/{cur_y})"),
            }
        }
        "prev_month" => {
            let (y, m) = if cur_m == 1 {
                (cur_y - 1, 12)
            } else {
                (cur_y, cur_m - 1)
            };
            let (df, dt) = month_bounds(y, m);
            let (py, pm) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
            let (pf, pt) = month_bounds(py, pm);
            ResolvedPeriod {
                preset: "prev_month".into(),
                date_from: Some(df),
                date_to: Some(dt),
                prev_from: Some(pf),
                prev_to: Some(pt),
                chart_year: y,
                display_month: m,
                label: format!("Bulan Sebelumnya ({m:02}/{y})"),
            }
        }
        "this_year" => {
            let df = format!("{cur_y:04}-01-01");
            let dt = format!("{cur_y:04}-12-31");
            let pf = format!("{:04}-01-01", cur_y - 1);
            let pt = format!("{:04}-12-31", cur_y - 1);
            ResolvedPeriod {
                preset: "this_year".into(),
                date_from: Some(df),
                date_to: Some(dt),
                prev_from: Some(pf),
                prev_to: Some(pt),
                chart_year: cur_y,
                display_month: cur_m,
                label: format!("Tahun Ini ({cur_y})"),
            }
        }
        "prev_year" => {
            let y = cur_y - 1;
            let df = format!("{y:04}-01-01");
            let dt = format!("{y:04}-12-31");
            let pf = format!("{:04}-01-01", y - 1);
            let pt = format!("{:04}-12-31", y - 1);
            ResolvedPeriod {
                preset: "prev_year".into(),
                date_from: Some(df),
                date_to: Some(dt),
                prev_from: Some(pf),
                prev_to: Some(pt),
                chart_year: y,
                display_month: 12,
                label: format!("Tahun Sebelumnya ({y})"),
            }
        }
        "all_time" => ResolvedPeriod {
            preset: "all_time".into(),
            date_from: None,
            date_to: None,
            prev_from: None,
            prev_to: None,
            chart_year: cur_y,
            display_month: cur_m,
            label: "Sepanjang Waktu".into(),
        },
        "legacy_ym" => {
            let y = year_legacy.unwrap_or(cur_y);
            let m = month_legacy.unwrap_or(cur_m).clamp(1, 12);
            let (df, dt) = month_bounds(y, m);
            let (py, pm) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
            let (pf, pt) = month_bounds(py, pm);
            ResolvedPeriod {
                preset: "custom".into(),
                date_from: Some(df),
                date_to: Some(dt),
                prev_from: Some(pf),
                prev_to: Some(pt),
                chart_year: y,
                display_month: m,
                label: format!("Periode {m:02}/{y}"),
            }
        }
        _ => {
            let df = df_clean.map(ToString::to_string);
            let dt = dt_clean.map(ToString::to_string);
            let (pf, pt) = match (
                df.as_deref()
                    .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()),
                dt.as_deref()
                    .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()),
            ) {
                (Some(d1), Some(d2)) if d2 >= d1 => {
                    let span = (d2 - d1).num_days() + 1;
                    let pe = d1 - chrono::Duration::days(1);
                    let ps = pe - chrono::Duration::days(span - 1);
                    (
                        Some(ps.format("%Y-%m-%d").to_string()),
                        Some(pe.format("%Y-%m-%d").to_string()),
                    )
                }
                _ => (None, None),
            };
            let chart_year = df
                .as_deref()
                .and_then(|s| s.get(0..4))
                .and_then(|y| y.parse::<i32>().ok())
                .unwrap_or(cur_y);
            let label = match (&df, &dt) {
                (Some(a), Some(b)) => format!("Rentang {a} s/d {b}"),
                (Some(a), None) => format!("Mulai {a}"),
                (None, Some(b)) => format!("Sampai {b}"),
                (None, None) => "Rentang Custom".into(),
            };
            ResolvedPeriod {
                preset: "custom".into(),
                date_from: df,
                date_to: dt,
                prev_from: pf,
                prev_to: pt,
                chart_year,
                display_month: cur_m,
                label,
            }
        }
    }
}

#[derive(Deserialize, Default)]
pub struct DashboardQuery {
    pub year: Option<i32>,
    pub month: Option<u32>,
    pub preset: Option<String>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub flash: Option<String>,
}

pub async fn dashboard_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<DashboardQuery>,
) -> Response {
    let period = resolve_period(
        q.preset.as_deref(),
        q.date_from.as_deref(),
        q.date_to.as_deref(),
        q.year,
        q.month,
        "this_month",
    );

    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let overview = match DashboardRepo::get_overview_range(
        &state.pool,
        period.date_from.as_deref(),
        period.date_to.as_deref(),
        period.prev_from.as_deref(),
        period.prev_to.as_deref(),
        period.chart_year,
        period.display_month,
    )
    .await
    {
        Ok(o) => o,
        Err(e) => {
            tracing::error!(error = %e, "Dashboard query error");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Gagal memuat dashboard").into_response();
        }
    };
    let max_monthly_rev = overview
        .monthly_performance
        .iter()
        .map(|m| m.revenue)
        .max()
        .unwrap_or(1)
        .max(1);

    HtmlTemplate(DashboardTemplate {
        active_nav: "dashboard",
        can_view_profit: user.can_view_cost_and_profit(),
        user,
        company,
        overview,
        max_monthly_rev,
        preset: period.preset,
        date_from: period.date_from.unwrap_or_default(),
        date_to: period.date_to.unwrap_or_default(),
        period_label: period.label,
        flash: q.flash,
    })
    .into_response()
}

// ==================== ORDERS ====================

#[derive(Deserialize, Default)]
pub struct OrdersQuery {
    pub stage: Option<String>,
    pub status: Option<String>,
    pub payment: Option<String>,
    pub q: Option<String>,
    pub preset: Option<String>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub per_page: Option<String>,
    pub page: Option<i64>,
}

pub async fn orders_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrdersQuery>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let stage = q.stage.as_deref().unwrap_or("all").to_lowercase();
    let period = resolve_period(
        q.preset.as_deref(),
        q.date_from.as_deref(),
        q.date_to.as_deref(),
        None,
        None,
        "all_time",
    );

    let effective_status = if q.status.as_deref().unwrap_or("").is_empty() {
        match stage.as_str() {
            "quotation" => None,
            "po" => None,
            "delivery" => None,
            "invoice" => None,
            _ => None,
        }
    } else {
        q.status.clone().filter(|s| !s.is_empty())
    };
    let po_only_stage = matches!(stage.as_str(), "delivery" | "invoice");

    let stage_sql_filter = if effective_status.is_none() {
        match stage.as_str() {
            "quotation" | "po" => Some(stage.clone()),
            _ => None,
        }
    } else {
        None
    };

    let count_filter = OrderFilter {
        status: effective_status.clone(),
        payment_status: q.payment.clone().filter(|s| !s.is_empty()),
        date_from: period.date_from.clone(),
        date_to: period.date_to.clone(),
        search: q.q.clone().filter(|s| !s.is_empty()),
        po_only: po_only_stage,
        stage: stage_sql_filter,
        ..Default::default()
    };
    let total_items = OrderRepo::count_orders(&state.pool, &count_filter)
        .await
        .unwrap_or(0);
    let (pager, limit_opt, offset) = PageInfo::compute(q.per_page.as_deref(), q.page, total_items);

    let filter = OrderFilter {
        limit: limit_opt,
        offset: Some(offset),
        ..count_filter
    };
    let orders = OrderRepo::list_orders(&state.pool, &filter)
        .await
        .unwrap_or_default();

    let approved_orders = if matches!(stage.as_str(), "delivery" | "invoice") {
        OrderRepo::list_orders(
            &state.pool,
            &OrderFilter {
                po_only: true,
                limit: Some(200),
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|o| o.approval_status == "APPROVED")
        .collect()
    } else {
        Vec::new()
    };

    HtmlTemplate(OrdersTemplate {
        active_nav: "orders",
        can_approve_quotation: user.can_approve_quotation(),
        user,
        company,
        orders,
        approved_orders,
        stage,
        today: today_wita_str(),
        status_filter: q.status.unwrap_or_default(),
        payment_filter: q.payment.unwrap_or_default(),
        search_query: q.q.unwrap_or_default(),
        preset: period.preset,
        date_from: period.date_from.unwrap_or_default(),
        date_to: period.date_to.unwrap_or_default(),
        pager,
    })
    .into_response()
}

pub async fn order_new_page(AuthUser(user): AuthUser, State(state): State<AppState>) -> Response {
    if !user.can_manage_orders() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuat penawaran/order baru",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let customers = CustomerRepo::list(&state.pool, None)
        .await
        .unwrap_or_default();
    let mut products = CustomerPriceRepo::effective_catalog_for_customer(&state.pool, None)
        .await
        .unwrap_or_default();
    if !user.can_view_cost_and_profit() {
        for p in &mut products {
            p.buy_price = 0;
        }
    }
    let products_json = serde_json::to_string(&products).unwrap_or_else(|_| "[]".to_string());

    HtmlTemplate(OrderNewTemplate {
        active_nav: "orders",
        user,
        default_tax_pct: bps_to_input_str(company.default_tax_rate_bps),
        default_dp_pct: bps_to_input_str(company.default_dp_percent_bps),
        company,
        customers,
        products_json,
        today: today_wita_str(),
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct CreateOrderForm {
    pub customer_id: String,
    pub order_date: String,
    pub tax_percent: Option<String>,
    pub dp_percent: Option<String>,
    pub explicit_dp_amount: Option<String>,
    pub notes: Option<String>,
    pub save_custom_prices: Option<String>,
    pub items_json: String,
}

#[derive(Deserialize)]
struct RawFormItem {
    product_id: Option<String>,
    product_name: String,
    unit_code: String,
    qty: f64,
    unit_price: i64,
    unit_cost: i64,
    #[serde(default)]
    item_note: String,
}

pub async fn order_create_submit(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(form): Form<CreateOrderForm>,
) -> Response {
    if !user.can_manage_orders() {
        return (StatusCode::FORBIDDEN, "Akses ditolak").into_response();
    }
    let raw_items: Vec<RawFormItem> = match serde_json::from_str(&form.items_json) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("Format item tidak valid: {e}"),
            )
                .into_response();
        }
    };
    let save_custom = form.save_custom_prices.is_some() && user.can_manage_pricing();
    let can_view_cost = user.can_view_cost_and_profit();
    let customer_id_copy = form.customer_id.clone();

    let tax_rate_bps = form
        .tax_percent
        .as_deref()
        .map(parse_percent_to_bps)
        .unwrap_or(0);
    let dp_percent_bps = form
        .dp_percent
        .as_deref()
        .map(parse_percent_to_bps)
        .unwrap_or(0);
    let explicit_dp_amount = form
        .explicit_dp_amount
        .as_deref()
        .map(|s| s.chars().filter(|c| c.is_ascii_digit()).collect::<String>())
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&v| v > 0);

    let items_to_save: Vec<(String, i64)> = raw_items
        .iter()
        .filter_map(|r| {
            r.product_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|pid| (pid.to_string(), r.unit_price))
        })
        .collect();

    let input = CreateOrderInput {
        customer_id: form.customer_id,
        order_date: form.order_date,
        tax_rate_bps,
        dp_percent_bps,
        explicit_dp_amount,
        notes: form.notes.unwrap_or_default(),
        items: raw_items
            .into_iter()
            .map(|r| CreateOrderItemInput {
                product_id: r.product_id,
                product_name: r.product_name,
                unit_code: r.unit_code,
                qty: r.qty,
                unit_price: r.unit_price,
                unit_cost: if can_view_cost { r.unit_cost } else { 0 },
                item_note: r.item_note,
            })
            .collect(),
    };

    match OrderRepo::create_order(&state.pool, input, Some(&user.id), &user.full_name).await {
        Ok(detail) => {
            if save_custom {
                for (pid, price) in items_to_save {
                    let _ = CustomerPriceRepo::upsert(
                        &state.pool,
                        &customer_id_copy,
                        &pid,
                        price,
                        "Disimpan otomatis dari penawaran",
                    )
                    .await;
                }
            }
            Redirect::to(&format!(
                "/orders/{}?flash=Order+penawaran+berhasil+dibuat",
                detail.order.id
            ))
            .into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, format!("Gagal membuat order: {e}")).into_response(),
    }
}

#[derive(Deserialize, Default)]
pub struct FlashQuery {
    pub flash: Option<String>,
}

pub async fn order_detail_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<FlashQuery>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let banks = SettingsRepo::list_bank_accounts(&state.pool)
        .await
        .unwrap_or_default();
    let Some(detail) = OrderRepo::get_detail(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Order tidak ditemukan").into_response();
    };

    let cust_opt = CustomerRepo::get_by_id(&state.pool, &detail.order.customer_id)
        .await
        .unwrap_or(None);
    let cust_phone = cust_opt
        .as_ref()
        .map(|c| {
            if !c.pic_phone.trim().is_empty() {
                c.pic_phone.clone()
            } else {
                c.phone.clone()
            }
        })
        .unwrap_or_default();
    let cust_alt_phone = cust_opt
        .as_ref()
        .map(|c| c.alt_phone.clone())
        .unwrap_or_default();
    let pic_name = cust_opt.as_ref().map(|c| c.pic_name.as_str()).unwrap_or("");
    let public_quote_url = build_public_quote_url(&headers, &detail.order.public_token);

    let wa_quotation_url = build_order_wa_url(
        &company,
        &detail,
        &banks,
        &cust_phone,
        pic_name,
        "QUOTATION",
        Some(&public_quote_url),
    );
    let wa_delivery_url = if detail.order.status.has_po() {
        build_order_wa_url(
            &company,
            &detail,
            &banks,
            &cust_phone,
            pic_name,
            "DELIVERY",
            None,
        )
    } else {
        String::new()
    };
    let wa_invoice_url = if detail.order.status.has_po() {
        build_order_wa_url(
            &company,
            &detail,
            &banks,
            &cust_phone,
            pic_name,
            "INVOICE",
            None,
        )
    } else {
        String::new()
    };

    let po_history = OrderRepo::list_po_history(&state.pool, &id)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(
            |(timestamp, action_label, old_po_no, new_po_no, actor_name)| PoHistoryRow {
                timestamp,
                action_label,
                old_po_no,
                new_po_no,
                actor_name,
            },
        )
        .collect();

    HtmlTemplate(OrderDetailTemplate {
        active_nav: "orders",
        can_view_profit: user.can_view_cost_and_profit(),
        can_record_payment: user.can_record_payment(),
        can_approve_quotation: user.can_approve_quotation(),
        current_tax_pct: bps_to_input_str(detail.order.tax_rate_bps),
        current_dp_pct: bps_to_input_str(detail.order.dp_percent_bps),
        cust_phone,
        cust_alt_phone,
        public_quote_url,
        wa_quotation_url,
        wa_delivery_url,
        wa_invoice_url,
        user,
        company,
        detail,
        banks,
        po_history,
        today: today_wita_str(),
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct MarkSentForm {
    pub sent_date: String,
}

pub async fn order_mark_sent(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<MarkSentForm>,
) -> Response {
    if !user.can_approve_po() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengirim penawaran",
        )
            .into_response();
    }
    match OrderRepo::mark_quotation_sent(
        &state.pool,
        &id,
        &form.sent_date,
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(_) => Redirect::to(&format!(
            "/orders/{id}?flash=Penawaran+ditandai+SUDAH+KIRIM"
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!("/orders/{id}?flash=Error:+{e}")).into_response(),
    }
}

#[derive(Deserialize)]
pub struct ReceivePoForm {
    pub po_number: Option<String>,
    pub po_received_at: String,
}

pub async fn order_receive_po(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<ReceivePoForm>,
) -> Response {
    if !user.can_approve_po() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mencatat PO customer",
        )
            .into_response();
    }
    let po_raw = form.po_number.as_deref().unwrap_or("");
    let was_empty = po_raw.trim().is_empty();
    match OrderRepo::record_po_received(
        &state.pool,
        &id,
        po_raw,
        &form.po_received_at,
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(detail) => {
            let msg = if was_empty {
                format!(
                    "PO+otomatis+terbit+({}).+Invoice+%26+Surat+Jalan+siap",
                    detail.order.po_number
                )
            } else {
                "PO+diterima.+Nomor+Invoice+%26+Surat+Jalan+otomatis+terbit".to_string()
            };
            Redirect::to(&format!("/orders/{id}?flash={msg}")).into_response()
        }
        Err(e) => Redirect::to(&format!("/orders/{id}?flash=Error:+{e}")).into_response(),
    }
}

#[derive(Deserialize)]
pub struct UpdatePoNumberForm {
    pub po_number: Option<String>,
    pub po_received_at: Option<String>,
}

pub async fn order_update_po_number(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<UpdatePoNumberForm>,
) -> Response {
    if !user.can_approve_po()
        && !user.can_manage_orders()
        && !user.can_approve_quotation()
        && !user.can_manage_settings()
    {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengubah nomor PO",
        )
            .into_response();
    }
    let po_raw = form.po_number.as_deref().unwrap_or("");
    match OrderRepo::update_po_number(
        &state.pool,
        &id,
        po_raw,
        form.po_received_at.as_deref(),
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(detail) => Redirect::to(&format!(
            "/orders/{id}?flash=Nomor+PO+diperbarui+menjadi+{}",
            wa_percent_encode(&detail.order.po_number)
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct UpdateTermsForm {
    pub tax_percent: String,
    pub dp_percent: String,
    pub explicit_dp_amount: Option<String>,
    pub notes: Option<String>,
}

pub async fn order_update_terms(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<UpdateTermsForm>,
) -> Response {
    if !user.can_approve_quotation() && !user.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner yang memiliki izin mengubah PPN/DP order",
        )
            .into_response();
    }
    let tax_bps = parse_percent_to_bps(&form.tax_percent);
    let dp_bps = parse_percent_to_bps(&form.dp_percent);
    let explicit_dp = form
        .explicit_dp_amount
        .as_deref()
        .map(|s| s.chars().filter(|c| c.is_ascii_digit()).collect::<String>())
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&v| v > 0);

    match OrderRepo::update_financial_terms(
        &state.pool,
        &id,
        tax_bps,
        dp_bps,
        explicit_dp,
        form.notes.as_deref(),
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(_) => Redirect::to(&format!(
            "/orders/{id}?flash=Pengaturan+PPN+%26+DP+order+diperbarui"
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!("/orders/{id}?flash=Error:+{e}")).into_response(),
    }
}

#[derive(Deserialize)]
pub struct UpdateOrderItemsForm {
    pub items_json: String,
}

pub async fn order_update_items(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<UpdateOrderItemsForm>,
) -> Response {
    if !user.can_manage_orders() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin merevisi item penawaran",
        )
            .into_response();
    }
    let Some(detail) = OrderRepo::get_detail(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Order tidak ditemukan").into_response();
    };
    let is_owner = user.can_approve_quotation() || user.can_manage_settings();
    if detail.order.status.has_po() && !is_owner {
        return (
            StatusCode::FORBIDDEN,
            "Order sudah menjadi PO/Invoice — hanya Owner yang dapat merevisi item",
        )
            .into_response();
    }
    let raw_items: Vec<RawFormItem> = match serde_json::from_str(&form.items_json) {
        Ok(v) => v,
        Err(e) => {
            return Redirect::to(&format!(
                "/orders/{id}?flash=Format+item+tidak+valid:+{}",
                wa_percent_encode(&e.to_string())
            ))
            .into_response();
        }
    };
    let can_view_cost = user.can_view_cost_and_profit();
    let items: Vec<CreateOrderItemInput> = raw_items
        .into_iter()
        .map(|r| CreateOrderItemInput {
            product_id: r.product_id,
            product_name: r.product_name,
            unit_code: r.unit_code,
            qty: r.qty,
            unit_price: r.unit_price,
            unit_cost: if can_view_cost { r.unit_cost } else { 0 },
            item_note: r.item_note,
        })
        .collect();

    // Anti-fraud: if a non-Owner edits an already-approved quotation, reset approval to PENDING_OWNER
    let reset_approval = !is_owner && detail.order.approval_status == "APPROVED";

    match OrderRepo::replace_order_items(
        &state.pool,
        &id,
        items,
        reset_approval,
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(_) => {
            let msg = if reset_approval {
                "Item+penawaran+direvisi.+Status+ACC+direset+ke+Menunggu+ACC+Owner"
            } else {
                "Revisi+item+penawaran+berhasil+disimpan"
            };
            Redirect::to(&format!("/orders/{id}?flash={msg}")).into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct DeliveryForm {
    pub do_no: Option<String>,
    pub delivery_date: Option<String>,
    pub delivered_at: Option<String>,
    pub sender_name: Option<String>,
    pub receiver_name: Option<String>,
    pub delivery_notes: Option<String>,
}

pub async fn order_update_delivery(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<DeliveryForm>,
) -> Response {
    if !user.can_manage_delivery() {
        return (StatusCode::FORBIDDEN, "Akses ditolak").into_response();
    }
    match OrderRepo::update_delivery(
        &state.pool,
        &id,
        form.do_no.as_deref(),
        form.delivery_date.as_deref(),
        form.delivered_at.as_deref(),
        form.sender_name.as_deref().unwrap_or(""),
        form.receiver_name.as_deref().unwrap_or(""),
        form.delivery_notes.as_deref().unwrap_or(""),
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(_) => Redirect::to(&format!("/orders/{id}?flash=Surat+Jalan+Utama+diperbarui"))
            .into_response(),
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash={}",
            wa_percent_encode(&format!("Error: {e}"))
        ))
        .into_response(),
    }
}

pub async fn order_delete_main_delivery(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_manage_delivery() {
        return (StatusCode::FORBIDDEN, "Akses ditolak").into_response();
    }
    match OrderRepo::delete_main_delivery(&state.pool, &id, Some(&user.id), &user.full_name).await {
        Ok(_) => {
            Redirect::to(&format!("/orders/{id}?flash=Surat+Jalan+Utama+dihapus")).into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash={}",
            wa_percent_encode(&format!("Error: {e}"))
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct SuperadminDocNumbersForm {
    pub quotation_no: String,
    pub do_no: Option<String>,
    pub invoice_no: Option<String>,
}

pub async fn order_superadmin_update_doc_numbers(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<SuperadminDocNumbersForm>,
) -> Response {
    if !user.is_superadmin() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Superadmin yang dapat mengedit nomor Penawaran, Surat Jalan (DO), dan Invoice",
        )
            .into_response();
    }
    match OrderRepo::superadmin_update_doc_numbers(
        &state.pool,
        &id,
        &form.quotation_no,
        form.do_no.as_deref(),
        form.invoice_no.as_deref(),
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(_) => Redirect::to(&format!(
            "/orders/{id}?flash=Nomor+Penawaran,+DO,+%26+Invoice+berhasil+diperbarui"
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash={}",
            wa_percent_encode(&format!("Error: {e}"))
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct PaymentForm {
    pub payment_date: String,
    pub amount: i64,
    pub payment_type: String,
    pub method: String,
    pub bank_account_id: Option<String>,
    pub reference_no: Option<String>,
    pub notes: Option<String>,
    pub idempotency_key: Option<String>,
}

pub async fn order_record_payment(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<PaymentForm>,
) -> Response {
    if !user.can_record_payment() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mencatat pembayaran",
        )
            .into_response();
    }
    let pt = PaymentType::parse(&form.payment_type).unwrap_or(PaymentType::Full);
    let input = RecordPaymentInput {
        order_id: id.clone(),
        payment_date: form.payment_date,
        amount: form.amount,
        payment_type: pt,
        method: form.method,
        bank_account_id: form.bank_account_id,
        reference_no: form.reference_no.unwrap_or_default(),
        notes: form.notes.unwrap_or_default(),
        idempotency_key: form.idempotency_key,
    };
    match OrderRepo::record_payment(&state.pool, input, Some(&user.id), &user.full_name).await {
        Ok(_) => {
            Redirect::to(&format!("/orders/{id}?flash=Pembayaran+berhasil+dicatat")).into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn order_update_payment(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path((id, payment_id)): Path<(String, String)>,
    Form(form): Form<PaymentForm>,
) -> Response {
    if !user.can_record_payment() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengubah pembayaran",
        )
            .into_response();
    }
    let pt = PaymentType::parse(&form.payment_type).unwrap_or(PaymentType::Full);
    let input = RecordPaymentInput {
        order_id: id.clone(),
        payment_date: form.payment_date,
        amount: form.amount,
        payment_type: pt,
        method: form.method,
        bank_account_id: form.bank_account_id,
        reference_no: form.reference_no.unwrap_or_default(),
        notes: form.notes.unwrap_or_default(),
        idempotency_key: None,
    };
    match OrderRepo::update_payment(
        &state.pool,
        &id,
        &payment_id,
        input,
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(_) => Redirect::to(&format!(
            "/orders/{id}?flash=Data+pembayaran+berhasil+diperbarui"
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn order_delete_payment(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path((id, payment_id)): Path<(String, String)>,
) -> Response {
    if !user.can_record_payment() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin menghapus pembayaran",
        )
            .into_response();
    }
    match OrderRepo::delete_payment(
        &state.pool,
        &id,
        &payment_id,
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(_) => Redirect::to(&format!(
            "/orders/{id}?flash=Pembayaran+berhasil+dihapus+dan+saldo+dihitung+ulang"
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct CancelForm {
    pub reject_type: Option<String>,
    pub reason_preset: Option<String>,
    pub reason: Option<String>,
}

pub async fn order_cancel(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<CancelForm>,
) -> Response {
    if !user.can_approve_quotation() && !user.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner yang memiliki izin menandai penawaran ditolak customer / membatalkan order",
        )
            .into_response();
    }
    let is_cust_reject = form
        .reject_type
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("CUSTOMER_REJECTED"));
    let preset = form.reason_preset.as_deref().unwrap_or("").trim();
    let detail = form.reason.as_deref().unwrap_or("").trim();
    let combined = match (preset.is_empty(), detail.is_empty()) {
        (false, false) => format!("{preset} — {detail}"),
        (false, true) => preset.to_string(),
        (true, false) => detail.to_string(),
        (true, true) => {
            if is_cust_reject {
                "Customer menolak penawaran".to_string()
            } else {
                "Dibatalkan oleh Owner".to_string()
            }
        }
    };
    let final_reason = if is_cust_reject {
        format!("[DITOLAK CUSTOMER] {combined}")
    } else {
        combined
    };
    match OrderRepo::cancel_order(
        &state.pool,
        &id,
        &final_reason,
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(_) => {
            let msg = if is_cust_reject {
                "Penawaran+ditandai+DITOLAK+CUSTOMER"
            } else {
                "Order+dibatalkan"
            };
            Redirect::to(&format!("/orders/{id}?flash={msg}")).into_response()
        }
        Err(e) => Redirect::to(&format!("/orders/{id}?flash=Error:+{e}")).into_response(),
    }
}

pub async fn order_delete_quotation(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_manage_orders() && !user.can_approve_quotation() && !user.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin menghapus penawaran",
        )
            .into_response();
    }
    match OrderRepo::delete_quotation(&state.pool, &id, Some(&user.id), &user.full_name).await {
        Ok(qno) => Redirect::to(&format!(
            "/orders?flash=Penawaran+{}+berhasil+dihapus",
            wa_percent_encode(&qno)
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct QuotationStatusForm {
    pub quotation_status: String,
    pub sent_date: Option<String>,
    pub reason_preset: Option<String>,
    pub reason: Option<String>,
}

pub async fn order_update_quotation_status(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<QuotationStatusForm>,
) -> Response {
    let target = form.quotation_status.trim().to_uppercase();
    let Some(detail) = OrderRepo::get_detail(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Order tidak ditemukan").into_response();
    };
    if detail.order.status.has_po() {
        return Redirect::to(&format!(
            "/orders/{id}?flash=Order+sudah+menjadi+PO/Invoice"
        ))
        .into_response();
    }

    let is_owner = user.can_approve_quotation() || user.can_manage_settings();
    let now = Utc::now().to_rfc3339();
    let sent_date = form
        .sent_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(today_wita_str);

    match target.as_str() {
        "QUOTATION_SENT" => {
            if !user.can_approve_po() && !user.can_manage_orders() {
                return (StatusCode::FORBIDDEN, "Akses ditolak").into_response();
            }
            if detail.order.status == selvy_domain::OrderStatus::Cancelled && !is_owner {
                return (
                    StatusCode::FORBIDDEN,
                    "Hanya Owner yang dapat mengaktifkan kembali penawaran yang sudah batal",
                )
                    .into_response();
            }
            let _ = sqlx::query(
                "UPDATE orders SET status = 'QUOTATION_SENT', quotation_sent_at = COALESCE(quotation_sent_at, ?), updated_at = ? WHERE id = ?",
            )
            .bind(&sent_date)
            .bind(&now)
            .bind(&id)
            .execute(&state.pool)
            .await;
            let _ = AuditRepo::log(
                &state.pool,
                "ORDER",
                &id,
                "QUOTATION_STATUS_SENT",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "sent_date": sent_date }),
            )
            .await;
            Redirect::to(&format!(
                "/orders/{id}?flash=Status+penawaran+diubah+menjadi+PENAWARAN+TERKIRIM"
            ))
            .into_response()
        }
        "DRAFT" => {
            if !user.can_approve_po() && !user.can_manage_orders() {
                return (StatusCode::FORBIDDEN, "Akses ditolak").into_response();
            }
            if detail.order.status == selvy_domain::OrderStatus::Cancelled && !is_owner {
                return (
                    StatusCode::FORBIDDEN,
                    "Hanya Owner yang dapat mengaktifkan kembali penawaran yang sudah batal",
                )
                    .into_response();
            }
            let _ = sqlx::query("UPDATE orders SET status = 'DRAFT', updated_at = ? WHERE id = ?")
                .bind(&now)
                .bind(&id)
                .execute(&state.pool)
                .await;
            let _ = AuditRepo::log(
                &state.pool,
                "ORDER",
                &id,
                "QUOTATION_STATUS_DRAFT",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({}),
            )
            .await;
            Redirect::to(&format!(
                "/orders/{id}?flash=Status+penawaran+diubah+menjadi+DRAFT+PROSPEK"
            ))
            .into_response()
        }
        "CUSTOMER_REJECTED" | "CANCELLED" => {
            if !is_owner {
                return (
                    StatusCode::FORBIDDEN,
                    "Hanya Owner yang memiliki izin menandai penawaran ditolak customer / dibatalkan",
                )
                    .into_response();
            }
            let is_cust_reject = target == "CUSTOMER_REJECTED";
            let preset = form.reason_preset.as_deref().unwrap_or("").trim();
            let extra = form.reason.as_deref().unwrap_or("").trim();
            let combined = match (preset.is_empty(), extra.is_empty()) {
                (false, false) => format!("{preset} — {extra}"),
                (false, true) => preset.to_string(),
                (true, false) => extra.to_string(),
                (true, true) => {
                    if is_cust_reject {
                        "Customer menolak penawaran".to_string()
                    } else {
                        "Penawaran dibatalkan".to_string()
                    }
                }
            };
            let final_reason = if is_cust_reject {
                format!("[DITOLAK CUSTOMER] {combined}")
            } else {
                combined
            };
            match OrderRepo::cancel_order(
                &state.pool,
                &id,
                &final_reason,
                Some(&user.id),
                &user.full_name,
            )
            .await
            {
                Ok(_) => {
                    let msg = if is_cust_reject {
                        "Status+penawaran+diubah+menjadi+DITOLAK+CUSTOMER"
                    } else {
                        "Status+penawaran+diubah+menjadi+DIBATALKAN+(CANCEL)"
                    };
                    Redirect::to(&format!("/orders/{id}?flash={msg}")).into_response()
                }
                Err(e) => Redirect::to(&format!("/orders/{id}?flash=Error:+{e}")).into_response(),
            }
        }
        _ => Redirect::to(&format!("/orders/{id}?flash=Status+penawaran+tidak+valid"))
            .into_response(),
    }
}

// ==================== PDF & PRINT PREVIEW ====================

pub async fn order_pdf(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Path((id, kind)): Path<(String, String)>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let banks = SettingsRepo::list_bank_accounts(&state.pool)
        .await
        .unwrap_or_default();
    let Some(detail) = OrderRepo::get_detail(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Order tidak ditemukan").into_response();
    };

    let (bytes_res, filename) = match kind.to_lowercase().as_str() {
        "quotation" | "penawaran" => (
            generate_quotation_pdf(&detail, &company, &banks),
            format!(
                "Penawaran_{}.pdf",
                detail.order.quotation_no.replace('/', "-")
            ),
        ),
        "delivery" | "surat-jalan" | "do" => (
            generate_delivery_order_pdf(&detail, &company),
            format!(
                "SuratJalan_{}.pdf",
                detail
                    .order
                    .do_no
                    .as_deref()
                    .unwrap_or(&detail.order.quotation_no)
                    .replace('/', "-")
            ),
        ),
        "invoice" => (
            generate_invoice_pdf(&detail, &company, &banks),
            format!(
                "Invoice_{}.pdf",
                detail
                    .order
                    .invoice_no
                    .as_deref()
                    .unwrap_or(&detail.order.quotation_no)
                    .replace('/', "-")
            ),
        ),
        _ => return (StatusCode::BAD_REQUEST, "Jenis dokumen tidak valid").into_response(),
    };

    match bytes_res {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/pdf".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("inline; filename=\"{filename}\""),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Gagal generate PDF: {e}"),
        )
            .into_response(),
    }
}

pub async fn order_print_preview(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path((id, kind)): Path<(String, String)>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let banks = SettingsRepo::list_bank_accounts(&state.pool)
        .await
        .unwrap_or_default();
    let Some(detail) = OrderRepo::get_detail(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Order tidak ditemukan").into_response();
    };
    let doc_kind = match kind.to_lowercase().as_str() {
        "delivery" | "do" | "surat-jalan" => "DELIVERY".to_string(),
        "invoice" => "INVOICE".to_string(),
        _ => "QUOTATION".to_string(),
    };
    let ref_date = match doc_kind.as_str() {
        "DELIVERY" => detail
            .order
            .delivery_date
            .as_deref()
            .or(detail.order.invoice_date.as_deref())
            .unwrap_or(&detail.order.order_date),
        "INVOICE" => detail
            .order
            .invoice_date
            .as_deref()
            .unwrap_or(&detail.order.order_date),
        _ => detail
            .order
            .quotation_sent_at
            .as_deref()
            .unwrap_or(&detail.order.order_date),
    };
    let doc_date_str = NaiveDate::parse_from_str(ref_date, "%Y-%m-%d")
        .map(format_date_id)
        .unwrap_or_else(|_| ref_date.to_string());

    let cust_opt = CustomerRepo::get_by_id(&state.pool, &detail.order.customer_id)
        .await
        .unwrap_or(None);
    let cust_phone = cust_opt
        .as_ref()
        .map(|c| {
            if !c.pic_phone.trim().is_empty() {
                c.pic_phone.as_str()
            } else {
                c.phone.as_str()
            }
        })
        .unwrap_or("");
    let pic_name = cust_opt.as_ref().map(|c| c.pic_name.as_str()).unwrap_or("");
    let pub_url = if doc_kind == "QUOTATION" {
        Some(build_public_quote_url(&headers, &detail.order.public_token))
    } else {
        None
    };
    let wa_url = build_order_wa_url(
        &company,
        &detail,
        &banks,
        cust_phone,
        pic_name,
        &doc_kind,
        pub_url.as_deref(),
    );

    HtmlTemplate(PrintDocTemplate {
        doc_kind,
        company,
        detail,
        banks,
        doc_date_str,
        wa_url,
    })
    .into_response()
}

fn build_partial_delivery_order_detail(
    detail: &selvy_domain::OrderDetail,
    delivery_id: &str,
) -> Option<selvy_domain::OrderDetail> {
    let batch = detail
        .deliveries
        .iter()
        .find(|d| d.delivery.id == delivery_id)?;
    let mut order = detail.order.clone();
    order.do_no = Some(batch.delivery.do_no.clone());
    order.delivery_date = Some(batch.delivery.delivery_date.clone());
    order.delivered_at = batch.delivery.delivered_at.clone();
    order.sender_name = batch.delivery.sender_name.clone();
    order.receiver_name = batch.delivery.receiver_name.clone();
    order.delivery_notes = if batch.delivery.notes.trim().is_empty() {
        format!("Pengiriman Parsial (Tahap #{})", batch.delivery.batch_no)
    } else {
        format!(
            "Pengiriman Parsial (Tahap #{}) — {}",
            batch.delivery.batch_no,
            batch.delivery.notes.trim()
        )
    };
    let items: Vec<selvy_domain::OrderItem> = batch
        .items
        .iter()
        .enumerate()
        .map(|(idx, di)| selvy_domain::OrderItem {
            id: di.id.clone(),
            order_id: order.id.clone(),
            product_id: None,
            line_no: (idx + 1) as i32,
            product_name_snapshot: di.product_name_snapshot.clone(),
            unit_snapshot: di.unit_snapshot.clone(),
            qty: di.qty_delivered,
            qty_delivered: di.qty_delivered,
            unit_price_snapshot: 0,
            unit_cost_snapshot: 0,
            line_total: 0,
            line_cogs: 0,
            line_profit: 0,
            item_note: di.item_note.clone(),
        })
        .collect();
    Some(selvy_domain::OrderDetail {
        order,
        items,
        payments: Vec::new(),
        deliveries: Vec::new(),
    })
}

#[derive(Deserialize)]
pub struct PartialDeliveryForm {
    pub delivery_date: String,
    pub delivered_at: Option<String>,
    pub sender_name: Option<String>,
    pub receiver_name: Option<String>,
    pub notes: Option<String>,
    pub items_json: String,
}

#[derive(Deserialize)]
struct RawPartialItem {
    order_item_id: String,
    qty_delivered: f64,
    #[serde(default)]
    item_note: String,
}

pub async fn order_create_partial_delivery(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<PartialDeliveryForm>,
) -> Response {
    if !user.can_manage_delivery() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin menerbitkan Surat Jalan Parsial",
        )
            .into_response();
    }
    let raw_items: Vec<RawPartialItem> = match serde_json::from_str(&form.items_json) {
        Ok(v) => v,
        Err(e) => {
            return Redirect::to(&format!(
                "/orders/{id}?flash=Format+item+pengiriman+tidak+valid:+{}",
                wa_percent_encode(&e.to_string())
            ))
            .into_response();
        }
    };
    let input = selvy_domain::CreatePartialDeliveryInput {
        delivery_date: form.delivery_date,
        delivered_at: form.delivered_at,
        sender_name: form.sender_name.unwrap_or_default(),
        receiver_name: form.receiver_name.unwrap_or_default(),
        notes: form.notes.unwrap_or_default(),
        items: raw_items
            .into_iter()
            .map(|r| selvy_domain::CreatePartialDeliveryItemInput {
                order_item_id: r.order_item_id,
                qty_delivered: r.qty_delivered,
                item_note: r.item_note,
            })
            .collect(),
    };
    match OrderRepo::create_partial_delivery(
        &state.pool,
        &id,
        input,
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(batch) => Redirect::to(&format!(
            "/orders/{id}?flash=Surat+Jalan+Parsial+{}+berhasil+diterbitkan",
            wa_percent_encode(&batch.delivery.do_no)
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct ConfirmPartialDeliveryForm {
    pub delivered_at: String,
    pub receiver_name: Option<String>,
}

pub async fn order_confirm_partial_delivery(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path((id, delivery_id)): Path<(String, String)>,
    Form(form): Form<ConfirmPartialDeliveryForm>,
) -> Response {
    if !user.can_manage_delivery() {
        return (StatusCode::FORBIDDEN, "Akses ditolak").into_response();
    }
    match OrderRepo::confirm_partial_delivery(
        &state.pool,
        &id,
        &delivery_id,
        &form.delivered_at,
        form.receiver_name.as_deref().unwrap_or(""),
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(()) => Redirect::to(&format!(
            "/orders/{id}?flash=Penerimaan+Surat+Jalan+Parsial+dikonfirmasi"
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct UpdatePartialDeliveryForm {
    pub do_no: String,
    pub delivery_date: String,
    pub delivered_at: Option<String>,
    pub sender_name: Option<String>,
    pub receiver_name: Option<String>,
    pub notes: Option<String>,
    pub items_json: String,
}

pub async fn order_update_partial_delivery(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path((id, delivery_id)): Path<(String, String)>,
    Form(form): Form<UpdatePartialDeliveryForm>,
) -> Response {
    if !user.can_manage_delivery() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengedit Surat Jalan",
        )
            .into_response();
    }
    let items: Vec<selvy_domain::CreatePartialDeliveryItemInput> =
        match serde_json::from_str(&form.items_json) {
            Ok(v) => v,
            Err(e) => {
                return Redirect::to(&format!(
                    "/orders/{id}?flash={}",
                    wa_percent_encode(&format!("Error format item Surat Jalan: {e}"))
                ))
                .into_response();
            }
        };

    match OrderRepo::update_partial_delivery(
        &state.pool,
        &id,
        &delivery_id,
        selvy_domain::UpdatePartialDeliveryInput {
            do_no: form.do_no,
            delivery_date: form.delivery_date,
            delivered_at: form.delivered_at,
            sender_name: form.sender_name.unwrap_or_default(),
            receiver_name: form.receiver_name.unwrap_or_default(),
            notes: form.notes.unwrap_or_default(),
            items,
        },
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(()) => Redirect::to(&format!(
            "/orders/{id}?flash=Surat+Jalan+berhasil+diperbarui#sjSection"
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash=Error:+{}#sjSection",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn order_delete_partial_delivery(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path((id, delivery_id)): Path<(String, String)>,
) -> Response {
    if !user.can_manage_delivery() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin menghapus Surat Jalan",
        )
            .into_response();
    }
    match OrderRepo::delete_partial_delivery(
        &state.pool,
        &id,
        &delivery_id,
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(do_no) => Redirect::to(&format!(
            "/orders/{id}?flash={}#sjSection",
            wa_percent_encode(&format!(
                "Surat Jalan {do_no} berhasil dihapus & sisa qty kirim dikembalikan"
            ))
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!(
            "/orders/{id}?flash=Error:+{}#sjSection",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn order_partial_delivery_pdf(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Path((id, delivery_id)): Path<(String, String)>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let Some(detail) = OrderRepo::get_detail(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Order tidak ditemukan").into_response();
    };
    let Some(batch_detail) = build_partial_delivery_order_detail(&detail, &delivery_id) else {
        return (StatusCode::NOT_FOUND, "Surat Jalan Parsial tidak ditemukan").into_response();
    };
    let filename = format!(
        "SuratJalan_{}.pdf",
        batch_detail
            .order
            .do_no
            .as_deref()
            .unwrap_or(&detail.order.quotation_no)
            .replace('/', "-")
    );
    match generate_delivery_order_pdf(&batch_detail, &company) {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/pdf".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("inline; filename=\"{filename}\""),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Gagal generate PDF: {e}"),
        )
            .into_response(),
    }
}

pub async fn order_partial_delivery_print(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Path((id, delivery_id)): Path<(String, String)>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let banks = SettingsRepo::list_bank_accounts(&state.pool)
        .await
        .unwrap_or_default();
    let Some(detail) = OrderRepo::get_detail(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Order tidak ditemukan").into_response();
    };
    let Some(batch_detail) = build_partial_delivery_order_detail(&detail, &delivery_id) else {
        return (StatusCode::NOT_FOUND, "Surat Jalan Parsial tidak ditemukan").into_response();
    };
    let ref_date = batch_detail
        .order
        .delivery_date
        .as_deref()
        .unwrap_or(&detail.order.order_date);
    let doc_date_str = NaiveDate::parse_from_str(ref_date, "%Y-%m-%d")
        .map(format_date_id)
        .unwrap_or_else(|_| ref_date.to_string());

    let cust_opt = CustomerRepo::get_by_id(&state.pool, &detail.order.customer_id)
        .await
        .unwrap_or(None);
    let cust_phone = cust_opt
        .as_ref()
        .map(|c| {
            if !c.pic_phone.trim().is_empty() {
                c.pic_phone.as_str()
            } else {
                c.phone.as_str()
            }
        })
        .unwrap_or("");
    let pic_name = cust_opt.as_ref().map(|c| c.pic_name.as_str()).unwrap_or("");
    let wa_url = build_order_wa_url(
        &company,
        &batch_detail,
        &banks,
        cust_phone,
        pic_name,
        "DELIVERY",
        None,
    );
    HtmlTemplate(PrintDocTemplate {
        doc_kind: "DELIVERY".to_string(),
        company,
        detail: batch_detail,
        banks,
        doc_date_str,
        wa_url,
    })
    .into_response()
}

// ==================== CUSTOMERS ====================

#[derive(Deserialize, Default)]
pub struct SearchFlashQuery {
    pub q: Option<String>,
    pub flash: Option<String>,
    pub per_page: Option<String>,
    pub page: Option<i64>,
}

pub async fn customers_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<SearchFlashQuery>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let total_items = CustomerRepo::count_filtered(&state.pool, q.q.as_deref())
        .await
        .unwrap_or(0);
    let (pager, limit_opt, offset) = PageInfo::compute(q.per_page.as_deref(), q.page, total_items);
    let customers = CustomerRepo::list_paged(&state.pool, q.q.as_deref(), limit_opt, offset)
        .await
        .unwrap_or_default();
    let customer_prices = CustomerPriceRepo::list(&state.pool, None)
        .await
        .unwrap_or_default();
    let products = ProductRepo::list(&state.pool, None, 2000)
        .await
        .unwrap_or_default();
    HtmlTemplate(CustomersTemplate {
        active_nav: "customers",
        user,
        company,
        customers,
        customer_prices,
        products,
        search_query: q.q.unwrap_or_default(),
        pager,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct CustomerPriceForm {
    pub customer_id: String,
    pub product_id: String,
    pub custom_price: i64,
    pub notes: Option<String>,
}

#[derive(Deserialize)]
pub struct ContactDetailQuery {
    pub tab: Option<String>,
    pub flash: Option<String>,
}

pub async fn customer_detail_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<ContactDetailQuery>,
) -> Response {
    use sqlx::Row;

    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let Some(customer) = CustomerRepo::get_by_id(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Customer tidak ditemukan").into_response();
    };

    let active_tab = match q.tab.as_deref() {
        Some("quotes") => "quotes",
        Some("invoices") => "invoices",
        Some("receivables") | Some("piutang") => "receivables",
        Some("deliveries") => "deliveries",
        Some("payments") => "payments",
        Some("pricing") => "pricing",
        Some("ledger") => "ledger",
        _ => "orders",
    }
    .to_string();

    let all_orders = OrderRepo::list_orders(
        &state.pool,
        &OrderFilter {
            customer_id: Some(id.clone()),
            limit: Some(5_000),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_default();

    let quote_orders: Vec<_> = all_orders
        .iter()
        .filter(|o| !o.status.has_po())
        .cloned()
        .collect();
    let invoice_orders: Vec<_> = all_orders
        .iter()
        .filter(|o| o.status.has_po() && o.status != selvy_domain::OrderStatus::Cancelled)
        .cloned()
        .collect();
    let unpaid_orders: Vec<_> = invoice_orders
        .iter()
        .filter(|o| o.remaining_amount > 0 && o.payment_status != selvy_domain::PaymentStatus::Paid)
        .cloned()
        .collect();
    let unpaid_grand_total: i64 = unpaid_orders.iter().map(|o| o.grand_total).sum();
    let unpaid_paid_total: i64 = unpaid_orders.iter().map(|o| o.paid_amount).sum();

    let total_po_revenue: i64 = invoice_orders.iter().map(|o| o.grand_total).sum();
    let total_paid: i64 = invoice_orders.iter().map(|o| o.paid_amount).sum();
    let total_unpaid: i64 = invoice_orders.iter().map(|o| o.remaining_amount).sum();
    let can_view_profit = user.can_view_cost_and_profit();
    let total_profit: i64 = if can_view_profit {
        invoice_orders.iter().map(|o| o.total_profit).sum()
    } else {
        0
    };

    // Deliveries (partial delivery_orders + order-level DO fallback)
    let do_rows = sqlx::query(
        "SELECT d.delivery_date, COALESCE(d.delivered_at, '') AS delivered_at, d.do_no,
                d.order_id, COALESCE(o.invoice_no, o.quotation_no) AS order_doc_no,
                d.sender_name, d.receiver_name, d.batch_no
         FROM delivery_orders d
         JOIN orders o ON o.id = d.order_id
         WHERE o.customer_id = ?
         ORDER BY d.delivery_date DESC, d.batch_no DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();

    let mut deliveries: Vec<ContactDeliveryRow> = do_rows
        .into_iter()
        .map(|r| ContactDeliveryRow {
            delivery_date: r.get("delivery_date"),
            delivered_at: r.get("delivered_at"),
            do_no: r.get("do_no"),
            order_id: r.get("order_id"),
            order_doc_no: r.get("order_doc_no"),
            sender_name: r.get("sender_name"),
            receiver_name: r.get("receiver_name"),
            batch_no: r.get("batch_no"),
        })
        .collect();

    // Include orders that have an order-level do_no without partial delivery_orders rows
    let do_order_ids: std::collections::HashSet<String> =
        deliveries.iter().map(|d| d.order_id.clone()).collect();
    for o in &invoice_orders {
        if let Some(ref dn) = o.do_no
            && !dn.trim().is_empty()
            && !do_order_ids.contains(&o.id)
        {
            deliveries.push(ContactDeliveryRow {
                delivery_date: o
                    .delivery_date
                    .clone()
                    .unwrap_or_else(|| o.order_date.clone()),
                delivered_at: o.delivered_at.clone().unwrap_or_default(),
                do_no: dn.clone(),
                order_id: o.id.clone(),
                order_doc_no: o
                    .invoice_no
                    .clone()
                    .unwrap_or_else(|| o.quotation_no.clone()),
                sender_name: o.sender_name.clone(),
                receiver_name: o.receiver_name.clone(),
                batch_no: 1,
            });
        }
    }

    // Payments received from this customer
    let pay_rows = sqlx::query(
        "SELECT py.payment_date, o.id AS oid, COALESCE(o.invoice_no, o.quotation_no) AS doc_no,
                py.method, py.reference_no, py.notes, py.amount
         FROM payments py
         JOIN orders o ON o.id = py.order_id
         WHERE o.customer_id = ?
         ORDER BY py.payment_date DESC, py.created_at DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();

    let payments: Vec<ContactPaymentRow> = pay_rows
        .into_iter()
        .map(|r| {
            let oid: String = r.get("oid");
            ContactPaymentRow {
                payment_date: r.get("payment_date"),
                doc_no: r.get("doc_no"),
                doc_href: format!("/orders/{oid}"),
                method: r.get("method"),
                reference_no: r.get("reference_no"),
                notes: r.get("notes"),
                amount: r.get("amount"),
            }
        })
        .collect();

    // Custom prices for this customer
    let custom_prices = CustomerPriceRepo::list(&state.pool, Some(&id))
        .await
        .unwrap_or_default();

    let products = ProductRepo::list(&state.pool, None, 2_000)
        .await
        .unwrap_or_default();

    // Chronological Ledger (Debit = Invoice/PO, Kredit = Pembayaran)
    let mut raw_entries: Vec<(String, String, String, String, String, i64, i64)> = Vec::new();
    for o in &invoice_orders {
        raw_entries.push((
            o.invoice_date
                .clone()
                .unwrap_or_else(|| o.order_date.clone()),
            "Tagihan Invoice".to_string(),
            o.invoice_no
                .clone()
                .unwrap_or_else(|| o.quotation_no.clone()),
            format!("/orders/{}", o.id),
            if o.po_number.is_empty() {
                "Penjualan PO".to_string()
            } else {
                format!("PO: {}", o.po_number)
            },
            o.grand_total,
            0,
        ));
    }
    for py in &payments {
        raw_entries.push((
            py.payment_date.clone(),
            "Pembayaran Masuk".to_string(),
            py.doc_no.clone(),
            py.doc_href.clone(),
            format!("{} {}", py.method, py.reference_no)
                .trim()
                .to_string(),
            0,
            py.amount,
        ));
    }
    raw_entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut ledger = Vec::with_capacity(raw_entries.len());
    let mut bal = 0i64;
    let mut ledger_debit = 0i64;
    let mut ledger_credit = 0i64;
    for (tx_date, tx_type, doc_no, doc_href, description, debit, credit) in raw_entries {
        bal += debit - credit;
        ledger_debit += debit;
        ledger_credit += credit;
        ledger.push(ContactLedgerRow {
            tx_date,
            tx_type,
            doc_no,
            doc_href,
            description,
            debit,
            credit,
            balance: bal,
        });
    }

    HtmlTemplate(CustomerDetailTemplate {
        active_nav: "customers",
        active_tab,
        user,
        company,
        customer,
        products,
        all_orders,
        quote_orders,
        invoice_orders,
        unpaid_orders,
        unpaid_grand_total,
        unpaid_paid_total,
        deliveries,
        payments,
        custom_prices,
        ledger,
        total_po_revenue,
        total_paid,
        total_unpaid,
        total_profit,
        can_view_profit,
        ledger_debit,
        ledger_credit,
        ledger_balance: bal,
        flash: q.flash,
    })
    .into_response()
}

pub async fn customer_receivables_print_page(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let Some(customer) = CustomerRepo::get_by_id(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Customer tidak ditemukan").into_response();
    };
    let all_orders = OrderRepo::list_orders(
        &state.pool,
        &OrderFilter {
            customer_id: Some(id),
            limit: Some(5_000),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_default();

    let unpaid_orders: Vec<_> = all_orders
        .into_iter()
        .filter(|o| {
            o.status.has_po()
                && o.status != selvy_domain::OrderStatus::Cancelled
                && o.remaining_amount > 0
                && o.payment_status != selvy_domain::PaymentStatus::Paid
        })
        .collect();

    let total_tagihan: i64 = unpaid_orders.iter().map(|o| o.grand_total).sum();
    let total_terbayar: i64 = unpaid_orders.iter().map(|o| o.paid_amount).sum();
    let total_piutang: i64 = unpaid_orders.iter().map(|o| o.remaining_amount).sum();
    let banks = SettingsRepo::list_bank_accounts(&state.pool)
        .await
        .unwrap_or_default();
    let today_wita = (Utc::now() + chrono::Duration::hours(8)).date_naive();
    let doc_date_str = format_date_id(today_wita);

    HtmlTemplate(CustomerReceivablesPrintTemplate {
        company,
        customer,
        unpaid_orders,
        banks,
        total_tagihan,
        total_terbayar,
        total_piutang,
        doc_date_str,
    })
    .into_response()
}

pub async fn supplier_detail_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<ContactDetailQuery>,
) -> Response {
    use sqlx::Row;

    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let Some(supplier) = SupplierRepo::get_by_id(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Supplier tidak ditemukan").into_response();
    };

    let active_tab = match q.tab.as_deref() {
        Some("payables") => "payables",
        Some("payments") => "payments",
        Some("quotes") => "quotes",
        Some("ledger") => "ledger",
        _ => "purchases",
    }
    .to_string();

    let all_purchases: Vec<_> = PurchaseRepo::list(
        &state.pool,
        &PurchaseFilter {
            limit: 5_000,
            ..Default::default()
        },
    )
    .await
    .unwrap_or_default()
    .into_iter()
    .filter(|p| p.supplier_id.as_deref() == Some(id.as_str()))
    .collect();

    let active_purchases: Vec<_> = all_purchases
        .iter()
        .filter(|p| p.status != "CANCELLED")
        .cloned()
        .collect();
    let unpaid_purchases: Vec<_> = active_purchases
        .iter()
        .filter(|p| p.remaining_amount > 0)
        .cloned()
        .collect();

    let total_purchases_amt: i64 = active_purchases.iter().map(|p| p.grand_total).sum();
    let total_paid: i64 = active_purchases.iter().map(|p| p.paid_amount).sum();
    let total_unpaid: i64 = active_purchases.iter().map(|p| p.remaining_amount).sum();

    let pay_rows = sqlx::query(
        "SELECT pp.payment_date, p.id AS pid, p.purchase_no, pp.method, pp.reference_no, pp.notes, pp.amount
         FROM purchase_payments pp
         JOIN purchases p ON p.id = pp.purchase_id
         WHERE p.supplier_id = ?
         ORDER BY pp.payment_date DESC, pp.created_at DESC",
    )
    .bind(&id)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();

    let payments: Vec<ContactPaymentRow> = pay_rows
        .into_iter()
        .map(|r| {
            let pid: String = r.get("pid");
            ContactPaymentRow {
                payment_date: r.get("payment_date"),
                doc_no: r.get("purchase_no"),
                doc_href: format!("/purchases/{pid}"),
                method: r.get("method"),
                reference_no: r.get("reference_no"),
                notes: r.get("notes"),
                amount: r.get("amount"),
            }
        })
        .collect();

    let quotes = SupplierQuoteRepo::list_by_supplier(&state.pool, &id)
        .await
        .unwrap_or_default();

    // Chronological Ledger (Debit = Pembelian/Hutang, Kredit = Pembayaran ke Supplier)
    let mut raw_entries: Vec<(String, String, String, String, String, i64, i64)> = Vec::new();
    for p in &active_purchases {
        raw_entries.push((
            p.purchase_date.clone(),
            "Pembelian (PO)".to_string(),
            p.purchase_no.clone(),
            format!("/purchases/{}", p.id),
            if p.supplier_invoice_no.is_empty() {
                p.status_label().to_string()
            } else {
                format!("Nota: {}", p.supplier_invoice_no)
            },
            p.grand_total,
            0,
        ));
    }
    for py in &payments {
        raw_entries.push((
            py.payment_date.clone(),
            "Pembayaran Keluar".to_string(),
            py.doc_no.clone(),
            py.doc_href.clone(),
            format!("{} {}", py.method, py.reference_no)
                .trim()
                .to_string(),
            0,
            py.amount,
        ));
    }
    raw_entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut ledger = Vec::with_capacity(raw_entries.len());
    let mut bal = 0i64;
    let mut ledger_debit = 0i64;
    let mut ledger_credit = 0i64;
    for (tx_date, tx_type, doc_no, doc_href, description, debit, credit) in raw_entries {
        bal += debit - credit;
        ledger_debit += debit;
        ledger_credit += credit;
        ledger.push(ContactLedgerRow {
            tx_date,
            tx_type,
            doc_no,
            doc_href,
            description,
            debit,
            credit,
            balance: bal,
        });
    }

    HtmlTemplate(SupplierDetailTemplate {
        active_nav: "suppliers",
        active_tab,
        user,
        company,
        supplier,
        all_purchases,
        unpaid_purchases,
        payments,
        quotes,
        ledger,
        total_purchases_amt,
        total_paid,
        total_unpaid,
        ledger_debit,
        ledger_credit,
        ledger_balance: bal,
        flash: q.flash,
    })
    .into_response()
}

pub async fn customer_price_save(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<CustomerPriceForm>,
) -> Response {
    if !user.can_manage_pricing() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengatur harga khusus customer",
        )
            .into_response();
    }
    match CustomerPriceRepo::upsert(
        &state.pool,
        &f.customer_id,
        &f.product_id,
        f.custom_price,
        f.notes.as_deref().unwrap_or(""),
    )
    .await
    {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "CUSTOMER_PRICE",
                &f.customer_id,
                "UPSERT_CUSTOMER_PRICE",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "product_id": f.product_id, "custom_price": f.custom_price }),
            )
            .await;
            Redirect::to("/customers?flash=Harga+khusus+customer+berhasil+disimpan").into_response()
        }
        Err(e) => Redirect::to(&format!("/customers?flash=Error:+{e}")).into_response(),
    }
}

pub async fn customer_price_delete(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_manage_pricing() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin menghapus harga khusus customer",
        )
            .into_response();
    }
    let _ = CustomerPriceRepo::delete(&state.pool, &id).await;
    Redirect::to("/customers?flash=Harga+khusus+dihapus+(kembali+ke+harga+default+termahal)")
        .into_response()
}

#[derive(Deserialize)]
pub struct CustomerForm {
    pub id: Option<String>,
    pub code: Option<String>,
    pub name: String,
    pub address: Option<String>,
    pub district: Option<String>,
    pub city: Option<String>,
    pub phone: Option<String>,
    pub pic_name: Option<String>,
    pub pic_phone: Option<String>,
    pub alt_phone: Option<String>,
    pub pic_birthday: Option<String>,
    pub birthday_note: Option<String>,
    pub payment_terms_days: Option<String>,
}

pub async fn customer_save(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<CustomerForm>,
) -> Response {
    if !user.can_manage_customers() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin menambah/mengubah customer",
        )
            .into_response();
    }
    match CustomerRepo::upsert(
        &state.pool,
        f.id.as_deref(),
        f.code.as_deref(),
        &f.name,
        f.address.as_deref().unwrap_or(""),
        f.district.as_deref().unwrap_or(""),
        f.city.as_deref().unwrap_or(""),
        f.phone.as_deref().unwrap_or(""),
        f.pic_name.as_deref().unwrap_or(""),
        f.pic_phone.as_deref().unwrap_or(""),
        f.pic_birthday.as_deref(),
        f.birthday_note.as_deref().unwrap_or(""),
    )
    .await
    {
        Ok(c) => {
            if let Some(alt) = f.alt_phone.as_deref() {
                let _ = CustomerRepo::set_alt_phone(&state.pool, &c.id, alt).await;
            }
            if let Some(raw_terms) = f.payment_terms_days.as_deref() {
                let parsed = if raw_terms.trim().is_empty() {
                    None
                } else {
                    raw_terms
                        .trim()
                        .parse::<i32>()
                        .ok()
                        .map(|d| d.clamp(0, 365))
                };
                let _ = CustomerRepo::set_payment_terms(&state.pool, &c.id, parsed).await;
            }
            let _ = AuditRepo::log(
                &state.pool,
                "CUSTOMER",
                &c.id,
                "SAVE_CUSTOMER",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "code": c.code, "name": c.name }),
            )
            .await;
            Redirect::to("/customers?flash=Data+customer+berhasil+disimpan").into_response()
        }
        Err(e) => Redirect::to(&format!("/customers?flash=Error:+{e}")).into_response(),
    }
}

pub async fn customer_delete(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_approve_quotation() && !user.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner yang memiliki izin menghapus customer",
        )
            .into_response();
    }
    match CustomerRepo::deactivate(&state.pool, &id).await {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "CUSTOMER",
                &id,
                "DELETE_CUSTOMER",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "id": id }),
            )
            .await;
            Redirect::to("/customers?flash=Customer+berhasil+dihapus").into_response()
        }
        Err(e) => Redirect::to(&format!("/customers?flash=Error:+{e}")).into_response(),
    }
}

// ==================== PRODUCTS ====================

pub async fn products_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<SearchFlashQuery>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let filtered_total = ProductRepo::count_filtered(&state.pool, q.q.as_deref())
        .await
        .unwrap_or(0);
    let (pager, limit_opt, offset) =
        PageInfo::compute(q.per_page.as_deref(), q.page, filtered_total);
    let products = ProductRepo::list_paged(&state.pool, q.q.as_deref(), limit_opt, offset)
        .await
        .unwrap_or_default();
    let units = SettingsRepo::list_units(&state.pool)
        .await
        .unwrap_or_default();
    HtmlTemplate(ProductsTemplate {
        active_nav: "products",
        can_view_profit: user.can_view_cost_and_profit(),
        user,
        company,
        products,
        units,
        search_query: q.q.unwrap_or_default(),
        pager,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct ProductForm {
    pub id: Option<String>,
    pub sku: Option<String>,
    pub name: String,
    pub unit_code: String,
    pub sell_price: i64,
    pub buy_price: i64,
    #[serde(default)]
    pub min_stock_qty: Option<String>,
    #[serde(default)]
    pub track_stock: Option<String>,
    #[serde(default)]
    pub initial_stock: Option<String>,
}

pub async fn product_save(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<ProductForm>,
) -> Response {
    if !user.can_manage_products() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin menambah/mengubah master barang",
        )
            .into_response();
    }
    let is_new = f.id.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true);
    let buy_price = if user.can_view_cost_and_profit() {
        f.buy_price
    } else if let Some(pid) = f.id.as_deref().filter(|s| !s.trim().is_empty()) {
        sqlx::query_scalar::<_, i64>("SELECT buy_price FROM products WHERE id = ?")
            .bind(pid)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten()
            .unwrap_or(0)
    } else {
        0
    };
    match ProductRepo::upsert(
        &state.pool,
        f.id.as_deref(),
        f.sku.as_deref(),
        &f.name,
        &f.unit_code,
        f.sell_price,
        buy_price,
    )
    .await
    {
        Ok(p) => {
            if f.min_stock_qty.is_some() || f.track_stock.is_some() {
                let min_qty = f
                    .min_stock_qty
                    .as_deref()
                    .and_then(|s| s.trim().replace(',', ".").parse::<f64>().ok())
                    .unwrap_or(p.min_stock_qty)
                    .max(0.0);
                let track = f
                    .track_stock
                    .as_deref()
                    .map(|s| !matches!(s.trim(), "0" | "false" | "no"))
                    .unwrap_or(p.track_stock);
                let _ =
                    StockRepo::update_product_stock_settings(&state.pool, &p.id, min_qty, track)
                        .await;
            }
            if is_new
                && let Some(init_qty) = f
                    .initial_stock
                    .as_deref()
                    .and_then(|s| s.trim().replace(',', ".").parse::<f64>().ok())
                && init_qty > 0.0001
            {
                let today = Utc::now().format("%Y-%m-%d").to_string();
                let _ = StockRepo::record_movement(
                    &state.pool,
                    StockMovementInput {
                        entry_date: today,
                        product_id: p.id.clone(),
                        voucher_type: "OPENING".to_string(),
                        voucher_id: format!("prod:{}", p.id),
                        voucher_no: format!("OPEN-{}", p.sku),
                        qty_delta: init_qty,
                        unit_cost_override: Some(p.buy_price),
                        reason: "Stok awal saat tambah barang baru".to_string(),
                        notes: String::new(),
                        actor_name: user.full_name.clone(),
                    },
                )
                .await;
            }
            let _ = AuditRepo::log(
                &state.pool,
                "PRODUCT",
                &p.id,
                "SAVE_PRODUCT",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "sku": p.sku, "name": p.name, "sell_price": p.sell_price }),
            )
            .await;
            Redirect::to("/products?flash=Data+barang+berhasil+disimpan").into_response()
        }
        Err(e) => Redirect::to(&format!("/products?flash=Error:+{e}")).into_response(),
    }
}

pub async fn product_delete(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_approve_quotation() && !user.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner yang memiliki izin menghapus master barang",
        )
            .into_response();
    }
    match ProductRepo::deactivate(&state.pool, &id).await {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "PRODUCT",
                &id,
                "DELETE_PRODUCT",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "id": id }),
            )
            .await;
            Redirect::to("/products?flash=Barang+berhasil+dihapus").into_response()
        }
        Err(e) => Redirect::to(&format!("/products?flash=Error:+{e}")).into_response(),
    }
}

// ==================== REPORTS & EXPORT ====================

#[derive(Deserialize, Default)]
pub struct ReportQuery {
    pub preset: Option<String>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub customer_id: Option<String>,
    pub supplier_id: Option<String>,
    pub mode: Option<String>,
    pub per_page: Option<String>,
    pub page: Option<i64>,
}

fn rcell(text: impl Into<String>, is_num: bool, href: Option<String>) -> ReportCell {
    let raw = text.into();
    let formatted = if is_num {
        raw
    } else {
        selvy_domain::format_ddmmyyyy(&raw)
    };
    ReportCell {
        text: formatted,
        is_num,
        href,
    }
}

pub async fn reports_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<ReportQuery>,
) -> Response {
    use sqlx::Row;

    let allow_stock_for_staff = q.mode.as_deref() == Some("stock") && user.can_manage_products();
    if !user.can_view_reports() && !allow_stock_for_staff {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka Laporan & Buku Besar",
        )
            .into_response();
    }

    let period = resolve_period(
        q.preset.as_deref(),
        q.date_from.as_deref(),
        q.date_to.as_deref(),
        None,
        None,
        "this_year",
    );
    let mode = q.mode.unwrap_or_else(|| "po".to_string());
    if matches!(
        mode.as_str(),
        "profit_loss"
            | "buy_sell"
            | "tax"
            | "expenses_report"
            | "balance_sheet"
            | "trial_balance"
            | "cashflow"
    ) && !user.can_view_cost_and_profit()
    {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin melihat laporan keuangan sensitif (Laba/Rugi, Selisih Beli-Jual, Pajak, Biaya, Neraca, Kas)",
        )
            .into_response();
    }
    if mode == "activity_log" && !user.can_manage_settings() && !user.can_manage_users() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner/Admin Sistem yang dapat membuka Log Aktivitas Audit",
        )
            .into_response();
    }
    if mode == "sales_rep" && !user.can_access_settings_panel() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner/Superuser yang dapat membuka Laporan Sales Representative",
        )
            .into_response();
    }
    if matches!(
        mode.as_str(),
        "payables" | "purchases" | "purchase_items" | "purchase_payments" | "stock"
    ) && !user.can_manage_products()
        && !user.can_view_cost_and_profit()
        && user.role_code != "VIEWER"
    {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka laporan Pembelian / Stok ini",
        )
            .into_response();
    }
    if matches!(
        mode.as_str(),
        "top_products" | "item_report" | "sell_items" | "sell_payments" | "unpaid" | "po"
    ) && !user.can_manage_orders()
        && !user.can_record_payment()
        && !user.can_view_cost_and_profit()
        && user.role_code != "VIEWER"
    {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka laporan Penjualan / Piutang ini",
        )
            .into_response();
    }
    if mode == "contact_ledger"
        && !user.can_manage_customers()
        && !user.can_manage_products()
        && !user.can_view_cost_and_profit()
        && user.role_code != "VIEWER"
    {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka Laporan Pemasok & Pelanggan",
        )
            .into_response();
    }
    let customer_id = q.customer_id.unwrap_or_default();
    let supplier_id = q.supplier_id.unwrap_or_default();

    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let customers = CustomerRepo::list(&state.pool, None)
        .await
        .unwrap_or_default();
    let suppliers = SupplierRepo::list(&state.pool, None)
        .await
        .unwrap_or_default();

    let mut all_orders = Vec::new();
    let mut all_purchases = Vec::new();
    let mut all_cash = Vec::new();
    let mut generic_headers: Vec<String> = Vec::new();
    let mut all_generic_rows: Vec<ReportTableRow> = Vec::new();
    let mut generic_totals: Vec<ReportCell> = Vec::new();

    let mut total_revenue: i64 = 0;
    let mut total_cogs: i64 = 0;
    let mut total_profit: i64 = 0;
    let mut total_expenses: i64 = 0;
    let mut total_unpaid: i64 = 0;
    let mut total_purchases_amt: i64 = 0;
    let mut total_payables_unpaid: i64 = 0;
    let mut tax_out: i64 = 0;
    let mut tax_in: i64 = 0;
    let mut cash_in: i64 = 0;
    let mut cash_out: i64 = 0;

    let df = period.date_from.as_deref().unwrap_or("1900-01-01");
    let dt = period.date_to.as_deref().unwrap_or("2999-12-31");

    match mode.as_str() {
        "payables" | "purchases" => {
            let pfilter = PurchaseFilter {
                date_from: period.date_from.clone(),
                date_to: period.date_to.clone(),
                limit: 5_000,
                ..Default::default()
            };
            let list = PurchaseRepo::list(&state.pool, &pfilter)
                .await
                .unwrap_or_default();
            for p in list {
                if p.status == "CANCELLED" {
                    continue;
                }
                if !supplier_id.is_empty() && p.supplier_id.as_deref() != Some(supplier_id.as_str())
                {
                    continue;
                }
                if mode == "payables" && p.remaining_amount <= 0 {
                    continue;
                }
                total_purchases_amt += p.grand_total;
                total_payables_unpaid += p.remaining_amount;
                all_purchases.push(p);
            }
        }
        "cashflow" => {
            let in_rows = sqlx::query(
                "SELECT py.payment_date, py.amount, py.method, py.reference_no,
                        o.id AS order_id, COALESCE(o.invoice_no, o.quotation_no) AS doc_no,
                        c.name AS party_name
                 FROM payments py
                 JOIN orders o ON o.id = py.order_id
                 JOIN customers c ON c.id = o.customer_id
                 WHERE py.payment_date >= ? AND py.payment_date <= ?
                 ORDER BY py.payment_date DESC",
            )
            .bind(df)
            .bind(dt)
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default();
            for r in in_rows {
                let amt: i64 = r.get("amount");
                cash_in += amt;
                let method: String = r.get("method");
                let ref_no: String = r.get("reference_no");
                let oid: String = r.get("order_id");
                all_cash.push(CashLedgerEntry {
                    tx_date: r.get("payment_date"),
                    direction: "IN".to_string(),
                    doc_no: r.get("doc_no"),
                    link_url: format!("/orders/{oid}"),
                    party_name: r.get("party_name"),
                    method_ref: if ref_no.is_empty() {
                        method
                    } else {
                        format!("{method} • {ref_no}")
                    },
                    amount: amt,
                });
            }

            let out_rows = sqlx::query(
                "SELECT pp.payment_date, pp.amount, pp.method, pp.reference_no,
                        p.id AS purchase_id, p.purchase_no, p.supplier_name
                 FROM purchase_payments pp
                 JOIN purchases p ON p.id = pp.purchase_id
                 WHERE pp.payment_date >= ? AND pp.payment_date <= ?
                 ORDER BY pp.payment_date DESC",
            )
            .bind(df)
            .bind(dt)
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default();
            for r in out_rows {
                let amt: i64 = r.get("amount");
                cash_out += amt;
                let method: String = r.get("method");
                let ref_no: String = r.get("reference_no");
                let pid: String = r.get("purchase_id");
                all_cash.push(CashLedgerEntry {
                    tx_date: r.get("payment_date"),
                    direction: "OUT".to_string(),
                    doc_no: r.get("purchase_no"),
                    link_url: format!("/purchases/{pid}"),
                    party_name: r.get("supplier_name"),
                    method_ref: if ref_no.is_empty() {
                        method
                    } else {
                        format!("{method} • {ref_no}")
                    },
                    amount: amt,
                });
            }

            let exp_rows = ExpenseRepo::list(&state.pool, None, None, Some(df), Some(dt), 5_000)
                .await
                .unwrap_or_default();
            for ex in exp_rows {
                cash_out += ex.amount;
                all_cash.push(CashLedgerEntry {
                    tx_date: ex.expense_date,
                    direction: "OUT".to_string(),
                    doc_no: ex.expense_no,
                    link_url: "/expenses".to_string(),
                    party_name: format!("Biaya: {}", ex.category),
                    method_ref: if ex.reference_no.is_empty() {
                        ex.payment_method
                    } else {
                        format!("{} • {}", ex.payment_method, ex.reference_no)
                    },
                    amount: ex.amount,
                });
            }
            all_cash.sort_by(|a, b| b.tx_date.cmp(&a.tx_date));
        }
        "buy_sell" => {
            generic_headers = vec![
                "Bulan".into(),
                "Jumlah PO Jual".into(),
                "Total Penjualan".into(),
                "Jumlah Beli".into(),
                "Total Pembelian".into(),
                "Biaya Operasional".into(),
                "Selisih Bersih".into(),
            ];
            let rows = sqlx::query(
                "SELECT ym,
                        SUM(sell_cnt) AS sell_cnt, SUM(sell_amt) AS sell_amt,
                        SUM(buy_cnt) AS buy_cnt, SUM(buy_amt) AS buy_amt,
                        SUM(exp_amt) AS exp_amt
                 FROM (
                    SELECT substr(order_date,1,7) AS ym, 1 AS sell_cnt, grand_total AS sell_amt, 0 AS buy_cnt, 0 AS buy_amt, 0 AS exp_amt
                    FROM orders WHERE status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') AND order_date >= ? AND order_date <= ?
                    UNION ALL
                    SELECT substr(purchase_date,1,7) AS ym, 0, 0, 1, grand_total, 0
                    FROM purchases WHERE status != 'CANCELLED' AND purchase_date >= ? AND purchase_date <= ?
                    UNION ALL
                    SELECT substr(expense_date,1,7) AS ym, 0, 0, 0, 0, amount
                    FROM expenses WHERE expense_date >= ? AND expense_date <= ?
                 )
                 GROUP BY ym ORDER BY ym DESC",
            )
            .bind(df).bind(dt).bind(df).bind(dt).bind(df).bind(dt)
            .fetch_all(&state.pool).await.unwrap_or_default();
            for r in rows {
                let s_amt: i64 = r.get("sell_amt");
                let b_amt: i64 = r.get("buy_amt");
                let e_amt: i64 = r.get("exp_amt");
                total_revenue += s_amt;
                total_purchases_amt += b_amt;
                total_expenses += e_amt;
                all_generic_rows.push(ReportTableRow {
                    cells: vec![
                        rcell(r.get::<String, _>("ym"), false, None),
                        rcell(format!("{}", r.get::<i64, _>("sell_cnt")), true, None),
                        rcell(format_idr(s_amt), true, None),
                        rcell(format!("{}", r.get::<i64, _>("buy_cnt")), true, None),
                        rcell(format_idr(b_amt), true, None),
                        rcell(format_idr(e_amt), true, None),
                        rcell(format_idr(s_amt - b_amt - e_amt), true, None),
                    ],
                });
            }
            generic_totals = vec![
                rcell("TOTAL", false, None),
                rcell("-", true, None),
                rcell(format_idr(total_revenue), true, None),
                rcell("-", true, None),
                rcell(format_idr(total_purchases_amt), true, None),
                rcell(format_idr(total_expenses), true, None),
                rcell(
                    format_idr(total_revenue - total_purchases_amt - total_expenses),
                    true,
                    None,
                ),
            ];
        }
        "tax" => {
            generic_headers = vec![
                "Tanggal".into(),
                "Jenis".into(),
                "No. Dokumen".into(),
                "Pihak".into(),
                "DPP (Subtotal)".into(),
                "PPN".into(),
                "Grand Total".into(),
            ];
            let s_rows = sqlx::query(
                "SELECT o.id, o.order_date, COALESCE(o.invoice_no, o.quotation_no) AS doc_no, c.name AS party, o.subtotal_amount, o.tax_amount, o.grand_total
                 FROM orders o JOIN customers c ON c.id = o.customer_id
                 WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') AND o.order_date >= ? AND o.order_date <= ?
                 ORDER BY o.order_date DESC",
            ).bind(df).bind(dt).fetch_all(&state.pool).await.unwrap_or_default();
            for r in s_rows {
                let t: i64 = r.get("tax_amount");
                tax_out += t;
                let oid: String = r.get("id");
                all_generic_rows.push(ReportTableRow {
                    cells: vec![
                        rcell(r.get::<String, _>("order_date"), false, None),
                        rcell("PPN Keluaran (Jual)", false, None),
                        rcell(
                            r.get::<String, _>("doc_no"),
                            false,
                            Some(format!("/orders/{oid}")),
                        ),
                        rcell(r.get::<String, _>("party"), false, None),
                        rcell(format_idr(r.get("subtotal_amount")), true, None),
                        rcell(format_idr(t), true, None),
                        rcell(format_idr(r.get("grand_total")), true, None),
                    ],
                });
            }
            let p_rows = sqlx::query(
                "SELECT id, purchase_date, purchase_no, supplier_name, subtotal_amount, tax_amount, grand_total
                 FROM purchases WHERE status != 'CANCELLED' AND purchase_date >= ? AND purchase_date <= ?
                 ORDER BY purchase_date DESC",
            ).bind(df).bind(dt).fetch_all(&state.pool).await.unwrap_or_default();
            for r in p_rows {
                let t: i64 = r.get("tax_amount");
                tax_in += t;
                let pid: String = r.get("id");
                all_generic_rows.push(ReportTableRow {
                    cells: vec![
                        rcell(r.get::<String, _>("purchase_date"), false, None),
                        rcell("PPN Masukan (Beli)", false, None),
                        rcell(
                            r.get::<String, _>("purchase_no"),
                            false,
                            Some(format!("/purchases/{pid}")),
                        ),
                        rcell(r.get::<String, _>("supplier_name"), false, None),
                        rcell(format_idr(r.get("subtotal_amount")), true, None),
                        rcell(format_idr(t), true, None),
                        rcell(format_idr(r.get("grand_total")), true, None),
                    ],
                });
            }
            generic_totals = vec![
                rcell("TOTAL PPN BERSIH (KELUARAN - MASUKAN)", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell("", true, None),
                rcell(format_idr(tax_out - tax_in), true, None),
                rcell("", true, None),
            ];
        }
        "contact_ledger" => {
            generic_headers = vec![
                "Tanggal".into(),
                "Tipe".into(),
                "No. Dokumen".into(),
                "Keterangan".into(),
                "Debit (Tagihan)".into(),
                "Kredit (Bayar)".into(),
                "Saldo Berjalan".into(),
            ];
            let mut entries: Vec<(String, String, String, String, String, i64, i64)> = Vec::new();
            if !supplier_id.is_empty() {
                let p_rows = sqlx::query(
                    "SELECT id, purchase_date, purchase_no, supplier_name, grand_total FROM purchases
                     WHERE status != 'CANCELLED' AND supplier_id = ? AND purchase_date >= ? AND purchase_date <= ?",
                ).bind(&supplier_id).bind(df).bind(dt).fetch_all(&state.pool).await.unwrap_or_default();
                for r in p_rows {
                    let pid: String = r.get("id");
                    entries.push((
                        r.get("purchase_date"),
                        "Pembelian".into(),
                        r.get("purchase_no"),
                        format!("/purchases/{pid}"),
                        r.get("supplier_name"),
                        r.get("grand_total"),
                        0,
                    ));
                }
                let pp_rows = sqlx::query(
                    "SELECT pp.payment_date, p.id AS pid, p.purchase_no, pp.method, pp.amount
                     FROM purchase_payments pp JOIN purchases p ON p.id = pp.purchase_id
                     WHERE p.supplier_id = ? AND pp.payment_date >= ? AND pp.payment_date <= ?",
                )
                .bind(&supplier_id)
                .bind(df)
                .bind(dt)
                .fetch_all(&state.pool)
                .await
                .unwrap_or_default();
                for r in pp_rows {
                    let pid: String = r.get("pid");
                    entries.push((
                        r.get("payment_date"),
                        "Bayar Supplier".into(),
                        r.get("purchase_no"),
                        format!("/purchases/{pid}"),
                        r.get("method"),
                        0,
                        r.get("amount"),
                    ));
                }
            } else {
                let o_sql = if customer_id.is_empty() {
                    "SELECT o.id, o.order_date, COALESCE(o.invoice_no, o.quotation_no) AS doc_no, c.name AS party, o.grand_total
                     FROM orders o JOIN customers c ON c.id = o.customer_id
                     WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') AND o.order_date >= ? AND o.order_date <= ?"
                } else {
                    "SELECT o.id, o.order_date, COALESCE(o.invoice_no, o.quotation_no) AS doc_no, c.name AS party, o.grand_total
                     FROM orders o JOIN customers c ON c.id = o.customer_id
                     WHERE o.customer_id = ? AND o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') AND o.order_date >= ? AND o.order_date <= ?"
                };
                let o_rows = if customer_id.is_empty() {
                    sqlx::query(o_sql)
                        .bind(df)
                        .bind(dt)
                        .fetch_all(&state.pool)
                        .await
                        .unwrap_or_default()
                } else {
                    sqlx::query(o_sql)
                        .bind(&customer_id)
                        .bind(df)
                        .bind(dt)
                        .fetch_all(&state.pool)
                        .await
                        .unwrap_or_default()
                };
                for r in o_rows {
                    let oid: String = r.get("id");
                    entries.push((
                        r.get("order_date"),
                        "Penjualan PO".into(),
                        r.get("doc_no"),
                        format!("/orders/{oid}"),
                        r.get("party"),
                        r.get("grand_total"),
                        0,
                    ));
                }
                let py_sql = if customer_id.is_empty() {
                    "SELECT py.payment_date, o.id AS oid, COALESCE(o.invoice_no, o.quotation_no) AS doc_no, c.name AS party, py.amount
                     FROM payments py JOIN orders o ON o.id = py.order_id JOIN customers c ON c.id = o.customer_id
                     WHERE py.payment_date >= ? AND py.payment_date <= ?"
                } else {
                    "SELECT py.payment_date, o.id AS oid, COALESCE(o.invoice_no, o.quotation_no) AS doc_no, c.name AS party, py.amount
                     FROM payments py JOIN orders o ON o.id = py.order_id JOIN customers c ON c.id = o.customer_id
                     WHERE o.customer_id = ? AND py.payment_date >= ? AND py.payment_date <= ?"
                };
                let py_rows = if customer_id.is_empty() {
                    sqlx::query(py_sql)
                        .bind(df)
                        .bind(dt)
                        .fetch_all(&state.pool)
                        .await
                        .unwrap_or_default()
                } else {
                    sqlx::query(py_sql)
                        .bind(&customer_id)
                        .bind(df)
                        .bind(dt)
                        .fetch_all(&state.pool)
                        .await
                        .unwrap_or_default()
                };
                for r in py_rows {
                    let oid: String = r.get("oid");
                    entries.push((
                        r.get("payment_date"),
                        "Pembayaran".into(),
                        r.get("doc_no"),
                        format!("/orders/{oid}"),
                        r.get("party"),
                        0,
                        r.get("amount"),
                    ));
                }
            }
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut bal = 0i64;
            let mut sum_d = 0i64;
            let mut sum_k = 0i64;
            for (tgl, tipe, doc, url, desc, deb, kre) in entries {
                bal += deb - kre;
                sum_d += deb;
                sum_k += kre;
                all_generic_rows.push(ReportTableRow {
                    cells: vec![
                        rcell(tgl, false, None),
                        rcell(tipe, false, None),
                        rcell(doc, false, Some(url)),
                        rcell(desc, false, None),
                        rcell(format_idr(deb), true, None),
                        rcell(format_idr(kre), true, None),
                        rcell(format_idr(bal), true, None),
                    ],
                });
            }
            generic_totals = vec![
                rcell("TOTAL MUTASI", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell(format_idr(sum_d), true, None),
                rcell(format_idr(sum_k), true, None),
                rcell(format_idr(bal), true, None),
            ];
        }
        "stock" => {
            let show_cost = user.can_view_cost_and_profit();
            generic_headers = if show_cost {
                vec![
                    "SKU".into(),
                    "Nama Barang".into(),
                    "Unit".into(),
                    "Stok Tersedia".into(),
                    "Stok Min.".into(),
                    "Harga Jual".into(),
                    "Harga Beli (HPP)".into(),
                    "Nilai Stok (HPP)".into(),
                    "Qty Terjual".into(),
                    "Total Omzet".into(),
                ]
            } else {
                vec![
                    "SKU".into(),
                    "Nama Barang".into(),
                    "Unit".into(),
                    "Stok Tersedia".into(),
                    "Stok Min.".into(),
                    "Harga Jual".into(),
                    "Qty Terjual".into(),
                    "Total Omzet".into(),
                ]
            };
            let rows = sqlx::query(
                "SELECT p.id, p.sku, p.name, p.unit_code, p.sell_price, p.buy_price,
                        CAST(p.stock_qty AS REAL) AS stock_qty,
                        CAST(p.min_stock_qty AS REAL) AS min_stock_qty,
                        p.track_stock,
                        CAST(COALESCE(SUM(CASE WHEN o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN oi.qty ELSE 0.0 END), 0.0) AS REAL) AS qty_sold,
                        COALESCE(SUM(CASE WHEN o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN oi.line_total ELSE 0 END), 0) AS rev
                 FROM products p
                 LEFT JOIN order_items oi ON oi.product_id = p.id
                 LEFT JOIN orders o ON o.id = oi.order_id
                 WHERE p.is_active = 1
                 GROUP BY p.id ORDER BY p.name ASC",
            ).fetch_all(&state.pool).await.unwrap_or_default();
            let mut total_stock_val: i64 = 0;
            for r in rows {
                let pid: String = r.get("id");
                let rev: i64 = r.get("rev");
                let buy_price: i64 = r.get("buy_price");
                let stock_qty: f64 = r.try_get::<f64, _>("stock_qty").unwrap_or(0.0);
                let min_stock: f64 = r.try_get::<f64, _>("min_stock_qty").unwrap_or(0.0);
                let track: bool = r.try_get::<i64, _>("track_stock").unwrap_or(1) != 0;
                let stock_val = if track && stock_qty > 0.0 && buy_price > 0 {
                    (stock_qty * buy_price as f64).round() as i64
                } else {
                    0
                };
                total_stock_val += stock_val;
                total_revenue += rev;
                let mut cells = vec![
                    rcell(
                        r.get::<String, _>("sku"),
                        false,
                        Some(format!("/stock?tab=ledger&product_id={pid}")),
                    ),
                    rcell(r.get::<String, _>("name"), false, None),
                    rcell(r.get::<String, _>("unit_code"), false, None),
                    rcell(
                        if track {
                            format!("{stock_qty:.2}")
                        } else {
                            "Jasa".to_string()
                        },
                        true,
                        None,
                    ),
                    rcell(
                        if track {
                            format!("{min_stock:.2}")
                        } else {
                            "-".to_string()
                        },
                        true,
                        None,
                    ),
                    rcell(format_idr(r.get("sell_price")), true, None),
                ];
                if show_cost {
                    cells.push(rcell(format_idr(buy_price), true, None));
                    cells.push(rcell(format_idr(stock_val), true, None));
                }
                let qty_sold: f64 = r.try_get::<f64, _>("qty_sold").unwrap_or(0.0);
                cells.push(rcell(format!("{qty_sold:.2}"), true, None));
                cells.push(rcell(format_idr(rev), true, None));
                all_generic_rows.push(ReportTableRow { cells });
            }
            generic_totals = if show_cost {
                vec![
                    rcell("TOTAL KATALOG & STOK", false, None),
                    rcell("", false, None),
                    rcell("", false, None),
                    rcell("", true, None),
                    rcell("", true, None),
                    rcell("", true, None),
                    rcell("", true, None),
                    rcell(format_idr(total_stock_val), true, None),
                    rcell("", true, None),
                    rcell(format_idr(total_revenue), true, None),
                ]
            } else {
                vec![
                    rcell("TOTAL KATALOG & STOK", false, None),
                    rcell("", false, None),
                    rcell("", false, None),
                    rcell("", true, None),
                    rcell("", true, None),
                    rcell("", true, None),
                    rcell("", true, None),
                    rcell(format_idr(total_revenue), true, None),
                ]
            };
        }
        "top_products" | "sell_items" | "item_report" => {
            let show_profit = user.can_view_cost_and_profit();
            generic_headers = if mode == "top_products" {
                if show_profit {
                    vec![
                        "Nama Barang".into(),
                        "Unit".into(),
                        "Qty Terjual".into(),
                        "Total Omzet".into(),
                        "Total Profit".into(),
                    ]
                } else {
                    vec![
                        "Nama Barang".into(),
                        "Unit".into(),
                        "Qty Terjual".into(),
                        "Total Omzet".into(),
                    ]
                }
            } else {
                vec![
                    "Tanggal".into(),
                    "No. Order".into(),
                    "Customer".into(),
                    "Nama Barang".into(),
                    "Qty".into(),
                    "Harga".into(),
                    "Total".into(),
                ]
            };
            if mode == "top_products" {
                let rows = sqlx::query(
                    "SELECT oi.product_name_snapshot, oi.unit_snapshot,
                            CAST(COALESCE(SUM(oi.qty), 0.0) AS REAL) AS qty_sum,
                            CAST(COALESCE(SUM(oi.line_total), 0) AS INTEGER) AS rev,
                            CAST(COALESCE(SUM(oi.line_total - ROUND(oi.qty * oi.unit_cost_snapshot)), 0) AS INTEGER) AS prof
                     FROM order_items oi JOIN orders o ON o.id = oi.order_id
                     WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') AND o.order_date >= ? AND o.order_date <= ?
                     GROUP BY oi.product_name_snapshot, oi.unit_snapshot
                     ORDER BY rev DESC",
                ).bind(df).bind(dt).fetch_all(&state.pool).await.unwrap_or_default();
                for r in rows {
                    let rev: i64 = r
                        .try_get::<i64, _>("rev")
                        .or_else(|_| r.try_get::<f64, _>("rev").map(|v| v.round() as i64))
                        .unwrap_or(0);
                    let prof: i64 = r
                        .try_get::<i64, _>("prof")
                        .or_else(|_| r.try_get::<f64, _>("prof").map(|v| v.round() as i64))
                        .unwrap_or(0);
                    total_revenue += rev;
                    total_profit += prof;
                    let mut cells = vec![
                        rcell(r.get::<String, _>("product_name_snapshot"), false, None),
                        rcell(r.get::<String, _>("unit_snapshot"), false, None),
                        rcell(
                            format!("{:.2}", r.try_get::<f64, _>("qty_sum").unwrap_or(0.0)),
                            true,
                            None,
                        ),
                        rcell(format_idr(rev), true, None),
                    ];
                    if show_profit {
                        cells.push(rcell(format_idr(prof), true, None));
                    }
                    all_generic_rows.push(ReportTableRow { cells });
                }
                generic_totals = if show_profit {
                    vec![
                        rcell("TOTAL", false, None),
                        rcell("", false, None),
                        rcell("", true, None),
                        rcell(format_idr(total_revenue), true, None),
                        rcell(format_idr(total_profit), true, None),
                    ]
                } else {
                    vec![
                        rcell("TOTAL", false, None),
                        rcell("", false, None),
                        rcell("", true, None),
                        rcell(format_idr(total_revenue), true, None),
                    ]
                };
            } else {
                let rows = sqlx::query(
                    "SELECT o.id, o.order_date, COALESCE(o.invoice_no, o.quotation_no) AS doc_no, c.name AS cname,
                            oi.product_name_snapshot, CAST(oi.qty AS REAL) AS qty, oi.unit_price_snapshot, oi.line_total
                     FROM order_items oi JOIN orders o ON o.id = oi.order_id JOIN customers c ON c.id = o.customer_id
                     WHERE o.status != 'CANCELLED' AND o.order_date >= ? AND o.order_date <= ?
                     ORDER BY o.order_date DESC, oi.line_no ASC",
                ).bind(df).bind(dt).fetch_all(&state.pool).await.unwrap_or_default();
                for r in rows {
                    let lt: i64 = r.try_get::<i64, _>("line_total").unwrap_or(0);
                    total_revenue += lt;
                    let oid: String = r.get("id");
                    all_generic_rows.push(ReportTableRow {
                        cells: vec![
                            rcell(r.get::<String, _>("order_date"), false, None),
                            rcell(
                                r.get::<String, _>("doc_no"),
                                false,
                                Some(format!("/orders/{oid}")),
                            ),
                            rcell(r.get::<String, _>("cname"), false, None),
                            rcell(r.get::<String, _>("product_name_snapshot"), false, None),
                            rcell(
                                format!("{:.2}", r.try_get::<f64, _>("qty").unwrap_or(0.0)),
                                true,
                                None,
                            ),
                            rcell(
                                format_idr(r.try_get::<i64, _>("unit_price_snapshot").unwrap_or(0)),
                                true,
                                None,
                            ),
                            rcell(format_idr(lt), true, None),
                        ],
                    });
                }
                generic_totals = vec![
                    rcell("TOTAL", false, None),
                    rcell("", false, None),
                    rcell("", false, None),
                    rcell("", false, None),
                    rcell("", true, None),
                    rcell("", true, None),
                    rcell(format_idr(total_revenue), true, None),
                ];
            }
        }
        "purchase_items" => {
            generic_headers = vec![
                "Tanggal".into(),
                "No. Pembelian".into(),
                "Supplier".into(),
                "Nama Barang".into(),
                "Qty".into(),
                "Harga Beli".into(),
                "Subtotal".into(),
            ];
            let rows = sqlx::query(
                "SELECT p.id, p.purchase_date, p.purchase_no, p.supplier_name, pi.product_name_snapshot, CAST(pi.qty AS REAL) AS qty, pi.unit_cost, pi.line_total
                 FROM purchase_items pi JOIN purchases p ON p.id = pi.purchase_id
                 WHERE p.status != 'CANCELLED' AND p.purchase_date >= ? AND p.purchase_date <= ?
                 ORDER BY p.purchase_date DESC",
            ).bind(df).bind(dt).fetch_all(&state.pool).await.unwrap_or_default();
            for r in rows {
                let lt: i64 = r.try_get::<i64, _>("line_total").unwrap_or(0);
                total_purchases_amt += lt;
                let pid: String = r.get("id");
                all_generic_rows.push(ReportTableRow {
                    cells: vec![
                        rcell(r.get::<String, _>("purchase_date"), false, None),
                        rcell(
                            r.get::<String, _>("purchase_no"),
                            false,
                            Some(format!("/purchases/{pid}")),
                        ),
                        rcell(r.get::<String, _>("supplier_name"), false, None),
                        rcell(r.get::<String, _>("product_name_snapshot"), false, None),
                        rcell(
                            format!("{:.2}", r.try_get::<f64, _>("qty").unwrap_or(0.0)),
                            true,
                            None,
                        ),
                        rcell(
                            format_idr(r.try_get::<i64, _>("unit_cost").unwrap_or(0)),
                            true,
                            None,
                        ),
                        rcell(format_idr(lt), true, None),
                    ],
                });
            }
            generic_totals = vec![
                rcell("TOTAL PEMBELIAN ITEM", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell("", true, None),
                rcell("", true, None),
                rcell(format_idr(total_purchases_amt), true, None),
            ];
        }
        "purchase_payments" => {
            generic_headers = vec![
                "Tanggal Bayar".into(),
                "No. Pembelian".into(),
                "Supplier".into(),
                "Metode".into(),
                "Referensi".into(),
                "Nominal".into(),
            ];
            let rows = sqlx::query(
                "SELECT pp.payment_date, p.id AS pid, p.purchase_no, p.supplier_id, p.supplier_name, pp.method, pp.reference_no, pp.amount
                 FROM purchase_payments pp JOIN purchases p ON p.id = pp.purchase_id
                 WHERE pp.payment_date >= ? AND pp.payment_date <= ? ORDER BY pp.payment_date DESC",
            ).bind(df).bind(dt).fetch_all(&state.pool).await.unwrap_or_default();
            for r in rows {
                let amt: i64 = r.get("amount");
                cash_out += amt;
                let pid: String = r.get("pid");
                let sid: Option<String> = r.get("supplier_id");
                all_generic_rows.push(ReportTableRow {
                    cells: vec![
                        rcell(r.get::<String, _>("payment_date"), false, None),
                        rcell(
                            r.get::<String, _>("purchase_no"),
                            false,
                            Some(format!("/purchases/{pid}")),
                        ),
                        rcell(
                            r.get::<String, _>("supplier_name"),
                            false,
                            sid.filter(|s| !s.is_empty())
                                .map(|s| format!("/suppliers/{s}")),
                        ),
                        rcell(r.get::<String, _>("method"), false, None),
                        rcell(r.get::<String, _>("reference_no"), false, None),
                        rcell(format_idr(amt), true, None),
                    ],
                });
            }
            generic_totals = vec![
                rcell("TOTAL PEMBAYARAN SUPPLIER", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell(format_idr(cash_out), true, None),
            ];
        }
        "sell_payments" => {
            generic_headers = vec![
                "Tanggal Bayar".into(),
                "No. Dokumen".into(),
                "Customer".into(),
                "Metode".into(),
                "Referensi".into(),
                "Nominal".into(),
            ];
            let rows = sqlx::query(
                "SELECT py.payment_date, o.id AS oid, o.customer_id, COALESCE(o.invoice_no, o.quotation_no) AS doc_no, c.name AS cname, py.method, py.reference_no, py.amount
                 FROM payments py JOIN orders o ON o.id = py.order_id JOIN customers c ON c.id = o.customer_id
                 WHERE py.payment_date >= ? AND py.payment_date <= ? ORDER BY py.payment_date DESC",
            ).bind(df).bind(dt).fetch_all(&state.pool).await.unwrap_or_default();
            for r in rows {
                let amt: i64 = r.get("amount");
                cash_in += amt;
                let oid: String = r.get("oid");
                let cid: String = r.get("customer_id");
                all_generic_rows.push(ReportTableRow {
                    cells: vec![
                        rcell(r.get::<String, _>("payment_date"), false, None),
                        rcell(
                            r.get::<String, _>("doc_no"),
                            false,
                            Some(format!("/orders/{oid}")),
                        ),
                        rcell(
                            r.get::<String, _>("cname"),
                            false,
                            Some(format!("/customers/{cid}")),
                        ),
                        rcell(r.get::<String, _>("method"), false, None),
                        rcell(r.get::<String, _>("reference_no"), false, None),
                        rcell(format_idr(amt), true, None),
                    ],
                });
            }
            generic_totals = vec![
                rcell("TOTAL PEMBAYARAN PELANGGAN", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell(format_idr(cash_in), true, None),
            ];
        }
        "expenses_report" => {
            generic_headers = vec![
                "Tanggal".into(),
                "No. Biaya".into(),
                "Kategori".into(),
                "Deskripsi".into(),
                "Metode".into(),
                "Nominal".into(),
            ];
            let exps = ExpenseRepo::list(&state.pool, None, None, Some(df), Some(dt), 5_000)
                .await
                .unwrap_or_default();
            for ex in exps {
                total_expenses += ex.amount;
                all_generic_rows.push(ReportTableRow {
                    cells: vec![
                        rcell(ex.expense_date, false, None),
                        rcell(ex.expense_no, false, Some("/expenses".into())),
                        rcell(ex.category, false, None),
                        rcell(ex.description, false, None),
                        rcell(ex.payment_method, false, None),
                        rcell(format_idr(ex.amount), true, None),
                    ],
                });
            }
            generic_totals = vec![
                rcell("TOTAL BIAYA OPERASIONAL", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell("", false, None),
                rcell(format_idr(total_expenses), true, None),
            ];
        }
        "sales_rep" => {
            let show_profit = user.can_view_cost_and_profit();
            generic_headers = if show_profit {
                vec![
                    "Sales / Pembuat".into(),
                    "Total Penawaran".into(),
                    "Jadi PO".into(),
                    "Total Omzet PO".into(),
                    "Total Profit".into(),
                ]
            } else {
                vec![
                    "Sales / Pembuat".into(),
                    "Total Penawaran".into(),
                    "Jadi PO".into(),
                    "Total Omzet PO".into(),
                ]
            };
            let rows = sqlx::query(
                "SELECT COALESCE(NULLIF(created_by,''), 'Admin') AS rep,
                        COUNT(*) AS tot_q,
                        SUM(CASE WHEN status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN 1 ELSE 0 END) AS po_cnt,
                        COALESCE(SUM(CASE WHEN status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN grand_total ELSE 0 END), 0) AS rev,
                        COALESCE(SUM(CASE WHEN status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') THEN total_profit ELSE 0 END), 0) AS prof
                 FROM orders WHERE status != 'CANCELLED' AND order_date >= ? AND order_date <= ?
                 GROUP BY rep ORDER BY rev DESC",
            ).bind(df).bind(dt).fetch_all(&state.pool).await.unwrap_or_default();
            for r in rows {
                let rev: i64 = r.get("rev");
                let prof: i64 = r.get("prof");
                total_revenue += rev;
                total_profit += prof;
                let mut cells = vec![
                    rcell(r.get::<String, _>("rep"), false, None),
                    rcell(format!("{}", r.get::<i64, _>("tot_q")), true, None),
                    rcell(
                        format!("{}", r.get::<Option<i64>, _>("po_cnt").unwrap_or(0)),
                        true,
                        None,
                    ),
                    rcell(format_idr(rev), true, None),
                ];
                if show_profit {
                    cells.push(rcell(format_idr(prof), true, None));
                }
                all_generic_rows.push(ReportTableRow { cells });
            }
            generic_totals = if show_profit {
                vec![
                    rcell("TOTAL", false, None),
                    rcell("", true, None),
                    rcell("", true, None),
                    rcell(format_idr(total_revenue), true, None),
                    rcell(format_idr(total_profit), true, None),
                ]
            } else {
                vec![
                    rcell("TOTAL", false, None),
                    rcell("", true, None),
                    rcell("", true, None),
                    rcell(format_idr(total_revenue), true, None),
                ]
            };
        }
        "balance_sheet" => {
            generic_headers = vec![
                "Keterangan".into(),
                "Kelompok".into(),
                "Nominal (Rp)".into(),
            ];
            let c_in: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM payments")
                .fetch_one(&state.pool)
                .await
                .unwrap_or(0);
            let p_out: i64 =
                sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM purchase_payments")
                    .fetch_one(&state.pool)
                    .await
                    .unwrap_or(0);
            let e_out: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM expenses")
                .fetch_one(&state.pool)
                .await
                .unwrap_or(0);
            let ar: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(remaining_amount),0) FROM orders WHERE status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') AND payment_status != 'PAID'").fetch_one(&state.pool).await.unwrap_or(0);
            let ap: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(grand_total - paid_amount),0) FROM purchases WHERE status != 'CANCELLED' AND payment_status != 'PAID'").fetch_one(&state.pool).await.unwrap_or(0);
            let kas = c_in - p_out - e_out;
            let aset = kas + ar;
            let ekuitas = aset - ap;
            all_generic_rows = vec![
                ReportTableRow {
                    cells: vec![
                        rcell("Sisa Uang di Kas & Bank", false, None),
                        rcell("Harta Lancar", false, None),
                        rcell(format_idr(kas), true, None),
                    ],
                },
                ReportTableRow {
                    cells: vec![
                        rcell("Tagihan Customer yang Belum Masuk", false, None),
                        rcell("Harta Lancar", false, None),
                        rcell(format_idr(ar), true, None),
                    ],
                },
                ReportTableRow {
                    cells: vec![
                        rcell("Total Harta Usaha", false, None),
                        rcell("TOTAL HARTA", false, None),
                        rcell(format_idr(aset), true, None),
                    ],
                },
                ReportTableRow {
                    cells: vec![
                        rcell("Hutang ke Supplier yang Belum Dibayar", false, None),
                        rcell("Hutang Usaha", false, None),
                        rcell(format_idr(ap), true, None),
                    ],
                },
                ReportTableRow {
                    cells: vec![
                        rcell("Nilai Bersih Usaha (Harta − Hutang)", false, None),
                        rcell("Modal / Laba Bersih", false, None),
                        rcell(format_idr(ekuitas), true, None),
                    ],
                },
            ];
            generic_totals = vec![
                rcell("TOTAL HUTANG + NILAI BERSIH", false, None),
                rcell("SEIMBANG", false, None),
                rcell(format_idr(ap + ekuitas), true, None),
            ];
        }
        "trial_balance" => {
            generic_headers = vec![
                "Pos Keuangan".into(),
                "Sisi Harta / Keluar (Rp)".into(),
                "Sisi Hutang / Masuk (Rp)".into(),
            ];
            let c_in: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM payments")
                .fetch_one(&state.pool)
                .await
                .unwrap_or(0);
            let p_out: i64 =
                sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM purchase_payments")
                    .fetch_one(&state.pool)
                    .await
                    .unwrap_or(0);
            let e_out: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM expenses")
                .fetch_one(&state.pool)
                .await
                .unwrap_or(0);
            let rev: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(grand_total),0) FROM orders WHERE status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')").fetch_one(&state.pool).await.unwrap_or(0);
            let pur: i64 = sqlx::query_scalar(
                "SELECT COALESCE(SUM(grand_total),0) FROM purchases WHERE status != 'CANCELLED'",
            )
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);
            let ar: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(remaining_amount),0) FROM orders WHERE status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID') AND payment_status != 'PAID'").fetch_one(&state.pool).await.unwrap_or(0);
            let ap: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(grand_total - paid_amount),0) FROM purchases WHERE status != 'CANCELLED' AND payment_status != 'PAID'").fetch_one(&state.pool).await.unwrap_or(0);
            let kas = (c_in - p_out - e_out).max(0);
            let tot_d = kas + ar + pur + e_out;
            let tot_k = ap + rev;
            all_generic_rows = vec![
                ReportTableRow {
                    cells: vec![
                        rcell("Uang di Kas & Bank", false, None),
                        rcell(format_idr(kas), true, None),
                        rcell(format_idr(0), true, None),
                    ],
                },
                ReportTableRow {
                    cells: vec![
                        rcell("Tagihan Customer (Belum Dibayar)", false, None),
                        rcell(format_idr(ar), true, None),
                        rcell(format_idr(0), true, None),
                    ],
                },
                ReportTableRow {
                    cells: vec![
                        rcell("Hutang ke Supplier (Belum Dibayar)", false, None),
                        rcell(format_idr(0), true, None),
                        rcell(format_idr(ap), true, None),
                    ],
                },
                ReportTableRow {
                    cells: vec![
                        rcell("Total Penjualan (Sudah PO)", false, None),
                        rcell(format_idr(0), true, None),
                        rcell(format_idr(rev), true, None),
                    ],
                },
                ReportTableRow {
                    cells: vec![
                        rcell("Total Belanja Barang (Supplier)", false, None),
                        rcell(format_idr(pur), true, None),
                        rcell(format_idr(0), true, None),
                    ],
                },
                ReportTableRow {
                    cells: vec![
                        rcell("Total Pengeluaran / Biaya", false, None),
                        rcell(format_idr(e_out), true, None),
                        rcell(format_idr(0), true, None),
                    ],
                },
            ];
            generic_totals = vec![
                rcell("TOTAL KESELURUHAN", false, None),
                rcell(format_idr(tot_d), true, None),
                rcell(format_idr(tot_k), true, None),
            ];
        }
        "activity_log" => {
            generic_headers = vec![
                "Waktu".into(),
                "Nama User".into(),
                "Bagian".into(),
                "Aktivitas".into(),
                "Keterangan".into(),
            ];
            let logs = AuditRepo::list_recent(&state.pool, 200)
                .await
                .unwrap_or_default();
            for l in logs {
                all_generic_rows.push(ReportTableRow {
                    cells: vec![
                        rcell(l.created_at, false, None),
                        rcell(l.actor_name, false, None),
                        rcell(l.entity_type, false, None),
                        rcell(l.action, false, None),
                        rcell(l.detail_json, false, None),
                    ],
                });
            }
        }
        _ => {
            let filter = OrderFilter {
                customer_id: if customer_id.is_empty() {
                    None
                } else {
                    Some(customer_id.clone())
                },
                date_from: period.date_from.clone(),
                date_to: period.date_to.clone(),
                po_only: mode == "po" || mode == "unpaid" || mode == "profit_loss",
                payment_status: if mode == "unpaid" {
                    Some("UNPAID".to_string())
                } else {
                    None
                },
                ..Default::default()
            };

            all_orders = OrderRepo::list_orders(&state.pool, &filter)
                .await
                .unwrap_or_default();
            if mode == "unpaid" {
                let filter_p = OrderFilter {
                    payment_status: Some("PARTIAL".to_string()),
                    ..filter
                };
                let mut partial = OrderRepo::list_orders(&state.pool, &filter_p)
                    .await
                    .unwrap_or_default();
                all_orders.append(&mut partial);
                all_orders.sort_by(|a, b| b.order_date.cmp(&a.order_date));
            }
            total_revenue = all_orders.iter().map(|o| o.grand_total).sum();
            total_cogs = all_orders.iter().map(|o| o.total_cogs).sum();
            total_profit = all_orders.iter().map(|o| o.total_profit).sum();
            total_unpaid = all_orders.iter().map(|o| o.remaining_amount).sum();

            if mode == "profit_loss" {
                let exps = ExpenseRepo::list(&state.pool, None, None, Some(df), Some(dt), 5_000)
                    .await
                    .unwrap_or_default();
                total_expenses = exps.into_iter().map(|e| e.amount).sum();
            }
        }
    }

    let net_profit = total_profit - total_expenses;
    let margin_pct = if total_revenue > 0 {
        (total_profit as f64 / total_revenue as f64) * 100.0
    } else {
        0.0
    };

    let total_tx = if !generic_headers.is_empty() {
        all_generic_rows.len()
    } else if mode == "payables" || mode == "purchases" {
        all_purchases.len()
    } else if mode == "cashflow" {
        all_cash.len()
    } else {
        all_orders.len()
    };

    let (pager, limit_opt, offset) =
        PageInfo::compute(q.per_page.as_deref(), q.page, total_tx as i64);

    let paginate = |len: usize| -> (usize, usize) {
        let start = offset.max(0) as usize;
        let take = limit_opt.map(|l| l.max(0) as usize).unwrap_or(len);
        (start, take)
    };

    let (start_o, take_o) = paginate(all_orders.len());
    let orders = all_orders.into_iter().skip(start_o).take(take_o).collect();

    let (start_p, take_p) = paginate(all_purchases.len());
    let purchases = all_purchases
        .into_iter()
        .skip(start_p)
        .take(take_p)
        .collect();

    let (start_c, take_c) = paginate(all_cash.len());
    let cash_entries = all_cash.into_iter().skip(start_c).take(take_c).collect();

    let (start_g, take_g) = paginate(all_generic_rows.len());
    let generic_rows = all_generic_rows
        .into_iter()
        .skip(start_g)
        .take(take_g)
        .collect();

    HtmlTemplate(ReportsTemplate {
        active_nav: "reports",
        can_view_profit: user.can_view_cost_and_profit(),
        user,
        company,
        customers,
        suppliers,
        orders,
        purchases,
        cash_entries,
        generic_headers,
        generic_rows,
        generic_totals,
        preset: period.preset,
        date_from: period.date_from.unwrap_or_default(),
        date_to: period.date_to.unwrap_or_default(),
        customer_id,
        supplier_id,
        mode,
        total_tx,
        total_revenue,
        total_cogs,
        total_profit,
        total_expenses,
        net_profit,
        margin_pct,
        total_unpaid,
        total_purchases_amt,
        total_payables_unpaid,
        tax_out,
        tax_in,
        cash_in,
        cash_out,
        cash_net: cash_in - cash_out,
        pager,
    })
    .into_response()
}

pub async fn reports_export_xlsx(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<ReportQuery>,
) -> Response {
    if !user.can_export_reports() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin export laporan Excel",
        )
            .into_response();
    }
    let mode = q.mode.unwrap_or_else(|| "po".to_string());
    let filter = OrderFilter {
        customer_id: q.customer_id.filter(|s| !s.is_empty()),
        date_from: q.date_from.filter(|s| !s.is_empty()),
        date_to: q.date_to.filter(|s| !s.is_empty()),
        po_only: mode == "po" || mode == "unpaid",
        ..Default::default()
    };
    let orders = OrderRepo::list_orders(&state.pool, &filter)
        .await
        .unwrap_or_default();

    match export_orders_xlsx_filtered(
        "Laporan Penjualan",
        &orders,
        user.can_view_cost_and_profit(),
    ) {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                ),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"Laporan_Penjualan_KKM.xlsx\"",
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => {
            tracing::error!(error = %e, "Gagal mengekspor XLSX");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Gagal mengekspor laporan",
            )
                .into_response()
        }
    }
}

// ==================== SMART BISNIS AI ====================

#[derive(Deserialize, Default)]
pub struct SmartAiQuery {
    pub tab: Option<String>,
    pub preset: Option<String>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub flash: Option<String>,
}

pub async fn smart_ai_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<SmartAiQuery>,
) -> Response {
    if !user.can_view_smart_ai() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka Smart Bisnis AI",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let period = resolve_period(
        q.preset.as_deref(),
        q.date_from.as_deref(),
        q.date_to.as_deref(),
        None,
        None,
        "all_time",
    );
    let can_view_profit = user.can_view_cost_and_profit();
    let ai = match SmartAiRepo::get_overview(
        &state.pool,
        period.date_from.as_deref(),
        period.date_to.as_deref(),
        can_view_profit,
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(error = %e, "Smart Bisnis AI query error");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Gagal memuat analisa Smart Bisnis AI",
            )
                .into_response();
        }
    };
    let faqs = SmartAiRepo::list_faqs(&state.pool, user.can_manage_settings())
        .await
        .unwrap_or_default();
    let active_tab = match q.tab.as_deref() {
        Some("crm") => "crm",
        Some("products") => "products",
        Some("finance") => "finance",
        Some("strategy") => "strategy",
        Some("faq") => "faq",
        _ => "overview",
    }
    .to_string();

    HtmlTemplate(SmartAiTemplate {
        active_nav: "smart_ai",
        active_tab,
        user,
        company,
        ai,
        faqs,
        can_view_profit,
        preset: period.preset,
        date_from: period.date_from.unwrap_or_default(),
        date_to: period.date_to.unwrap_or_default(),
        period_label: period.label,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct SmartAiAskReq {
    pub question: String,
}

pub async fn api_smart_ai_ask(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Json(req): Json<SmartAiAskReq>,
) -> Response {
    if !user.can_view_smart_ai() {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "error": "Role Anda tidak memiliki izin membuka Smart Bisnis AI" })),
        )
            .into_response();
    }
    match SmartAiRepo::ask_faq(&state.pool, &req.question, user.can_view_cost_and_profit()).await {
        Ok(res) => Json(res).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "Smart Bisnis AI FAQ ask error");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "Gagal memproses pertanyaan AI" })),
            )
                .into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct AiFaqForm {
    #[serde(default)]
    pub category: String,
    pub question: String,
    #[serde(default)]
    pub keywords: String,
    pub answer: String,
    #[serde(default)]
    pub live_metric: String,
}

pub async fn smart_ai_create_faq(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<AiFaqForm>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    match SmartAiRepo::create_faq(
        &state.pool,
        &f.category,
        &f.question,
        &f.keywords,
        &f.answer,
        &f.live_metric,
    )
    .await
    {
        Ok(faq) => {
            let _ = AuditRepo::log(
                &state.pool,
                "AI_FAQ",
                &faq.id,
                "CREATE_AI_FAQ",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "category": faq.category, "question": faq.question }),
            )
            .await;
            Redirect::to("/smart-ai?tab=faq&flash=FAQ+SQL+berhasil+ditambahkan").into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/smart-ai?tab=faq&flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn smart_ai_update_faq(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(f): Form<AiFaqForm>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    match SmartAiRepo::update_faq(
        &state.pool,
        &id,
        &f.category,
        &f.question,
        &f.keywords,
        &f.answer,
        &f.live_metric,
    )
    .await
    {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "AI_FAQ",
                &id,
                "UPDATE_AI_FAQ",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "category": f.category, "question": f.question }),
            )
            .await;
            Redirect::to("/smart-ai?tab=faq&flash=FAQ+SQL+berhasil+diperbarui").into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/smart-ai?tab=faq&flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn smart_ai_toggle_faq(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    match SmartAiRepo::toggle_faq(&state.pool, &id).await {
        Ok(active) => {
            let _ = AuditRepo::log(
                &state.pool,
                "AI_FAQ",
                &id,
                if active {
                    "ACTIVATE_AI_FAQ"
                } else {
                    "DEACTIVATE_AI_FAQ"
                },
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "is_active": active }),
            )
            .await;
            let msg = if active {
                "FAQ+SQL+diaktifkan"
            } else {
                "FAQ+SQL+dinonaktifkan"
            };
            Redirect::to(&format!("/smart-ai?tab=faq&flash={msg}")).into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/smart-ai?tab=faq&flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn smart_ai_delete_faq(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    match SmartAiRepo::delete_faq(&state.pool, &id).await {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "AI_FAQ",
                &id,
                "DELETE_AI_FAQ",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "deleted_faq_id": id }),
            )
            .await;
            Redirect::to("/smart-ai?tab=faq&flash=FAQ+SQL+berhasil+dihapus").into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/smart-ai?tab=faq&flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

// ==================== DOCUMENTATION & TUTORIAL ====================

pub async fn docs_page(AuthUser(user): AuthUser, State(state): State<AppState>) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let roles = RoleRepo::list_roles(&state.pool).await.unwrap_or_default();
    HtmlTemplate(DocsTemplate {
        active_nav: "docs",
        user,
        company,
        roles,
    })
    .into_response()
}

// ==================== SETTINGS, RBAC & GOOGLE SHEETS SYNC ====================

#[derive(Deserialize, Default)]
pub struct SettingsQuery {
    pub tab: Option<String>,
    pub flash: Option<String>,
}

pub async fn settings_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<SettingsQuery>,
) -> Response {
    if !user.can_access_settings_panel() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengakses Pengaturan",
        )
            .into_response();
    }
    let active_tab = match q.tab.as_deref() {
        Some("business") | Some("sales") | Some("print") | Some("appearance") | Some("banks")
        | Some("units") | Some("roles") | Some("users") | Some("backup") => {
            q.tab.unwrap_or_else(|| "business".to_string())
        }
        Some("theme") => "appearance".to_string(),
        Some("numbering") => "sales".to_string(),
        _ => {
            if user.can_manage_settings() {
                "business".to_string()
            } else {
                "users".to_string()
            }
        }
    };
    let active_nav = if active_tab == "users" || active_tab == "roles" {
        "users"
    } else {
        "settings"
    };

    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let banks = SettingsRepo::list_all_bank_accounts(&state.pool)
        .await
        .unwrap_or_default();
    let units = SettingsRepo::list_units(&state.pool)
        .await
        .unwrap_or_default();
    let roles = RoleRepo::list_roles(&state.pool).await.unwrap_or_default();
    let users = AuthRepo::list_users(&state.pool).await.unwrap_or_default();
    let sync_logs = SyncLogRepo::list_recent(&state.pool, 15)
        .await
        .unwrap_or_default();
    let audit_logs = AuditRepo::list_recent(&state.pool, 25)
        .await
        .unwrap_or_default();

    let service_account_email =
        selvy_infra::extract_service_account_email(&company.gdrive_service_account_json)
            .unwrap_or_default();

    HtmlTemplate(SettingsTemplate {
        active_nav,
        active_tab,
        default_tax_pct: bps_to_input_str(company.default_tax_rate_bps),
        default_dp_pct: bps_to_input_str(company.default_dp_percent_bps),
        service_account_email,
        user,
        company,
        banks,
        units,
        roles,
        all_permissions: ALL_PERMISSIONS,
        users,
        sync_logs,
        audit_logs,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize, Default)]
pub struct CompanySettingsForm {
    pub section: Option<String>,
    pub company_name: Option<String>,
    pub business_desc: Option<String>,
    pub address: Option<String>,
    pub city: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub tax_id: Option<String>,
    pub website: Option<String>,
    pub signatory_name: Option<String>,
    pub signatory_title: Option<String>,
    pub quotation_prefix: Option<String>,
    pub invoice_prefix: Option<String>,
    pub do_prefix: Option<String>,
    pub purchase_prefix: Option<String>,
    pub expense_prefix: Option<String>,
    pub doc_seq_digits: Option<i32>,
    pub default_tax_percent: Option<String>,
    pub default_dp_percent: Option<String>,
    pub currency_symbol: Option<String>,
    pub payment_terms_days: Option<i32>,
    pub default_price_policy: Option<String>,
    pub quotation_validity_days: Option<i32>,
    pub quotation_notes: Option<String>,
    pub invoice_notes: Option<String>,
    pub delivery_notes_default: Option<String>,
    pub print_show_letterhead: Option<String>,
    pub print_show_bank_on_invoice: Option<String>,
    pub print_show_signatory: Option<String>,
    pub print_paper_size: Option<String>,
    pub ui_density: Option<String>,
    pub default_unit_code: Option<String>,
    pub enable_quick_guide: Option<String>,
    pub gsheets_backup_spreadsheet_id: Option<String>,
    pub gsheets_sync_enabled: Option<String>,
    pub gsheets_sync_interval_secs: Option<i64>,
    pub gdrive_backup_folder_id: Option<String>,
    pub gdrive_apps_script_url: Option<String>,
    pub gdrive_apps_script_secret: Option<String>,
    pub gdrive_service_account_json: Option<String>,
    pub clear_service_account: Option<String>,
    pub gdrive_db_backup_enabled: Option<String>,
    pub gdrive_db_backup_retention: Option<i32>,
    pub theme_palette: Option<String>,
    pub theme_custom_primary: Option<String>,
    pub logo_data_url: Option<String>,
    pub clear_logo: Option<String>,
    pub signature_data_url: Option<String>,
    pub clear_signature: Option<String>,
    pub stamp_show: Option<String>,
    pub stamp_subtext: Option<String>,
    pub quotation_intro: Option<String>,
    pub quotation_closing: Option<String>,
    pub invoice_intro: Option<String>,
    pub invoice_closing: Option<String>,
    pub delivery_intro: Option<String>,
    pub delivery_footer_nb: Option<String>,
    pub bank_transfer_label: Option<String>,
    pub signatory_greeting: Option<String>,
}

pub async fn settings_update(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<CompanySettingsForm>,
) -> Response {
    if !user.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengubah pengaturan sistem",
        )
            .into_response();
    }
    let mut current = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let section = f.section.as_deref().unwrap_or("all");

    if let Some(v) = f.company_name {
        current.company_name = v;
    }
    if let Some(v) = f.business_desc {
        current.business_desc = v;
    }
    if let Some(v) = f.address {
        current.address = v;
    }
    if let Some(v) = f.city {
        current.city = v;
    }
    if let Some(v) = f.phone {
        current.phone = v;
    }
    if let Some(v) = f.email {
        current.email = v;
    }
    if let Some(v) = f.tax_id {
        current.tax_id = v;
    }
    if let Some(v) = f.website {
        current.website = v;
    }
    if let Some(v) = f.signatory_name {
        current.signatory_name = v;
    }
    if let Some(v) = f.signatory_title {
        current.signatory_title = v;
    }
    if let Some(v) = f.quotation_prefix {
        current.quotation_prefix = v;
    }
    if let Some(v) = f.invoice_prefix {
        current.invoice_prefix = v;
    }
    if let Some(v) = f.do_prefix {
        current.do_prefix = v;
    }
    if let Some(v) = f.purchase_prefix {
        current.purchase_prefix = v;
    }
    if let Some(v) = f.expense_prefix {
        current.expense_prefix = v;
    }
    if let Some(v) = f.doc_seq_digits {
        current.doc_seq_digits = v.clamp(3, 8);
    }
    if let Some(v) = f.default_tax_percent {
        current.default_tax_rate_bps = parse_percent_to_bps(&v);
    }
    if let Some(v) = f.default_dp_percent {
        current.default_dp_percent_bps = parse_percent_to_bps(&v);
    }
    if let Some(v) = f.currency_symbol {
        current.currency_symbol = v;
    }
    if let Some(v) = f.payment_terms_days {
        current.payment_terms_days = v;
    }
    if let Some(v) = f.default_price_policy {
        current.default_price_policy = v;
    }
    if let Some(v) = f.quotation_validity_days {
        current.quotation_validity_days = v;
    }
    if let Some(v) = f.quotation_notes {
        current.quotation_notes = v;
    }
    if let Some(v) = f.invoice_notes {
        current.invoice_notes = v;
    }
    if let Some(v) = f.delivery_notes_default {
        current.delivery_notes_default = v;
    }
    if let Some(v) = f.print_paper_size {
        current.print_paper_size = v;
    }
    if let Some(v) = f.ui_density {
        current.ui_density = v;
    }
    if let Some(v) = f.default_unit_code {
        current.default_unit_code = v;
    }
    if let Some(v) = f.gsheets_backup_spreadsheet_id {
        current.gsheets_backup_spreadsheet_id = selvy_infra::importer::extract_spreadsheet_id(&v);
    }
    if let Some(v) = f.gsheets_sync_interval_secs {
        current.gsheets_sync_interval_secs = v.max(60);
    }
    if let Some(v) = f.gdrive_backup_folder_id {
        current.gdrive_backup_folder_id = selvy_infra::extract_drive_folder_id(&v);
    }
    if let Some(v) = f.gdrive_apps_script_url {
        current.gdrive_apps_script_url = v.trim().to_string();
    }
    if let Some(v) = f.gdrive_apps_script_secret {
        current.gdrive_apps_script_secret = v.trim().to_string();
    }
    if f.clear_service_account.as_deref() == Some("1") {
        current.gdrive_service_account_json.clear();
    } else if let Some(v) = f.gdrive_service_account_json
        && !v.trim().is_empty()
    {
        current.gdrive_service_account_json = v.trim().to_string();
    }
    if let Some(v) = f.gdrive_db_backup_retention {
        current.gdrive_db_backup_retention = v.clamp(1, 90);
    }
    if let Some(pal) = f.theme_palette {
        current.theme_palette = pal;
    }
    if let Some(hex) = f.theme_custom_primary {
        current.theme_custom_primary = hex;
    }
    if f.clear_logo.as_deref() == Some("1") {
        current.logo_data_url.clear();
    } else if let Some(logo) = f.logo_data_url
        && !logo.trim().is_empty()
    {
        current.logo_data_url = logo;
    }
    if f.clear_signature.as_deref() == Some("1") {
        current.signature_data_url.clear();
    } else if let Some(sig) = f.signature_data_url
        && !sig.trim().is_empty()
    {
        current.signature_data_url = sig;
    }
    if let Some(v) = f.stamp_subtext {
        current.stamp_subtext = v;
    }
    if let Some(v) = f.quotation_intro {
        current.quotation_intro = v;
    }
    if let Some(v) = f.quotation_closing {
        current.quotation_closing = v;
    }
    if let Some(v) = f.invoice_intro {
        current.invoice_intro = v;
    }
    if let Some(v) = f.invoice_closing {
        current.invoice_closing = v;
    }
    if let Some(v) = f.delivery_intro {
        current.delivery_intro = v;
    }
    if let Some(v) = f.delivery_footer_nb {
        current.delivery_footer_nb = v;
    }
    if let Some(v) = f.bank_transfer_label {
        current.bank_transfer_label = v;
    }
    if let Some(v) = f.signatory_greeting {
        current.signatory_greeting = v;
    }

    // Checkboxes only update when their section is submitted
    if section == "print" || section == "all" {
        current.print_show_letterhead = f.print_show_letterhead.is_some();
        current.print_show_bank_on_invoice = f.print_show_bank_on_invoice.is_some();
        current.print_show_signatory = f.print_show_signatory.is_some();
        current.stamp_show = f.stamp_show.is_some();
    }
    if section == "appearance" || section == "all" {
        current.enable_quick_guide = f.enable_quick_guide.is_some();
    }
    if section == "backup" || section == "all" {
        current.gsheets_sync_enabled = f.gsheets_sync_enabled.is_some();
        current.gdrive_db_backup_enabled = f.gdrive_db_backup_enabled.is_some();
    }

    let _ = SettingsRepo::update_company(&state.pool, &current).await;
    let _ = AuditRepo::log(
        &state.pool,
        "SETTINGS",
        "1",
        "UPDATE_COMPANY_SETTINGS",
        Some(&user.id),
        &user.full_name,
        serde_json::json!({
            "section": section,
            "default_tax_rate_bps": current.default_tax_rate_bps,
            "default_dp_percent_bps": current.default_dp_percent_bps,
            "theme_palette": current.theme_palette,
            "ui_density": current.ui_density,
            "print_paper_size": current.print_paper_size,
        }),
    )
    .await;

    let tab = match section {
        "business" | "sales" | "print" | "appearance" | "backup" => section,
        _ => "business",
    };
    Redirect::to(&format!(
        "/settings?tab={tab}&flash=Pengaturan+berhasil+disimpan"
    ))
    .into_response()
}

#[derive(Deserialize)]
pub struct ThemeForm {
    pub theme_palette: String,
    pub theme_custom_primary: Option<String>,
    pub redirect_to: Option<String>,
}

pub async fn settings_update_theme(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<ThemeForm>,
) -> Response {
    if !user.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengubah tema global",
        )
            .into_response();
    }
    let _ = SettingsRepo::update_theme_palette(
        &state.pool,
        &f.theme_palette,
        f.theme_custom_primary.as_deref().unwrap_or(""),
    )
    .await;
    let target = f
        .redirect_to
        .filter(|s| s.starts_with('/'))
        .unwrap_or_else(|| {
            "/settings?tab=appearance&flash=Tema+warna+global+berhasil+diubah".to_string()
        });
    Redirect::to(&target).into_response()
}

#[derive(Deserialize)]
pub struct BankForm {
    pub bank_name: String,
    pub account_number: String,
    pub account_holder: String,
    #[serde(default)]
    pub sort_order: String,
}

fn parse_optional_sort_order(raw: &str) -> Option<i32> {
    raw.trim().parse::<i32>().ok()
}

pub async fn settings_add_bank(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<BankForm>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let sort_order = parse_optional_sort_order(&f.sort_order);
    match SettingsRepo::create_bank_account(
        &state.pool,
        &f.bank_name,
        &f.account_number,
        &f.account_holder,
        sort_order,
    )
    .await
    {
        Ok(bank) => {
            let _ = AuditRepo::log(
                &state.pool,
                "BANK_ACCOUNT",
                &bank.id,
                "CREATE_BANK_ACCOUNT",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({
                    "bank_name": bank.bank_name,
                    "account_number": bank.account_number,
                    "account_holder": bank.account_holder,
                    "sort_order": bank.sort_order,
                }),
            )
            .await;
            Redirect::to("/settings?tab=banks&flash=Rekening+bank+berhasil+ditambahkan")
                .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/settings?tab=banks&flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn settings_update_bank(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(f): Form<BankForm>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let sort_order = parse_optional_sort_order(&f.sort_order);
    match SettingsRepo::update_bank_account(
        &state.pool,
        &id,
        &f.bank_name,
        &f.account_number,
        &f.account_holder,
        sort_order,
    )
    .await
    {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "BANK_ACCOUNT",
                &id,
                "UPDATE_BANK_ACCOUNT",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({
                    "bank_name": f.bank_name.trim(),
                    "account_number": f.account_number.trim(),
                    "account_holder": f.account_holder.trim(),
                    "sort_order": sort_order,
                }),
            )
            .await;
            Redirect::to("/settings?tab=banks&flash=Rekening+bank+berhasil+diperbarui")
                .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/settings?tab=banks&flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn settings_toggle_bank(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    match SettingsRepo::toggle_bank_account(&state.pool, &id).await {
        Ok(is_active) => {
            let _ = AuditRepo::log(
                &state.pool,
                "BANK_ACCOUNT",
                &id,
                if is_active {
                    "ACTIVATE_BANK_ACCOUNT"
                } else {
                    "DEACTIVATE_BANK_ACCOUNT"
                },
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "is_active": is_active }),
            )
            .await;
            let msg = if is_active {
                "Rekening+bank+diaktifkan"
            } else {
                "Rekening+bank+dinonaktifkan"
            };
            Redirect::to(&format!("/settings?tab=banks&flash={msg}")).into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/settings?tab=banks&flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn settings_delete_bank(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    match SettingsRepo::delete_bank_account(&state.pool, &id).await {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "BANK_ACCOUNT",
                &id,
                "DELETE_BANK_ACCOUNT",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "deleted_bank_id": id }),
            )
            .await;
            Redirect::to("/settings?tab=banks&flash=Rekening+bank+berhasil+dihapus").into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/settings?tab=banks&flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct UnitForm {
    pub code: String,
    pub name: Option<String>,
}

pub async fn settings_add_unit(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<UnitForm>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let _ = SettingsRepo::create_unit(&state.pool, &f.code, f.name.as_deref().unwrap_or("")).await;
    Redirect::to("/settings?tab=units&flash=Satuan+barang+berhasil+disimpan").into_response()
}

pub async fn settings_save_role(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    if !user.can_manage_users() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengelola Role & Hak Akses",
        )
            .into_response();
    }
    let mut code = String::new();
    let mut name = String::new();
    let mut description = String::new();
    let mut permissions = Vec::new();
    for (k, v) in pairs {
        match k.as_str() {
            "code" => code = v,
            "name" => name = v,
            "description" => description = v,
            "permissions" => permissions.push(v),
            _ => {}
        }
    }
    match RoleRepo::upsert_role(&state.pool, &code, &name, &description, &permissions).await {
        Ok(saved) => {
            let _ = AuditRepo::log(
                &state.pool,
                "ROLE",
                &saved.code,
                "UPSERT_ROLE",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "name": saved.name, "permissions": saved.permissions }),
            )
            .await;
            Redirect::to("/settings?tab=roles&flash=Role+%26+hak+akses+berhasil+disimpan")
                .into_response()
        }
        Err(e) => Redirect::to(&format!("/settings?tab=roles&flash=Error:+{e}")).into_response(),
    }
}

pub async fn settings_delete_role(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> Response {
    if !user.can_manage_users() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    match RoleRepo::delete_role(&state.pool, &code).await {
        Ok(()) => Redirect::to("/settings?tab=roles&flash=Role+kustom+dihapus").into_response(),
        Err(e) => Redirect::to(&format!("/settings?tab=roles&flash=Error:+{e}")).into_response(),
    }
}

#[derive(Deserialize)]
pub struct CreateUserForm {
    pub username: String,
    pub full_name: String,
    pub email: Option<String>,
    pub password: String,
    pub role: String,
}

pub async fn settings_create_user(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<CreateUserForm>,
) -> Response {
    if !user.can_manage_users() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    match AuthRepo::create_user_with_role_code(
        &state.pool,
        &f.username,
        &f.full_name,
        f.email.as_deref().unwrap_or(""),
        &f.password,
        &f.role,
    )
    .await
    {
        Ok(created) => {
            let _ = AuditRepo::log(
                &state.pool,
                "USER",
                &created.id,
                "CREATE_USER",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "username": created.username, "role": created.role_code }),
            )
            .await;
            Redirect::to("/settings?tab=users&flash=User+baru+berhasil+dibuat").into_response()
        }
        Err(e) => Redirect::to(&format!("/settings?tab=users&flash=Error:+{e}")).into_response(),
    }
}

#[derive(Deserialize)]
pub struct UpdateUserRoleForm {
    pub role: String,
}

pub async fn settings_update_user_role(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(f): Form<UpdateUserRoleForm>,
) -> Response {
    if !user.can_manage_users() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    if id == user.id && f.role.trim().to_uppercase() != "OWNER" {
        return Redirect::to(
            "/settings?tab=users&flash=Error:+Tidak+dapat+menurunkan+role+akun+sendiri",
        )
        .into_response();
    }
    match AuthRepo::update_user_role(&state.pool, &id, &f.role).await {
        Ok(()) => {
            Redirect::to("/settings?tab=users&flash=Role+user+berhasil+diperbarui").into_response()
        }
        Err(e) => Redirect::to(&format!("/settings?tab=users&flash=Error:+{e}")).into_response(),
    }
}

#[derive(Deserialize)]
pub struct ToggleUserForm {
    pub active: String,
}

pub async fn settings_toggle_user(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(f): Form<ToggleUserForm>,
) -> Response {
    if !user.can_manage_users() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    if id == user.id {
        return Redirect::to(
            "/settings?tab=users&flash=Error:+Tidak+dapat+menonaktifkan+akun+sendiri",
        )
        .into_response();
    }
    let active = f.active == "1" || f.active.eq_ignore_ascii_case("true");
    let _ = AuthRepo::toggle_user_active(&state.pool, &id, active).await;
    Redirect::to("/settings?tab=users&flash=Status+user+diperbarui").into_response()
}

#[derive(Deserialize)]
pub struct EditUserForm {
    pub username: String,
    pub full_name: String,
    pub email: Option<String>,
    pub role: String,
    pub new_password: Option<String>,
}

pub async fn settings_update_user(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(f): Form<EditUserForm>,
) -> Response {
    if !user.can_manage_users() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    if id == user.id && f.role.trim().to_uppercase() != "OWNER" {
        return Redirect::to(
            "/settings?tab=users&flash=Error:+Tidak+dapat+menurunkan+role+akun+sendiri",
        )
        .into_response();
    }
    let has_pw_reset = f
        .new_password
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    match AuthRepo::update_user_profile(
        &state.pool,
        &id,
        &f.username,
        &f.full_name,
        f.email.as_deref().unwrap_or(""),
        &f.role,
        f.new_password.as_deref(),
    )
    .await
    {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "USER",
                &id,
                "UPDATE_USER",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({
                    "username": f.username.trim(),
                    "full_name": f.full_name.trim(),
                    "role": f.role.trim(),
                    "password_reset": has_pw_reset,
                }),
            )
            .await;
            let msg = if has_pw_reset {
                "Data+akun+%26+password+user+berhasil+diperbarui"
            } else {
                "Data+akun+user+berhasil+diperbarui"
            };
            Redirect::to(&format!("/settings?tab=users&flash={msg}")).into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/settings?tab=users&flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn settings_delete_user(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_manage_users() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    if id == user.id {
        return Redirect::to("/settings?tab=users&flash=Error:+Tidak+dapat+menghapus+akun+sendiri")
            .into_response();
    }
    match AuthRepo::delete_user(&state.pool, &id).await {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "USER",
                &id,
                "DELETE_USER",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "deleted_user_id": id }),
            )
            .await;
            Redirect::to("/settings?tab=users&flash=Akun+user+berhasil+dihapus").into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/settings?tab=users&flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn settings_impersonate_user(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    jar: CookieJar,
    Path(target_id): Path<String>,
) -> Response {
    // Strictly ONLY hidden Superadmin (is_hidden = 1 && OWNER) can Auto-Login to other users.
    if !user.is_superadmin() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Superadmin yang memiliki izin Auto Login ke akun user lain",
        )
            .into_response();
    }
    if target_id == user.id {
        return Redirect::to("/settings?tab=users&flash=Anda+sudah+masuk+di+akun+sendiri")
            .into_response();
    }

    match AuthRepo::create_impersonation_session(&state.pool, &target_id, &user.id, 12).await {
        Ok((new_token, target_user)) => {
            if let Some(old_cookie) = jar.get(SESSION_COOKIE_NAME) {
                let _ = AuthRepo::delete_session(&state.pool, old_cookie.value()).await;
            }
            let mut cookie = Cookie::new(SESSION_COOKIE_NAME, new_token);
            cookie.set_path("/");
            cookie.set_http_only(true);
            cookie.set_same_site(SameSite::Lax);
            cookie.set_secure(is_cookie_secure());

            let _ = AuditRepo::log(
                &state.pool,
                "AUTH",
                &target_user.id,
                "IMPERSONATE_START",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({
                    "superadmin": user.username,
                    "target_username": target_user.username,
                    "target_role": target_user.role_code,
                }),
            )
            .await;

            (
                jar.add(cookie),
                Redirect::to(&format!(
                    "/?flash={}",
                    wa_percent_encode(&format!(
                        "Mode Superadmin Auto-Login aktif sebagai {} ({})",
                        target_user.full_name, target_user.role_name
                    ))
                )),
            )
                .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/settings?tab=users&flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn impersonate_stop(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    jar: CookieJar,
) -> Response {
    let Some(cur_cookie) = jar.get(SESSION_COOKIE_NAME) else {
        return Redirect::to("/login").into_response();
    };
    match AuthRepo::stop_impersonation_session(&state.pool, cur_cookie.value(), 72).await {
        Ok(Some((super_token, super_user))) => {
            let mut cookie = Cookie::new(SESSION_COOKIE_NAME, super_token);
            cookie.set_path("/");
            cookie.set_http_only(true);
            cookie.set_same_site(SameSite::Lax);
            cookie.set_secure(is_cookie_secure());

            let _ = AuditRepo::log(
                &state.pool,
                "AUTH",
                &super_user.id,
                "IMPERSONATE_STOP",
                Some(&super_user.id),
                &super_user.full_name,
                serde_json::json!({
                    "returned_from_username": user.username,
                }),
            )
            .await;

            (
                jar.add(cookie),
                Redirect::to("/settings?tab=users&flash=Berhasil+kembali+ke+akun+Superadmin"),
            )
                .into_response()
        }
        _ => (
            StatusCode::FORBIDDEN,
            "Sesi saat ini bukan mode Superadmin Auto-Login",
        )
            .into_response(),
    }
}

pub async fn trigger_gsheets_sync(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    match sync_backup_to_google_sheets(&state.pool).await {
        Ok(log) => {
            let _ = AuditRepo::log(
                &state.pool,
                "SYNC",
                &log.id,
                "MANUAL_GSHEETS_SYNC",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "status": log.status, "orders": log.orders_synced }),
            )
            .await;
            let msg = if log.status == "SUCCESS" {
                format!(
                    "Backup Google Sheet berhasil ({} order, {}ms)",
                    log.orders_synced, log.duration_ms
                )
            } else {
                format!("Sync status: {} - {}", log.status, log.error_message)
            };
            Redirect::to(&format!(
                "/settings?tab=backup&flash={}",
                wa_percent_encode(&msg)
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/settings?tab=backup&flash={}",
            wa_percent_encode(&format!("Sync gagal: {e}"))
        ))
        .into_response(),
    }
}

pub async fn trigger_gdrive_db_backup(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    match selvy_infra::backup_database_to_gdrive(&state.pool).await {
        Ok(log) => {
            let _ = AuditRepo::log(
                &state.pool,
                "BACKUP",
                &log.id,
                "MANUAL_GDRIVE_DB_BACKUP",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "status": log.status, "msg": log.error_message }),
            )
            .await;
            let msg = if log.status == "SUCCESS" {
                log.error_message
            } else {
                format!("Backup DB status: {} - {}", log.status, log.error_message)
            };
            Redirect::to(&format!(
                "/settings?tab=backup&flash={}",
                wa_percent_encode(&msg)
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/settings?tab=backup&flash={}",
            wa_percent_encode(&format!("Backup DB gagal: {e}"))
        ))
        .into_response(),
    }
}

pub async fn download_db_backup(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Response {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let backup_dir =
        std::env::var("SELVY_BACKUP_DIR").unwrap_or_else(|_| "data/backups".to_string());
    let local_path = match selvy_infra::run_verified_backup(&state.pool, &backup_dir, 14).await {
        Ok(p) => p,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Gagal membuat snapshot database: {e}"),
            )
                .into_response();
        }
    };
    let bytes = match std::fs::read(&local_path) {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Gagal membaca file backup: {e}"),
            )
                .into_response();
        }
    };
    let stamp = (Utc::now() + chrono::Duration::hours(8)).format("%Y%m%d-%H%M%S");
    let fname = format!("selvy-backup-{stamp}.db");
    let _ = AuditRepo::log(
        &state.pool,
        "BACKUP",
        &fname,
        "DOWNLOAD_DB_BACKUP",
        Some(&user.id),
        &user.full_name,
        serde_json::json!({ "size_bytes": bytes.len() }),
    )
    .await;
    (
        [
            (header::CONTENT_TYPE, "application/x-sqlite3".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{fname}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        bytes,
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct ChangePasswordForm {
    pub current_password: String,
    pub new_password: String,
    pub confirm_password: String,
}

pub async fn account_change_password(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    jar: CookieJar,
    Form(f): Form<ChangePasswordForm>,
) -> Response {
    if f.new_password != f.confirm_password {
        return Redirect::to(
            "/settings?tab=users&flash=Error:+Konfirmasi+password+baru+tidak+cocok",
        )
        .into_response();
    }
    let current_tok = jar.get(SESSION_COOKIE_NAME).map(|c| c.value().to_string());
    match AuthRepo::change_password(
        &state.pool,
        &user.id,
        &f.current_password,
        &f.new_password,
        current_tok.as_deref(),
    )
    .await
    {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "AUTH",
                &user.id,
                "CHANGE_PASSWORD",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "username": user.username }),
            )
            .await;
            Redirect::to("/settings?tab=users&flash=Password+berhasil+diperbarui").into_response()
        }
        Err(e) => Redirect::to(&format!("/settings?tab=users&flash=Error:+{e}")).into_response(),
    }
}

// ==================== REST JSON API (/api/v1) ====================

pub async fn api_dashboard(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<DashboardQuery>,
) -> impl IntoResponse {
    if !user.has_perm("dashboard.view") {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let now = Utc::now() + chrono::Duration::hours(8);
    let year = q.year.unwrap_or_else(|| now.year());
    let month = q.month.unwrap_or_else(|| now.month()).clamp(1, 12);
    match DashboardRepo::get_overview(&state.pool, year, month).await {
        Ok(mut o) => {
            if !user.can_view_cost_and_profit() {
                o.profit.current = 0;
                o.profit.previous = 0;
                o.profit.growth_pct = None;
                o.annual_cogs = 0;
                o.annual_profit = 0;
                o.annual_margin_pct = 0.0;
                for m in &mut o.monthly_performance {
                    m.cogs = 0;
                    m.profit = 0;
                    m.margin_pct = 0.0;
                }
            }
            (StatusCode::OK, Json(o)).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "API dashboard error");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
        }
    }
}

pub async fn api_products(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<SearchFlashQuery>,
) -> impl IntoResponse {
    if !user.has_perm("orders.view") && !user.can_manage_products() && !user.can_manage_orders() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let products = ProductRepo::list(&state.pool, q.q.as_deref(), 50)
        .await
        .unwrap_or_default();
    Json(products).into_response()
}

pub async fn api_orders(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrdersQuery>,
) -> impl IntoResponse {
    if !user.has_perm("orders.view") {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let filter = OrderFilter {
        status: q.status.filter(|s| !s.is_empty()),
        payment_status: q.payment.filter(|s| !s.is_empty()),
        search: q.q.filter(|s| !s.is_empty()),
        limit: Some(200),
        ..Default::default()
    };
    let orders = OrderRepo::list_orders(&state.pool, &filter)
        .await
        .unwrap_or_default();
    Json(orders).into_response()
}

pub async fn api_trigger_sync(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> impl IntoResponse {
    if !user.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    match sync_backup_to_google_sheets(&state.pool).await {
        Ok(log) => (StatusCode::OK, Json(log)).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "API sync error");
            (StatusCode::INTERNAL_SERVER_ERROR, "Sync gagal").into_response()
        }
    }
}

pub async fn api_customer_catalog(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(customer_id): Path<String>,
) -> impl IntoResponse {
    if !user.can_manage_orders() && !user.can_manage_pricing() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let mut catalog =
        CustomerPriceRepo::effective_catalog_for_customer(&state.pool, Some(&customer_id))
            .await
            .unwrap_or_default();
    if !user.can_view_cost_and_profit() {
        for item in &mut catalog {
            item.buy_price = 0;
        }
    }
    Json(catalog).into_response()
}

fn normalize_wa_phone(raw: &str) -> String {
    let mut digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.starts_with("0") && digits.len() > 2 {
        digits = format!("62{}", &digits[1..]);
    }
    digits
}

fn wa_percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            b' ' => out.push_str("%20"),
            b'\n' => out.push_str("%0A"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn fmt_idr_wa(amount: i64) -> String {
    let neg = amount < 0;
    let s = amount.abs().to_string();
    let mut grouped = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            grouped.push('.');
        }
        grouped.push(ch);
    }
    let rev: String = grouped.chars().rev().collect();
    if neg {
        format!("-Rp{}", rev)
    } else {
        format!("Rp{}", rev)
    }
}

fn fmt_qty_wa(q: f64) -> String {
    if (q.fract()).abs() < 1e-6 {
        format!("{}", q.round() as i64)
    } else {
        format!("{:.2}", q)
    }
}

fn build_public_quote_url(headers: &axum::http::HeaderMap, token: &str) -> String {
    if let Ok(base) = std::env::var("SELVY_PUBLIC_BASE_URL")
        && !base.trim().is_empty()
    {
        return format!("{}/q/{}", base.trim_end_matches('/'), token);
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost:8080");
    format!("{}://{}/q/{}", proto, host, token)
}

fn build_order_wa_url(
    company: &CompanySettings,
    detail: &selvy_domain::OrderDetail,
    banks: &[selvy_domain::BankAccount],
    customer_phone: &str,
    pic_name: &str,
    doc_kind: &str,
    public_url: Option<&str>,
) -> String {
    let o = &detail.order;
    let greeting = if pic_name.trim().is_empty() {
        format!("Halo *{}*,", o.customer_name)
    } else {
        format!("Halo *{}* (PIC: {}),", o.customer_name, pic_name.trim())
    };

    let mut lines = Vec::new();
    lines.push(greeting);

    match doc_kind {
        "DELIVERY" => {
            lines.push(format!(
                "Berikut informasi *Surat Jalan / Pengiriman Barang (DO)* dari *{}*:",
                company.company_name
            ));
            lines.push(format!(
                "• No. Surat Jalan: {}",
                o.do_no.as_deref().unwrap_or("-")
            ));
            lines.push(format!("• No. PO Customer: {}", o.po_number));
            lines.push(format!(
                "• Tanggal Kirim: {}",
                selvy_domain::format_ddmmyyyy(o.delivery_date.as_deref().unwrap_or(&o.order_date))
            ));
            if !o.sender_name.trim().is_empty() {
                lines.push(format!("• Pengirim / Supir: {}", o.sender_name.trim()));
            }
            if !o.receiver_name.trim().is_empty() {
                lines.push(format!("• Penerima: {}", o.receiver_name));
            }
            lines.push(String::new());
            lines.push("*Daftar Barang Dikirim:*".to_string());
            for it in &detail.items {
                let note = if it.item_note.trim().is_empty() {
                    String::new()
                } else {
                    format!(" ({})", it.item_note.trim())
                };
                lines.push(format!(
                    "{}. {} — {} {}{}",
                    it.line_no,
                    it.product_name_snapshot,
                    fmt_qty_wa(it.qty),
                    it.unit_snapshot,
                    note
                ));
            }
            lines.push(String::new());
            lines.push(
                "Mohon konfirmasi apabila barang telah diterima dengan baik. Terima kasih."
                    .to_string(),
            );
        }
        "INVOICE" => {
            lines.push(format!(
                "Berikut rincian *Invoice / Tagihan* dari *{}*:",
                company.company_name
            ));
            lines.push(format!(
                "• No. Invoice: {}",
                o.invoice_no.as_deref().unwrap_or("-")
            ));
            lines.push(format!("• No. PO Customer: {}", o.po_number));
            lines.push(format!(
                "• Tanggal: {}",
                selvy_domain::format_ddmmyyyy(o.invoice_date.as_deref().unwrap_or(&o.order_date))
            ));
            lines.push(String::new());
            lines.push("*Rincian Item:*".to_string());
            for it in &detail.items {
                lines.push(format!(
                    "{}. {} — {} {} x {} = *{}*",
                    it.line_no,
                    it.product_name_snapshot,
                    fmt_qty_wa(it.qty),
                    it.unit_snapshot,
                    fmt_idr_wa(it.unit_price_snapshot),
                    fmt_idr_wa(it.line_total)
                ));
            }
            lines.push(String::new());
            if o.tax_amount > 0 {
                lines.push(format!("Subtotal: {}", fmt_idr_wa(o.subtotal_amount)));
                lines.push(format!("PPN: {}", fmt_idr_wa(o.tax_amount)));
            }
            lines.push(format!("*Total Tagihan: {}*", fmt_idr_wa(o.grand_total)));
            if o.paid_amount > 0 {
                lines.push(format!("Sudah Dibayar: {}", fmt_idr_wa(o.paid_amount)));
            }
            lines.push(format!(
                "*Sisa Tagihan: {}*",
                fmt_idr_wa(o.remaining_amount)
            ));
            if !banks.is_empty() {
                lines.push(String::new());
                lines.push("*Rekening Pembayaran:*".to_string());
                for b in banks {
                    lines.push(format!(
                        "• {} — {} a/n {}",
                        b.bank_name, b.account_number, b.account_holder
                    ));
                }
            }
            lines.push(String::new());
            lines.push("Terima kasih atas perhatian dan kerjasamanya.".to_string());
        }
        _ => {
            lines.push(format!(
                "Berikut rincian *Penawaran Harga* dari *{}*:",
                company.company_name
            ));
            lines.push(format!("• No. Penawaran: {}", o.quotation_no));
            lines.push(format!(
                "• Tanggal: {}",
                selvy_domain::format_ddmmyyyy(&o.order_date)
            ));
            lines.push(String::new());
            lines.push("*Daftar Item Barang:*".to_string());
            for it in &detail.items {
                lines.push(format!(
                    "{}. {} — {} {} x {} = *{}*",
                    it.line_no,
                    it.product_name_snapshot,
                    fmt_qty_wa(it.qty),
                    it.unit_snapshot,
                    fmt_idr_wa(it.unit_price_snapshot),
                    fmt_idr_wa(it.line_total)
                ));
            }
            lines.push(String::new());
            if o.tax_amount > 0 {
                lines.push(format!("Subtotal: {}", fmt_idr_wa(o.subtotal_amount)));
                lines.push(format!("PPN: {}", fmt_idr_wa(o.tax_amount)));
            }
            lines.push(format!("*Total Penawaran: {}*", fmt_idr_wa(o.grand_total)));
            if o.dp_amount > 0 {
                lines.push(format!("Ketentuan DP: {}", fmt_idr_wa(o.dp_amount)));
            }
            if company.print_show_bank_on_invoice && !banks.is_empty() {
                lines.push(String::new());
                lines.push("*Rekening Pembayaran:*".to_string());
                for b in banks {
                    lines.push(format!(
                        "• {} — {} a/n {}",
                        b.bank_name, b.account_number, b.account_holder
                    ));
                }
            }
            if let Some(url) = public_url
                && !url.trim().is_empty()
            {
                lines.push(String::new());
                lines.push(format!("*Link Penawaran Resmi (Publik):*\n{}", url.trim()));
            }
            lines.push(String::new());
            lines.push(
                "Silakan konfirmasi jika penawaran ini disetujui agar kami dapat memproses PO-nya. Terima kasih."
                    .to_string(),
            );
        }
    }

    let text = wa_percent_encode(&lines.join("\n"));
    let phone = normalize_wa_phone(customer_phone);
    if phone.is_empty() {
        format!("https://wa.me/?text={}", text)
    } else {
        format!("https://wa.me/{}?text={}", phone, text)
    }
}

#[derive(Deserialize, Default)]
pub struct ApprovalForm {
    pub approval_notes: Option<String>,
}

pub async fn order_approve_quotation(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<ApprovalForm>,
) -> Response {
    if !user.can_approve_quotation() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner yang memiliki izin menyetujui (ACC) penawaran",
        )
            .into_response();
    }
    let notes = form.approval_notes.as_deref().unwrap_or("");
    match OrderRepo::set_quotation_approval(&state.pool, &id, true, &user.full_name, notes).await {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "ORDER",
                &id,
                "OWNER_APPROVE_QUOTATION",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "notes": notes }),
            )
            .await;
            Redirect::to(&format!(
                "/orders/{id}?flash=Penawaran+berhasil+di-ACC+oleh+Owner"
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!("/orders/{id}?flash=Error:+{e}")).into_response(),
    }
}

pub async fn order_reject_quotation(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<ApprovalForm>,
) -> Response {
    if !user.can_approve_quotation() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner yang memiliki izin menolak penawaran",
        )
            .into_response();
    }
    let notes = form.approval_notes.as_deref().unwrap_or("");
    match OrderRepo::set_quotation_approval(&state.pool, &id, false, &user.full_name, notes).await {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "ORDER",
                &id,
                "OWNER_REJECT_QUOTATION",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "notes": notes }),
            )
            .await;
            Redirect::to(&format!(
                "/orders/{id}?flash=Penawaran+ditolak+Owner+(perlu+revisi)"
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!("/orders/{id}?flash=Error:+{e}")).into_response(),
    }
}

pub async fn public_quotation_page(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let Some(detail) = OrderRepo::get_detail_by_public_token(&state.pool, &token)
        .await
        .unwrap_or(None)
    else {
        return (
            StatusCode::NOT_FOUND,
            "Link penawaran tidak ditemukan atau sudah tidak berlaku.",
        )
            .into_response();
    };
    let ref_date = detail
        .order
        .quotation_sent_at
        .as_deref()
        .unwrap_or(&detail.order.order_date);
    let doc_date_str = NaiveDate::parse_from_str(ref_date, "%Y-%m-%d")
        .map(format_date_id)
        .unwrap_or_else(|_| ref_date.to_string());

    let banks = SettingsRepo::list_bank_accounts(&state.pool)
        .await
        .unwrap_or_default();

    HtmlTemplate(PublicQuotationTemplate {
        company,
        detail,
        doc_date_str,
        banks,
    })
    .into_response()
}

pub async fn api_order_pull(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match OrderRepo::get_detail(&state.pool, &id).await {
        Ok(Some(detail)) => Json(detail).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, "Order tidak ditemukan").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("Error: {e}")).into_response(),
    }
}

#[derive(Deserialize, Default)]
pub struct RecapQuery {
    pub only_unpaid: Option<bool>,
}

pub async fn api_customer_recap(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<RecapQuery>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let Some(cust) = CustomerRepo::get_by_id(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Customer tidak ditemukan").into_response();
    };
    let banks = SettingsRepo::list_bank_accounts(&state.pool)
        .await
        .unwrap_or_default();
    let all_orders = OrderRepo::list_orders(
        &state.pool,
        &OrderFilter {
            customer_id: Some(id),
            po_only: false,
            limit: Some(200),
            ..Default::default()
        },
    )
    .await
    .unwrap_or_default();

    let only_unpaid = q.only_unpaid.unwrap_or(false);
    let mut po_orders = Vec::new();
    let mut quote_orders = Vec::new();
    for o in all_orders {
        if o.status == selvy_domain::OrderStatus::Cancelled {
            continue;
        }
        if only_unpaid && o.remaining_amount <= 0 {
            continue;
        }
        let has_invoice = o
            .invoice_no
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let is_invoiced = matches!(
            o.status,
            selvy_domain::OrderStatus::PoReceived
                | selvy_domain::OrderStatus::Delivering
                | selvy_domain::OrderStatus::Delivered
                | selvy_domain::OrderStatus::Paid
        ) || has_invoice;
        if is_invoiced {
            po_orders.push(o);
        } else if !only_unpaid {
            quote_orders.push(o);
        }
    }

    let orders = if only_unpaid || !po_orders.is_empty() {
        po_orders
    } else {
        quote_orders.clone()
    };

    let mut total_grand: i64 = 0;
    let mut total_paid: i64 = 0;
    let mut total_rem: i64 = 0;
    for o in &orders {
        total_grand += o.grand_total;
        total_paid += o.paid_amount;
        total_rem += o.remaining_amount;
    }

    let greet = if cust.pic_name.trim().is_empty() {
        format!("Halo *{}*,", cust.name)
    } else {
        format!("Halo *{}* (PIC: {}),", cust.name, cust.pic_name.trim())
    };
    let header_line = if only_unpaid {
        format!(
            "Berikut *Tagihan Belum Dibayar* dari *{}*:",
            company.company_name
        )
    } else {
        format!(
            "Berikut *Rekapan Penjualan & Tagihan* dari *{}*:",
            company.company_name
        )
    };
    let mut lines = vec![greet, header_line, String::new()];
    if orders.is_empty() {
        lines.push(if only_unpaid {
            "Tidak ada tagihan yang belum dibayar saat ini.".to_string()
        } else {
            "Belum ada transaksi untuk customer ini.".to_string()
        });
    } else {
        for (idx, o) in orders.iter().enumerate() {
            let doc = o
                .invoice_no
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&o.quotation_no);
            let po_label = if o.po_number.trim().is_empty() {
                o.status.label_id()
            } else {
                o.po_number.as_str()
            };
            lines.push(format!(
                "{}. *{}* ({}) — {} | Total: {} | Sisa: *{}*",
                idx + 1,
                doc,
                selvy_domain::format_ddmmyyyy(&o.order_date),
                po_label,
                fmt_idr_wa(o.grand_total),
                fmt_idr_wa(o.remaining_amount)
            ));
        }
        if !only_unpaid && !quote_orders.is_empty() && orders.len() != quote_orders.len() {
            lines.push(String::new());
            lines.push("*Penawaran / Prospek Aktif:*".to_string());
            for (idx, o) in quote_orders.iter().enumerate() {
                lines.push(format!(
                    "{}. *{}* ({}) — {} | Nilai: {}",
                    idx + 1,
                    o.quotation_no,
                    selvy_domain::format_ddmmyyyy(&o.order_date),
                    o.status.label_id(),
                    fmt_idr_wa(o.grand_total)
                ));
            }
        }
        lines.push(String::new());
        lines.push(format!("• Total Transaksi: *{}*", fmt_idr_wa(total_grand)));
        lines.push(format!("• Sudah Terbayar: {}", fmt_idr_wa(total_paid)));
        lines.push(format!("• *Total Sisa Tagihan: {}*", fmt_idr_wa(total_rem)));
    }
    if total_rem > 0 && !banks.is_empty() {
        lines.push(String::new());
        lines.push("*Rekening Pembayaran:*".to_string());
        for b in &banks {
            lines.push(format!(
                "• {} — {} a/n {}",
                b.bank_name, b.account_number, b.account_holder
            ));
        }
    }
    lines.push(String::new());
    lines.push("Terima kasih atas kerjasama dan kepercayaannya.".to_string());

    let primary_phone = if !cust.pic_phone.trim().is_empty() {
        cust.pic_phone.clone()
    } else {
        cust.phone.clone()
    };

    Json(serde_json::json!({
        "customer_id": cust.id,
        "customer_name": cust.name,
        "primary_phone": primary_phone,
        "alt_phone": cust.alt_phone,
        "order_count": orders.len(),
        "total_grand": total_grand,
        "total_paid": total_paid,
        "total_remaining": total_rem,
        "message": lines.join("\n"),
    }))
    .into_response()
}

pub async fn tutorial_asset(
    AuthUser(_user): AuthUser,
    headers: axum::http::HeaderMap,
    Path(file): Path<String>,
) -> Response {
    if file.is_empty()
        || file.contains("..")
        || file.contains('/')
        || file.contains('\\')
        || !file
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return (StatusCode::BAD_REQUEST, "Nama file tidak valid").into_response();
    }

    let content_type = if file.ends_with(".mp4") {
        "video/mp4"
    } else if file.ends_with(".vtt") {
        "text/vtt; charset=utf-8"
    } else {
        return (StatusCode::NOT_FOUND, "Tipe file tidak didukung").into_response();
    };

    let path = std::path::Path::new("assets/tutorials").join(&file);
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return (StatusCode::NOT_FOUND, "Video tutorial tidak ditemukan").into_response();
    };
    let total = bytes.len();

    if let Some(range_hdr) = headers.get(header::RANGE).and_then(|v| v.to_str().ok())
        && let Some(spec) = range_hdr.strip_prefix("bytes=")
        && let Some((s_str, e_str)) = spec.split_once('-')
        && let Ok(start) = s_str.trim().parse::<usize>()
        && start < total
    {
        let end = e_str
            .trim()
            .parse::<usize>()
            .ok()
            .map(|e| e.min(total - 1))
            .unwrap_or(total - 1);
        if end >= start {
            let slice = bytes[start..=end].to_vec();
            let content_range = format!("bytes {}-{}/{}", start, end, total);
            return (
                StatusCode::PARTIAL_CONTENT,
                [
                    (header::CONTENT_TYPE, content_type.to_string()),
                    (header::ACCEPT_RANGES, "bytes".to_string()),
                    (header::CONTENT_RANGE, content_range),
                    (header::CONTENT_LENGTH, slice.len().to_string()),
                ],
                slice,
            )
                .into_response();
        }
    }

    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (header::ACCEPT_RANGES, "bytes".to_string()),
            (header::CONTENT_LENGTH, total.to_string()),
        ],
        bytes,
    )
        .into_response()
}

#[derive(Deserialize, Default)]
pub struct RawSheetSyncForm {
    pub raw_sheet_url: Option<String>,
}

pub async fn trigger_raw_sheet_sync(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(form): Form<RawSheetSyncForm>,
) -> Response {
    if !user.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin sinkronisasi raw data",
        )
            .into_response();
    }
    let url = form
        .raw_sheet_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| std::env::var("SELVY_RAW_SHEET_URL").ok())
        .unwrap_or_else(|| selvy_infra::DEFAULT_RAW_SHEET_URL.to_string());

    match selvy_infra::sync_from_raw_google_sheet(&state.pool, &url).await {
        Ok(s) => {
            let _ = AuditRepo::log(
                &state.pool,
                "SYNC",
                "RAW_SHEET",
                "SYNC_RAW_GOOGLE_SHEET",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({
                    "customers_imported": s.customers_imported,
                    "products_imported": s.products_imported,
                    "products_merged": s.products_merged,
                    "orders_imported": s.orders_imported,
                    "orders_updated": s.orders_updated,
                    "items_imported": s.items_imported,
                }),
            )
            .await;
            let msg = format!(
                "Sinkronisasi+Raw+Data+berhasil:+{}+customer,+{}+barang+baru,+{}+duplikat+digabung,+{}+order+baru,+{}+order+diupdate",
                s.customers_imported,
                s.products_imported,
                s.products_merged,
                s.orders_imported,
                s.orders_updated
            );
            Redirect::to(&format!("/settings?tab=backup&flash={msg}")).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "Raw sheet sync failed");
            Redirect::to(&format!(
                "/settings?tab=backup&flash=Gagal+sinkronisasi+raw+data:+{}",
                wa_percent_encode(&e.to_string())
            ))
            .into_response()
        }
    }
}

pub async fn trigger_dedup_products(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Response {
    if !user.can_manage_settings() && !user.can_manage_products() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin menggabungkan item duplikat",
        )
            .into_response();
    }
    match selvy_infra::deduplicate_existing_products(&state.pool).await {
        Ok(merged) => Redirect::to(&format!(
            "/settings?tab=backup&flash=Berhasil+menggabungkan+{merged}+item+duplikat+beserta+transaksinya"
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!(
            "/settings?tab=backup&flash=Gagal+deduplikasi:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

// ==================== PURCHASING / PEMBELIAN BARANG ====================

#[derive(Deserialize, Default)]
pub struct PurchasesQuery {
    pub status: Option<String>,
    pub preset: Option<String>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub q: Option<String>,
    pub per_page: Option<String>,
    pub page: Option<i64>,
    pub flash: Option<String>,
}

pub async fn purchases_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<PurchasesQuery>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let period = resolve_period(
        q.preset.as_deref(),
        q.date_from.as_deref(),
        q.date_to.as_deref(),
        None,
        None,
        "this_year",
    );
    let status = q.status.unwrap_or_else(|| "ALL".to_string());
    let search_query = q.q.unwrap_or_default();
    let filter = PurchaseFilter {
        status: if status == "ALL" {
            None
        } else {
            Some(status.clone())
        },
        date_from: period.date_from.clone(),
        date_to: period.date_to.clone(),
        search: if search_query.trim().is_empty() {
            None
        } else {
            Some(search_query.clone())
        },
        limit: 5_000,
        ..Default::default()
    };
    let all_purchases = PurchaseRepo::list(&state.pool, &filter)
        .await
        .unwrap_or_default();
    let total_count = all_purchases.len();
    let total_amount: i64 = all_purchases
        .iter()
        .filter(|p| p.status != "CANCELLED")
        .map(|p| p.grand_total)
        .sum();
    let total_paid: i64 = all_purchases
        .iter()
        .filter(|p| p.status != "CANCELLED")
        .map(|p| p.paid_amount)
        .sum();
    let total_unpaid: i64 = all_purchases
        .iter()
        .filter(|p| p.status != "CANCELLED")
        .map(|p| p.remaining_amount)
        .sum();

    let (pager, limit_opt, offset) =
        PageInfo::compute(q.per_page.as_deref(), q.page, total_count as i64);
    let start = offset.max(0) as usize;
    let take = limit_opt.map(|l| l.max(0) as usize).unwrap_or(total_count);
    let purchases = all_purchases.into_iter().skip(start).take(take).collect();
    let suppliers = SupplierRepo::list(&state.pool, None)
        .await
        .unwrap_or_default();

    HtmlTemplate(PurchasesTemplate {
        active_nav: "purchases",
        user,
        company,
        purchases,
        suppliers,
        status,
        preset: period.preset,
        date_from: period.date_from.unwrap_or_default(),
        date_to: period.date_to.unwrap_or_default(),
        search_query,
        total_count,
        total_amount,
        total_paid,
        total_unpaid,
        pager,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct PurchaseCompareQuery {
    pub product_id: Option<String>,
    pub qty: Option<String>,
    pub q: Option<String>,
    pub flash: Option<String>,
}

#[derive(Deserialize)]
pub struct PurchaseQuoteForm {
    pub product_id: String,
    pub supplier_id: Option<String>,
    pub supplier_name: Option<String>,
    pub unit_price: String,
    pub bulk_min_qty: Option<String>,
    pub bulk_discount_pct: Option<String>,
    pub bulk_discount_amount: Option<String>,
    pub notes: Option<String>,
}

#[derive(Deserialize)]
pub struct PurchaseQuoteBatchForm {
    pub product_id: String,
    pub sim_qty: Option<String>,
    pub quotes_json: String,
}

#[derive(Deserialize)]
struct RawBatchQuoteItem {
    pub supplier_id: String,
    pub unit_price: i64,
    #[serde(default)]
    pub bulk_min_qty: f64,
    #[serde(default)]
    pub bulk_discount_pct: String,
    #[serde(default)]
    pub bulk_discount_amount: i64,
    #[serde(default)]
    pub notes: String,
}

fn parse_rupiah_input(raw: &str) -> i64 {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().unwrap_or(0)
}

pub async fn purchases_compare_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<PurchaseCompareQuery>,
) -> Response {
    if !user.can_manage_products() && !user.can_view_reports() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka Perbandingan Harga Toko",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let search_query = q.q.unwrap_or_default();
    let sim_qty = q
        .qty
        .as_deref()
        .and_then(|s| s.trim().replace(',', ".").parse::<f64>().ok())
        .filter(|v| *v > 0.0)
        .unwrap_or(1.0);
    let sim_qty_str = if (sim_qty - sim_qty.round()).abs() < 0.001 {
        format!("{}", sim_qty.round() as i64)
    } else {
        format!("{sim_qty:.2}")
    };

    let products = ProductRepo::list(&state.pool, None, 2_000)
        .await
        .unwrap_or_default();
    let suppliers = SupplierRepo::list(&state.pool, None)
        .await
        .unwrap_or_default();
    let comparisons = SupplierQuoteRepo::list_comparisons_for_qty(
        &state.pool,
        if search_query.trim().is_empty() {
            None
        } else {
            Some(search_query.as_str())
        },
        sim_qty,
    )
    .await
    .unwrap_or_default();

    // Auto-resolve selected product: explicit ?product_id, or first matching product from search/comparisons
    let explicit_pid = q
        .product_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let selected_product = if let Some(pid) = explicit_pid {
        products.iter().find(|p| p.id == pid).cloned()
    } else if !search_query.trim().is_empty() {
        let low = search_query.trim().to_lowercase();
        products
            .iter()
            .find(|p| p.name.to_lowercase().contains(&low) || p.sku.to_lowercase().contains(&low))
            .cloned()
    } else if let Some(first_comp) = comparisons.first() {
        products
            .iter()
            .find(|p| p.id == first_comp.product_id)
            .cloned()
    } else {
        products.first().cloned()
    };

    let supplier_matrix = if let Some(ref sp) = selected_product {
        SupplierQuoteRepo::list_matrix_for_product(&state.pool, &sp.id, &sp.unit_code, sim_qty)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let matrix_cheapest = supplier_matrix
        .iter()
        .find(|m| m.unit_price > 0 && m.is_cheapest)
        .cloned();
    let matrix_potential_savings = {
        let quoted: Vec<i64> = supplier_matrix
            .iter()
            .filter(|m| m.unit_price > 0)
            .map(|m| m.effective_price)
            .collect();
        if let (Some(&mn), Some(&mx)) = (quoted.iter().min(), quoted.iter().max()) {
            (mx - mn).max(0)
        } else {
            0
        }
    };

    let total_products_compared = comparisons.len();

    HtmlTemplate(PurchaseCompareTemplate {
        active_nav: "purchases_compare",
        user,
        company,
        products,
        suppliers,
        selected_product,
        sim_qty,
        sim_qty_str,
        supplier_matrix,
        matrix_cheapest,
        matrix_potential_savings,
        comparisons,
        search_query,
        total_products_compared,
        flash: q.flash,
    })
    .into_response()
}

pub async fn purchases_compare_save(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(form): Form<PurchaseQuoteForm>,
) -> Response {
    if !user.can_manage_products() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengisi harga perbandingan toko",
        )
            .into_response();
    }
    let unit_price = parse_rupiah_input(&form.unit_price);
    let sup_name = form.supplier_name.as_deref().unwrap_or("");
    let notes = form.notes.as_deref().unwrap_or("");
    let bulk_min_qty = form
        .bulk_min_qty
        .as_deref()
        .and_then(|s| s.trim().replace(',', ".").parse::<f64>().ok())
        .unwrap_or(0.0);
    let bulk_discount_bps = form
        .bulk_discount_pct
        .as_deref()
        .map(parse_percent_to_bps)
        .unwrap_or(0);
    let bulk_discount_amount = form
        .bulk_discount_amount
        .as_deref()
        .map(parse_rupiah_input)
        .unwrap_or(0);

    match SupplierQuoteRepo::upsert_with_bulk(
        &state.pool,
        &form.product_id,
        form.supplier_id.as_deref(),
        sup_name,
        unit_price,
        bulk_min_qty,
        bulk_discount_bps,
        bulk_discount_amount,
        notes,
        &user.full_name,
    )
    .await
    {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "SUPPLIER_PRICE_QUOTE",
                &form.product_id,
                "UPSERT_SUPPLIER_QUOTE",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({
                    "unit_price": unit_price,
                    "bulk_min_qty": bulk_min_qty,
                    "bulk_discount_bps": bulk_discount_bps,
                    "bulk_discount_amount": bulk_discount_amount,
                    "supplier": sup_name,
                }),
            )
            .await;
            Redirect::to(&format!(
                "/purchases/compare?product_id={}&flash=Harga+toko+berhasil+disimpan",
                form.product_id
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/purchases/compare?product_id={}&flash=Error:+{}",
            form.product_id,
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn purchases_compare_save_batch(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(form): Form<PurchaseQuoteBatchForm>,
) -> Response {
    if !user.can_manage_products() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengisi harga perbandingan toko",
        )
            .into_response();
    }
    let items: Vec<RawBatchQuoteItem> = match serde_json::from_str(&form.quotes_json) {
        Ok(v) => v,
        Err(e) => {
            return Redirect::to(&format!(
                "/purchases/compare?product_id={}&flash=Error:+Format+tidak+valid:+{}",
                form.product_id,
                wa_percent_encode(&e.to_string())
            ))
            .into_response();
        }
    };

    let mut saved_count = 0usize;
    for it in items {
        if it.supplier_id.trim().is_empty() || it.unit_price <= 0 {
            continue;
        }
        let bps = parse_percent_to_bps(&it.bulk_discount_pct);
        if SupplierQuoteRepo::upsert_with_bulk(
            &state.pool,
            &form.product_id,
            Some(&it.supplier_id),
            "",
            it.unit_price,
            it.bulk_min_qty,
            bps,
            it.bulk_discount_amount,
            &it.notes,
            &user.full_name,
        )
        .await
        .is_ok()
        {
            saved_count += 1;
        }
    }

    let _ = AuditRepo::log(
        &state.pool,
        "SUPPLIER_PRICE_QUOTE",
        &form.product_id,
        "BATCH_UPSERT_SUPPLIER_QUOTES",
        Some(&user.id),
        &user.full_name,
        serde_json::json!({ "saved_count": saved_count }),
    )
    .await;

    let qty_q = form
        .sim_qty
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("1");
    Redirect::to(&format!(
        "/purchases/compare?product_id={}&qty={}&flash=Berhasil+menyimpan+harga+{}+toko",
        form.product_id, qty_q, saved_count
    ))
    .into_response()
}

pub async fn purchases_compare_delete(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_manage_products() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin menghapus harga perbandingan toko",
        )
            .into_response();
    }
    let _ = SupplierQuoteRepo::delete(&state.pool, &id).await;
    let _ = AuditRepo::log(
        &state.pool,
        "SUPPLIER_PRICE_QUOTE",
        &id,
        "DELETE_SUPPLIER_QUOTE",
        Some(&user.id),
        &user.full_name,
        serde_json::json!({ "deleted": true }),
    )
    .await;
    Redirect::to("/purchases/compare?flash=Data+harga+toko+dihapus").into_response()
}

pub async fn purchase_new_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Response {
    if !user.can_manage_products() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mencatat pembelian barang",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let suppliers = SupplierRepo::list(&state.pool, None)
        .await
        .unwrap_or_default();
    let products = ProductRepo::list(&state.pool, None, 5_000)
        .await
        .unwrap_or_default();
    let units = SettingsRepo::list_units(&state.pool)
        .await
        .unwrap_or_default();

    let catalog_json = serde_json::to_string(&products).unwrap_or_else(|_| "[]".into());
    let unit_codes: Vec<String> = units.into_iter().map(|u| u.code).collect();
    let units_json = serde_json::to_string(&unit_codes).unwrap_or_else(|_| "[\"PCS\"]".into());
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    HtmlTemplate(PurchaseNewTemplate {
        active_nav: "purchases",
        user,
        company,
        suppliers,
        today,
        catalog_json,
        units_json,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct CreatePurchaseForm {
    pub supplier_id: Option<String>,
    pub supplier_name: String,
    pub supplier_invoice_no: Option<String>,
    pub purchase_date: String,
    pub tax_rate_percent: Option<String>,
    pub mark_received: Option<String>,
    pub notes: Option<String>,
    pub initial_paid_amount: Option<String>,
    pub initial_payment_method: Option<String>,
    pub initial_reference_no: Option<String>,
    pub items_json: String,
}

pub async fn purchase_create_submit(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<CreatePurchaseForm>,
) -> Response {
    if !user.can_manage_products() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mencatat pembelian barang",
        )
            .into_response();
    }
    let items: Vec<CreatePurchaseItemInput> = match serde_json::from_str(&f.items_json) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("Format item tidak valid: {e}"),
            )
                .into_response();
        }
    };
    let tax_rate_bps = f
        .tax_rate_percent
        .as_deref()
        .map(parse_percent_to_bps)
        .unwrap_or(0);
    let mark_received = f
        .mark_received
        .as_deref()
        .map(|s| s == "true" || s == "1")
        .unwrap_or(true);
    let initial_paid: i64 = f
        .initial_paid_amount
        .as_deref()
        .map(|s| {
            let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
            digits.parse::<i64>().unwrap_or(0)
        })
        .unwrap_or(0);
    let payment_date = f.purchase_date.clone();
    let initial_method = f
        .initial_payment_method
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Transfer")
        .to_string();
    let initial_ref = f.initial_reference_no.unwrap_or_default();

    let input = CreatePurchaseInput {
        supplier_id: f.supplier_id,
        supplier_name: f.supplier_name,
        supplier_invoice_no: f.supplier_invoice_no.unwrap_or_default(),
        purchase_date: f.purchase_date,
        tax_rate_bps,
        mark_received,
        notes: f.notes.unwrap_or_default(),
        items,
    };

    match PurchaseRepo::create_purchase(&state.pool, input, &user.full_name).await {
        Ok(detail) => {
            let _ = AuditRepo::log(
                &state.pool,
                "PURCHASE",
                &detail.purchase.id,
                "CREATE_PURCHASE",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "purchase_no": detail.purchase.purchase_no, "total": detail.purchase.grand_total, "initial_paid": initial_paid }),
            )
            .await;

            let flash_msg = if initial_paid > 0 && user.can_record_payment() {
                let capped_paid = initial_paid.min(detail.purchase.grand_total);
                let pay_res = PurchaseRepo::record_payment(
                    &state.pool,
                    &detail.purchase.id,
                    RecordPurchasePaymentInput {
                        payment_date,
                        amount: capped_paid,
                        method: initial_method,
                        reference_no: initial_ref,
                        notes: "Pembayaran awal saat input pembelian".to_string(),
                    },
                    &user.full_name,
                )
                .await;
                if pay_res.is_ok() {
                    if capped_paid >= detail.purchase.grand_total {
                        "Pembelian+berhasil+disimpan+dengan+status+Lunas"
                    } else {
                        "Pembelian+%26+pembayaran+awal+dicatat.+Sisa+otomatis+masuk+Daftar+Hutang+ke+Supplier"
                    }
                } else {
                    "Pembelian+berhasil+disimpan+(pembayaran+awal+belum+tercatat,+silakan+input+di+bawah)"
                }
            } else {
                "Pembelian+berhasil+disimpan+dan+otomatis+masuk+Daftar+Hutang+ke+Supplier+(Belum+Lunas)"
            };

            Redirect::to(&format!(
                "/purchases/{}?flash={flash_msg}",
                detail.purchase.id
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/purchases?flash=Gagal+menyimpan+pembelian:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn purchase_detail_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<FlashQuery>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let Some(detail) = PurchaseRepo::get_detail(&state.pool, &id)
        .await
        .ok()
        .flatten()
    else {
        return (StatusCode::NOT_FOUND, "Data pembelian tidak ditemukan").into_response();
    };
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
    HtmlTemplate(PurchaseDetailTemplate {
        active_nav: "purchases",
        user,
        company,
        detail,
        today,
        flash: q.flash,
    })
    .into_response()
}

pub async fn purchase_receive(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_manage_products() {
        return (StatusCode::FORBIDDEN, "Akses ditolak").into_response();
    }
    match PurchaseRepo::mark_received(&state.pool, &id).await {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "PURCHASE",
                &id,
                "RECEIVE_PURCHASE",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "purchase_id": id }),
            )
            .await;
            Redirect::to(&format!(
                "/purchases/{id}?flash=Barang+diterima+dan+HPP+Master+Barang+diperbarui"
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/purchases/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct PurchasePaymentForm {
    pub payment_date: String,
    pub amount: i64,
    pub method: String,
    pub reference_no: Option<String>,
    pub notes: Option<String>,
}

pub async fn purchase_record_payment(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(f): Form<PurchasePaymentForm>,
) -> Response {
    if !user.can_record_payment() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mencatat pembayaran",
        )
            .into_response();
    }
    let paid_amt = f.amount;
    let input = RecordPurchasePaymentInput {
        payment_date: f.payment_date,
        amount: f.amount,
        method: f.method,
        reference_no: f.reference_no.unwrap_or_default(),
        notes: f.notes.unwrap_or_default(),
    };
    match PurchaseRepo::record_payment(&state.pool, &id, input, &user.full_name).await {
        Ok(()) => {
            let _ = AuditRepo::log(
                &state.pool,
                "PURCHASE",
                &id,
                "RECORD_PURCHASE_PAYMENT",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "amount": paid_amt }),
            )
            .await;
            Redirect::to(&format!(
                "/purchases/{id}?flash=Pembayaran+ke+supplier+berhasil+dicatat"
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/purchases/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn purchase_update_payment(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path((id, payment_id)): Path<(String, String)>,
    Form(f): Form<PurchasePaymentForm>,
) -> Response {
    if !user.can_record_payment() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengubah pembayaran",
        )
            .into_response();
    }
    let new_amt = f.amount;
    let input = RecordPurchasePaymentInput {
        payment_date: f.payment_date,
        amount: f.amount,
        method: f.method,
        reference_no: f.reference_no.unwrap_or_default(),
        notes: f.notes.unwrap_or_default(),
    };
    match PurchaseRepo::update_payment(&state.pool, &id, &payment_id, input).await {
        Ok((old_amount, new_total_paid)) => {
            let _ = AuditRepo::log(
                &state.pool,
                "PURCHASE",
                &id,
                "UPDATE_PURCHASE_PAYMENT",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({
                    "payment_id": payment_id,
                    "old_amount": old_amount,
                    "new_amount": new_amt,
                    "total_paid": new_total_paid,
                }),
            )
            .await;
            Redirect::to(&format!(
                "/purchases/{id}?flash=Pembayaran+ke+supplier+berhasil+diperbarui"
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/purchases/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn purchase_delete_payment(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path((id, payment_id)): Path<(String, String)>,
) -> Response {
    if !user.can_record_payment() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin menghapus pembayaran",
        )
            .into_response();
    }
    match PurchaseRepo::delete_payment(&state.pool, &id, &payment_id).await {
        Ok((deleted_amount, new_total_paid)) => {
            let _ = AuditRepo::log(
                &state.pool,
                "PURCHASE",
                &id,
                "DELETE_PURCHASE_PAYMENT",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({
                    "payment_id": payment_id,
                    "deleted_amount": deleted_amount,
                    "total_paid": new_total_paid,
                }),
            )
            .await;
            Redirect::to(&format!(
                "/purchases/{id}?flash=Pembayaran+supplier+berhasil+dihapus+dan+sisa+hutang+dihitung+ulang"
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/purchases/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn purchase_cancel(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_approve_quotation() && !user.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner yang memiliki izin membatalkan pembelian",
        )
            .into_response();
    }
    match PurchaseRepo::cancel_purchase(&state.pool, &id).await {
        Ok(()) => {
            Redirect::to(&format!("/purchases/{id}?flash=Pembelian+dibatalkan")).into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/purchases/{id}?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct SupplierForm {
    pub id: Option<String>,
    pub code: Option<String>,
    pub name: String,
    pub phone: Option<String>,
    pub city: Option<String>,
    pub address: Option<String>,
    pub pic_name: Option<String>,
    pub notes: Option<String>,
}

pub async fn supplier_save(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<SupplierForm>,
) -> Response {
    if !user.can_manage_products() {
        return (StatusCode::FORBIDDEN, "Akses ditolak").into_response();
    }
    match SupplierRepo::upsert(
        &state.pool,
        f.id.as_deref(),
        f.code.as_deref(),
        &f.name,
        f.phone.as_deref().unwrap_or(""),
        f.city.as_deref().unwrap_or(""),
        f.address.as_deref().unwrap_or(""),
        f.pic_name.as_deref().unwrap_or(""),
        f.notes.as_deref().unwrap_or(""),
    )
    .await
    {
        Ok(_) => Redirect::to("/suppliers?flash=Data+supplier+berhasil+disimpan").into_response(),
        Err(e) => Redirect::to(&format!(
            "/suppliers?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn supplier_delete(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_approve_quotation() && !user.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner yang memiliki izin menghapus supplier",
        )
            .into_response();
    }
    match SupplierRepo::deactivate(&state.pool, &id).await {
        Ok(()) => Redirect::to("/suppliers?flash=Supplier+berhasil+dihapus").into_response(),
        Err(e) => Redirect::to(&format!(
            "/suppliers?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn suppliers_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<SearchFlashQuery>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let search_query = q.q.unwrap_or_default();
    let suppliers = SupplierRepo::list(&state.pool, Some(&search_query))
        .await
        .unwrap_or_default();
    HtmlTemplate(SuppliersTemplate {
        active_nav: "suppliers",
        user,
        company,
        suppliers,
        search_query,
        flash: q.flash,
    })
    .into_response()
}

// ==================== BIAYA OPERASIONAL / EXPENSES ====================

#[derive(Deserialize, Default)]
pub struct ExpensesQuery {
    pub category: Option<String>,
    pub preset: Option<String>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub q: Option<String>,
    pub flash: Option<String>,
}

pub async fn expenses_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<ExpensesQuery>,
) -> Response {
    if !user.can_view_cost_and_profit() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka Biaya Operasional",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let period = resolve_period(
        q.preset.as_deref(),
        q.date_from.as_deref(),
        q.date_to.as_deref(),
        None,
        None,
        "this_month",
    );
    let category = q.category.unwrap_or_else(|| "ALL".to_string());
    let search_query = q.q.unwrap_or_default();
    let expenses = ExpenseRepo::list(
        &state.pool,
        Some(&category),
        Some(&search_query),
        period.date_from.as_deref(),
        period.date_to.as_deref(),
        5_000,
    )
    .await
    .unwrap_or_default();
    let total_amount: i64 = expenses.iter().map(|e| e.amount).sum();
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    HtmlTemplate(ExpensesTemplate {
        active_nav: "expenses",
        user,
        company,
        expenses,
        category,
        preset: period.preset,
        date_from: period.date_from.unwrap_or_default(),
        date_to: period.date_to.unwrap_or_default(),
        search_query,
        total_amount,
        today,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct ExpenseForm {
    pub id: Option<String>,
    pub expense_date: String,
    pub category: String,
    pub description: String,
    pub amount: i64,
    pub payment_method: Option<String>,
    pub reference_no: Option<String>,
    pub notes: Option<String>,
}

pub async fn expense_save(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<ExpenseForm>,
) -> Response {
    if !user.can_view_cost_and_profit() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mencatat biaya operasional",
        )
            .into_response();
    }
    let input = CreateExpenseInput {
        id: f.id,
        expense_date: f.expense_date,
        category: f.category,
        description: f.description,
        amount: f.amount,
        payment_method: f.payment_method.unwrap_or_else(|| "TRANSFER".into()),
        reference_no: f.reference_no.unwrap_or_default(),
        notes: f.notes.unwrap_or_default(),
    };
    match ExpenseRepo::upsert(&state.pool, input, &user.full_name).await {
        Ok(exp) => {
            let _ = AuditRepo::log(
                &state.pool,
                "EXPENSE",
                &exp.id,
                "SAVE_EXPENSE",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({
                    "expense_no": exp.expense_no,
                    "description": exp.description,
                    "amount": exp.amount,
                }),
            )
            .await;
            Redirect::to("/expenses?flash=Biaya+operasional+berhasil+disimpan").into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/expenses?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn expense_delete(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    if !user.can_approve_quotation() && !user.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner yang memiliki izin menghapus biaya operasional",
        )
            .into_response();
    }
    match ExpenseRepo::delete(&state.pool, &id).await {
        Ok(()) => Redirect::to("/expenses?flash=Biaya+berhasil+dihapus").into_response(),
        Err(e) => Redirect::to(&format!(
            "/expenses?flash=Error:+{}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

// ==================== AKUN PEMBAYARAN & HEADER NOTIFICATIONS ====================

pub async fn accounts_page(AuthUser(user): AuthUser, State(state): State<AppState>) -> Response {
    if !user.can_view_cost_and_profit() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka Akun Pembayaran & Saldo Bank",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let banks = SettingsRepo::list_bank_accounts(&state.pool)
        .await
        .unwrap_or_default();
    let cash_in: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM payments")
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
    let pur_out: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM purchase_payments")
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
    let exp_out: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(amount),0) FROM expenses")
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
    let cash_out = pur_out + exp_out;

    HtmlTemplate(AccountsTemplate {
        active_nav: "accounts",
        user,
        company,
        banks,
        cash_in,
        cash_out,
        cash_net: cash_in - cash_out,
    })
    .into_response()
}

pub async fn api_header_notifications(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
) -> Response {
    use sqlx::Row;

    let today = Utc::now().date_naive();
    let default_terms: i32 = sqlx::query_scalar::<_, i32>(
        "SELECT payment_terms_days FROM company_settings WHERE id = 1",
    )
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(14);

    let pending_acc: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM orders WHERE status IN ('DRAFT','QUOTATION_SENT') AND approval_status IN ('PENDING','PENDING_OWNER')",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    let unpaid_rows = sqlx::query(
        "SELECT o.id, COALESCE(o.invoice_no, o.quotation_no) AS doc_no,
                c.name AS customer_name,
                COALESCE(o.invoice_date, o.order_date) AS ref_date,
                o.remaining_amount AS amount,
                c.payment_terms_days AS cust_terms
         FROM orders o
         JOIN customers c ON c.id = o.customer_id
         WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
           AND o.payment_status != 'PAID'
           AND o.remaining_amount > 0",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();

    let mut overdue_count: i64 = 0;
    let mut overdue_total: i64 = 0;
    let mut unpaid_not_due: i64 = 0;
    let mut overdue_alerts: Vec<(i64, i64, String, String, String)> = Vec::new();
    for r in unpaid_rows {
        let ref_date: String = r.get("ref_date");
        let amount: i64 = r.get("amount");
        let terms_days: i32 = r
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
            overdue_count += 1;
            overdue_total += amount;
            overdue_alerts.push((
                days_late,
                amount,
                r.get("id"),
                r.get("doc_no"),
                r.get("customer_name"),
            ));
        } else {
            unpaid_not_due += 1;
        }
    }
    overdue_alerts.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    let unpaid_ap: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM purchases WHERE status != 'CANCELLED' AND payment_status != 'PAID'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);

    let mut items = Vec::new();
    if overdue_count > 0 {
        items.push(serde_json::json!({
            "kind": "overdue",
            "label": format!("{overdue_count} invoice TERLAMBAT BAYAR ({})", format_idr(overdue_total)),
            "url": "/notifications?tab=overdue"
        }));
    }
    for (days_late, amount, oid, doc_no, cname) in overdue_alerts.into_iter().take(5) {
        items.push(serde_json::json!({
            "kind": "overdue_item",
            "label": format!("{doc_no} — {cname} (Telat {days_late} hari • {})", format_idr(amount)),
            "url": format!("/orders/{oid}")
        }));
    }
    if pending_acc > 0 {
        items.push(serde_json::json!({
            "kind": "approval",
            "label": format!("{pending_acc} penawaran menunggu ACC Owner"),
            "url": "/notifications?tab=approval"
        }));
    }
    if unpaid_not_due > 0 {
        items.push(serde_json::json!({
            "kind": "unpaid",
            "label": format!("{unpaid_not_due} invoice customer belum lunas"),
            "url": "/notifications?tab=unpaid"
        }));
    }
    if unpaid_ap > 0 {
        items.push(serde_json::json!({
            "kind": "payables",
            "label": format!("{unpaid_ap} tagihan supplier belum lunas"),
            "url": "/notifications?tab=payables"
        }));
    }
    let total = overdue_count + pending_acc + unpaid_not_due + unpaid_ap;
    Json(serde_json::json!({
        "total": total,
        "overdue_count": overdue_count,
        "overdue_total": overdue_total,
        "pending_acc": pending_acc,
        "unpaid_inv": unpaid_not_due,
        "unpaid_ap": unpaid_ap,
        "items": items
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct NotificationsQuery {
    pub tab: Option<String>,
}

pub async fn notifications_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<NotificationsQuery>,
) -> Response {
    use sqlx::Row;

    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let active_tab = match q.tab.as_deref().unwrap_or("all") {
        "overdue" => "overdue",
        "approval" => "approval",
        "unpaid" => "unpaid",
        "payables" => "payables",
        "birthday" => "birthday",
        "activity" => "activity",
        _ => "all",
    }
    .to_string();

    let today = Utc::now().date_naive();
    let default_terms = company.payment_terms_days.max(0);

    // 1. Unpaid Customer Invoices (split into Overdue vs Running based on each customer's payment_terms_days)
    let inv_rows = sqlx::query(
        "SELECT o.id, COALESCE(o.invoice_no, o.quotation_no) AS doc_no,
                o.po_number, c.name AS customer_name, c.pic_name,
                COALESCE(NULLIF(c.pic_phone,''), c.phone) AS primary_phone,
                COALESCE(c.alt_phone, '') AS alt_phone,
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
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();

    let mut overdue_items: Vec<(i64, NotificationRow)> = Vec::new();
    let mut unpaid_items: Vec<(i64, NotificationRow)> = Vec::new();
    let mut overdue_total: i64 = 0;

    for r in inv_rows {
        let oid: String = r.get("id");
        let doc_no: String = r.get("doc_no");
        let po_no: String = r.get("po_number");
        let cname: String = r.get("customer_name");
        let pic_name: String = r.get("pic_name");
        let primary_phone: String = r.get("primary_phone");
        let alt_phone: String = r.get("alt_phone");
        let ref_date: String = r.get("ref_date");
        let amount: i64 = r.get("amount");
        let cust_terms: Option<i32> = r.try_get("cust_terms").ok().flatten();
        let terms_days = cust_terms.unwrap_or(default_terms).max(0);
        let terms_lbl = if terms_days <= 0 {
            "COD / Tunai".to_string()
        } else {
            format!("NET {terms_days} Hari")
        };

        let parsed = NaiveDate::parse_from_str(&ref_date, "%Y-%m-%d").ok();
        let due_dt = parsed.map(|d| d + chrono::Duration::days(terms_days as i64));
        let due_str_id = due_dt
            .map(|d| d.format("%d-%m-%Y").to_string())
            .unwrap_or_else(|| "-".to_string());
        let diff_days = due_dt.map(|d| (today - d).num_days()).unwrap_or(0);
        let ref_id = selvy_domain::format_ddmmyyyy(&ref_date);
        let greet = if pic_name.trim().is_empty() {
            format!("Halo Bapak/Ibu {cname},")
        } else {
            format!("Halo Bapak/Ibu {} ({cname}),", pic_name.trim())
        };

        if diff_days > 0 {
            overdue_total += amount;
            let wa_msg = format!(
                "{greet}\n\nKami dari *{}* mengingatkan bahwa tagihan Invoice *{doc_no}* (PO: {po_no}) sebesar *{}* telah melewati jatuh tempo pada tanggal *{due_str_id}* (terlambat *{diff_days} hari*, termin {terms_lbl}).\n\nMohon konfirmasi jadwal pembayarannya. Terima kasih atas kerjasamanya.",
                company.company_name,
                format_idr(amount)
            );
            overdue_items.push((
                diff_days,
                NotificationRow {
                    category: "overdue".into(),
                    severity: "danger".into(),
                    badge: format!("TERLAMBAT {diff_days} HARI"),
                    title: format!("{doc_no} — {cname}"),
                    subtitle: format!(
                        "Jatuh tempo: {due_str_id} ({terms_lbl}) • Tgl Invoice: {ref_id}"
                    ),
                    meta: if po_no.is_empty() {
                        String::new()
                    } else {
                        format!("No. PO: {po_no}")
                    },
                    amount_label: format_idr(amount),
                    href: format!("/orders/{oid}"),
                    action_label: "Buka Invoice".into(),
                    wa_phone: primary_phone,
                    wa_alt_phone: alt_phone,
                    wa_message: wa_msg,
                },
            ));
        } else {
            let days_left = (-diff_days).max(0);
            let wa_msg = format!(
                "{greet}\n\nKami dari *{}* menginformasikan status tagihan Invoice *{doc_no}* sebesar *{}* dengan jatuh tempo *{due_str_id}* ({terms_lbl}). Terima kasih.",
                company.company_name,
                format_idr(amount)
            );
            let badge = if days_left == 0 {
                "Jatuh Tempo Hari Ini".to_string()
            } else {
                format!("Jatuh Tempo H-{days_left}")
            };
            unpaid_items.push((
                days_left,
                NotificationRow {
                    category: "unpaid".into(),
                    severity: if days_left <= 3 {
                        "warn".into()
                    } else {
                        "info".into()
                    },
                    badge,
                    title: format!("{doc_no} — {cname}"),
                    subtitle: format!(
                        "Jatuh tempo: {due_str_id} ({terms_lbl}) • Tgl Invoice: {ref_id}"
                    ),
                    meta: if po_no.is_empty() {
                        String::new()
                    } else {
                        format!("No. PO: {po_no}")
                    },
                    amount_label: format_idr(amount),
                    href: format!("/orders/{oid}"),
                    action_label: "Lihat Order".into(),
                    wa_phone: primary_phone,
                    wa_alt_phone: alt_phone,
                    wa_message: wa_msg,
                },
            ));
        }
    }
    overdue_items.sort_by_key(|a| std::cmp::Reverse(a.0));
    unpaid_items.sort_by_key(|a| a.0);

    // 2. Pending Owner Approvals
    let acc_rows = sqlx::query(
        "SELECT o.id, o.quotation_no, o.order_date, o.grand_total, c.name AS customer_name
         FROM orders o
         JOIN customers c ON c.id = o.customer_id
         WHERE o.status IN ('DRAFT','QUOTATION_SENT')
           AND o.approval_status IN ('PENDING','PENDING_OWNER')
         ORDER BY o.order_date DESC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();

    let approval_items: Vec<NotificationRow> = acc_rows
        .into_iter()
        .map(|r| {
            let oid: String = r.get("id");
            let qno: String = r.get("quotation_no");
            let odate: String = r.get("order_date");
            let grand: i64 = r.get("grand_total");
            let cname: String = r.get("customer_name");
            NotificationRow {
                category: "approval".into(),
                severity: "warn".into(),
                badge: "MENUNGGU ACC OWNER".into(),
                title: format!("{qno} — {cname}"),
                subtitle: format!(
                    "Penawaran tanggal {} menunggu persetujuan Owner agar resmi.",
                    selvy_domain::format_ddmmyyyy(&odate)
                ),
                meta: String::new(),
                amount_label: format_idr(grand),
                href: format!("/orders/{oid}"),
                action_label: "Review & ACC".into(),
                wa_phone: String::new(),
                wa_alt_phone: String::new(),
                wa_message: String::new(),
            }
        })
        .collect();

    // 3. Unpaid Supplier Purchases (AP) — only visible if user can view reports/purchases
    let mut payable_items: Vec<NotificationRow> = Vec::new();
    if user.can_view_reports() || user.can_manage_products() {
        let ap_rows = sqlx::query(
            "SELECT id, purchase_no, supplier_name, purchase_date, remaining_amount
             FROM purchases
             WHERE status != 'CANCELLED' AND payment_status != 'PAID' AND remaining_amount > 0
             ORDER BY purchase_date ASC LIMIT 30",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap_or_default();
        for r in ap_rows {
            let pid: String = r.get("id");
            let pno: String = r.get("purchase_no");
            let sname: String = r.get("supplier_name");
            let pdate: String = r.get("purchase_date");
            let rem: i64 = r.get("remaining_amount");
            payable_items.push(NotificationRow {
                category: "payables".into(),
                severity: "warn".into(),
                badge: "HUTANG SUPPLIER".into(),
                title: format!("{pno} — {sname}"),
                subtitle: format!(
                    "Pembelian tanggal {} masih memiliki sisa kewajiban pembayaran.",
                    selvy_domain::format_ddmmyyyy(&pdate)
                ),
                meta: String::new(),
                amount_label: format_idr(rem),
                href: format!("/purchases/{pid}"),
                action_label: "Buka Pembelian".into(),
                wa_phone: String::new(),
                wa_alt_phone: String::new(),
                wa_message: String::new(),
            });
        }
    }

    // 4. Upcoming PIC Birthdays (current month)
    let month_mm = format!("{:02}", today.month());
    let bday_rows = sqlx::query(
        "SELECT name, pic_name, COALESCE(NULLIF(pic_phone,''), phone) AS primary_phone,
                COALESCE(alt_phone,'') AS alt_phone, pic_birthday
         FROM customers
         WHERE is_active = 1 AND pic_birthday IS NOT NULL AND pic_birthday != ''
           AND (substr(pic_birthday, 6, 2) = ? OR substr(pic_birthday, 4, 2) = ?)
         ORDER BY name ASC LIMIT 20",
    )
    .bind(&month_mm)
    .bind(&month_mm)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();

    let birthday_items: Vec<NotificationRow> = bday_rows
        .into_iter()
        .map(|r| {
            let cname: String = r.get("name");
            let pic: String = r.get("pic_name");
            let bday: String = r.get("pic_birthday");
            let phone: String = r.get("primary_phone");
            let alt: String = r.get("alt_phone");
            let who = if pic.trim().is_empty() {
                cname.clone()
            } else {
                format!("{} ({cname})", pic.trim())
            };
            let wa_msg = format!(
                "Selamat Ulang Tahun Bapak/Ibu {who}! Semoga senantiasa diberikan kesehatan, keberkahan, dan kesuksesan selalu. Salam hangat dari kami, {}.",
                company.company_name
            );
            NotificationRow {
                category: "birthday".into(),
                severity: "info".into(),
                badge: "ULTAH PIC BULAN INI".into(),
                title: who,
                subtitle: format!("Tanggal lahir: {}", selvy_domain::format_ddmmyyyy(&bday)),
                meta: "Kesempatan menjaga relasi baik dengan PIC customer.".into(),
                amount_label: String::new(),
                href: "/customers".into(),
                action_label: "Lihat Customer".into(),
                wa_phone: phone,
                wa_alt_phone: alt,
                wa_message: wa_msg,
            }
        })
        .collect();

    // 5. Recent deduplicated transaction / activity notifications
    let recent_events = PushRepo::list_recent_events(&state.pool, 40)
        .await
        .unwrap_or_default();
    let activity_items: Vec<NotificationRow> = recent_events
        .into_iter()
        .map(|ev| NotificationRow {
            category: "activity".into(),
            severity: ev.severity,
            badge: "AKTIVITAS".into(),
            title: ev.title,
            subtitle: ev.body,
            meta: selvy_domain::format_ddmmyyyy(&ev.created_at),
            amount_label: String::new(),
            href: if ev.url.is_empty() {
                "/notifications".into()
            } else {
                ev.url
            },
            action_label: "Buka".into(),
            wa_phone: String::new(),
            wa_alt_phone: String::new(),
            wa_message: String::new(),
        })
        .collect();

    let overdue_count = overdue_items.len();
    let approval_count = approval_items.len();
    let unpaid_count = unpaid_items.len();
    let payables_count = payable_items.len();
    let birthday_count = birthday_items.len();
    let activity_count = activity_items.len();
    let total_count = overdue_count
        + approval_count
        + unpaid_count
        + payables_count
        + birthday_count
        + activity_count;

    let mut all_items: Vec<NotificationRow> = Vec::with_capacity(total_count);
    all_items.extend(overdue_items.into_iter().map(|(_, row)| row));
    all_items.extend(approval_items);
    all_items.extend(unpaid_items.into_iter().map(|(_, row)| row));
    all_items.extend(payable_items);
    all_items.extend(birthday_items);
    all_items.extend(activity_items);

    let items: Vec<NotificationRow> = if active_tab == "all" {
        all_items
    } else {
        all_items
            .into_iter()
            .filter(|it| it.category == active_tab)
            .collect()
    };

    let push_sub_count = PushRepo::count_subscriptions(&state.pool, &user.id).await;

    HtmlTemplate(NotificationsTemplate {
        active_nav: "notifications",
        active_tab,
        user,
        company,
        items,
        total_count,
        overdue_count,
        approval_count,
        unpaid_count,
        payables_count,
        birthday_count,
        activity_count,
        overdue_total,
        push_sub_count,
    })
    .into_response()
}

const PWA_ICON_192: &[u8] = include_bytes!("../assets/icon-192.png");
const PWA_ICON_512: &[u8] = include_bytes!("../assets/icon-512.png");

pub async fn pwa_icon_192() -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=604800"),
        ],
        PWA_ICON_192,
    )
        .into_response()
}

const OWNER_SIGNATURE_SVG: &str = include_str!("../assets/owner-signature.svg");

pub async fn pwa_icon_512() -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=604800"),
        ],
        PWA_ICON_512,
    )
        .into_response()
}

fn decode_image_data_url(data_url: &str) -> Option<(&'static str, Vec<u8>)> {
    use base64::Engine as _;
    let trimmed = data_url.trim();
    let (meta, b64) = trimmed.split_once(";base64,")?;
    let mime = meta.strip_prefix("data:")?;
    let ct = match mime {
        "image/png" => "image/png",
        "image/jpeg" | "image/jpg" => "image/jpeg",
        "image/webp" => "image/webp",
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    Some((ct, bytes))
}

pub async fn owner_signature_svg(State(state): State<AppState>) -> Response {
    if let Ok(company) = SettingsRepo::get_company(&state.pool).await
        && let Some((ct, bytes)) = decode_image_data_url(&company.signature_data_url)
    {
        return (
            [
                (header::CONTENT_TYPE, ct.to_string()),
                (header::CACHE_CONTROL, "no-cache".to_string()),
            ],
            bytes,
        )
            .into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        OWNER_SIGNATURE_SVG,
    )
        .into_response()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

const DEFAULT_COMPANY_LOGO_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">
  <rect x="6" y="6" width="108" height="108" rx="22" fill="#0f172a"/>
  <rect x="12" y="12" width="96" height="96" rx="17" fill="none" stroke="rgba(255,255,255,0.22)" stroke-width="1.5"/>
  <path d="M60 26 C44 26 35 35 35 46 C35 54 41 59 50 61 C39 64 33 71 33 80 C33 91 44 98 60 98 C76 98 87 91 87 80 C87 71 81 64 70 61 C79 59 85 54 85 46 C85 35 76 26 60 26 Z M60 36 C68 36 73 40 73 46 C73 52 68 56 60 56 C52 56 47 52 47 46 C47 40 52 36 60 36 Z M60 66 C70 66 75 71 75 79 C75 86 69 89 60 89 C51 89 45 86 45 79 C45 71 50 66 60 66 Z" fill="#ffffff"/>
  <path d="M77 25 L95 25 L86 41 Z" fill="#f59e0b"/>
</svg>"##;

pub async fn company_logo_image(State(state): State<AppState>) -> Response {
    if let Ok(company) = SettingsRepo::get_company(&state.pool).await
        && let Some((ct, bytes)) = decode_image_data_url(&company.logo_data_url)
    {
        return (
            [
                (header::CONTENT_TYPE, ct.to_string()),
                (header::CACHE_CONTROL, "no-cache".to_string()),
            ],
            bytes,
        )
            .into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        DEFAULT_COMPANY_LOGO_SVG,
    )
        .into_response()
}

pub async fn company_stamp_svg(State(state): State<AppState>) -> Response {
    let logo_url = SettingsRepo::get_company(&state.pool)
        .await
        .map(|c| c.logo_data_url)
        .unwrap_or_default();

    // Pure transparent liquid-blue rubber stamp following the exact design of the company logo
    let svg = if !logo_url.trim().is_empty() && logo_url.trim().starts_with("data:image/") {
        let esc_url = xml_escape(logo_url.trim());
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 220 220" width="220" height="220">
  <defs>
    <filter id="liquidBlueStamp" color-interpolation-filters="sRGB" x="-6%" y="-6%" width="112%" height="112%">
      <feColorMatrix type="matrix" values="
        0      0      0      0  0.08
        0      0      0      0  0.27
        0      0      0      0  0.78
       -0.30  -0.59  -0.11   1  0" result="blueInk"/>
      <feComponentTransfer in="blueInk" result="crispInk">
        <feFuncA type="table" tableValues="0 0 0.36 0.64 0.76 0.80 0.82"/>
      </feComponentTransfer>
      <feTurbulence type="fractalNoise" baseFrequency="0.65" numOctaves="2" seed="11" result="noise"/>
      <feColorMatrix in="noise" type="matrix" values="
        0 0 0 0 0
        0 0 0 0 0
        0 0 0 0 0
        0 0 0 0.20 0.80" result="inkMask"/>
      <feComposite in="crispInk" in2="inkMask" operator="in"/>
    </filter>
  </defs>
  <image href="{esc_url}" x="10" y="10" width="200" height="200" preserveAspectRatio="xMidYMid meet" filter="url(#liquidBlueStamp)"/>
</svg>"##
        )
    } else {
        // Default logo design directly styled as transparent liquid-blue stamp ink
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120" width="220" height="220">
  <defs>
    <filter id="liquidBlueDefault" color-interpolation-filters="sRGB" x="-6%" y="-6%" width="112%" height="112%">
      <feTurbulence type="fractalNoise" baseFrequency="0.7" numOctaves="2" seed="11" result="noise"/>
      <feColorMatrix in="noise" type="matrix" values="
        0 0 0 0 0
        0 0 0 0 0
        0 0 0 0 0
        0 0 0 0.20 0.80" result="inkMask"/>
      <feComposite in="SourceGraphic" in2="inkMask" operator="in"/>
    </filter>
  </defs>
  <g filter="url(#liquidBlueDefault)" fill="none" stroke="#1446c8" opacity="0.80">
    <rect x="8" y="8" width="104" height="104" rx="22" stroke-width="5.5"/>
    <rect x="15" y="15" width="90" height="90" rx="16" stroke-width="1.6" stroke-dasharray="4 2.5"/>
    <path d="M60 26 C44 26 35 35 35 46 C35 54 41 59 50 61 C39 64 33 71 33 80 C33 91 44 98 60 98 C76 98 87 91 87 80 C87 71 81 64 70 61 C79 59 85 54 85 46 C85 35 76 26 60 26 Z M60 36 C68 36 73 40 73 46 C73 52 68 56 60 56 C52 56 47 52 47 46 C47 40 52 36 60 36 Z M60 66 C70 66 75 71 75 79 C75 86 69 89 60 89 C51 89 45 86 45 79 C45 71 50 66 60 66 Z" fill="#1446c8" stroke="none"/>
    <path d="M77 25 L95 25 L86 41 Z" fill="#1446c8" stroke="none"/>
  </g>
</svg>"##
            .to_string()
    };

    (
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        svg,
    )
        .into_response()
}

pub async fn pwa_manifest(State(state): State<AppState>) -> Response {
    let company_name = SettingsRepo::get_company(&state.pool)
        .await
        .map(|c| c.company_name)
        .unwrap_or_else(|_| "PT. SILEM DELAPAN JAYA".to_string());
    let manifest = serde_json::json!({
        "name": format!("{company_name} — Sistem ERP"),
        "short_name": "Silem ERP",
        "description": "Aplikasi ERP B2B untuk Penawaran, PO, Surat Jalan, Invoice, Pembelian, dan Piutang.",
        "start_url": "/",
        "scope": "/",
        "display": "standalone",
        "orientation": "portrait-primary",
        "background_color": "#f4f6f9",
        "theme_color": "#0b5ed7",
        "lang": "id-ID",
        "icons": [
            { "src": "/icon-192.png", "sizes": "192x192", "type": "image/png", "purpose": "any maskable" },
            { "src": "/icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "any maskable" }
        ]
    });
    (
        [
            (
                header::CONTENT_TYPE,
                "application/manifest+json; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        manifest.to_string(),
    )
        .into_response()
}

pub async fn pwa_sw() -> Response {
    const SW_JS: &str = r#"const CACHE_NAME = 'silem-erp-v2';
const STATIC_ASSETS = ['/manifest.webmanifest', '/icon-192.png', '/icon-512.png'];

self.addEventListener('install', (event) => {
  event.waitUntil(
    caches.open(CACHE_NAME).then((cache) => cache.addAll(STATIC_ASSETS)).catch(() => {})
  );
  self.skipWaiting();
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches.keys().then((keys) =>
      Promise.all(keys.filter((k) => k !== CACHE_NAME).map((k) => caches.delete(k)))
    )
  );
  self.clients.claim();
});

self.addEventListener('fetch', (event) => {
  const req = event.request;
  if (req.method !== 'GET') return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;
  if (STATIC_ASSETS.includes(url.pathname)) {
    event.respondWith(caches.match(req).then((hit) => hit || fetch(req)));
    return;
  }
  event.respondWith(
    fetch(req).catch(() =>
      caches.match(req).then((hit) => hit || new Response(
        '<!doctype html><html lang="id"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Offline</title><style>body{font-family:sans-serif;padding:28px;text-align:center;color:#0f172a;background:#f4f6f9}.box{max-width:380px;margin:60px auto;background:#fff;padding:24px;border-radius:12px;border:1px solid #e2e8f0}button{margin-top:14px;padding:10px 18px;border-radius:8px;border:none;background:#0b5ed7;color:#fff;font-weight:700;cursor:pointer}</style></head><body><div class="box"><h2>Koneksi Terputus</h2><p>Pastikan internet HP/PC Anda aktif lalu muat ulang halaman.</p><button onclick="location.reload()">Coba Lagi</button></div></body></html>',
        { status: 503, headers: { 'Content-Type': 'text/html; charset=utf-8' } }
      ))
    )
  );
});

self.addEventListener('push', (event) => {
  let payload = { title: 'PT. SILEM DELAPAN JAYA', body: 'Ada pembaruan transaksi terbaru.', url: '/notifications', tag: 'silem-default' };
  if (event.data) {
    try {
      const parsed = event.data.json();
      payload = Object.assign(payload, parsed || {});
    } catch (e) {
      payload.body = event.data.text() || payload.body;
    }
  }
  event.waitUntil(
    self.registration.showNotification(payload.title, {
      body: payload.body,
      icon: '/icon-192.png',
      badge: '/icon-192.png',
      tag: payload.tag || 'silem-default',
      renotify: false,
      data: { url: payload.url || '/notifications' }
    })
  );
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const targetUrl = (event.notification.data && event.notification.data.url) || '/notifications';
  event.waitUntil(
    clients.matchAll({ type: 'window', includeUncontrolled: true }).then((list) => {
      for (const client of list) {
        if ('focus' in client) {
          client.navigate(targetUrl);
          return client.focus();
        }
      }
      return clients.openWindow(targetUrl);
    })
  );
});
"#;
    (
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-cache"),
            (
                header::HeaderName::from_static("service-worker-allowed"),
                "/",
            ),
        ],
        SW_JS,
    )
        .into_response()
}

pub async fn api_push_vapid_key(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
) -> Response {
    match PushRepo::ensure_vapid_keys(&state.pool).await {
        Ok((_, pub_key)) => Json(serde_json::json!({ "public_key": pub_key })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct PushSubscribeBody {
    pub endpoint: String,
    pub keys: PushSubKeys,
}

#[derive(Deserialize)]
pub struct PushSubKeys {
    pub p256dh: String,
    pub auth: String,
}

pub async fn api_push_subscribe(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<PushSubscribeBody>,
) -> Response {
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    match PushRepo::upsert_subscription(
        &state.pool,
        &user.id,
        &body.endpoint,
        &body.keys.p256dh,
        &body.keys.auth,
        ua,
    )
    .await
    {
        Ok(()) => {
            let count = PushRepo::count_subscriptions(&state.pool, &user.id).await;
            Json(serde_json::json!({ "ok": true, "subscriptions": count })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct PushUnsubscribeBody {
    pub endpoint: String,
}

pub async fn api_push_unsubscribe(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Json(body): Json<PushUnsubscribeBody>,
) -> Response {
    let _ = PushRepo::delete_subscription(&state.pool, &body.endpoint).await;
    Json(serde_json::json!({ "ok": true })).into_response()
}

pub async fn api_push_test(AuthUser(user): AuthUser, State(state): State<AppState>) -> Response {
    let company_name = SettingsRepo::get_company(&state.pool)
        .await
        .map(|c| c.company_name)
        .unwrap_or_else(|_| "PT. SILEM DELAPAN JAYA".to_string());
    match PushRepo::send_test_push(&state.pool, &user.id, &company_name).await {
        Ok(sent) => Json(serde_json::json!({ "ok": true, "sent": sent })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

// ============================================================================
// ONLINE SUPPLIER INQUIRY / RFQ PORTAL (Internal Management + Isolated Public Form)
// ============================================================================

fn resolve_public_base_url(headers: &HeaderMap) -> String {
    if let Ok(base) = std::env::var("SELVY_PUBLIC_BASE_URL")
        && !base.trim().is_empty()
    {
        return base.trim_end_matches('/').to_string();
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost:8080");
    format!("{proto}://{host}")
}

#[derive(Deserialize)]
pub struct FlashOnlyQuery {
    pub flash: Option<String>,
}

pub async fn purchase_inquiries_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<FlashOnlyQuery>,
) -> Response {
    if !user.can_manage_products() && !user.can_view_reports() && !user.can_view_cost_and_profit() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka Inquiry / Permintaan Harga Supplier",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let inquiries = SupplierInquiryRepo::list(&state.pool)
        .await
        .unwrap_or_default();

    HtmlTemplate(PurchaseInquiriesTemplate {
        active_nav: "purchases_inquiries",
        user,
        company,
        inquiries,
        flash: q.flash,
    })
    .into_response()
}

pub async fn purchase_inquiry_new_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<FlashOnlyQuery>,
) -> Response {
    if !user.can_manage_products() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuat Inquiry / Permintaan Harga Supplier",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let suppliers = SupplierRepo::list(&state.pool, None)
        .await
        .unwrap_or_default();
    let products = ProductRepo::list(&state.pool, None, 2_000)
        .await
        .unwrap_or_default();
    let units = SettingsRepo::list_units(&state.pool)
        .await
        .unwrap_or_default();
    let catalog_json = serde_json::to_string(&products).unwrap_or_else(|_| "[]".to_string());
    let units_json = serde_json::to_string(&units).unwrap_or_else(|_| "[]".to_string());
    let today = Utc::now().format("%Y-%m-%d").to_string();

    HtmlTemplate(PurchaseInquiryNewTemplate {
        active_nav: "purchases_inquiries",
        user,
        company,
        suppliers,
        catalog_json,
        units_json,
        today,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct CreateInquiryItemJson {
    pub product_id: Option<String>,
    pub product_name: String,
    pub unit_code: String,
    pub requested_qty: f64,
    #[serde(default)]
    pub item_note: String,
}

#[derive(Deserialize)]
pub struct CreateInquiryForm {
    pub title: String,
    pub inquiry_date: String,
    #[serde(default)]
    pub deadline_date: String,
    #[serde(default)]
    pub notes: String,
    pub items_json: String,
    #[serde(default)]
    pub supplier_ids_json: String,
    #[serde(default)]
    pub invite_all_suppliers: Option<String>,
}

pub async fn purchase_inquiry_create(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<CreateInquiryForm>,
) -> Response {
    if !user.can_manage_products() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuat Inquiry / Permintaan Harga Supplier",
        )
            .into_response();
    }

    let parsed_items: Vec<CreateInquiryItemJson> = match serde_json::from_str(&f.items_json) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("Format item tidak valid: {e}"),
            )
                .into_response();
        }
    };
    let supplier_ids: Vec<String> = serde_json::from_str(&f.supplier_ids_json).unwrap_or_default();
    let invite_all = f
        .invite_all_suppliers
        .as_deref()
        .map(|s| matches!(s, "1" | "true" | "on" | "yes"))
        .unwrap_or(false);

    let input = CreateInquiryInput {
        title: f.title,
        inquiry_date: f.inquiry_date,
        deadline_date: f.deadline_date,
        notes: f.notes,
        items: parsed_items
            .into_iter()
            .map(|it| CreateInquiryItemInput {
                product_id: it.product_id,
                product_name: it.product_name,
                unit_code: it.unit_code,
                requested_qty: it.requested_qty,
                item_note: it.item_note,
            })
            .collect(),
        supplier_ids,
        invite_all_suppliers: invite_all,
    };

    match SupplierInquiryRepo::create_inquiry(&state.pool, input, &user.full_name).await {
        Ok(id) => {
            let _ = AuditRepo::log(
                &state.pool,
                "INQUIRY",
                &id,
                "CREATE_INQUIRY",
                Some(&user.id),
                &user.full_name,
                serde_json::json!({ "id": id }),
            )
            .await;
            Redirect::to(&format!(
                "/purchases/inquiries/{id}?flash=Inquiry+berhasil+dibuat.+Bagikan+link+publik+masing-masing+supplier+di+bawah."
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/purchases/inquiries/new?flash={}",
            wa_percent_encode(&format!("Gagal membuat inquiry: {e}"))
        ))
        .into_response(),
    }
}

pub async fn purchase_inquiry_detail_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<FlashOnlyQuery>,
) -> Response {
    if !user.can_manage_products() && !user.can_view_reports() && !user.can_view_cost_and_profit() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka detail Inquiry Supplier",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let base_url = resolve_public_base_url(&headers);
    let Some(detail) =
        SupplierInquiryRepo::get_detail(&state.pool, &id, &base_url, &company.company_name)
            .await
            .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Inquiry tidak ditemukan").into_response();
    };

    let invited_ids: std::collections::HashSet<String> = detail
        .invites
        .iter()
        .map(|v| v.supplier_id.clone())
        .collect();
    let uninvited_suppliers: Vec<_> = SupplierRepo::list(&state.pool, None)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|s| !invited_ids.contains(&s.id))
        .collect();

    HtmlTemplate(PurchaseInquiryDetailTemplate {
        active_nav: "purchases_inquiries",
        user,
        company,
        detail,
        uninvited_suppliers,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct AddInquiryInviteForm {
    pub supplier_id: String,
}

pub async fn purchase_inquiry_add_invite(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(f): Form<AddInquiryInviteForm>,
) -> Response {
    if !user.can_manage_products() {
        return (StatusCode::FORBIDDEN, "Tidak memiliki izin").into_response();
    }
    if f.supplier_id.trim().is_empty() {
        return Redirect::to(&format!("/purchases/inquiries/{id}")).into_response();
    }
    match SupplierInquiryRepo::add_invite(&state.pool, &id, f.supplier_id.trim()).await {
        Ok(_) => Redirect::to(&format!(
            "/purchases/inquiries/{id}?flash=Supplier+berhasil+ditambahkan+dan+link+publik+dibuat"
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!(
            "/purchases/inquiries/{id}?flash={}",
            wa_percent_encode(&format!("Gagal menambahkan supplier: {e}"))
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct SetInquiryStatusForm {
    pub status: String,
}

pub async fn purchase_inquiry_set_status(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(f): Form<SetInquiryStatusForm>,
) -> Response {
    if !user.can_manage_products() {
        return (StatusCode::FORBIDDEN, "Tidak memiliki izin").into_response();
    }
    let _ = SupplierInquiryRepo::set_status(&state.pool, &id, &f.status).await;
    let msg = if f.status.eq_ignore_ascii_case("CLOSED") {
        "Inquiry+ditutup+(link+publik+supplier+tidak+menerima+edit+lagi)"
    } else {
        "Inquiry+dibuka+kembali"
    };
    Redirect::to(&format!("/purchases/inquiries/{id}?flash={msg}")).into_response()
}

#[derive(Deserialize)]
pub struct PublicRfqQuery {
    pub submitted: Option<String>,
    pub err: Option<String>,
}

/// Public isolated supplier form — NO authentication required, NEVER exposes other suppliers or comparisons.
pub async fn public_rfq_page(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Query(q): Query<PublicRfqQuery>,
) -> Response {
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let Some(rfq) = SupplierInquiryRepo::get_public_by_token(&state.pool, &token)
        .await
        .unwrap_or(None)
    else {
        return (
            StatusCode::NOT_FOUND,
            "Link permintaan harga (RFQ) tidak ditemukan atau tidak valid.",
        )
            .into_response();
    };

    HtmlTemplate(PublicRfqTemplate {
        company,
        rfq,
        submitted: q.submitted.as_deref() == Some("1"),
        error_msg: q.err,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct PublicRfqItemJson {
    pub inquiry_item_id: String,
    #[serde(default)]
    pub unit_price: i64,
    #[serde(default)]
    pub bulk_min_qty: f64,
    #[serde(default)]
    pub bulk_discount_pct: String,
    #[serde(default)]
    pub bulk_discount_amount: i64,
    #[serde(default)]
    pub notes: String,
}

#[derive(Deserialize)]
pub struct PublicRfqSubmitForm {
    #[serde(default)]
    pub supplier_pic_name: String,
    #[serde(default)]
    pub supplier_notes: String,
    pub responses_json: String,
}

pub async fn public_rfq_submit(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Form(f): Form<PublicRfqSubmitForm>,
) -> Response {
    let parsed: Vec<PublicRfqItemJson> = match serde_json::from_str(&f.responses_json) {
        Ok(v) => v,
        Err(e) => {
            return Redirect::to(&format!(
                "/rfq/{token}?err={}",
                wa_percent_encode(&format!("Format data harga tidak valid: {e}"))
            ))
            .into_response();
        }
    };

    let input = SubmitRfqResponseInput {
        supplier_pic_name: f.supplier_pic_name,
        supplier_notes: f.supplier_notes,
        items: parsed
            .into_iter()
            .map(|r| SubmitRfqItemInput {
                inquiry_item_id: r.inquiry_item_id,
                unit_price: r.unit_price,
                bulk_min_qty: r.bulk_min_qty,
                bulk_discount_bps: parse_percent_to_bps(&r.bulk_discount_pct),
                bulk_discount_amount: r.bulk_discount_amount,
                notes: r.notes,
            })
            .collect(),
    };

    match SupplierInquiryRepo::submit_public_response(&state.pool, &token, input).await {
        Ok(summary) => {
            // Emit internal notification + background Web Push (anti-spam per inquiry+supplier+count)
            let dedup_key = format!(
                "rfq_submit:{}:{}:{}",
                summary.inquiry_id,
                summary.supplier_id,
                Utc::now().format("%Y%m%d%H%M")
            );
            let _ = PushRepo::emit_event(
                &state.pool,
                &dedup_key,
                "rfq_response",
                "info",
                &format!("Penawaran Harga Masuk: {}", summary.supplier_name),
                &format!(
                    "{} mengisi {} item pada {} (otomatis masuk Perbandingan Harga Toko).",
                    summary.supplier_name, summary.quoted_items_count, summary.rfq_no
                ),
                &format!("/purchases/inquiries/{}", summary.inquiry_id),
                &summary.supplier_name,
            )
            .await;

            Redirect::to(&format!("/rfq/{token}?submitted=1")).into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/rfq/{token}?err={}",
            wa_percent_encode(&e.to_string())
        ))
        .into_response(),
    }
}

// ============================================================================
// ENTERPRISE STOCK MANAGEMENT, KARTU STOK (IMMUTABLE LEDGER) & STOCK ADJUSTMENT
// ============================================================================

#[derive(Deserialize)]
pub struct StockPageQuery {
    pub tab: Option<String>,
    pub status: Option<String>,
    pub q: Option<String>,
    pub product_id: Option<String>,
    pub voucher_type: Option<String>,
    pub flash: Option<String>,
}

pub async fn stock_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<StockPageQuery>,
) -> Response {
    let can_view = user.can_manage_products()
        || user.can_manage_delivery()
        || user.can_view_reports()
        || user.can_view_cost_and_profit();
    if !can_view {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka Manajemen Stok",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let active_tab = match q.tab.as_deref() {
        Some("ledger") => "ledger",
        _ => "overview",
    }
    .to_string();
    let status_filter = q.status.unwrap_or_default();
    let search_query = q.q.unwrap_or_default();
    let product_filter = q.product_id.unwrap_or_default();
    let voucher_filter = q.voucher_type.unwrap_or_default();

    let summary = StockRepo::summary(&state.pool).await.unwrap_or_default();
    let all_products = ProductRepo::list(&state.pool, None, 5_000)
        .await
        .unwrap_or_default();

    let q_lower = search_query.trim().to_lowercase();
    let products: Vec<_> = all_products
        .iter()
        .filter(|p| {
            let match_q = q_lower.is_empty()
                || p.name.to_lowercase().contains(&q_lower)
                || p.sku.to_lowercase().contains(&q_lower)
                || p.unit_code.to_lowercase().contains(&q_lower);
            let match_status = match status_filter.as_str() {
                "low" => p.stock_status_code() == "LOW",
                "out" => p.stock_status_code() == "OUT",
                "ok" => p.stock_status_code() == "OK",
                "non_stock" => p.stock_status_code() == "NON_STOCK",
                _ => true,
            };
            match_q && match_status
        })
        .cloned()
        .collect();

    let ledger = if active_tab == "ledger" {
        StockRepo::list_ledger(
            &state.pool,
            &StockLedgerFilter {
                product_id: if product_filter.is_empty() {
                    None
                } else {
                    Some(product_filter.clone())
                },
                voucher_type: if voucher_filter.is_empty() {
                    None
                } else {
                    Some(voucher_filter.clone())
                },
                search: if search_query.is_empty() {
                    None
                } else {
                    Some(search_query.clone())
                },
                limit: 300,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default()
    } else {
        Vec::new()
    };

    let can_view_cost = user.can_view_cost_and_profit();
    let can_adjust = user.can_manage_products() || user.can_manage_delivery();

    HtmlTemplate(StockOverviewTemplate {
        active_nav: "stock",
        active_tab,
        status_filter,
        search_query,
        product_filter,
        voucher_filter,
        user,
        company,
        summary,
        products,
        all_products,
        ledger,
        can_view_cost,
        can_adjust,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct StockSettingsForm {
    pub product_id: String,
    pub min_stock_qty: String,
    #[serde(default)]
    pub track_stock: Option<String>,
}

pub async fn stock_update_settings(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<StockSettingsForm>,
) -> Response {
    if !user.can_manage_products() && !user.can_manage_delivery() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin mengubah pengaturan stok",
        )
            .into_response();
    }
    let min_qty = f
        .min_stock_qty
        .trim()
        .replace(',', ".")
        .parse::<f64>()
        .unwrap_or(0.0)
        .max(0.0);
    let track = f
        .track_stock
        .as_deref()
        .map(|s| !matches!(s.trim(), "0" | "false" | "no"))
        .unwrap_or(false);

    match StockRepo::update_product_stock_settings(&state.pool, f.product_id.trim(), min_qty, track)
        .await
    {
        Ok(()) => Redirect::to("/stock?flash=Pengaturan+batas+minimum+stok+berhasil+diperbarui")
            .into_response(),
        Err(e) => Redirect::to(&format!(
            "/stock?flash={}",
            wa_percent_encode(&format!("Gagal memperbarui stok minimum: {e}"))
        ))
        .into_response(),
    }
}

pub async fn stock_adjustments_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<FlashOnlyQuery>,
) -> Response {
    let can_view = user.can_manage_products()
        || user.can_manage_delivery()
        || user.can_view_reports()
        || user.can_view_cost_and_profit();
    if !can_view {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuka Stock Adjustment",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let adjustments = StockRepo::list_adjustments(&state.pool, 300)
        .await
        .unwrap_or_default();
    let can_view_cost = user.can_view_cost_and_profit();
    let can_adjust = user.can_manage_products() || user.can_manage_delivery();

    HtmlTemplate(StockAdjustmentsTemplate {
        active_nav: "stock_adjustments",
        user,
        company,
        adjustments,
        can_view_cost,
        can_adjust,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct StockAdjustmentNewQuery {
    pub product_id: Option<String>,
    pub adj_type: Option<String>,
    pub flash: Option<String>,
}

pub async fn stock_adjustment_new_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<StockAdjustmentNewQuery>,
) -> Response {
    if !user.can_manage_products() && !user.can_manage_delivery() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin membuat Stock Adjustment / Opname",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let can_view_cost = user.can_view_cost_and_profit();
    let mut products = ProductRepo::list(&state.pool, None, 5_000)
        .await
        .unwrap_or_default();
    if !can_view_cost {
        for p in &mut products {
            p.buy_price = 0;
        }
    }
    let products_json = serde_json::to_string(&products).unwrap_or_else(|_| "[]".to_string());
    let today = Utc::now().format("%Y-%m-%d").to_string();

    HtmlTemplate(StockAdjustmentNewTemplate {
        active_nav: "stock_adjustments",
        user,
        company,
        products_json,
        preselect_product_id: q.product_id.unwrap_or_default(),
        preselect_type: q.adj_type.unwrap_or_else(|| "OPNAME".to_string()),
        today,
        can_view_cost,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct CreateStockAdjItemJson {
    pub product_id: String,
    pub input_qty: f64,
    #[serde(default)]
    pub item_note: String,
}

#[derive(Deserialize)]
pub struct CreateStockAdjForm {
    pub adjustment_date: String,
    pub adjustment_type: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub notes: String,
    pub items_json: String,
}

pub async fn stock_adjustment_create(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<CreateStockAdjForm>,
) -> Response {
    if !user.can_manage_products() && !user.can_manage_delivery() {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin menyimpan Stock Adjustment",
        )
            .into_response();
    }
    let parsed: Vec<CreateStockAdjItemJson> = match serde_json::from_str(&f.items_json) {
        Ok(v) => v,
        Err(e) => {
            return Redirect::to(&format!(
                "/stock/adjustments/new?flash={}",
                wa_percent_encode(&format!("Format item adjustment tidak valid: {e}"))
            ))
            .into_response();
        }
    };

    let input = CreateStockAdjustmentInput {
        adjustment_date: f.adjustment_date,
        adjustment_type: f.adjustment_type,
        reason: f.reason,
        notes: f.notes,
        items: parsed
            .into_iter()
            .map(|it| CreateStockAdjustmentItemInput {
                product_id: it.product_id,
                input_qty: it.input_qty,
                item_note: it.item_note,
            })
            .collect(),
    };

    match StockRepo::create_adjustment(&state.pool, input, Some(&user.id), &user.full_name).await {
        Ok(detail) => {
            let dedup_key = format!("stock_adj:{}", detail.adjustment.id);
            let _ = PushRepo::emit_event(
                &state.pool,
                &dedup_key,
                "stock_adjustment",
                "info",
                &format!(
                    "Stock Adjustment {}: {}",
                    detail.adjustment.adjustment_no,
                    detail.adjustment.type_label()
                ),
                &format!(
                    "{} menyimpan penyesuaian stok untuk {} item ({}).",
                    user.full_name, detail.adjustment.total_items, detail.adjustment.reason
                ),
                &format!("/stock/adjustments/{}", detail.adjustment.id),
                &user.full_name,
            )
            .await;

            Redirect::to(&format!(
                "/stock/adjustments/{}?flash=Stock+Adjustment+berhasil+diposting+ke+Kartu+Stok",
                detail.adjustment.id
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&format!(
            "/stock/adjustments/new?flash={}",
            wa_percent_encode(&format!("Gagal menyimpan Stock Adjustment: {e}"))
        ))
        .into_response(),
    }
}

pub async fn stock_adjustment_detail_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<FlashOnlyQuery>,
) -> Response {
    let can_view = user.can_manage_products()
        || user.can_manage_delivery()
        || user.can_view_reports()
        || user.can_view_cost_and_profit();
    if !can_view {
        return (
            StatusCode::FORBIDDEN,
            "Role Anda tidak memiliki izin melihat detail Stock Adjustment",
        )
            .into_response();
    }
    let company = match load_company(&state.pool).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let Some(detail) = StockRepo::get_adjustment_detail(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (
            StatusCode::NOT_FOUND,
            "Dokumen Stock Adjustment tidak ditemukan",
        )
            .into_response();
    };
    let can_view_cost = user.can_view_cost_and_profit();

    HtmlTemplate(StockAdjustmentDetailTemplate {
        active_nav: "stock_adjustments",
        user,
        company,
        detail,
        can_view_cost,
        flash: q.flash,
    })
    .into_response()
}
