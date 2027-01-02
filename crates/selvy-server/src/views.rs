use askama::Template;
use axum::{
    http::StatusCode,
    response::{Html, IntoResponse, Response},
};
use selvy_domain::{
    AiFaq, AuditLog, BankAccount, CompanySettings, Customer, CustomerProductPrice,
    DashboardOverview, Expense, Order, OrderDetail, PermissionMeta, Product,
    ProductPriceComparison, PublicRfqView, Purchase, PurchaseDetail, RoleDefinition,
    SmartBusinessOverview, StockAdjustment, StockAdjustmentDetail, StockLedgerEntry,
    StockOverviewSummary, Supplier, SupplierInquiry, SupplierInquiryDetail, SupplierMatrixRow,
    SupplierPriceQuote, SyncLog, Unit, User, format_bps_percent, format_idr,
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

    pub fn date_id<T: AsRef<str>>(val: T) -> ::askama::Result<String> {
        Ok(selvy_domain::format_ddmmyyyy(val.as_ref()))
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

#[derive(Debug, Clone)]
pub struct PageInfo {
    pub per_page: String,
    pub page: i64,
    pub total_items: i64,
    pub total_pages: i64,
    pub start_idx: i64,
    pub end_idx: i64,
    pub has_prev: bool,
    pub has_next: bool,
    pub prev_page: i64,
    pub next_page: i64,
}

impl PageInfo {
    pub fn compute(
        per_page_raw: Option<&str>,
        page_raw: Option<i64>,
        total_items: i64,
    ) -> (Self, Option<i64>, i64) {
        let per_page = match per_page_raw.unwrap_or("25").trim() {
            "25" => "25",
            "50" => "50",
            "100" => "100",
            "all" => "all",
            _ => "25",
        }
        .to_string();

        if per_page == "all" {
            let start_idx = if total_items == 0 { 0 } else { 1 };
            let info = Self {
                per_page,
                page: 1,
                total_items,
                total_pages: 1,
                start_idx,
                end_idx: total_items,
                has_prev: false,
                has_next: false,
                prev_page: 1,
                next_page: 1,
            };
            return (info, None, 0);
        }

        let size: i64 = per_page.parse().unwrap_or(25);
        let total_pages = ((total_items + size - 1) / size).max(1);
        let page = page_raw.unwrap_or(1).clamp(1, total_pages);
        let offset = (page - 1) * size;
        let start_idx = if total_items == 0 { 0 } else { offset + 1 };
        let end_idx = (offset + size).min(total_items);
        let info = Self {
            per_page,
            page,
            total_items,
            total_pages,
            start_idx,
            end_idx,
            has_prev: page > 1,
            has_next: page < total_pages,
            prev_page: (page - 1).max(1),
            next_page: (page + 1).min(total_pages),
        };
        (info, Some(size), offset)
    }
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
    pub preset: String,
    pub date_from: String,
    pub date_to: String,
    pub period_label: String,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "orders.html")]
pub struct OrdersTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub orders: Vec<Order>,
    pub approved_orders: Vec<Order>,
    pub stage: String,
    pub today: String,
    pub can_approve_quotation: bool,
    pub status_filter: String,
    pub payment_filter: String,
    pub search_query: String,
    pub preset: String,
    pub date_from: String,
    pub date_to: String,
    pub pager: PageInfo,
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

pub struct PoHistoryRow {
    pub timestamp: String,
    pub action_label: String,
    pub old_po_no: String,
    pub new_po_no: String,
    pub actor_name: String,
}

#[derive(Template)]
#[template(path = "order_detail.html")]
pub struct OrderDetailTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub detail: OrderDetail,
    pub banks: Vec<BankAccount>,
    pub po_history: Vec<PoHistoryRow>,
    pub today: String,
    pub can_view_profit: bool,
    pub can_record_payment: bool,
    pub can_approve_quotation: bool,
    pub current_tax_pct: String,
    pub current_dp_pct: String,
    pub cust_phone: String,
    pub cust_alt_phone: String,
    pub public_quote_url: String,
    pub wa_quotation_url: String,
    pub wa_delivery_url: String,
    pub wa_invoice_url: String,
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
    pub pager: PageInfo,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "products.html")]
pub struct ProductsTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub products: Vec<Product>,
    pub units: Vec<Unit>,
    pub search_query: String,
    pub can_view_profit: bool,
    pub pager: PageInfo,
    pub flash: Option<String>,
}

pub struct CashLedgerEntry {
    pub tx_date: String,
    pub direction: String, // IN | OUT
    pub doc_no: String,
    pub link_url: String,
    pub party_name: String,
    pub method_ref: String,
    pub amount: i64,
}

#[derive(Template)]
#[template(path = "purchases.html")]
pub struct PurchasesTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub purchases: Vec<Purchase>,
    #[allow(dead_code)]
    pub suppliers: Vec<Supplier>,
    pub status: String,
    pub preset: String,
    pub date_from: String,
    pub date_to: String,
    pub search_query: String,
    pub total_count: usize,
    pub total_amount: i64,
    pub total_paid: i64,
    pub total_unpaid: i64,
    pub pager: PageInfo,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "purchase_new.html")]
