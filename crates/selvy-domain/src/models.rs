use serde::{Deserialize, Serialize};

use crate::{OrderStatus, PaymentStatus, PaymentType, UserRole};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleDefinition {
    pub code: String,
    pub name: String,
    pub description: String,
    pub is_system: bool,
    pub permissions: Vec<String>,
    pub updated_at: String,
}

impl RoleDefinition {
    pub fn has_perm(&self, perm: &str) -> bool {
        self.code == "OWNER" || self.permissions.iter().any(|p| p == perm)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub full_name: String,
    pub email: String,
    pub role: UserRole,
    pub role_code: String,
    pub role_name: String,
    pub permissions: Vec<String>,
    pub is_active: bool,
    #[serde(default)]
    pub is_hidden: bool,
    #[serde(default)]
    pub impersonated_by_name: Option<String>,
    pub created_at: String,
}

impl User {
    pub fn has_perm(&self, perm: &str) -> bool {
        self.role_code == "OWNER" || self.permissions.iter().any(|p| p == perm)
    }

    pub fn is_superadmin(&self) -> bool {
        self.is_hidden && self.role_code == "OWNER"
    }

    pub fn is_impersonating(&self) -> bool {
        self.impersonated_by_name.is_some()
    }

    pub fn can_view_cost_and_profit(&self) -> bool {
        self.has_perm("profit.view")
    }

    pub fn can_manage_settings(&self) -> bool {
        self.has_perm("settings.manage")
    }

    pub fn can_manage_users(&self) -> bool {
        self.has_perm("users.manage")
    }

    pub fn can_access_settings_panel(&self) -> bool {
        self.can_manage_settings() || self.can_manage_users()
    }

    pub fn can_record_payment(&self) -> bool {
        self.has_perm("payments.record")
    }

    pub fn can_manage_orders(&self) -> bool {
        self.has_perm("orders.create")
    }

    pub fn can_approve_po(&self) -> bool {
        self.has_perm("orders.approve_po")
    }

    pub fn can_approve_quotation(&self) -> bool {
        self.has_perm("orders.approve_quotation")
    }

    pub fn can_manage_delivery(&self) -> bool {
        self.has_perm("delivery.manage")
    }

    pub fn can_manage_customers(&self) -> bool {
        self.has_perm("customers.manage")
    }

    pub fn can_manage_pricing(&self) -> bool {
        self.has_perm("pricing.manage")
    }

    pub fn can_manage_products(&self) -> bool {
        self.has_perm("products.manage")
    }

    pub fn can_view_reports(&self) -> bool {
        self.has_perm("reports.view")
    }

    pub fn can_export_reports(&self) -> bool {
        self.has_perm("reports.export")
    }

