-- Migration 0005: Owner quotation approval workflow, public quotation link token, and alternate WhatsApp number

ALTER TABLE customers ADD COLUMN alt_phone TEXT NOT NULL DEFAULT '';

ALTER TABLE orders ADD COLUMN approval_status TEXT NOT NULL DEFAULT 'APPROVED';
ALTER TABLE orders ADD COLUMN approved_by TEXT NOT NULL DEFAULT '';
ALTER TABLE orders ADD COLUMN approved_at TEXT;
ALTER TABLE orders ADD COLUMN approval_notes TEXT NOT NULL DEFAULT '';
ALTER TABLE orders ADD COLUMN public_token TEXT NOT NULL DEFAULT '';

UPDATE orders
SET public_token = lower(hex(randomblob(16)))
WHERE public_token = '';

CREATE INDEX IF NOT EXISTS idx_orders_public_token ON orders(public_token);
