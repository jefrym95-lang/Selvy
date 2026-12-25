-- Migration 2: Per-customer product pricing (default = highest price) + Global UI Theme Palette

ALTER TABLE company_settings ADD COLUMN theme_palette TEXT NOT NULL DEFAULT 'cobalt-navy';
ALTER TABLE company_settings ADD COLUMN theme_custom_primary TEXT NOT NULL DEFAULT '';

CREATE TABLE IF NOT EXISTS customer_product_prices (
    id TEXT PRIMARY KEY NOT NULL,
    customer_id TEXT NOT NULL REFERENCES customers(id) ON DELETE CASCADE,
    product_id TEXT NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    custom_price INTEGER NOT NULL CHECK (custom_price >= 0),
    notes TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    UNIQUE(customer_id, product_id)
);

CREATE INDEX IF NOT EXISTS idx_cpp_customer ON customer_product_prices(customer_id);
CREATE INDEX IF NOT EXISTS idx_cpp_product ON customer_product_prices(product_id);