    pub fn can_view_smart_ai(&self) -> bool {
        self.can_view_cost_and_profit() || self.can_access_settings_panel()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompanySettings {
    pub company_name: String,
    pub business_desc: String,
    pub address: String,
    pub city: String,
    pub phone: String,
    pub email: String,
    pub tax_id: String,
    pub website: String,
    pub signatory_name: String,
    pub signatory_title: String,
    pub quotation_prefix: String,
    pub invoice_prefix: String,
    pub do_prefix: String,
    pub purchase_prefix: String,
    pub expense_prefix: String,
    pub doc_seq_digits: i32,
    pub default_tax_rate_bps: i32,
    pub default_dp_percent_bps: i32,
    pub currency_symbol: String,
    pub payment_terms_days: i32,
    pub default_price_policy: String,
    pub quotation_validity_days: i32,
    pub quotation_notes: String,
    pub invoice_notes: String,
    pub delivery_notes_default: String,
    pub print_show_letterhead: bool,
    pub print_show_bank_on_invoice: bool,
    pub print_show_signatory: bool,
    pub print_paper_size: String,
    pub ui_density: String,
    pub default_unit_code: String,
    pub enable_quick_guide: bool,
    pub gsheets_backup_spreadsheet_id: String,
    pub gsheets_sync_enabled: bool,
    pub gsheets_sync_interval_secs: i64,
    pub gdrive_backup_folder_id: String,
    pub gdrive_apps_script_url: String,
    pub gdrive_apps_script_secret: String,
    pub gdrive_service_account_json: String,
    pub gdrive_db_backup_enabled: bool,
    pub gdrive_db_backup_retention: i32,
    pub theme_palette: String,
    pub theme_custom_primary: String,
    pub logo_data_url: String,
    pub signature_data_url: String,
    pub stamp_show: bool,
    pub stamp_subtext: String,
    pub quotation_intro: String,
    pub quotation_closing: String,
    pub invoice_intro: String,
    pub invoice_closing: String,
    pub delivery_intro: String,
    pub delivery_footer_nb: String,
    pub bank_transfer_label: String,
    pub signatory_greeting: String,
    pub updated_at: String,
}

impl CompanySettings {
    pub fn seq_sample(&self, seq: i32) -> String {
        let width = self.doc_seq_digits.clamp(3, 8) as usize;
        format!("{seq:0width$}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomerProductPrice {
    pub id: String,
    pub customer_id: String,
    pub customer_code: String,
    pub customer_name: String,
    pub product_id: String,
    pub product_sku: String,
    pub product_name: String,
    pub unit_code: String,
    pub default_highest_price: i64,
    pub custom_price: i64,
    pub notes: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EffectiveProductPrice {
    pub product_id: String,
    pub sku: String,
    pub name: String,
    pub unit_code: String,
    pub buy_price: i64,
    pub default_highest_price: i64,
    pub effective_price: i64,
    pub is_custom_price: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BankAccount {
    pub id: String,
    pub bank_name: String,
    pub account_number: String,
    pub account_holder: String,
    pub is_active: bool,
    pub sort_order: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Unit {
    pub code: String,
    pub name: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Customer {
    pub id: String,
    pub code: String,
    pub name: String,
    pub address: String,
    pub district: String,
    pub city: String,
    pub phone: String,
    pub pic_name: String,
    pub pic_phone: String,
    pub alt_phone: String,
    pub pic_birthday: Option<String>,
    pub birthday_note: String,
    #[serde(default)]
    pub payment_terms_days: Option<i32>,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Product {
    pub id: String,
    pub sku: String,
    pub name: String,
    pub unit_code: String,
    pub sell_price: i64,
    pub buy_price: i64,
    #[serde(default)]
    pub stock_qty: f64,
    #[serde(default)]
    pub min_stock_qty: f64,
    #[serde(default = "default_true_flag")]
    pub track_stock: bool,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
}

fn default_true_flag() -> bool {
    true
}

impl Product {
    pub fn profit(&self) -> i64 {
        self.sell_price - self.buy_price
    }

    pub fn margin_percent(&self) -> f64 {
        crate::compute_margin_percent(self.sell_price, self.profit())
    }

    pub fn stock_valuation(&self) -> i64 {
        if !self.track_stock || self.stock_qty <= 0.0 || self.buy_price <= 0 {
            0
        } else {
            (self.stock_qty * self.buy_price as f64).round() as i64
        }
    }

    pub fn stock_status_code(&self) -> &'static str {
        if !self.track_stock {
            "NON_STOCK"
        } else if self.stock_qty <= 0.0001 {
            "OUT"
        } else if self.min_stock_qty > 0.0 && self.stock_qty <= self.min_stock_qty + 0.0001 {
            "LOW"
        } else {
            "OK"
        }
    }

    pub fn stock_status_label(&self) -> &'static str {
        match self.stock_status_code() {
            "NON_STOCK" => "Jasa / Non-Stok",
            "OUT" => "Stok Habis",
            "LOW" => "Stok Menipis",
            _ => "Stok Aman",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Order {
    pub id: String,
    pub customer_id: String,
    pub customer_code: String,
    pub customer_name: String,
    pub customer_city: String,
    pub customer_address: String,
    pub order_date: String,
    pub quotation_no: String,
    pub quotation_sent_at: Option<String>,
    pub approval_status: String,
    pub approved_by: String,
    pub approved_at: Option<String>,
    pub approval_notes: String,
    pub public_token: String,
    pub po_number: String,
    pub po_received_at: Option<String>,
    pub invoice_no: Option<String>,
    pub invoice_date: Option<String>,
    pub do_no: Option<String>,
    pub delivery_date: Option<String>,
    pub delivered_at: Option<String>,
    #[serde(default)]
    pub sender_name: String,
    pub receiver_name: String,
    pub delivery_notes: String,
    pub status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub subtotal_amount: i64,
    pub tax_rate_bps: i32,
    pub tax_amount: i64,
    pub grand_total: i64,
    pub dp_percent_bps: i32,
    pub dp_amount: i64,
    pub paid_amount: i64,
    pub remaining_amount: i64,
    pub total_cogs: i64,
    pub total_profit: i64,
    pub notes: String,
    #[serde(default)]
    pub payment_terms_days: i32,
    pub item_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

impl Order {
    pub fn is_customer_rejected(&self) -> bool {
        self.status == OrderStatus::Cancelled && self.notes.contains("[DITOLAK CUSTOMER]")
    }

    pub fn status_display_label(&self) -> &'static str {
        if self.is_customer_rejected() {
            "Ditolak Customer"
        } else {
            self.status.label_id()
        }
    }

    pub fn terms_label(&self) -> String {
        if self.payment_terms_days <= 0 {
            "COD / Tunai".to_string()
        } else {
            format!("NET {} Hari", self.payment_terms_days)
        }
    }

    pub fn due_date(&self) -> Option<chrono::NaiveDate> {
        let base_str = self
            .invoice_date
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.order_date);
        let base = chrono::NaiveDate::parse_from_str(base_str.trim(), "%Y-%m-%d").ok()?;
        let days = self.payment_terms_days.max(0) as i64;
        Some(base + chrono::Duration::days(days))
    }

    pub fn due_date_str(&self) -> String {
        self.due_date()
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "-".to_string())
    }

    pub fn days_overdue_on(&self, today: chrono::NaiveDate) -> i64 {
        if !self.status.has_po()
            || self.payment_status == PaymentStatus::Paid
            || self.remaining_amount <= 0
        {
            return 0;
        }
        self.due_date()
            .map(|due| (today - due).num_days().max(0))
            .unwrap_or(0)
    }

    pub fn days_overdue_today(&self) -> i64 {
        self.days_overdue_on(chrono::Utc::now().date_naive())
    }

    pub fn is_overdue_today(&self) -> bool {
        self.days_overdue_today() > 0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderItem {
    pub id: String,
    pub order_id: String,
    pub product_id: Option<String>,
    pub line_no: i32,
    pub product_name_snapshot: String,
    pub unit_snapshot: String,
    pub qty: f64,
    #[serde(default)]
    pub qty_delivered: f64,
    pub unit_price_snapshot: i64,
    pub unit_cost_snapshot: i64,
    pub line_total: i64,
    pub line_cogs: i64,
    pub line_profit: i64,
    pub item_note: String,
}

impl OrderItem {
    pub fn qty_remaining(&self) -> f64 {
        (self.qty - self.qty_delivered).max(0.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryOrder {
    pub id: String,
    pub order_id: String,
    pub batch_no: i32,
    pub do_no: String,
    pub delivery_date: String,
    pub delivered_at: Option<String>,
    #[serde(default)]
    pub sender_name: String,
    pub receiver_name: String,
    pub notes: String,
    pub created_by: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryOrderItem {
    pub id: String,
    pub delivery_order_id: String,
    pub order_item_id: String,
    pub product_name_snapshot: String,
    pub unit_snapshot: String,
    pub qty_delivered: f64,
    pub item_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryOrderDetail {
    pub delivery: DeliveryOrder,
    pub items: Vec<DeliveryOrderItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePartialDeliveryItemInput {
    pub order_item_id: String,
    pub qty_delivered: f64,
    pub item_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePartialDeliveryInput {
    pub delivery_date: String,
    pub delivered_at: Option<String>,
    #[serde(default)]
    pub sender_name: String,
    pub receiver_name: String,
    pub notes: String,
    pub items: Vec<CreatePartialDeliveryItemInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatePartialDeliveryInput {
    pub do_no: String,
    pub delivery_date: String,
    pub delivered_at: Option<String>,
    #[serde(default)]
    pub sender_name: String,
    pub receiver_name: String,
    pub notes: String,
    pub items: Vec<CreatePartialDeliveryItemInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Payment {
    pub id: String,
    pub order_id: String,
    pub payment_date: String,
    pub amount: i64,
    pub payment_type: PaymentType,
    pub method: String,
    pub bank_account_id: Option<String>,
    pub reference_no: String,
    pub notes: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderDetail {
    pub order: Order,
    pub items: Vec<OrderItem>,
    pub payments: Vec<Payment>,
    #[serde(default)]
    pub deliveries: Vec<DeliveryOrderDetail>,
}

impl OrderDetail {
    pub fn has_remaining_delivery(&self) -> bool {
        self.items.iter().any(|it| it.qty_remaining() > 0.0001)
    }

    pub fn has_main_delivery(&self) -> bool {
        self.deliveries.is_empty()
            && (self
                .order
                .do_no
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
                || self
                    .order
                    .delivery_date
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                || self
                    .order
                    .delivered_at
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                || !self.order.sender_name.trim().is_empty()
                || !self.order.receiver_name.trim().is_empty()
                || matches!(
                    self.order.status,
                    OrderStatus::Delivering | OrderStatus::Delivered
                ))
    }

    pub fn delivery_history_count(&self) -> usize {
        if !self.deliveries.is_empty() {
            self.deliveries.len()
        } else if self.has_main_delivery() {
            1
        } else {
            0
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateOrderItemInput {
    pub product_id: Option<String>,
    pub product_name: String,
    pub unit_code: String,
    pub qty: f64,
    pub unit_price: i64,
    pub unit_cost: i64,
    pub item_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateOrderInput {
    pub customer_id: String,
    pub order_date: String,
    pub tax_rate_bps: i32,
    pub dp_percent_bps: i32,
    pub explicit_dp_amount: Option<i64>,
    pub notes: String,
    pub items: Vec<CreateOrderItemInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordPaymentInput {
    pub order_id: String,
    pub payment_date: String,
    pub amount: i64,
    pub payment_type: PaymentType,
    pub method: String,
    pub bank_account_id: Option<String>,
    pub reference_no: String,
    pub notes: String,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KpiCard {
    pub current: i64,
    pub previous: i64,
    pub growth_pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonthlyPerformance {
    pub month: u32,
    pub label: String,
    pub tx_count: i64,
    pub revenue: i64,
    pub cogs: i64,
    pub profit: i64,
    pub margin_pct: f64,
    pub unpaid_ar: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonthlyFunnel {
    pub month: u32,
    pub label: String,
    pub total_prospects: i64,
    pub sent_quotations: i64,
    pub sent_pct: f64,
    pub po_received: i64,
    pub po_pct: f64,
    pub paid_orders: i64,
    pub paid_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopProduct {
    pub product_name: String,
    pub total_qty: f64,
    pub total_revenue: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopCustomer {
    pub customer_id: String,
    pub customer_name: String,
    pub tx_count: i64,
    pub total_spend: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgingSummaryRow {
    pub order_id: String,
    #[serde(default)]
    pub customer_id: String,
    pub doc_no: String,
    pub customer_name: String,
    pub ref_date: String,
    pub days: i64,
    pub bucket: String,
    pub amount: i64,
    #[serde(default)]
    pub due_date: String,
    #[serde(default)]
    pub terms_days: i32,
    #[serde(default)]
    pub days_overdue: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockAlertRow {
    pub product_id: String,
    pub sku: String,
    pub product_name: String,
    pub unit_code: String,
    pub stock_qty: f64,
    pub min_stock_qty: f64,
    pub order_freq: i64,
    pub sold_qty: f64,
    pub is_fast_moving: bool,
    pub status_code: String, // OUT | LOW
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardOverview {
    pub year: i32,
    pub month: u32,
    pub sales: KpiCard,
    pub transactions: KpiCard,
    pub prospects: KpiCard,
    pub profit: KpiCard,
    pub total_unpaid_ar: i64,
    pub overdue_invoice_count: i64,
    pub overdue_invoice_total: i64,
    pub monthly_performance: Vec<MonthlyPerformance>,
    pub annual_tx_count: i64,
    pub annual_revenue: i64,
    pub annual_cogs: i64,
    pub annual_profit: i64,
    pub annual_margin_pct: f64,
    pub annual_unpaid_ar: i64,
    pub monthly_funnel: Vec<MonthlyFunnel>,
    pub top_products: Vec<TopProduct>,
    pub top_customers: Vec<TopCustomer>,
    pub overdue_receivables: Vec<AgingSummaryRow>,
    pub aging_prospects: Vec<AgingSummaryRow>,
    #[serde(default)]
    pub stock_alerts: Vec<StockAlertRow>,
    pub upcoming_birthdays: Vec<Customer>,
    pub last_sync: Option<SyncLog>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncLog {
    pub id: String,
    pub target: String,
    pub spreadsheet_id: String,
    pub status: String,
    pub orders_synced: i64,
    pub customers_synced: i64,
    pub products_synced: i64,
    pub duration_ms: i64,
    pub error_message: String,
    pub synced_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLog {
    pub id: String,
    pub entity_type: String,
    pub entity_id: String,
    pub action: String,
    pub actor_name: String,
    pub detail_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartRecommendation {
    pub priority: String, // URGENT | OPPORTUNITY | STRATEGY
    pub category: String, // CRM | PRODUK | KEUANGAN | PERTUMBUHAN
    pub title: String,
    pub description: String,
    pub impact_label: String,
    pub action_url: String,
    pub action_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartCrmCustomer {
    pub customer_id: String,
    pub customer_code: String,
    pub customer_name: String,
    pub city: String,
    pub pic_name: String,
    pub pic_phone: String,
    pub po_count: i64,
    pub total_orders: i64,
    pub total_spend: i64,
    pub avg_order_value: i64,
    pub unpaid_ar: i64,
    pub last_order_date: String,
    pub days_since_last: i64,
    pub segment: String, // VIP_LOYAL | CHURN_RISK | GROWING | PROSPECT
    pub segment_label: String,
    pub recommendation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartProductInsight {
    pub product_name: String,
    pub unit_code: String,
    pub total_qty: f64,
    pub order_freq: i64,
    pub total_revenue: i64,
    pub total_cogs: i64,
    pub total_profit: i64,
    pub margin_pct: f64,
    pub revenue_share_pct: f64,
    pub tier: String, // STAR | VOLUME_LOW_MARGIN | HIGH_MARGIN_POTENTIAL | SLOW_MOVING
    pub tier_label: String,
    pub recommendation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartCollectionItem {
    pub order_id: String,
    #[serde(default)]
    pub customer_id: String,
    pub doc_no: String,
    pub customer_name: String,
    pub ref_date: String,
    pub days_overdue: i64,
    pub remaining_amount: i64,
    pub risk_level: String, // KRITIS | WASPADA | NORMAL
    pub recommendation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartRepeatReminder {
    pub customer_id: String,
    pub customer_name: String,
    pub contact_phone: String,
    pub last_item_name: String,
    pub last_order_date: String,
    pub days_since: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartReorderPrediction {
    pub customer_id: String,
    pub customer_name: String,
    pub contact_phone: String,
    pub avg_cycle_days: i64,
    pub days_since: i64,
    pub is_overdue: bool,
    pub last_item_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartCustomerProfitability {
    pub customer_id: String,
    pub customer_name: String,
    pub total_spend: i64,
    pub total_profit: i64,
    pub margin_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartBusinessOverview {
    pub health_score: i32,
    pub health_label: String,
    pub conversion_rate_pct: f64,
    pub collection_rate_pct: f64,
    pub repeat_customer_pct: f64,
    pub avg_margin_pct: f64,
    pub total_revenue: i64,
    pub total_cogs: i64,
    pub total_profit: i64,
    pub total_unpaid_ar: i64,
    pub open_pipeline_value: i64,
    pub open_pipeline_count: i64,
    pub projected_next_month_revenue: i64,
    pub projected_pipeline_closing: i64,
    pub top3_concentration_pct: f64,
    pub vip_count: usize,
    pub churn_risk_count: usize,
    pub star_product_count: usize,
    pub low_margin_product_count: usize,
    // 6-card Customer Funnel KPIs
    pub funnel_total_customers: usize,
    pub funnel_leads: usize,
    pub funnel_prospects: usize,
    pub funnel_closing_paid: usize,
    pub funnel_active_90d: usize,
    pub funnel_dormant_90d: usize,
    pub recommendations: Vec<SmartRecommendation>,
    pub crm_customers: Vec<SmartCrmCustomer>,
    pub product_insights: Vec<SmartProductInsight>,
    pub hot_prospects: Vec<AgingSummaryRow>,
    pub collection_queue: Vec<SmartCollectionItem>,
    pub repeat_reminders: Vec<SmartRepeatReminder>,
    pub reorder_predictions: Vec<SmartReorderPrediction>,
    pub customer_profitability: Vec<SmartCustomerProfitability>,
}

// ==================== BIAYA OPERASIONAL / EXPENSES ====================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Expense {
    pub id: String,
    pub expense_no: String,
    pub expense_date: String,
    pub category: String,
    pub description: String,
    pub amount: i64,
    pub payment_method: String,
    pub reference_no: String,
    pub notes: String,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateExpenseInput {
    pub id: Option<String>,
    pub expense_date: String,
    pub category: String,
    pub description: String,
    pub amount: i64,
    pub payment_method: String,
    pub reference_no: String,
    pub notes: String,
}

// ==================== PURCHASING / PEMBELIAN BARANG ====================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Supplier {
    pub id: String,
    pub code: String,
    pub name: String,
    pub phone: String,
    pub city: String,
    pub address: String,
    pub pic_name: String,
    pub notes: String,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Purchase {
    pub id: String,
    pub purchase_no: String,
    pub purchase_date: String,
    pub supplier_id: Option<String>,
    pub supplier_name: String,
    pub supplier_invoice_no: String,
    pub status: String,         // ORDERED | RECEIVED | CANCELLED
    pub payment_status: String, // UNPAID | PARTIAL | PAID
    pub subtotal_amount: i64,
    pub tax_rate_bps: i32,
    pub tax_amount: i64,
    pub grand_total: i64,
    pub paid_amount: i64,
    pub remaining_amount: i64,
    pub notes: String,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

impl Purchase {
    pub fn status_label(&self) -> &'static str {
        match self.status.as_str() {
            "RECEIVED" => "Barang Diterima",
            "CANCELLED" => "Dibatalkan",
            _ => "Dipesan (PO)",
        }
    }

    pub fn payment_label(&self) -> &'static str {
        match self.payment_status.as_str() {
            "PAID" => "Lunas",
            "PARTIAL" => "Sebagian",
            _ => "Belum Bayar",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PurchaseItem {
    pub id: String,
    pub purchase_id: String,
    pub line_no: i32,
    pub product_id: Option<String>,
    pub product_name_snapshot: String,
    pub unit_snapshot: String,
    pub qty: f64,
    pub unit_cost: i64,
    pub line_total: i64,
    pub item_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PurchasePayment {
    pub id: String,
    pub purchase_id: String,
    pub payment_date: String,
    pub amount: i64,
    pub method: String,
    pub reference_no: String,
    pub notes: String,
    pub created_by: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PurchaseDetail {
    pub purchase: Purchase,
    pub items: Vec<PurchaseItem>,
    pub payments: Vec<PurchasePayment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePurchaseItemInput {
    pub product_id: Option<String>,
    pub product_name: String,
    pub unit_code: String,
    pub qty: f64,
    pub unit_cost: i64,
    pub item_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePurchaseInput {
    pub supplier_id: Option<String>,
    pub supplier_name: String,
    pub supplier_invoice_no: String,
    pub purchase_date: String,
    pub tax_rate_bps: i32,
    pub mark_received: bool,
    pub notes: String,
    pub items: Vec<CreatePurchaseItemInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordPurchasePaymentInput {
    pub payment_date: String,
    pub amount: i64,
    pub method: String,
    pub reference_no: String,
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupplierPriceQuote {
    pub id: String,
    pub product_id: String,
    pub product_name: String,
    pub product_sku: String,
    pub unit_code: String,
    pub supplier_id: String,
    pub supplier_name: String,
    pub unit_price: i64,
    pub bulk_min_qty: f64,
    pub bulk_discount_bps: i32,
    pub bulk_discount_amount: i64,
    pub bulk_unit_price: i64,
    pub has_bulk_discount: bool,
    pub bulk_discount_label: String,
    pub effective_price: i64,
    pub effective_total: i64,
    pub notes: String,
    pub updated_by: String,
    pub updated_at: String,
    pub is_cheapest: bool,
    pub diff_from_cheapest: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupplierMatrixRow {
    pub supplier_id: String,
    pub supplier_code: String,
    pub supplier_name: String,
    pub supplier_phone: String,
    pub supplier_city: String,
    pub quote_id: Option<String>,
    pub unit_price: i64,
    pub bulk_min_qty: f64,
    pub bulk_discount_bps: i32,
    pub bulk_discount_pct_str: String,
    pub bulk_discount_amount: i64,
    pub bulk_unit_price: i64,
    pub has_bulk_discount: bool,
    pub bulk_discount_label: String,
    pub bulk_applied: bool,
    pub effective_price: i64,
    pub effective_total: i64,
    pub is_cheapest: bool,
    pub diff_from_cheapest: i64,
    pub notes: String,
    pub updated_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductPriceComparison {
    pub product_id: String,
    pub product_name: String,
    pub product_sku: String,
    pub unit_code: String,
    pub quotes: Vec<SupplierPriceQuote>,
    pub cheapest_quote: Option<SupplierPriceQuote>,
    pub highest_price: i64,
    pub potential_savings: i64,
}

/// Computes bulk discounted unit price, effective price at `sim_qty`, and human-readable label.
pub fn compute_bulk_quote_metrics(
    unit_price: i64,
    bulk_min_qty: f64,
    bulk_discount_bps: i32,
    bulk_discount_amount: i64,
    unit_code: &str,
    sim_qty: f64,
) -> (i64, bool, String, bool, i64, i64) {
    let clean_qty = if sim_qty > 0.0 { sim_qty } else { 1.0 };
    let clean_min = if bulk_min_qty > 0.0 {
        bulk_min_qty
    } else {
        0.0
    };
    let pct_disc = if clean_min > 0.0 && bulk_discount_bps > 0 {
        crate::apply_bps(unit_price, bulk_discount_bps.clamp(0, 10_000))
    } else {
        0
    };
    let flat_disc = if clean_min > 0.0 && bulk_discount_amount > 0 {
        bulk_discount_amount
    } else {
        0
    };
    let bulk_unit_price = if clean_min > 0.0 && (pct_disc > 0 || flat_disc > 0) {
        (unit_price - pct_disc - flat_disc).max(0)
    } else {
        unit_price
    };
    let has_bulk = clean_min > 0.0 && unit_price > 0 && bulk_unit_price < unit_price;
    let bulk_applied = has_bulk && clean_qty + 0.0001 >= clean_min;
    let effective_price = if bulk_applied {
        bulk_unit_price
    } else {
        unit_price
    };
    let effective_total = (effective_price as f64 * clean_qty).round() as i64;

    let label = if has_bulk {
        let qty_txt = if (clean_min - clean_min.round()).abs() < 0.001 {
            format!("{}", clean_min.round() as i64)
        } else {
            format!("{clean_min:.2}")
        };
        let disc_desc = match (bulk_discount_bps > 0, bulk_discount_amount > 0) {
            (true, true) => format!(
                "Diskon {} + {}",
                crate::format_bps_percent(bulk_discount_bps),
                crate::format_idr(bulk_discount_amount)
            ),
            (true, false) => format!("Diskon {}", crate::format_bps_percent(bulk_discount_bps)),
            (false, true) => format!(
                "Potongan {}/{}",
                crate::format_idr(bulk_discount_amount),
                unit_code
            ),
            (false, false) => String::new(),
        };
        format!(
            "Beli ≥ {qty_txt} {unit_code}: {disc_desc} → {}",
            crate::format_idr(bulk_unit_price)
        )
    } else {
        String::new()
    };

    (
        bulk_unit_price,
        has_bulk,
        label,
        bulk_applied,
        effective_price,
        effective_total,
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupplierInquiry {
    pub id: String,
    pub rfq_no: String,
    pub title: String,
    pub inquiry_date: String,
    pub deadline_date: String,
    pub status: String, // OPEN | CLOSED
    pub notes: String,
    pub created_by: String,
    pub item_count: i64,
    pub invite_count: i64,
    pub response_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupplierInquiryItem {
    pub id: String,
    pub inquiry_id: String,
    pub line_no: i32,
    pub product_id: Option<String>,
    pub product_name_snapshot: String,
    pub unit_snapshot: String,
    pub requested_qty: f64,
    pub item_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupplierInquiryInvite {
    pub id: String,
    pub inquiry_id: String,
    pub supplier_id: String,
    pub supplier_code: String,
    pub supplier_name: String,
    pub supplier_phone: String,
    pub supplier_city: String,
    pub public_token: String,
    pub public_url: String,
    pub status: String, // PENDING | SUBMITTED
    pub submitted_at: String,
    pub supplier_pic_name: String,
    pub supplier_notes: String,
    pub total_quoted_amount: i64,
    pub quoted_item_count: usize,
    pub wa_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupplierInquiryResponseItem {
    pub id: String,
    pub invite_id: String,
    pub inquiry_item_id: String,
    pub supplier_id: String,
    pub supplier_name: String,
    pub unit_price: i64,
    pub bulk_min_qty: f64,
    pub bulk_discount_bps: i32,
    pub bulk_discount_pct_str: String,
    pub bulk_discount_amount: i64,
    pub bulk_unit_price: i64,
    pub has_bulk_discount: bool,
    pub bulk_discount_label: String,
    pub bulk_applied: bool,
    pub effective_price: i64,
    pub effective_total: i64,
    pub is_cheapest: bool,
    pub diff_from_cheapest: i64,
    pub notes: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RfqItemComparison {
    pub item: SupplierInquiryItem,
    pub offers: Vec<SupplierInquiryResponseItem>,
    pub cheapest_offer: Option<SupplierInquiryResponseItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupplierInquiryDetail {
    pub inquiry: SupplierInquiry,
    pub items: Vec<SupplierInquiryItem>,
    pub invites: Vec<SupplierInquiryInvite>,
    pub comparisons: Vec<RfqItemComparison>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicRfqItemEntry {
    pub inquiry_item_id: String,
    pub line_no: i32,
    pub product_name: String,
    pub unit_code: String,
    pub requested_qty: f64,
    pub item_note: String,
    pub unit_price: i64,
    pub bulk_min_qty: f64,
    pub bulk_discount_pct_str: String,
    pub bulk_discount_amount: i64,
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicRfqView {
    pub inquiry: SupplierInquiry,
    pub invite_id: String,
    pub supplier_id: String,
    pub supplier_name: String,
    pub supplier_city: String,
    pub public_token: String,
    pub invite_status: String,
    pub submitted_at: String,
    pub supplier_pic_name: String,
    pub supplier_notes: String,
    pub items: Vec<PublicRfqItemEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockLedgerEntry {
    pub id: String,
    pub entry_date: String,
    pub product_id: String,
    pub product_sku: String,
    pub product_name_snapshot: String,
    pub unit_snapshot: String,
    pub voucher_type: String,
    pub voucher_id: String,
    pub voucher_no: String,
    pub voucher_href: String,
    pub qty_delta: f64,
    pub qty_after: f64,
    pub unit_cost: i64,
    pub value_delta: i64,
    pub reason: String,
    pub notes: String,
    pub actor_name: String,
    pub created_at: String,
}

impl StockLedgerEntry {
    pub fn voucher_type_label(&self) -> &'static str {
        match self.voucher_type.as_str() {
            "OPENING" => "Stok Awal",
            "PURCHASE_IN" => "Pembelian Masuk",
            "PURCHASE_CANCEL" => "Batal Pembelian",
            "DELIVERY_OUT" => "Surat Jalan Keluar",
            "DELIVERY_REVERSAL" => "Revisi / Hapus SJ",
            "ADJUSTMENT_IN" => "Adjustment (+)",
            "ADJUSTMENT_OUT" => "Adjustment (-)",
            "OPNAME" => "Stock Opname",
            _ => "Mutasi Stok",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockAdjustment {
    pub id: String,
    pub adjustment_no: String,
    pub adjustment_date: String,
    pub adjustment_type: String, // OPENING | OPNAME | INCREASE | DECREASE | DAMAGED | LOST | RETURN
    pub reason: String,
    pub notes: String,
    pub total_items: i64,
    pub total_value_impact: i64,
    pub created_by: String,
    pub created_at: String,
}

impl StockAdjustment {
    pub fn type_label(&self) -> &'static str {
        match self.adjustment_type.as_str() {
            "OPENING" => "Stok Awal (Opening)",
            "OPNAME" => "Stock Opname (Fisik)",
            "INCREASE" => "Penambahan Stok (+)",
            "DECREASE" => "Pengurangan Stok (-)",
            "DAMAGED" => "Barang Rusak / Cacat",
            "LOST" => "Barang Hilang / Susut",
            "RETURN" => "Retur Barang Masuk",
            _ => "Penyesuaian Stok",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockAdjustmentItem {
    pub id: String,
    pub adjustment_id: String,
    pub line_no: i32,
    pub product_id: String,
    pub product_sku: String,
    pub product_name_snapshot: String,
    pub unit_snapshot: String,
    pub qty_before: f64,
    pub qty_delta: f64,
    pub qty_after: f64,
    pub unit_cost: i64,
    pub value_impact: i64,
    pub item_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockAdjustmentDetail {
    pub adjustment: StockAdjustment,
    pub items: Vec<StockAdjustmentItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StockOverviewSummary {
    pub total_tracked_skus: i64,
    pub total_qty_on_hand: f64,
    pub low_stock_count: i64,
    pub out_of_stock_count: i64,
    pub healthy_stock_count: i64,
    pub total_valuation: i64,
    pub total_adjustments: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiFaq {
    pub id: String,
    pub category: String,
    pub question: String,
    pub keywords: String,
    pub answer: String,
    pub live_metric: String,
    pub hit_count: i64,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
}

impl AiFaq {
    pub fn live_metric_label(&self) -> &'static str {
        match self.live_metric.as_str() {
            "SALES_THIS_MONTH" => "SQL Live: Penjualan Bulan Ini",
            "AR_SUMMARY" => "SQL Live: Ringkasan Piutang",
            "AP_SUMMARY" => "SQL Live: Ringkasan Hutang Supplier",
            "STOCK_ALERT" => "SQL Live: Peringatan Stok Menipis/Habis",
            "TOP_CUSTOMERS" => "SQL Live: Top 5 Customer",
            "TOP_PRODUCTS" => "SQL Live: Top 5 Produk Terlaris",
            "BANK_ACCOUNTS" => "SQL Live: Daftar Rekening Aktif",
            "DELIVERY_PENDING" => "SQL Live: PO Belum Kirim Penuh",
            "CASH_SUMMARY" => "SQL Live: Ringkasan Arus Kas",
            _ => "Jawaban FAQ Standar",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiTypoCorrection {
    pub original: String,
    pub corrected: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiFaqSuggestion {
    pub id: String,
    pub category: String,
    pub question: String,
    pub confidence_pct: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiAskResponse {
    pub matched: bool,
    pub confidence_pct: i32,
    pub faq_id: Option<String>,
    pub category: String,
    pub matched_question: String,
    pub answer: String,
    pub live_sql_summary: String,
    pub matched_keywords: Vec<String>,
    pub typo_corrections: Vec<AiTypoCorrection>,
    pub suggestions: Vec<AiFaqSuggestion>,
}