pub struct PurchaseNewTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub suppliers: Vec<Supplier>,
    pub today: String,
    pub catalog_json: String,
    pub units_json: String,
}

#[derive(Template)]
#[template(path = "purchase_detail.html")]
pub struct PurchaseDetailTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub detail: PurchaseDetail,
    pub today: String,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "purchase_compare.html")]
pub struct PurchaseCompareTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub products: Vec<Product>,
    pub suppliers: Vec<Supplier>,
    pub selected_product: Option<Product>,
    pub sim_qty: f64,
    pub sim_qty_str: String,
    pub supplier_matrix: Vec<SupplierMatrixRow>,
    pub matrix_cheapest: Option<SupplierMatrixRow>,
    pub matrix_potential_savings: i64,
    pub comparisons: Vec<ProductPriceComparison>,
    pub search_query: String,
    pub total_products_compared: usize,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "suppliers.html")]
pub struct SuppliersTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub suppliers: Vec<Supplier>,
    pub search_query: String,
    pub flash: Option<String>,
}

pub struct ContactPaymentRow {
    pub payment_date: String,
    pub doc_no: String,
    pub doc_href: String,
    pub method: String,
    pub reference_no: String,
    pub notes: String,
    pub amount: i64,
}

pub struct ContactDeliveryRow {
    pub delivery_date: String,
    pub delivered_at: String,
    pub do_no: String,
    pub order_id: String,
    pub order_doc_no: String,
    pub sender_name: String,
    pub receiver_name: String,
    pub batch_no: i32,
}

pub struct ContactLedgerRow {
    pub tx_date: String,
    pub tx_type: String,
    pub doc_no: String,
    pub doc_href: String,
    pub description: String,
    pub debit: i64,
    pub credit: i64,
    pub balance: i64,
}

#[derive(Template)]
#[template(path = "customer_detail.html")]
pub struct CustomerDetailTemplate {
    pub active_nav: &'static str,
    pub active_tab: String,
    pub user: User,
    pub company: CompanySettings,
    pub customer: Customer,
    pub products: Vec<Product>,
    pub all_orders: Vec<Order>,
    pub quote_orders: Vec<Order>,
    pub invoice_orders: Vec<Order>,
    pub unpaid_orders: Vec<Order>,
    pub unpaid_grand_total: i64,
    pub unpaid_paid_total: i64,
    pub deliveries: Vec<ContactDeliveryRow>,
    pub payments: Vec<ContactPaymentRow>,
    pub custom_prices: Vec<CustomerProductPrice>,
    pub ledger: Vec<ContactLedgerRow>,
    pub total_po_revenue: i64,
    pub total_paid: i64,
    pub total_unpaid: i64,
    pub total_profit: i64,
    pub can_view_profit: bool,
    pub ledger_debit: i64,
    pub ledger_credit: i64,
    pub ledger_balance: i64,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "print_customer_receivables.html")]
pub struct CustomerReceivablesPrintTemplate {
    pub company: CompanySettings,
    pub customer: Customer,
    pub unpaid_orders: Vec<Order>,
    pub banks: Vec<BankAccount>,
    pub total_tagihan: i64,
    pub total_terbayar: i64,
    pub total_piutang: i64,
    pub doc_date_str: String,
}

#[derive(Template)]
#[template(path = "supplier_detail.html")]
pub struct SupplierDetailTemplate {
    pub active_nav: &'static str,
    pub active_tab: String,
    pub user: User,
    pub company: CompanySettings,
    pub supplier: Supplier,
    pub all_purchases: Vec<Purchase>,
    pub unpaid_purchases: Vec<Purchase>,
    pub payments: Vec<ContactPaymentRow>,
    pub quotes: Vec<SupplierPriceQuote>,
    pub ledger: Vec<ContactLedgerRow>,
    pub total_purchases_amt: i64,
    pub total_paid: i64,
    pub total_unpaid: i64,
    pub ledger_debit: i64,
    pub ledger_credit: i64,
    pub ledger_balance: i64,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "expenses.html")]
pub struct ExpensesTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub expenses: Vec<Expense>,
    pub category: String,
    pub preset: String,
    pub date_from: String,
    pub date_to: String,
    pub search_query: String,
    pub total_amount: i64,
    pub today: String,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "accounts.html")]
pub struct AccountsTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub banks: Vec<BankAccount>,
    pub cash_in: i64,
    pub cash_out: i64,
    pub cash_net: i64,
}

pub struct ReportCell {
    pub text: String,
    pub is_num: bool,
    pub href: Option<String>,
}

pub struct ReportTableRow {
    pub cells: Vec<ReportCell>,
}

