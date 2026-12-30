-- Enterprise Inventory Stock Management, Immutable Stock Ledger & Stock Adjustment / Opname
ALTER TABLE products ADD COLUMN stock_qty REAL NOT NULL DEFAULT 0;
ALTER TABLE products ADD COLUMN min_stock_qty REAL NOT NULL DEFAULT 0;
ALTER TABLE products ADD COLUMN track_stock INTEGER NOT NULL DEFAULT 1;

-- Immutable append-only Stock Ledger (Kartu Stok): every movement is recorded forever
CREATE TABLE IF NOT EXISTS stock_ledger_entries (
    id TEXT PRIMARY KEY NOT NULL,
    entry_date TEXT NOT NULL,
    product_id TEXT NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    product_name_snapshot TEXT NOT NULL,
    unit_snapshot TEXT NOT NULL DEFAULT 'PCS',
    voucher_type TEXT NOT NULL CHECK (voucher_type IN (
        'OPENING',
        'PURCHASE_IN',
        'PURCHASE_CANCEL',
        'DELIVERY_OUT',
        'DELIVERY_REVERSAL',
        'ADJUSTMENT_IN',
        'ADJUSTMENT_OUT',
        'OPNAME'
    )),
    voucher_id TEXT NOT NULL,
    voucher_no TEXT NOT NULL,
    qty_delta REAL NOT NULL,
    qty_after REAL NOT NULL,
    unit_cost INTEGER NOT NULL DEFAULT 0,
    value_delta INTEGER NOT NULL DEFAULT 0,
    reason TEXT NOT NULL DEFAULT '',
    notes TEXT NOT NULL DEFAULT '',
    actor_name TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_stock_ledger_prod ON stock_ledger_entries(product_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_stock_ledger_date ON stock_ledger_entries(entry_date DESC, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_stock_ledger_voucher ON stock_ledger_entries(voucher_type, voucher_id);

-- Stock Adjustments & Stock Opname documents (ADJ-YYYY-000001)
CREATE TABLE IF NOT EXISTS stock_adjustments (
    id TEXT PRIMARY KEY NOT NULL,
    adjustment_no TEXT NOT NULL UNIQUE,
    adjustment_date TEXT NOT NULL,
    adjustment_type TEXT NOT NULL CHECK (adjustment_type IN (
        'OPENING',
        'OPNAME',
        'INCREASE',
        'DECREASE',
        'DAMAGED',
        'LOST',
        'RETURN'
    )),
    reason TEXT NOT NULL DEFAULT '',
    notes TEXT NOT NULL DEFAULT '',
    total_items INTEGER NOT NULL DEFAULT 0,
    total_value_impact INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_stock_adjustments_date ON stock_adjustments(adjustment_date DESC, created_at DESC);

CREATE TABLE IF NOT EXISTS stock_adjustment_items (
    id TEXT PRIMARY KEY NOT NULL,
    adjustment_id TEXT NOT NULL REFERENCES stock_adjustments(id) ON DELETE CASCADE,
    line_no INTEGER NOT NULL,
    product_id TEXT NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    product_name_snapshot TEXT NOT NULL,
    unit_snapshot TEXT NOT NULL DEFAULT 'PCS',
    qty_before REAL NOT NULL,
    qty_delta REAL NOT NULL,
    qty_after REAL NOT NULL,
    unit_cost INTEGER NOT NULL DEFAULT 0,
    value_impact INTEGER NOT NULL DEFAULT 0,
    item_note TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_stock_adj_items_adj ON stock_adjustment_items(adjustment_id, line_no);
