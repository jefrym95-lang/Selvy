-- Migration 0014: Per-customer payment terms (NET days, NULL = inherit global company default, 0 = COD)

ALTER TABLE customers ADD COLUMN payment_terms_days INTEGER;
