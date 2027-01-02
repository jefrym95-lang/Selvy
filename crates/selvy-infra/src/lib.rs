pub mod auth;
pub mod db;
pub mod export_xlsx;
pub mod gsheets_sync;
pub mod importer;
pub mod pdf;
pub mod push;
pub mod repo_dashboard;
pub mod repo_expenses;
pub mod repo_master;
pub mod repo_orders;
pub mod repo_purchases;
pub mod repo_smart_ai;
pub mod repo_stock;
pub mod signature_path;

pub use auth::{AuthRepo, RoleRepo};
pub use db::{backup_database, create_pool, run_verified_backup, spawn_daily_backup_worker};
pub use export_xlsx::{export_orders_xlsx, export_orders_xlsx_filtered};
pub use gsheets_sync::{
    BackupSnapshot, backup_database_to_gdrive, build_backup_snapshot, extract_drive_folder_id,
    extract_service_account_email, spawn_backup_sync_worker, sync_backup_to_google_sheets,
};
pub use importer::{
    DEFAULT_RAW_SHEET_ID, DEFAULT_RAW_SHEET_URL, ImportSummary, KkmExportPayload,
    canonical_product_key, clean_product_display_name, deduplicate_existing_products,
    import_kkm_payload, sync_from_raw_google_sheet,
};
pub use pdf::{generate_delivery_order_pdf, generate_invoice_pdf, generate_quotation_pdf};
pub use push::{AppNotification, PushRepo, spawn_overdue_push_worker};
pub use repo_dashboard::DashboardRepo;
pub use repo_expenses::ExpenseRepo;
pub use repo_master::{
    AuditRepo, CustomerPriceRepo, CustomerRepo, ProductRepo, SettingsRepo, SyncLogRepo,
};
pub use repo_orders::{OrderFilter, OrderRepo};
pub use repo_purchases::{
    CreateInquiryInput, CreateInquiryItemInput, PurchaseFilter, PurchaseRepo, SubmitRfqItemInput,
    SubmitRfqResponseInput, SubmittedRfqSummary, SupplierInquiryRepo, SupplierQuoteRepo,
    SupplierRepo,
};
pub use repo_smart_ai::SmartAiRepo;
pub use repo_stock::{
    CreateStockAdjustmentInput, CreateStockAdjustmentItemInput, StockLedgerFilter,
    StockMovementInput, StockRepo,
};
