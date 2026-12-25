-- Selvy (CV. Krisna Karya Mandiri) Initial Relational SQL Schema
-- Engine: SQLite 3 (WAL mode, foreign keys enforced)

PRAGMA foreign_keys = ON;

-- 1. Users & RBAC
CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY NOT NULL,
    username TEXT NOT NULL UNIQUE COLLATE NOCASE,
    full_name TEXT NOT NULL,
    email TEXT NOT NULL DEFAULT '',
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('OWNER', 'SALES', 'FINANCE', 'WAREHOUSE')),
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sessions_user ON sessions(user_id);
CREATE INDEX IF NOT EXISTS idx_sessions_expires ON sessions(expires_at);

-- 2. Company Settings (Singleton id = 1)
CREATE TABLE IF NOT EXISTS company_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    company_name TEXT NOT NULL,
    business_desc TEXT NOT NULL,
    address TEXT NOT NULL,
    city TEXT NOT NULL,
    phone TEXT NOT NULL,
    email TEXT NOT NULL,
    signatory_name TEXT NOT NULL,
    signatory_title TEXT NOT NULL,
    quotation_prefix TEXT NOT NULL DEFAULT 'KKM',
    invoice_prefix TEXT NOT NULL DEFAULT 'INV',
    do_prefix TEXT NOT NULL DEFAULT 'DO',
    -- Basis points: 0 = 0.00%, 1100 = 11.00%, 1200 = 12.00%
    default_tax_rate_bps INTEGER NOT NULL DEFAULT 0 CHECK (default_tax_rate_bps >= 0 AND default_tax_rate_bps <= 10000),
    -- Basis points: 0 = 0.00%, 3000 = 30.00%, 5000 = 50.00%
    default_dp_percent_bps INTEGER NOT NULL DEFAULT 0 CHECK (default_dp_percent_bps >= 0 AND default_dp_percent_bps <= 10000),
    -- Google Sheets 3rd-party Read-Only Backup Mirror
    gsheets_backup_spreadsheet_id TEXT NOT NULL DEFAULT '',
    gsheets_sync_enabled INTEGER NOT NULL DEFAULT 0,
    gsheets_sync_interval_secs INTEGER NOT NULL DEFAULT 300 CHECK (gsheets_sync_interval_secs >= 60),
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS bank_accounts (
    id TEXT PRIMARY KEY NOT NULL,
    bank_name TEXT NOT NULL,
    account_number TEXT NOT NULL,
    account_holder TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 1,
    sort_order INTEGER NOT NULL DEFAULT 0
);

-- 3. Normalized Units
CREATE TABLE IF NOT EXISTS units (
    code TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 1
);

