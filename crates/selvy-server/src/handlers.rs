use axum::{
    Form, Json,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use axum_extra::extract::{
    CookieJar,
    cookie::{Cookie, SameSite},
};
use chrono::{Datelike, NaiveDate, Utc};
use selvy_domain::{
    CreateOrderInput, CreateOrderItemInput, PaymentType, RecordPaymentInput, UserRole,
    format_date_id, parse_percent_to_bps,
};
use selvy_infra::{
    AuditRepo, AuthRepo, CustomerPriceRepo, CustomerRepo, DashboardRepo, OrderFilter, OrderRepo,
    ProductRepo, SettingsRepo, SyncLogRepo, export_orders_xlsx, generate_delivery_order_pdf,
    generate_invoice_pdf, generate_quotation_pdf, sync_backup_to_google_sheets,
};
use serde::Deserialize;

use crate::auth_mw::{AppState, AuthUser, SESSION_COOKIE_NAME};
use crate::views::*;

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
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "status": "error", "detail": e.to_string() })),
        ),
    }
}

pub async fn prometheus_metrics(State(state): State<AppState>) -> impl IntoResponse {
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
        "# TYPE selvy_orders_total gauge\nselvy_orders_total {orders_total}\n# TYPE selvy_customers_total gauge\nselvy_customers_total {customers_total}\n# TYPE selvy_products_total gauge\nselvy_products_total {products_total}\n# TYPE selvy_unpaid_ar_idr gauge\nselvy_unpaid_ar_idr {unpaid_ar}\n"
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        body,
    )
}

// ==================== AUTH ====================

