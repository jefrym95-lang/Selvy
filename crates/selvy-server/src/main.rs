mod auth_mw;
mod handlers;
mod security;
mod views;

use axum::{
    Router, middleware,
    routing::{get, post},
};
use selvy_infra::{AuthRepo, create_pool, spawn_backup_sync_worker, spawn_daily_backup_worker};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tower_http::{
    compression::CompressionLayer, limit::RequestBodyLimitLayer, timeout::TimeoutLayer,
    trace::TraceLayer,
};
use tracing_subscriber::EnvFilter;

use crate::auth_mw::AppState;
use crate::security::{LoginRateLimiter, csrf_middleware, security_headers_middleware};

pub fn build_router(state: AppState) -> Router {
    Router::new()
        // Observability
        .route("/health/live", get(handlers::health_live))
        .route("/health/ready", get(handlers::health_ready))
        .route("/metrics", get(handlers::prometheus_metrics))
        // PWA (Progressive Web App)
        .route("/manifest.webmanifest", get(handlers::pwa_manifest))
        .route("/sw.js", get(handlers::pwa_sw))
        .route("/icon-192.png", get(handlers::pwa_icon_192))
        .route("/icon-512.png", get(handlers::pwa_icon_512))
        .route("/signature-owner.svg", get(handlers::owner_signature_svg))
        .route("/company-logo", get(handlers::company_logo_image))
        .route("/company-stamp.svg", get(handlers::company_stamp_svg))
        // Auth
        .route(
            "/login",
            get(handlers::login_page).post(handlers::login_submit),
        )
        .route("/logout", post(handlers::logout))
        .route("/q/{token}", get(handlers::public_quotation_page))
        .route(
            "/rfq/{token}",
            get(handlers::public_rfq_page).post(handlers::public_rfq_submit),
        )
        // Dashboard & Dedicated Notifications Page
        .route("/", get(handlers::dashboard_page))
        .route("/notifications", get(handlers::notifications_page))
        // Orders & Lifecycle
        .route("/orders", get(handlers::orders_page))
        .route(
            "/orders/new",
            get(handlers::order_new_page).post(handlers::order_create_submit),
        )
        .route("/orders/{id}", get(handlers::order_detail_page))
        .route(
            "/orders/{id}/approve-quotation",
            post(handlers::order_approve_quotation),
        )
        .route(
            "/orders/{id}/reject-quotation",
            post(handlers::order_reject_quotation),
        )
        .route(
            "/orders/{id}/send-quotation",
            post(handlers::order_mark_sent),
        )
        .route(
            "/orders/{id}/quotation-status",
            post(handlers::order_update_quotation_status),
        )
        .route("/orders/{id}/receive-po", post(handlers::order_receive_po))
        .route(
            "/orders/{id}/po-number",
            post(handlers::order_update_po_number),
        )
        .route(
            "/orders/{id}/doc-numbers",
            post(handlers::order_superadmin_update_doc_numbers),
        )
        .route("/orders/{id}/terms", post(handlers::order_update_terms))
        .route("/orders/{id}/items", post(handlers::order_update_items))
        .route(
            "/orders/{id}/delivery",
            post(handlers::order_update_delivery),
        )
        .route(
            "/orders/{id}/delivery/delete",
            post(handlers::order_delete_main_delivery),
        )
        .route(
            "/orders/{id}/deliveries",
            post(handlers::order_create_partial_delivery),
        )
        .route(
            "/orders/{id}/deliveries/{delivery_id}/confirm",
            post(handlers::order_confirm_partial_delivery),
        )
        .route(
            "/orders/{id}/deliveries/{delivery_id}/edit",
            post(handlers::order_update_partial_delivery),
        )
        .route(
            "/orders/{id}/deliveries/{delivery_id}/delete",
            post(handlers::order_delete_partial_delivery),
        )
        .route(
            "/orders/{id}/deliveries/{delivery_id}/pdf",
            get(handlers::order_partial_delivery_pdf),
        )
        .route(
            "/orders/{id}/deliveries/{delivery_id}/print",
            get(handlers::order_partial_delivery_print),
        )
        .route(
            "/orders/{id}/payments",
            post(handlers::order_record_payment),
        )
        .route(
            "/orders/{id}/payments/{payment_id}/edit",
            post(handlers::order_update_payment),
        )
        .route(
            "/orders/{id}/payments/{payment_id}/delete",
            post(handlers::order_delete_payment),
        )
        .route("/orders/{id}/cancel", post(handlers::order_cancel))
        .route(
            "/orders/{id}/delete",
            post(handlers::order_delete_quotation),
        )
        // PDF & A4 Print Views
        .route("/orders/{id}/pdf/{kind}", get(handlers::order_pdf))
        .route(
            "/orders/{id}/print/{kind}",
            get(handlers::order_print_preview),
        )
        .route(
            "/api/v1/customers/{id}/recap",
            get(handlers::api_customer_recap),
        )
        .route("/api/v1/orders/{id}/pull", get(handlers::api_order_pull))
        // Master Data & Per-Customer Pricing
        .route(
            "/customers",
            get(handlers::customers_page).post(handlers::customer_save),
        )
        .route("/customers/{id}", get(handlers::customer_detail_page))
        .route(
            "/customers/{id}/receivables/print",
            get(handlers::customer_receivables_print_page),
        )
        .route("/customers/{id}/delete", post(handlers::customer_delete))
        .route("/customers/prices", post(handlers::customer_price_save))
        .route(
            "/customers/prices/{id}/delete",
            post(handlers::customer_price_delete),
        )
        .route(
            "/products",
            get(handlers::products_page).post(handlers::product_save),
        )
        .route("/products/{id}/delete", post(handlers::product_delete))
        // Manajemen Stok, Kartu Stok & Stock Adjustment / Opname
        .route("/stock", get(handlers::stock_page))
        .route("/stock/settings", post(handlers::stock_update_settings))
        .route("/stock/adjustments", get(handlers::stock_adjustments_page))
        .route(
            "/stock/adjustments/new",
            get(handlers::stock_adjustment_new_page).post(handlers::stock_adjustment_create),
        )
        .route(
            "/stock/adjustments/{id}",
            get(handlers::stock_adjustment_detail_page),
        )
        // Pembelian Barang, Perbandingan Harga Toko & Supplier
        .route("/purchases", get(handlers::purchases_page))
        .route(
            "/purchases/compare",
            get(handlers::purchases_compare_page).post(handlers::purchases_compare_save),
        )
        .route(
            "/purchases/compare/batch",
            post(handlers::purchases_compare_save_batch),
        )
        .route(
            "/purchases/compare/{id}/delete",
            post(handlers::purchases_compare_delete),
        )
        .route(
            "/purchases/inquiries",
            get(handlers::purchase_inquiries_page),
        )
        .route(
            "/purchases/inquiries/new",
            get(handlers::purchase_inquiry_new_page).post(handlers::purchase_inquiry_create),
        )
        .route(
            "/purchases/inquiries/{id}",
            get(handlers::purchase_inquiry_detail_page),
        )
        .route(
            "/purchases/inquiries/{id}/invites",
            post(handlers::purchase_inquiry_add_invite),
        )
        .route(
            "/purchases/inquiries/{id}/status",
            post(handlers::purchase_inquiry_set_status),
        )
        .route(
            "/purchases/new",
            get(handlers::purchase_new_page).post(handlers::purchase_create_submit),
        )
        .route("/purchases/{id}", get(handlers::purchase_detail_page))
        .route("/purchases/{id}/receive", post(handlers::purchase_receive))
        .route(
            "/purchases/{id}/payments",
            post(handlers::purchase_record_payment),
        )
        .route(
            "/purchases/{id}/payments/{payment_id}/edit",
            post(handlers::purchase_update_payment),
        )
        .route(
            "/purchases/{id}/payments/{payment_id}/delete",
            post(handlers::purchase_delete_payment),
        )
        .route("/purchases/{id}/cancel", post(handlers::purchase_cancel))
        .route(
            "/suppliers",
            get(handlers::suppliers_page).post(handlers::supplier_save),
        )
        .route("/suppliers/{id}", get(handlers::supplier_detail_page))
        .route("/suppliers/{id}/delete", post(handlers::supplier_delete))
        // Biaya Operasional & Akun Pembayaran
        .route(
            "/expenses",
            get(handlers::expenses_page).post(handlers::expense_save),
        )
        .route("/expenses/{id}/delete", post(handlers::expense_delete))
        .route("/accounts", get(handlers::accounts_page))
        .route(
            "/api/v1/header/notifications",
            get(handlers::api_header_notifications),
        )
        .route(
            "/api/v1/push/vapid-public-key",
            get(handlers::api_push_vapid_key),
        )
        .route("/api/v1/push/subscribe", post(handlers::api_push_subscribe))
        .route(
            "/api/v1/push/unsubscribe",
            post(handlers::api_push_unsubscribe),
        )
        .route("/api/v1/push/test", post(handlers::api_push_test))
        // Reports & Export
        .route("/reports", get(handlers::reports_page))
        .route("/reports/export.xlsx", get(handlers::reports_export_xlsx))
        // Settings, Global Theme, Roles & Backup Google Sheet Sync
        .route(
            "/settings",
            get(handlers::settings_page).post(handlers::settings_update),
        )
        .route("/settings/theme", post(handlers::settings_update_theme))
        .route("/settings/banks", post(handlers::settings_add_bank))
        .route(
            "/settings/banks/{id}/edit",
            post(handlers::settings_update_bank),
        )
        .route(
            "/settings/banks/{id}/toggle",
            post(handlers::settings_toggle_bank),
        )
        .route(
            "/settings/banks/{id}/delete",
            post(handlers::settings_delete_bank),
        )
        .route("/settings/units", post(handlers::settings_add_unit))
        .route("/settings/roles", post(handlers::settings_save_role))
        .route(
            "/settings/roles/{code}/delete",
            post(handlers::settings_delete_role),
        )
        .route("/settings/users", post(handlers::settings_create_user))
        .route(
            "/settings/users/{id}/role",
            post(handlers::settings_update_user_role),
        )
        .route(
            "/settings/users/{id}/edit",
            post(handlers::settings_update_user),
        )
        .route(
            "/settings/users/{id}/delete",
            post(handlers::settings_delete_user),
        )
        .route(
            "/settings/users/{id}/toggle",
            post(handlers::settings_toggle_user),
        )
        .route(
            "/settings/users/{id}/impersonate",
            post(handlers::settings_impersonate_user),
        )
        .route("/impersonate/stop", post(handlers::impersonate_stop))
        .route(
            "/settings/sync-sheets",
            post(handlers::trigger_gsheets_sync),
        )
        .route(
            "/settings/backup-db-gdrive",
            post(handlers::trigger_gdrive_db_backup),
        )
        .route(
            "/settings/backup/download-db",
            get(handlers::download_db_backup),
        )
        .route(
            "/settings/sync-raw-sheet",
            post(handlers::trigger_raw_sheet_sync),
        )
        .route(
            "/settings/dedup-products",
            post(handlers::trigger_dedup_products),
        )
        // Smart Bisnis AI, Account & Documentation
        .route("/smart-ai", get(handlers::smart_ai_page))
        .route("/smart-ai/faq", post(handlers::smart_ai_create_faq))
        .route(
            "/smart-ai/faq/{id}/edit",
            post(handlers::smart_ai_update_faq),
        )
        .route(
            "/smart-ai/faq/{id}/toggle",
            post(handlers::smart_ai_toggle_faq),
        )
        .route(
            "/smart-ai/faq/{id}/delete",
            post(handlers::smart_ai_delete_faq),
        )
        .route("/account/password", post(handlers::account_change_password))
        .route("/docs", get(handlers::docs_page))
        .route("/assets/tutorials/{file}", get(handlers::tutorial_asset))
        // REST JSON API v1
        .route("/api/v1/smart-ai/ask", post(handlers::api_smart_ai_ask))
        .route("/api/v1/dashboard", get(handlers::api_dashboard))
        .route("/api/v1/orders", get(handlers::api_orders))
        .route("/api/v1/products", get(handlers::api_products))
        .route(
            "/api/v1/customers/{id}/catalog",
            get(handlers::api_customer_catalog),
        )
        .route("/api/v1/sync/gsheets", post(handlers::api_trigger_sync))
        .layer(middleware::from_fn(csrf_middleware))
        .layer(middleware::from_fn(security_headers_middleware))
        .layer(RequestBodyLimitLayer::new(4 * 1024 * 1024))
        .layer(TimeoutLayer::with_status_code(
            axum::http::StatusCode::REQUEST_TIMEOUT,
            Duration::from_secs(30),
        ))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();

    let log_format = std::env::var("SELVY_LOG_FORMAT").unwrap_or_else(|_| "pretty".into());
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if log_format == "json" {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .json()
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }

    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://data/selvy.db".into());
    let bind_addr = std::env::var("SELVY_BIND").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let admin_user = std::env::var("SELVY_ADMIN_USER").unwrap_or_else(|_| "admin".into());
    let admin_pass_env = std::env::var("SELVY_ADMIN_PASSWORD").ok();
    let is_prod = std::env::var("SELVY_ENV")
        .map(|v| v.eq_ignore_ascii_case("production"))
        .unwrap_or(false);

    let admin_pass = match admin_pass_env {
        Some(p) if !p.trim().is_empty() && p != "SelvyKKM2026!" => p,
        _ if is_prod => {
            anyhow::bail!(
                "SELVY_ADMIN_PASSWORD wajib diisi dengan password kuat (bukan default) saat SELVY_ENV=production"
            );
        }
        _ => {
            tracing::warn!(
                "SELVY_ADMIN_PASSWORD belum diset atau memakai default; segera set password kuat di .env sebelum produksi"
            );
            "SelvyKKM2026!".to_string()
        }
    };

    let pool = create_pool(&database_url).await?;
    let seeded =
        AuthRepo::ensure_default_owner(&pool, &admin_user, &admin_pass, "Silvia Herwiana Liem")
            .await?;
    if seeded {
        tracing::info!(username = %admin_user, "Akun OWNER default dibuat");
    }

    if let Ok(support_pass) = std::env::var("SELVY_SUPPORT_PASSWORD")
        && !support_pass.trim().is_empty()
    {
        let support_user = std::env::var("SELVY_SUPPORT_USER")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "jefry.m95@gmail.com".to_string());
        let support_seeded = AuthRepo::ensure_hidden_superuser(
            &pool,
            &support_user,
            &support_pass,
            "Jefri (Support)",
        )
        .await?;
        if support_seeded {
            tracing::info!("Akun superuser support tersembunyi disiapkan");
        }
    }

    if let Ok(staff_pass) = std::env::var("SELVY_STAFF_PASSWORD")
        && !staff_pass.trim().is_empty()
    {
        let staff_user = std::env::var("SELVY_STAFF_USER")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "staff_admin".to_string());
        let staff_seeded = AuthRepo::ensure_default_staff_admin(
            &pool,
            &staff_user,
            &staff_pass,
            "Staff Admin Operasional",
        )
        .await?;
        if staff_seeded {
            tracing::info!(username = %staff_user, "Akun Staff Admin Operasional disiapkan");
        }
    }

    // Start non-blocking background workers (Google Sheets read-only backup, daily SQLite backup, overdue Web Push)
    spawn_backup_sync_worker(pool.clone());
    spawn_daily_backup_worker(pool.clone());
    selvy_infra::spawn_overdue_push_worker(pool.clone());

    if std::env::var("SELVY_AUTO_SYNC_RAW")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        let raw_url = std::env::var("SELVY_RAW_SHEET_URL")
            .unwrap_or_else(|_| selvy_infra::DEFAULT_RAW_SHEET_URL.to_string());
        let sync_pool = pool.clone();
        tokio::spawn(async move {
            match selvy_infra::sync_from_raw_google_sheet(&sync_pool, &raw_url).await {
                Ok(s) => tracing::info!(
                    customers = s.customers_imported,
                    products = s.products_imported,
                    merged = s.products_merged,
                    orders = s.orders_imported,
                    updated = s.orders_updated,
                    "Auto-sync raw Google Sheet selesai"
                ),
                Err(e) => tracing::warn!(error = %e, "Auto-sync raw Google Sheet gagal"),
            }
        });
    }

    let app = build_router(AppState {
        pool,
        rate_limiter: Arc::new(LoginRateLimiter::default()),
    });
    let addr: SocketAddr = bind_addr.parse()?;
    tracing::info!(%addr, %database_url, "ERP server aktif");

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("Menerima sinyal shutdown, menutup Selvy dengan aman...");
}
