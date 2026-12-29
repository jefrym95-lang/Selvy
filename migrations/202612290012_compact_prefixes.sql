-- Migration 0012: Configurable short prefixes for all documents (including Purchases & Expenses)
-- and switch legacy default 'KKM' quotation prefix to 'SDJ' (PT. SILEM DELAPAN JAYA).

ALTER TABLE company_settings ADD COLUMN purchase_prefix TEXT NOT NULL DEFAULT 'PB';
ALTER TABLE company_settings ADD COLUMN expense_prefix TEXT NOT NULL DEFAULT 'BY';

UPDATE company_settings
SET quotation_prefix = 'SDJ',
    updated_at = datetime('now')
WHERE UPPER(TRIM(quotation_prefix)) = 'KKM';
