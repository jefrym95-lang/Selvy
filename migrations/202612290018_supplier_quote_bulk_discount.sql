-- Migration 0018: Bulk quantity discount fields on supplier_price_quotes
ALTER TABLE supplier_price_quotes ADD COLUMN bulk_min_qty REAL NOT NULL DEFAULT 0;
ALTER TABLE supplier_price_quotes ADD COLUMN bulk_discount_bps INTEGER NOT NULL DEFAULT 0;
ALTER TABLE supplier_price_quotes ADD COLUMN bulk_discount_amount INTEGER NOT NULL DEFAULT 0;
