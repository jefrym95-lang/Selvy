-- Migration 0010: Anti-fraud Staff Admin Operational role
INSERT OR IGNORE INTO roles (code, name, description, is_system, permissions_json, updated_at) VALUES
('STAFF_ADMIN', 'Staff Admin Operasional',
 'Membantu Owner membuat penawaran, input PO, surat jalan (DO), kelola kontak, produk, dan input pembelian. Tanpa akses HPP/Profit, ACC Penawaran, Pembayaran/Kas, Biaya Operasional, Laporan Keuangan, Hapus/Batal transaksi, atau Pengaturan.',
 1,
 '["dashboard.view","orders.view","orders.create","orders.approve_po","delivery.manage","customers.manage","products.manage"]',
 datetime('now'));