#[derive(Template)]
#[template(path = "reports.html")]
pub struct ReportsTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub customers: Vec<Customer>,
    pub suppliers: Vec<Supplier>,
    pub orders: Vec<Order>,
    pub purchases: Vec<Purchase>,
    pub cash_entries: Vec<CashLedgerEntry>,
    pub generic_headers: Vec<String>,
    pub generic_rows: Vec<ReportTableRow>,
    pub generic_totals: Vec<ReportCell>,
    pub preset: String,
    pub date_from: String,
    pub date_to: String,
    pub customer_id: String,
    pub supplier_id: String,
    pub mode: String,
    pub total_tx: usize,
    pub total_revenue: i64,
    pub total_cogs: i64,
    pub total_profit: i64,
    pub total_expenses: i64,
    pub net_profit: i64,
    pub margin_pct: f64,
    pub total_unpaid: i64,
    pub total_purchases_amt: i64,
    pub total_payables_unpaid: i64,
    pub tax_out: i64,
    pub tax_in: i64,
    pub cash_in: i64,
    pub cash_out: i64,
    pub cash_net: i64,
    pub can_view_profit: bool,
    pub pager: PageInfo,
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
    pub service_account_email: String,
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
#[template(path = "smart_ai.html")]
pub struct SmartAiTemplate {
    pub active_nav: &'static str,
    pub active_tab: String,
    pub user: User,
    pub company: CompanySettings,
    pub ai: SmartBusinessOverview,
    pub faqs: Vec<AiFaq>,
    pub can_view_profit: bool,
    pub preset: String,
    pub date_from: String,
    pub date_to: String,
    pub period_label: String,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "print_doc.html")]
pub struct PrintDocTemplate {
    pub doc_kind: String, // QUOTATION | DELIVERY | INVOICE
    pub company: CompanySettings,
    pub detail: OrderDetail,
    pub banks: Vec<BankAccount>,
    pub doc_date_str: String,
    pub wa_url: String,
}

#[derive(Template)]
#[template(path = "public_quotation.html")]
pub struct PublicQuotationTemplate {
    pub company: CompanySettings,
    pub detail: OrderDetail,
    pub banks: Vec<BankAccount>,
    pub doc_date_str: String,
}

pub struct NotificationRow {
    pub category: String, // "overdue" | "approval" | "unpaid" | "payables" | "birthday"
    pub severity: String, // "danger" | "warn" | "info"
    pub badge: String,
    pub title: String,
    pub subtitle: String,
    pub meta: String,
    pub amount_label: String,
    pub href: String,
    pub action_label: String,
    pub wa_phone: String,
    pub wa_alt_phone: String,
    pub wa_message: String,
}

#[derive(Template)]
#[template(path = "notifications.html")]
pub struct NotificationsTemplate {
    pub active_nav: &'static str,
    pub active_tab: String,
    pub user: User,
    pub company: CompanySettings,
    pub items: Vec<NotificationRow>,
    pub total_count: usize,
    pub overdue_count: usize,
    pub approval_count: usize,
    pub unpaid_count: usize,
    pub payables_count: usize,
    pub birthday_count: usize,
    pub activity_count: usize,
    pub overdue_total: i64,
    pub push_sub_count: i64,
}

#[derive(Template)]
#[template(path = "purchase_inquiries.html")]
pub struct PurchaseInquiriesTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub inquiries: Vec<SupplierInquiry>,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "purchase_inquiry_new.html")]
pub struct PurchaseInquiryNewTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub suppliers: Vec<Supplier>,
    pub catalog_json: String,
    pub units_json: String,
    pub today: String,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "purchase_inquiry_detail.html")]
pub struct PurchaseInquiryDetailTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub detail: SupplierInquiryDetail,
    pub uninvited_suppliers: Vec<Supplier>,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "public_rfq.html")]
pub struct PublicRfqTemplate {
    pub company: CompanySettings,
    pub rfq: PublicRfqView,
    pub submitted: bool,
    pub error_msg: Option<String>,
}

#[derive(Template)]
#[template(path = "stock.html")]
pub struct StockOverviewTemplate {
    pub active_nav: &'static str,
    pub active_tab: String, // overview | ledger
    pub status_filter: String,
    pub search_query: String,
    pub product_filter: String,
    pub voucher_filter: String,
    pub user: User,
    pub company: CompanySettings,
    pub summary: StockOverviewSummary,
    pub products: Vec<Product>,
    pub all_products: Vec<Product>,
    pub ledger: Vec<StockLedgerEntry>,
    pub can_view_cost: bool,
    pub can_adjust: bool,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "stock_adjustments.html")]
pub struct StockAdjustmentsTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub adjustments: Vec<StockAdjustment>,
    pub can_view_cost: bool,
    pub can_adjust: bool,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "stock_adjustment_new.html")]
pub struct StockAdjustmentNewTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub products_json: String,
    pub preselect_product_id: String,
    pub preselect_type: String,
    pub today: String,
    pub can_view_cost: bool,
    pub flash: Option<String>,
}

#[derive(Template)]
#[template(path = "stock_adjustment_detail.html")]
pub struct StockAdjustmentDetailTemplate {
    pub active_nav: &'static str,
    pub user: User,
    pub company: CompanySettings,
    pub detail: StockAdjustmentDetail,
    pub can_view_cost: bool,
    pub flash: Option<String>,
}