-- 4. Master Customer
CREATE TABLE IF NOT EXISTS customers (
    id TEXT PRIMARY KEY NOT NULL,
    code TEXT NOT NULL UNIQUE COLLATE NOCASE,
    name TEXT NOT NULL,
    address TEXT NOT NULL DEFAULT '',
    district TEXT NOT NULL DEFAULT '',
    city TEXT NOT NULL DEFAULT '',
    phone TEXT NOT NULL DEFAULT '',
    pic_name TEXT NOT NULL DEFAULT '',
    pic_phone TEXT NOT NULL DEFAULT '',
    pic_birthday TEXT,
    birthday_note TEXT NOT NULL DEFAULT '',
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_customers_name ON customers(name COLLATE NOCASE);

-- 5. Master Products
CREATE TABLE IF NOT EXISTS products (
    id TEXT PRIMARY KEY NOT NULL,
    sku TEXT NOT NULL UNIQUE COLLATE NOCASE,
    name TEXT NOT NULL,
    unit_code TEXT NOT NULL DEFAULT 'PCS' REFERENCES units(code),
    sell_price INTEGER NOT NULL DEFAULT 0 CHECK (sell_price >= 0),
    buy_price INTEGER NOT NULL DEFAULT 0 CHECK (buy_price >= 0),
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_products_name ON products(name COLLATE NOCASE);

-- 6. Atomic Daily Sequence Generator (KKM-001, INV-001, DO-001)
CREATE TABLE IF NOT EXISTS document_sequences (
    doc_date TEXT PRIMARY KEY NOT NULL, -- YYYY-MM-DD
    last_seq INTEGER NOT NULL DEFAULT 0
);

-- 7. Unified Order Lifecycle (Prospek -> Penawaran -> PO -> Delivery -> Invoice -> Payment)
CREATE TABLE IF NOT EXISTS orders (
    id TEXT PRIMARY KEY NOT NULL,
    customer_id TEXT NOT NULL REFERENCES customers(id),
    order_date TEXT NOT NULL,              -- YYYY-MM-DD (Tanggal Pesanan Masuk)
    quotation_no TEXT NOT NULL UNIQUE,     -- KKM-001/ID003/2026/001/17
    quotation_sent_at TEXT,                -- YYYY-MM-DD (Tanggal Kirim Penawaran)
    po_number TEXT NOT NULL DEFAULT '',    -- No PO dari Perusahaan Customer
    po_received_at TEXT,                   -- YYYY-MM-DD (Tanggal Terima PO)
    invoice_no TEXT UNIQUE,                -- INV-001/ID003/2026/001/17
    invoice_date TEXT,                     -- YYYY-MM-DD
    do_no TEXT UNIQUE,                     -- DO-001/ID003/2026/001/17
    delivery_date TEXT,                    -- YYYY-MM-DD
    delivered_at TEXT,                     -- YYYY-MM-DD
    receiver_name TEXT NOT NULL DEFAULT '',
    delivery_notes TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK (status IN (
        'DRAFT', 'QUOTATION_SENT', 'PO_RECEIVED', 'DELIVERING', 'DELIVERED', 'PAID', 'CANCELLED'
    )),
    payment_status TEXT NOT NULL DEFAULT 'UNPAID' CHECK (payment_status IN (
        'UNPAID', 'PARTIAL', 'PAID'
    )),
    -- Financial Totals (IDR integer — zero floating-point drift)
    subtotal_amount INTEGER NOT NULL DEFAULT 0,
    tax_rate_bps INTEGER NOT NULL DEFAULT 0 CHECK (tax_rate_bps >= 0 AND tax_rate_bps <= 10000),
    tax_amount INTEGER NOT NULL DEFAULT 0,
    grand_total INTEGER NOT NULL DEFAULT 0,
    -- Down Payment (DP) — default 0, configurable
    dp_percent_bps INTEGER NOT NULL DEFAULT 0 CHECK (dp_percent_bps >= 0 AND dp_percent_bps <= 10000),
    dp_amount INTEGER NOT NULL DEFAULT 0,
    -- Payment tracking
    paid_amount INTEGER NOT NULL DEFAULT 0,
    remaining_amount INTEGER NOT NULL DEFAULT 0,
    -- Cost & Profit (exact COGS = SUM(qty * unit_cost_snapshot))
    total_cogs INTEGER NOT NULL DEFAULT 0,
    total_profit INTEGER NOT NULL DEFAULT 0,
    notes TEXT NOT NULL DEFAULT '',
    created_by TEXT REFERENCES users(id),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_orders_order_date ON orders(order_date);
CREATE INDEX IF NOT EXISTS idx_orders_invoice_date ON orders(invoice_date);
CREATE INDEX IF NOT EXISTS idx_orders_status ON orders(status);
CREATE INDEX IF NOT EXISTS idx_orders_payment_status ON orders(payment_status);
CREATE INDEX IF NOT EXISTS idx_orders_customer_date ON orders(customer_id, order_date DESC);

-- 8. Order Line Items (with Immutable Price & Cost Snapshots)
CREATE TABLE IF NOT EXISTS order_items (
    id TEXT PRIMARY KEY NOT NULL,
    order_id TEXT NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    product_id TEXT REFERENCES products(id),
    line_no INTEGER NOT NULL,
    product_name_snapshot TEXT NOT NULL,
    unit_snapshot TEXT NOT NULL DEFAULT 'PCS',
    qty REAL NOT NULL CHECK (qty > 0),
    unit_price_snapshot INTEGER NOT NULL DEFAULT 0 CHECK (unit_price_snapshot >= 0),
    unit_cost_snapshot INTEGER NOT NULL DEFAULT 0 CHECK (unit_cost_snapshot >= 0),
    line_total INTEGER NOT NULL DEFAULT 0,
    line_cogs INTEGER NOT NULL DEFAULT 0,
    line_profit INTEGER NOT NULL DEFAULT 0,
    item_note TEXT NOT NULL DEFAULT '',
    UNIQUE(order_id, line_no)
);
CREATE INDEX IF NOT EXISTS idx_order_items_order ON order_items(order_id);
CREATE INDEX IF NOT EXISTS idx_order_items_product ON order_items(product_id);

-- 9. Payments Ledger (Supports DP, Termin, Pelunasan, Full)
CREATE TABLE IF NOT EXISTS payments (
    id TEXT PRIMARY KEY NOT NULL,
    order_id TEXT NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    payment_date TEXT NOT NULL,            -- YYYY-MM-DD
    amount INTEGER NOT NULL CHECK (amount > 0),
    payment_type TEXT NOT NULL CHECK (payment_type IN ('DP', 'TERMIN', 'PELUNASAN', 'FULL')),
    method TEXT NOT NULL DEFAULT 'TRANSFER',
    bank_account_id TEXT REFERENCES bank_accounts(id),
    reference_no TEXT NOT NULL DEFAULT '',
    notes TEXT NOT NULL DEFAULT '',
    recorded_by TEXT REFERENCES users(id),
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_payments_order ON payments(order_id);
CREATE INDEX IF NOT EXISTS idx_payments_date ON payments(payment_date);

-- 10. Audit Logs
CREATE TABLE IF NOT EXISTS audit_logs (
    id TEXT PRIMARY KEY NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    action TEXT NOT NULL,
    actor_id TEXT,
    actor_name TEXT NOT NULL,
    detail_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_audit_entity ON audit_logs(entity_type, entity_id);
CREATE INDEX IF NOT EXISTS idx_audit_created ON audit_logs(created_at DESC);

-- 11. Google Sheets Backup Mirror Sync Logs
CREATE TABLE IF NOT EXISTS sync_logs (
    id TEXT PRIMARY KEY NOT NULL,
    target TEXT NOT NULL DEFAULT 'GOOGLE_SHEETS',
    spreadsheet_id TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('SUCCESS', 'FAILED', 'SKIPPED')),
    orders_synced INTEGER NOT NULL DEFAULT 0,
    customers_synced INTEGER NOT NULL DEFAULT 0,
    products_synced INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    error_message TEXT NOT NULL DEFAULT '',
    synced_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sync_logs_time ON sync_logs(synced_at DESC);

-- Seed Default Units
INSERT OR IGNORE INTO units (code, name) VALUES
    ('DRUM', 'Drum'),
    ('PCS', 'Pieces'),
    ('SET', 'Set'),
    ('LCV', 'LCV'),
    ('LITER', 'Liter'),
    ('BOTOL', 'Botol'),
    ('DUS', 'Dus'),
    ('METER', 'Meter'),
    ('UNIT', 'Unit'),
    ('EACH', 'Each'),
    ('JASA', 'Jasa'),
    ('CV', 'CV');

-- Seed Default Company Settings (CV. Krisna Karya Mandiri, PPN 0%, DP 0%)
INSERT OR IGNORE INTO company_settings (
    id, company_name, business_desc, address, city, phone, email,
    signatory_name, signatory_title,
    quotation_prefix, invoice_prefix, do_prefix,
    default_tax_rate_bps, default_dp_percent_bps,
    gsheets_backup_spreadsheet_id, gsheets_sync_enabled, gsheets_sync_interval_secs,
    updated_at
) VALUES (
    1,
    'CV. KRISNA KARYA MANDIRI',
    'Distributor peralatan dan perlengkapan industri, pelumas, dan suku cadang',
    'Samarinda, Kalimantan Timur',
    'Samarinda',
    '082251489992',
    'silvia.liem04@gmail.com',
    'Silvia Herwiana Liem',
    'Direktur / Sales',
    'KKM',
    'INV',
    'DO',
    0,
    0,
    '1O0PBHAy9O1QKtInms6Kzub5MHm13OobIenq4YIsNJcI',
    0,
    300,
    '2026-12-25T00:00:00Z'
);

-- Seed Default Bank Accounts (from SURAT - INVOICE PRINT)
INSERT OR IGNORE INTO bank_accounts (id, bank_name, account_number, account_holder, is_active, sort_order) VALUES
    ('bank-bca-1', 'Bank Central Asia (BCA)', '0271579402', 'Silvia Herwiana Liem', 1, 1),
    ('bank-mandiri-1', 'Bank Mandiri', '1480016216973', 'Silvia Herwiana Liem', 1, 2);
