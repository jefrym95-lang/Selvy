use askama::Template;
use axum::{
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use selvy_domain::{
    AuditLog, BankAccount, CompanySettings, Customer, CustomerProductPrice, DashboardOverview,
    Order, OrderDetail, PermissionMeta, Product, RoleDefinition, SyncLog, Unit, User,
    format_bps_percent, format_idr,
};

pub struct HtmlTemplate<T>(pub T);

impl<T: Template> IntoResponse for HtmlTemplate<T> {
    fn into_response(self) -> Response {
        match self.0.render() {
            Ok(html) => Html(html).into_response(),
            Err(err) => {
                tracing::error!(error = %err, "Gagal render template Askama");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Template render error: {err}"),
                )
                    .into_response()
            }
        }
    }
}

pub mod filters {
    use super::*;
    use std::borrow::Borrow;

    pub trait AsF64 {
        fn to_f64(&self) -> f64;
    }
    impl AsF64 for f64 {
        fn to_f64(&self) -> f64 {
            *self
        }
    }
    impl<T: AsF64 + ?Sized> AsF64 for &T {
        fn to_f64(&self) -> f64 {
            (**self).to_f64()
        }
    }

    pub fn idr<T: Borrow<i64>>(val: T) -> ::askama::Result<String> {
        Ok(format_idr(*val.borrow()))
    }

    pub fn bps<T: Borrow<i32>>(val: T) -> ::askama::Result<String> {
        Ok(format_bps_percent(*val.borrow()))
    }

    pub fn pct<T: AsF64>(val: T) -> ::askama::Result<String> {
        Ok(format!("{:.1}%", val.to_f64()))
    }

    pub fn qty_fmt<T: AsF64>(val: T) -> ::askama::Result<String> {
        let v = val.to_f64();
        if (v - v.round()).abs() < 1e-6 {
            Ok(format!("{}", v.round() as i64))
        } else {
            Ok(format!("{v:.2}"))
        }
    }
}

#[derive(Template)]
#[template(path = "login.html")]
pub struct LoginTemplate {
    pub error: Option<String>,
    pub company_name: String,
    pub theme_palette: String,
    pub theme_custom_primary: String,
}

#[derive(Template)]
#[template(path = "dashboard.html")]
pub struct DashboardTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub overview: DashboardOverview,
    pub can_view_profit: bool,
    pub max_monthly_rev: i64,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "orders.html")]
pub struct OrdersTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub orders: Vec<Order>,
    pub status_filter: String,
    pub payment_filter: String,
    pub search_query: String,
}

#[derive(Template)]
#[template(path = "order_new.html")]
pub struct OrderNewTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub customers: Vec<Customer>,
    pub products_json: String,
    pub today: String,
    pub default_tax_pct: String,
    pub default_dp_pct: String,
}

#[derive(Template)]
#[template(path = "order_detail.html")]
pub struct OrderDetailTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub detail: OrderDetail,
    pub banks: Vec<BankAccount>,
    pub today: String,
    pub can_view_profit: bool,
    pub can_record_payment: bool,
    pub current_tax_pct: String,
    pub current_dp_pct: String,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "customers.html")]
pub struct CustomersTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub customers: Vec<Customer>,
    pub customer_prices: Vec<CustomerProductPrice>,
    pub products: Vec<Product>,
    pub search_query: String,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "products.html")]
pub struct ProductsTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub products: Vec<Product>,
    pub total_products: i64,
    pub units: Vec<Unit>,
    pub search_query: String,
    pub can_view_profit: bool,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "reports.html")]
pub struct ReportsTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub customers: Vec<Customer>,
    pub orders: Vec<Order>,
    pub date_from: String,
    pub date_to: String,
    pub customer_id: String,
    pub mode: String,
    pub total_tx: usize,
    pub total_revenue: i64,
    pub total_unpaid: i64,
    pub can_view_profit: bool,
}

#[derive(Template)]
#[template(path = "settings.html")]
pub struct SettingsTemplate {
    pub active_nav: &'static str,
    pub active_tab: String,
    pub user: User,
    pub company: CompanySettings,
    pub banks: Vec<BankAccount>,
    pub units: Vec<Unit>,
    pub roles: Vec<RoleDefinition>,
    pub all_permissions: &'static [PermissionMeta],
    pub users: Vec<User>,
    pub sync_logs: Vec<SyncLog>,
    pub audit_logs: Vec<AuditLog>,
    pub default_tax_pct: String,
    pub default_dp_pct: String,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "docs.html")]
pub struct DocsTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub roles: Vec<RoleDefinition>,
}

#[derive(Template)]
#[template(path = "print_doc.html")]
pub struct PrintDocTemplate {
    pub doc_kind: String, // QUOTATION | DELIVERY | INVOICE
    pub company: CompanySettings,
    pub detail: OrderDetail,
    pub banks: Vec<BankAccount>,
    pub doc_date_str: String,
}
