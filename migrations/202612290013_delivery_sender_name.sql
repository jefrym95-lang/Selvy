-- Migration 0013: Add dedicated sender_name (Pengirim / Supir) for Surat Jalan Utama & Parsial
-- so Surat Jalan is signed by the sender/driver instead of the company owner.

ALTER TABLE orders ADD COLUMN sender_name TEXT NOT NULL DEFAULT '';
ALTER TABLE delivery_orders ADD COLUMN sender_name TEXT NOT NULL DEFAULT '';
