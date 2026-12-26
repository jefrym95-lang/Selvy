-- Phase 0 Security & Transaction Hardening
-- 1. Idempotency key for payments to prevent duplicate double-submit entries
ALTER TABLE payments ADD COLUMN idempotency_key TEXT;
CREATE UNIQUE INDEX IF NOT EXISTS idx_payments_idempotency
    ON payments(idempotency_key)
    WHERE idempotency_key IS NOT NULL AND idempotency_key != '';
