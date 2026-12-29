-- Migration 0016: Supplier Price Comparison (Perbandingan Harga Toko A / B / C)

CREATE TABLE IF NOT EXISTS supplier_price_quotes (
    id TEXT PRIMARY KEY,
    product_id TEXT NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    supplier_id TEXT NOT NULL REFERENCES suppliers(id) ON DELETE CASCADE,
    unit_price INTEGER NOT NULL DEFAULT 0,
    notes TEXT NOT NULL DEFAULT '',
    updated_by TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    UNIQUE(product_id, supplier_id)
);
CREATE INDEX IF NOT EXISTS idx_sup_quote_prod ON supplier_price_quotes(product_id);
CREATE INDEX IF NOT EXISTS idx_sup_quote_sup ON supplier_price_quotes(supplier_id);