pub async fn login_page(State(state): State<AppState>) -> impl IntoResponse {
    let company = SettingsRepo::get_company(&state.pool).await.ok();
    HtmlTemplate(LoginTemplate {
        error: None,
        company_name: company
            .as_ref()
            .map(|s| s.company_name.clone())
            .unwrap_or_else(|| "CV. KRISNA KARYA MANDIRI".to_string()),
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

pub async fn login_submit(
    State(state): State<AppState>,
    jar: CookieJar,
    Form(form): Form<LoginForm>,
) -> Response {
    match AuthRepo::authenticate(&state.pool, &form.username, &form.password).await {
        Ok(Some(user)) => match AuthRepo::create_session(&state.pool, &user.id, 72).await {
            Ok(token) => {
                let mut cookie = Cookie::new(SESSION_COOKIE_NAME, token);
                cookie.set_path("/");
                cookie.set_http_only(true);
                cookie.set_same_site(SameSite::Lax);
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
            let company = SettingsRepo::get_company(&state.pool).await.ok();
            HtmlTemplate(LoginTemplate {
                error: Some("Username atau password salah.".to_string()),
                company_name: company
                    .as_ref()
                    .map(|s| s.company_name.clone())
                    .unwrap_or_else(|| "CV. KRISNA KARYA MANDIRI".to_string()),
                theme_palette: company
                    .as_ref()
                    .map(|s| s.theme_palette.clone())
                    .unwrap_or_else(|| "cobalt-navy".to_string()),
                theme_custom_primary: company.map(|s| s.theme_custom_primary).unwrap_or_default(),
            })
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

#[derive(Deserialize, Default)]
pub struct DashboardQuery {
    pub year: Option<i32>,
    pub month: Option<u32>,
    pub flash: Option<String>,
}

pub async fn dashboard_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<DashboardQuery>,
) -> Response {
    let now = Utc::now() + chrono::Duration::hours(8);
    let year = q.year.unwrap_or_else(|| now.year());
    let month = q.month.unwrap_or_else(|| now.month()).clamp(1, 12);

    let company = match SettingsRepo::get_company(&state.pool).await {
        Ok(c) => c,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let overview = match DashboardRepo::get_overview(&state.pool, year, month).await {
        Ok(o) => o,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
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
        can_view_profit: user.role.can_view_cost_and_profit(),
        user,
        company,
        overview,
        max_monthly_rev,
        flash: q.flash,
    })
    .into_response()
}

// ==================== ORDERS ====================

#[derive(Deserialize, Default)]
pub struct OrdersQuery {
    pub status: Option<String>,
    pub payment: Option<String>,
    pub q: Option<String>,
}

pub async fn orders_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrdersQuery>,
) -> Response {
    let company = SettingsRepo::get_company(&state.pool).await.unwrap();
    let filter = OrderFilter {
        status: q.status.clone().filter(|s| !s.is_empty()),
        payment_status: q.payment.clone().filter(|s| !s.is_empty()),
        search: q.q.clone().filter(|s| !s.is_empty()),
        limit: Some(300),
        ..Default::default()
    };
    let orders = OrderRepo::list_orders(&state.pool, &filter)
        .await
        .unwrap_or_default();

    HtmlTemplate(OrdersTemplate {
        active_nav: "orders",
        user,
        company,
        orders,
        status_filter: q.status.unwrap_or_default(),
        payment_filter: q.payment.unwrap_or_default(),
        search_query: q.q.unwrap_or_default(),
    })
    .into_response()
}

pub async fn order_new_page(AuthUser(user): AuthUser, State(state): State<AppState>) -> Response {
    let company = SettingsRepo::get_company(&state.pool).await.unwrap();
    let customers = CustomerRepo::list(&state.pool, None)
        .await
        .unwrap_or_default();
    let products = CustomerPriceRepo::effective_catalog_for_customer(&state.pool, None)
        .await
        .unwrap_or_default();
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
    if !user.role.can_manage_orders() {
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
    let save_custom = form.save_custom_prices.is_some();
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
                unit_cost: r.unit_cost,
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
    Path(id): Path<String>,
    Query(q): Query<FlashQuery>,
) -> Response {
    let company = SettingsRepo::get_company(&state.pool).await.unwrap();
    let banks = SettingsRepo::list_bank_accounts(&state.pool)
        .await
        .unwrap_or_default();
    let Some(detail) = OrderRepo::get_detail(&state.pool, &id)
        .await
        .unwrap_or(None)
    else {
        return (StatusCode::NOT_FOUND, "Order tidak ditemukan").into_response();
    };

    HtmlTemplate(OrderDetailTemplate {
        active_nav: "orders",
        can_view_profit: user.role.can_view_cost_and_profit(),
        can_record_payment: user.role.can_record_payment(),
        current_tax_pct: bps_to_input_str(detail.order.tax_rate_bps),
        current_dp_pct: bps_to_input_str(detail.order.dp_percent_bps),
        user,
        company,
        detail,
        banks,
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
    pub po_number: String,
    pub po_received_at: String,
}

pub async fn order_receive_po(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<ReceivePoForm>,
) -> Response {
    match OrderRepo::record_po_received(
        &state.pool,
        &id,
        &form.po_number,
        &form.po_received_at,
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(_) => Redirect::to(&format!(
            "/orders/{id}?flash=PO+diterima.+Nomor+Invoice+%26+Surat+Jalan+otomatis+terbit"
        ))
        .into_response(),
        Err(e) => Redirect::to(&format!("/orders/{id}?flash=Error:+{e}")).into_response(),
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
pub struct DeliveryForm {
    pub delivery_date: Option<String>,
    pub delivered_at: Option<String>,
    pub receiver_name: Option<String>,
    pub delivery_notes: Option<String>,
}

pub async fn order_update_delivery(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<DeliveryForm>,
) -> Response {
    if !user.role.can_manage_delivery() {
        return (StatusCode::FORBIDDEN, "Akses ditolak").into_response();
    }
    match OrderRepo::update_delivery(
        &state.pool,
        &id,
        form.delivery_date.as_deref(),
        form.delivered_at.as_deref(),
        form.receiver_name.as_deref().unwrap_or(""),
        form.delivery_notes.as_deref().unwrap_or(""),
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(_) => Redirect::to(&format!("/orders/{id}?flash=Status+pengiriman+diperbarui"))
            .into_response(),
        Err(e) => Redirect::to(&format!("/orders/{id}?flash=Error:+{e}")).into_response(),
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
}

pub async fn order_record_payment(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<PaymentForm>,
) -> Response {
    if !user.role.can_record_payment() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya Owner/Finance yang dapat mencatat pembayaran",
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
    };
    match OrderRepo::record_payment(&state.pool, input, Some(&user.id), &user.full_name).await {
        Ok(_) => {
            Redirect::to(&format!("/orders/{id}?flash=Pembayaran+berhasil+dicatat")).into_response()
        }
        Err(e) => Redirect::to(&format!("/orders/{id}?flash=Error:+{e}")).into_response(),
    }
}

#[derive(Deserialize)]
pub struct CancelForm {
    pub reason: Option<String>,
}

pub async fn order_cancel(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<CancelForm>,
) -> Response {
    match OrderRepo::cancel_order(
        &state.pool,
        &id,
        form.reason.as_deref().unwrap_or(""),
        Some(&user.id),
        &user.full_name,
    )
    .await
    {
        Ok(_) => Redirect::to(&format!("/orders/{id}?flash=Order+dibatalkan")).into_response(),
        Err(e) => Redirect::to(&format!("/orders/{id}?flash=Error:+{e}")).into_response(),
    }
}

// ==================== PDF & PRINT PREVIEW ====================

pub async fn order_pdf(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Path((id, kind)): Path<(String, String)>,
) -> Response {
    let company = SettingsRepo::get_company(&state.pool).await.unwrap();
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
            generate_quotation_pdf(&detail, &company),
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
    Path((id, kind)): Path<(String, String)>,
) -> Response {
    let company = SettingsRepo::get_company(&state.pool).await.unwrap();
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

    HtmlTemplate(PrintDocTemplate {
        doc_kind,
        company,
        detail,
        banks,
        doc_date_str,
    })
    .into_response()
}

// ==================== CUSTOMERS ====================

#[derive(Deserialize, Default)]
pub struct SearchFlashQuery {
    pub q: Option<String>,
    pub flash: Option<String>,
}

pub async fn customers_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<SearchFlashQuery>,
) -> Response {
    let company = SettingsRepo::get_company(&state.pool).await.unwrap();
    let customers = CustomerRepo::list(&state.pool, q.q.as_deref())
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

pub async fn customer_price_save(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<CustomerPriceForm>,
) -> Response {
    if !user.role.can_manage_orders() {
        return (StatusCode::FORBIDDEN, "Akses ditolak").into_response();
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
    if !user.role.can_manage_orders() {
        return (StatusCode::FORBIDDEN, "Akses ditolak").into_response();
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
    pub pic_birthday: Option<String>,
    pub birthday_note: Option<String>,
}

pub async fn customer_save(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<CustomerForm>,
) -> Response {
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

// ==================== PRODUCTS ====================

pub async fn products_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<SearchFlashQuery>,
) -> Response {
    let company = SettingsRepo::get_company(&state.pool).await.unwrap();
    let products = ProductRepo::list(&state.pool, q.q.as_deref(), 200)
        .await
        .unwrap_or_default();
    let total_products = ProductRepo::count_active(&state.pool).await.unwrap_or(0);
    let units = SettingsRepo::list_units(&state.pool)
        .await
        .unwrap_or_default();
    HtmlTemplate(ProductsTemplate {
        active_nav: "products",
        can_view_profit: user.role.can_view_cost_and_profit(),
        user,
        company,
        products,
        total_products,
        units,
        search_query: q.q.unwrap_or_default(),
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
}

pub async fn product_save(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<ProductForm>,
) -> Response {
    match ProductRepo::upsert(
        &state.pool,
        f.id.as_deref(),
        f.sku.as_deref(),
        &f.name,
        &f.unit_code,
        f.sell_price,
        f.buy_price,
    )
    .await
    {
        Ok(p) => {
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

// ==================== REPORTS & EXPORT ====================

#[derive(Deserialize, Default)]
pub struct ReportQuery {
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub customer_id: Option<String>,
    pub mode: Option<String>, // po | prospect | unpaid
}

pub async fn reports_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<ReportQuery>,
) -> Response {
    let now = Utc::now() + chrono::Duration::hours(8);
    let date_from = q
        .date_from
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{:04}-01-01", now.year()));
    let date_to = q
        .date_to
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{:04}-12-31", now.year()));
    let mode = q.mode.unwrap_or_else(|| "po".to_string());
    let customer_id = q.customer_id.unwrap_or_default();

    let company = SettingsRepo::get_company(&state.pool).await.unwrap();
    let customers = CustomerRepo::list(&state.pool, None)
        .await
        .unwrap_or_default();
    let filter = OrderFilter {
        customer_id: if customer_id.is_empty() {
            None
        } else {
            Some(customer_id.clone())
        },
        date_from: Some(date_from.clone()),
        date_to: Some(date_to.clone()),
        po_only: mode == "po" || mode == "unpaid",
        payment_status: if mode == "unpaid" {
            Some("UNPAID".to_string())
        } else {
            None
        },
        ..Default::default()
    };

    let mut orders = OrderRepo::list_orders(&state.pool, &filter)
        .await
        .unwrap_or_default();
    if mode == "unpaid" {
        // Also include PARTIAL unpaid
        let filter_p = OrderFilter {
            payment_status: Some("PARTIAL".to_string()),
            ..filter
        };
        let mut partial = OrderRepo::list_orders(&state.pool, &filter_p)
            .await
            .unwrap_or_default();
        orders.append(&mut partial);
    }

    let total_tx = orders.len();
    let total_revenue: i64 = orders.iter().map(|o| o.grand_total).sum();
    let total_unpaid: i64 = orders.iter().map(|o| o.remaining_amount).sum();

    HtmlTemplate(ReportsTemplate {
        active_nav: "reports",
        can_view_profit: user.role.can_view_cost_and_profit(),
        user,
        company,
        customers,
        orders,
        date_from,
        date_to,
        customer_id,
        mode,
        total_tx,
        total_revenue,
        total_unpaid,
    })
    .into_response()
}

pub async fn reports_export_xlsx(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<ReportQuery>,
) -> Response {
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

    match export_orders_xlsx("Laporan Selvy KKM", &orders) {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                ),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"Laporan_Selvy_KKM.xlsx\"",
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

// ==================== SETTINGS & GOOGLE SHEETS SYNC ====================

pub async fn settings_page(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<FlashQuery>,
) -> Response {
    if !user.role.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya OWNER yang dapat mengakses Pengaturan",
        )
            .into_response();
    }
    let company = SettingsRepo::get_company(&state.pool).await.unwrap();
    let banks = SettingsRepo::list_bank_accounts(&state.pool)
        .await
        .unwrap_or_default();
    let users = AuthRepo::list_users(&state.pool).await.unwrap_or_default();
    let sync_logs = SyncLogRepo::list_recent(&state.pool, 15)
        .await
        .unwrap_or_default();
    let audit_logs = AuditRepo::list_recent(&state.pool, 25)
        .await
        .unwrap_or_default();

    HtmlTemplate(SettingsTemplate {
        active_nav: "settings",
        default_tax_pct: bps_to_input_str(company.default_tax_rate_bps),
        default_dp_pct: bps_to_input_str(company.default_dp_percent_bps),
        user,
        company,
        banks,
        users,
        sync_logs,
        audit_logs,
        flash: q.flash,
    })
    .into_response()
}

#[derive(Deserialize)]
pub struct CompanySettingsForm {
    pub company_name: String,
    pub business_desc: String,
    pub address: String,
    pub city: String,
    pub phone: String,
    pub email: String,
    pub signatory_name: String,
    pub signatory_title: String,
    pub quotation_prefix: String,
    pub invoice_prefix: String,
    pub do_prefix: String,
    pub default_tax_percent: String,
    pub default_dp_percent: String,
    pub gsheets_backup_spreadsheet_id: String,
    pub gsheets_sync_enabled: Option<String>,
    pub gsheets_sync_interval_secs: i64,
    pub theme_palette: Option<String>,
    pub theme_custom_primary: Option<String>,
}

pub async fn settings_update(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<CompanySettingsForm>,
) -> Response {
    if !user.role.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let mut current = SettingsRepo::get_company(&state.pool).await.unwrap();
    current.company_name = f.company_name;
    current.business_desc = f.business_desc;
    current.address = f.address;
    current.city = f.city;
    current.phone = f.phone;
    current.email = f.email;
    current.signatory_name = f.signatory_name;
    current.signatory_title = f.signatory_title;
    current.quotation_prefix = f.quotation_prefix;
    current.invoice_prefix = f.invoice_prefix;
    current.do_prefix = f.do_prefix;
    current.default_tax_rate_bps = parse_percent_to_bps(&f.default_tax_percent);
    current.default_dp_percent_bps = parse_percent_to_bps(&f.default_dp_percent);
    current.gsheets_backup_spreadsheet_id = f.gsheets_backup_spreadsheet_id;
    current.gsheets_sync_enabled = f.gsheets_sync_enabled.is_some();
    current.gsheets_sync_interval_secs = f.gsheets_sync_interval_secs.max(60);
    if let Some(pal) = f.theme_palette {
        current.theme_palette = pal;
    }
    if let Some(hex) = f.theme_custom_primary {
        current.theme_custom_primary = hex;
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
            "default_tax_rate_bps": current.default_tax_rate_bps,
            "default_dp_percent_bps": current.default_dp_percent_bps,
            "theme_palette": current.theme_palette,
            "gsheets_sync_enabled": current.gsheets_sync_enabled,
        }),
    )
    .await;

    Redirect::to("/settings?flash=Pengaturan+perusahaan,+tema+warna,+PPN/DP+%26+Backup+tersimpan")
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
    if !user.role.can_manage_settings() {
        return (
            StatusCode::FORBIDDEN,
            "Hanya OWNER yang dapat mengubah tema global",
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
        .unwrap_or_else(|| "/settings?flash=Tema+warna+global+berhasil+diubah".to_string());
    Redirect::to(&target).into_response()
}

#[derive(Deserialize)]
pub struct BankForm {
    pub bank_name: String,
    pub account_number: String,
    pub account_holder: String,
}

pub async fn settings_add_bank(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Form(f): Form<BankForm>,
) -> Response {
    if !user.role.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let _ = SettingsRepo::create_bank_account(
        &state.pool,
        &f.bank_name,
        &f.account_number,
        &f.account_holder,
    )
    .await;
    Redirect::to("/settings?flash=Rekening+bank+ditambahkan").into_response()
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
    if !user.role.can_manage_settings() {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let role = UserRole::parse(&f.role).unwrap_or(UserRole::Sales);
    match AuthRepo::create_user(
        &state.pool,
        &f.username,
        &f.full_name,
        f.email.as_deref().unwrap_or(""),
        &f.password,
        role,
    )
    .await
    {
        Ok(_) => Redirect::to("/settings?flash=User+baru+berhasil+dibuat").into_response(),
        Err(e) => Redirect::to(&format!("/settings?flash=Error:+{e}")).into_response(),
    }
}

pub async fn trigger_gsheets_sync(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Response {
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
                    "Backup+Google+Sheet+berhasil+({}+order,+{}ms)",
                    log.orders_synced, log.duration_ms
                )
            } else {
                format!("Sync+status:+{}+-+{}", log.status, log.error_message)
            };
            Redirect::to(&format!("/settings?flash={msg}")).into_response()
        }
        Err(e) => Redirect::to(&format!("/settings?flash=Sync+gagal:+{e}")).into_response(),
    }
}

// ==================== REST JSON API (/api/v1) ====================

pub async fn api_dashboard(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<DashboardQuery>,
) -> impl IntoResponse {
    let now = Utc::now() + chrono::Duration::hours(8);
    let year = q.year.unwrap_or_else(|| now.year());
    let month = q.month.unwrap_or_else(|| now.month()).clamp(1, 12);
    match DashboardRepo::get_overview(&state.pool, year, month).await {
        Ok(o) => (StatusCode::OK, Json(o)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn api_products(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<SearchFlashQuery>,
) -> impl IntoResponse {
    let products = ProductRepo::list(&state.pool, q.q.as_deref(), 50)
        .await
        .unwrap_or_default();
    Json(products)
}

pub async fn api_orders(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Query(q): Query<OrdersQuery>,
) -> impl IntoResponse {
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
    Json(orders)
}

pub async fn api_trigger_sync(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
) -> impl IntoResponse {
    match sync_backup_to_google_sheets(&state.pool).await {
        Ok(log) => (StatusCode::OK, Json(log)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn api_customer_catalog(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    Path(customer_id): Path<String>,
) -> impl IntoResponse {
    let catalog =
        CustomerPriceRepo::effective_catalog_for_customer(&state.pool, Some(&customer_id))
            .await
            .unwrap_or_default();
    Json(catalog)
}
