-- Migration 0017: Full operational permissions for STAFF_ADMIN (Pembelian s/d Penjualan) without profit/sensitive data
UPDATE roles
SET description = 'Mengelola operasional lengkap dari Pembelian (PO supplier, perbandingan harga toko, terima barang, bayar supplier) sampai Penjualan (penawaran, harga khusus customer, PO, surat jalan, invoice, catat pembayaran, laporan operasional). Tanpa akses Profit/Margin/HPP penjualan, ACC Penawaran, Biaya Operasional, Saldo Bank/Neraca/Kas, Hapus/Batal transaksi, Audit Log, atau Pengaturan.',
    permissions_json = '["dashboard.view","orders.view","orders.create","orders.approve_po","delivery.manage","payments.record","customers.manage","pricing.manage","products.manage","reports.view","reports.export"]',
    updated_at = datetime('now')
WHERE code = 'STAFF_ADMIN';
