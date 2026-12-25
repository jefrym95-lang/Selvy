-- Migration 0003: Ultimate-POS-grade Global Settings & Granular Role/Permission RBAC

-- 1. Expanded Global Business, Sales, Print, and UI Settings
ALTER TABLE company_settings ADD COLUMN tax_id TEXT NOT NULL DEFAULT '';
ALTER TABLE company_settings ADD COLUMN website TEXT NOT NULL DEFAULT '';
ALTER TABLE company_settings ADD COLUMN currency_symbol TEXT NOT NULL DEFAULT 'Rp';
ALTER TABLE company_settings ADD COLUMN payment_terms_days INTEGER NOT NULL DEFAULT 14;
ALTER TABLE company_settings ADD COLUMN default_price_policy TEXT NOT NULL DEFAULT 'HIGHEST';
ALTER TABLE company_settings ADD COLUMN quotation_validity_days INTEGER NOT NULL DEFAULT 14;
ALTER TABLE company_settings ADD COLUMN quotation_notes TEXT NOT NULL DEFAULT 'Harga dan ketersediaan barang dapat berubah sewaktu-waktu tanpa pemberitahuan sebelumnya.';
ALTER TABLE company_settings ADD COLUMN invoice_notes TEXT NOT NULL DEFAULT 'Mohon sertakan nomor invoice pada berita transfer pembayaran.';
ALTER TABLE company_settings ADD COLUMN delivery_notes_default TEXT NOT NULL DEFAULT 'Barang telah diterima dalam kondisi baik dan lengkap.';
ALTER TABLE company_settings ADD COLUMN print_show_letterhead INTEGER NOT NULL DEFAULT 1;
ALTER TABLE company_settings ADD COLUMN print_show_bank_on_invoice INTEGER NOT NULL DEFAULT 1;
ALTER TABLE company_settings ADD COLUMN print_show_signatory INTEGER NOT NULL DEFAULT 1;
ALTER TABLE company_settings ADD COLUMN print_paper_size TEXT NOT NULL DEFAULT 'A4';
ALTER TABLE company_settings ADD COLUMN ui_density TEXT NOT NULL DEFAULT 'comfortable';
ALTER TABLE company_settings ADD COLUMN default_unit_code TEXT NOT NULL DEFAULT 'PCS';
ALTER TABLE company_settings ADD COLUMN enable_quick_guide INTEGER NOT NULL DEFAULT 1;

-- 2. Granular Roles & Permissions Table
CREATE TABLE IF NOT EXISTS roles (
    code TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    is_system INTEGER NOT NULL DEFAULT 0,
    permissions_json TEXT NOT NULL DEFAULT '[]',
    updated_at TEXT NOT NULL
);

INSERT OR IGNORE INTO roles (code, name, description, is_system, permissions_json, updated_at) VALUES
('OWNER', 'Owner / Super Admin', 'Akses penuh seluruh modul, profit/HPP, pengaturan bisnis, tema, backup, serta manajemen user & role.', 1,
 '["dashboard.view","orders.view","orders.create","orders.approve_po","delivery.manage","payments.record","customers.manage","pricing.manage","products.manage","profit.view","reports.view","reports.export","settings.manage","users.manage"]',
 datetime('now')),
('MANAGER', 'Manager Operasional', 'Kelola penuh operasional penjualan, harga khusus customer, pengiriman, pembayaran, laporan & profit tanpa akses ubah role sistem.', 1,
 '["dashboard.view","orders.view","orders.create","orders.approve_po","delivery.manage","payments.record","customers.manage","pricing.manage","products.manage","profit.view","reports.view","reports.export"]',
 datetime('now')),
('SALES', 'Admin Penjualan / Sales', 'Buat penawaran, input PO, kelola customer, harga khusus & katalog barang. Tidak dapat melihat HPP/Profit atau mencatat pembayaran.', 1,
 '["dashboard.view","orders.view","orders.create","orders.approve_po","customers.manage","pricing.manage","products.manage","reports.view"]',
 datetime('now')),
('FINANCE', 'Finance & Piutang', 'Pantau invoice, catat pembayaran DP/termin/lunas, analisa HPP/profit, dan export laporan Excel.', 1,
 '["dashboard.view","orders.view","payments.record","profit.view","reports.view","reports.export"]',
 datetime('now')),
('WAREHOUSE', 'Gudang & Pengiriman', 'Akses daftar order, cetak Surat Jalan (DO), dan perbarui status pengiriman serta nama penerima barang.', 1,
 '["dashboard.view","orders.view","delivery.manage"]',
 datetime('now')),
('VIEWER', 'Auditor / Read-Only', 'Hanya melihat Dashboard, Order, Laporan dan mencetak dokumen tanpa izin mengubah data.', 1,
 '["dashboard.view","orders.view","reports.view"]',
 datetime('now'));

-- 3. Link users to granular role_code (preserving legacy role CHECK constraint for zero-risk migration)
ALTER TABLE users ADD COLUMN role_code TEXT NOT NULL DEFAULT '';
UPDATE users SET role_code = role WHERE role_code = '';
