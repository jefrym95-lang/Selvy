mod auth_mw;
mod handlers;
mod views;

use axum::{
    Router,
    routing::{get, post},
};
use selvy_infra::{AuthRepo, create_pool, spawn_backup_sync_worker};
use std::net::SocketAddr;
use tower_http::{compression::CompressionLayer, trace::TraceLayer};
use tracing_subscriber::EnvFilter;

use crate::auth_mw::AppState;

pub fn build_router(state: AppState) -> Router {
    Router::new()
        // Observability
        .route("/health/live", get(handlers::health_live))
        .route("/health/ready", get(handlers::health_ready))
        .route("/metrics", get(handlers::prometheus_metrics))
        // Auth
        .route(
            "/login",
            get(handlers::login_page).post(handlers::login_submit),
        )
        .route("/logout", post(handlers::logout))
        // Dashboard
        .route("/", get(handlers::dashboard_page))
        // Orders & Lifecycle
        .route("/orders", get(handlers::orders_page))
        .route(
            "/orders/new",
            get(handlers::order_new_page).post(handlers::order_create_submit),
        )
        .route("/orders/{id}", get(handlers::order_detail_page))
        .route(
            "/orders/{id}/send-quotation",
            post(handlers::order_mark_sent),
        )
        .route("/orders/{id}/receive-po", post(handlers::order_receive_po))
        .route("/orders/{id}/terms", post(handlers::order_update_terms))
        .route(
            "/orders/{id}/delivery",
            post(handlers::order_update_delivery),
        )
        .route(
            "/orders/{id}/payments",
            post(handlers::order_record_payment),
        )
        .route("/orders/{id}/cancel", post(handlers::order_cancel))
        // PDF & A4 Print Views
        .route("/orders/{id}/pdf/{kind}", get(handlers::order_pdf))
        .route(
            "/orders/{id}/print/{kind}",
            get(handlers::order_print_preview),
        )
        // Master Data & Per-Customer Pricing
        .route(
            "/customers",
            get(handlers::customers_page).post(handlers::customer_save),
        )
        .route("/customers/prices", post(handlers::customer_price_save))
        .route(
            "/customers/prices/{id}/delete",
            post(handlers::customer_price_delete),
        )
        .route(
            "/products",
            get(handlers::products_page).post(handlers::product_save),
        )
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
            "/settings/users/{id}/toggle",
            post(handlers::settings_toggle_user),
        )
        .route(
            "/settings/sync-sheets",
            post(handlers::trigger_gsheets_sync),
        )
        // Documentation & Interactive User Tutorial
        .route("/docs", get(handlers::docs_page))
        // REST JSON API v1
        .route("/api/v1/dashboard", get(handlers::api_dashboard))
        .route("/api/v1/orders", get(handlers::api_orders))
        .route("/api/v1/products", get(handlers::api_products))
        .route(
            "/api/v1/customers/{id}/catalog",
            get(handlers::api_customer_catalog),
        )
        .route("/api/v1/sync/gsheets", post(handlers::api_trigger_sync))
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
    let admin_pass =
        std::env::var("SELVY_ADMIN_PASSWORD").unwrap_or_else(|_| "SelvyKKM2026!".into());

    let pool = create_pool(&database_url).await?;
    let seeded =
        AuthRepo::ensure_default_owner(&pool, &admin_user, &admin_pass, "Silvia Herwiana Liem")
            .await?;
    if seeded {
        tracing::info!(username = %admin_user, "Akun OWNER default dibuat");
    }

    // Start non-blocking background worker for 3rd-party Google Sheets read-only backup mirror
    spawn_backup_sync_worker(pool.clone());

    let app = build_router(AppState { pool });
    let addr: SocketAddr = bind_addr.parse()?;
    tracing::info!(%addr, %database_url, "Selvy server aktif");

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
