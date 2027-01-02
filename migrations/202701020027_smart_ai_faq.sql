-- Smart Bisnis AI: Basis Data FAQ SQL dengan pencocokan kata kunci, toleransi typo (fuzzy), & metrik SQL live

CREATE TABLE IF NOT EXISTS ai_faq (
    id TEXT PRIMARY KEY NOT NULL,
    category TEXT NOT NULL DEFAULT 'UMUM',
    question TEXT NOT NULL,
    keywords TEXT NOT NULL DEFAULT '',
    answer TEXT NOT NULL,
    live_metric TEXT NOT NULL DEFAULT '',
    hit_count INTEGER NOT NULL DEFAULT 0,
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_ai_faq_active ON ai_faq(is_active, category);

INSERT OR IGNORE INTO ai_faq (id, category, question, keywords, answer, live_metric, hit_count, is_active) VALUES
(
    'faq-sales-month',
    'PENJUALAN',
    'Bagaimana performa omzet dan penjualan bulan ini?',
    'omzet, omset, penjualan, sales, pendapatan, bulan ini, transaksi, profit, laba, margin, untung',
    'Berikut ringkasan performa penjualan periode bulan berjalan langsung dari basis data transaksi. Anda juga dapat memantau detail grafik serta ekspor Excel melalui menu Laporan & Analisa atau Buku Besar Penjualan.',
    'SALES_THIS_MONTH',
    0,
    1
),
(
    'faq-ar-unpaid',
    'KEUANGAN',
    'Siapa saja customer yang memiliki piutang atau tagihan belum dibayar?',
    'piutang, tagihan, belum bayar, belum lunas, tunggakan, jatuh tempo, ar, customer, telat bayar, penagihan',
    'Tagihan piutang dihitung otomatis dari seluruh Invoice/PO aktif yang masih memiliki sisa pembayaran. Anda dapat menagih langsung via tombol Tagih WA di tabel Antrean Penagihan atau membuka menu Penjualan -> Buku Besar Piutang.',
    'AR_SUMMARY',
    0,
    1
),
(
    'faq-ap-unpaid',
    'PEMBELIAN',
    'Berapa total hutang ke supplier yang belum lunas saat ini?',
    'hutang, utang, supplier, pemasok, pembelian, ap, belum dibayar, bayar supplier, tagihan supplier',
    'Pembelian barang dengan pembayaran awal Rp 0 atau pembayaran parsial otomatis tercatat sebagai Hutang Usaha (AP). Untuk mencatat pelunasan ke supplier, buka menu Pembelian -> Daftar Pembelian lalu klik detail transaksi terkait.',
    'AP_SUMMARY',
    0,
    1
),
(
    'faq-stock-alert',
    'STOK',
    'Produk apa saja yang stoknya menipis atau sudah habis?',
    'stok, stock, persediaan, gudang, habis, menipis, menipis, alert, minimum, restock, barang habis, opname',
    'Sistem memantau saldo stok secara real-time dari setiap transaksi Pembelian, Surat Jalan, dan Stock Adjustment. Segera lakukan pengadaan ulang untuk item prioritas fast-moving melalui menu Pembelian atau Manajemen Stok.',
    'STOCK_ALERT',
    0,
    1
),
(
    'faq-top-customers',
    'PENJUALAN',
    'Siapa daftar customer terbesar atau paling aktif bertransaksi?',
    'customer terbaik, pelanggan terbaik, top customer, pembeli terbanyak, loyal, klien terbesar, omzet customer',
    'Peringkat pelanggan disusun dari total nilai pesanan PO/Invoice yang telah disetujui. Klik nama customer di mana saja untuk membuka profil lengkap, riwayat transaksi, dan pengingat repeat order.',
    'TOP_CUSTOMERS',
    0,
    1
),
(
    'faq-top-products',
    'PENJUALAN',
    'Barang atau produk apa yang paling laris terjual?',
    'produk laris, barang terlaris, top produk, best seller, paling laku, fast moving, item populer',
    'Analisa produk terlaris dihitung dari total frekuensi order dan kuantitas terjual pada pesanan PO/Invoice aktif. Pastikan ketersediaan stok item terlaris tetap aman agar tidak kehilangan potensi penjualan.',
    'TOP_PRODUCTS',
    0,
    1
),
(
    'faq-bank-accounts',
    'KEUANGAN',
    'Apa saja daftar rekening bank resmi perusahaan untuk transfer pembayaran?',
    'rekening, bank, transfer, nomor rekening, norek, bca, mandiri, bri, bni, pembayaran, akun bank',
    'Seluruh rekening bank berstatus Aktif otomatis tampil pada Penawaran Harga, Invoice A4/PDF, tautan publik, dan pesan WhatsApp. Owner dapat menambah, mengedit, menonaktifkan, atau menghapus rekening melalui menu Pengaturan -> Rekening Bank.',
    'BANK_ACCOUNTS',
    0,
    1
),
(
    'faq-delivery-pending',
    'OPERASIONAL',
    'Pesanan atau PO mana saja yang belum dikirim penuh surat jalannya?',
    'surat jalan, pengiriman, kirim, delivery, do, parsial, belum dikirim, pending kirim, ekspedisi, supir',
    'Setiap PO yang sudah disetujui dapat dikirim sekaligus melalui Surat Jalan Utama maupun bertahap menggunakan Surat Jalan Parsial. Buka detail pesanan untuk membuat, mengedit, atau mencetak Surat Jalan dengan nama pengirim/supir.',
    'DELIVERY_PENDING',
    0,
    1
),
(
    'faq-cash-summary',
    'KEUANGAN',
    'Bagaimana posisi kas masuk, kas keluar, dan saldo kas bersih saat ini?',
    'kas, saldo, arus kas, cashflow, uang masuk, uang keluar, keuangan, neraca, modal, biaya operasional',
    'Ringkasan arus kas menggabungkan seluruh pembayaran masuk dari customer dikurangi pembayaran ke supplier dan biaya operasional. Untuk rincian mutasi per tanggal, buka menu Keuangan -> Buku Besar Kas & Bank atau Akun Pembayaran.',
    'CASH_SUMMARY',
    0,
    1
),
(
    'faq-workflow-sales',
    'PENJUALAN',
    'Bagaimana alur membuat penawaran harga sampai menjadi PO, surat jalan, dan invoice?',
    'cara buat penawaran, alur penjualan, buat invoice, buat po, acc penawaran, revisi penawaran, cetak pdf, kirim wa',
    'Alur standar penjualan: 1) Buka Penjualan -> Buat Penawaran, pilih customer & barang (harga otomatis mengikuti riwayat tertinggi customer). 2) Kirim link publik/PDF/WA ke customer. 3) Setelah disetujui, klik ACC / Terima PO (nomor PO bisa otomatis jika customer tidak memakai PO). 4) Terbitkan Surat Jalan (utama atau parsial) dan cetak Invoice A4/PDF. Item maupun harga tetap dapat direvisi kapan saja bila terjadi penyesuaian.',
    '',
    0,
    1
),
(
    'faq-rfq-supplier',
    'PEMBELIAN',
    'Bagaimana cara membandingkan harga supplier dan mengirim permintaan harga (RFQ) online?',
    'bandingkan harga, perbandingan harga, rfq, inquiry, minta harga supplier, toko termurah, diskon grosir, link publik supplier',
    'Buka menu Pembelian -> Permintaan Harga (RFQ) untuk membuat daftar barang yang dibutuhkan, lalu bagikan link publik ke masing-masing supplier via WhatsApp. Supplier dapat mengisi penawaran harga dan diskon kuantitas langsung dari link tersebut, dan hasilnya otomatis masuk ke menu Perbandingan Harga Supplier (khusus internal perusahaan).',
    '',
    0,
    1
),
(
    'faq-payment-crud',
    'KEUANGAN',
    'Bagaimana cara mencatat, mengubah, atau menghapus pembayaran DP, termin, dan pelunasan?',
    'cara catat pembayaran, input dp, termin, pelunasan, edit pembayaran, hapus pembayaran, salah input bayar, lunas',
    'Buka detail pesanan (Order) lalu masuk ke bagian Riwayat Pembayaran untuk menambahkan pembayaran DP, Termin, atau Pelunasan. Jika terjadi kesalahan nominal, tanggal, metode, atau rekening bank, gunakan tombol Edit atau Hapus pada baris pembayaran terkait — status lunas dan saldo piutang otomatis terhitung ulang.',
    '',
    0,
    1
),
(
    'faq-settings-backup',
    'PENGATURAN',
    'Bagaimana cara mengganti logo, tanda tangan, stempel, format penomoran, dan backup Google Drive?',
    'ganti logo, upload ttd, tanda tangan, stempel biru, nomor dokumen, 5 digit, prefix, backup database, google sheet, google drive',
    'Buka menu Pengaturan & Backup (khusus Owner/Superadmin): pada tab Profil Bisnis Anda dapat mengunggah Logo (otomatis membentuk stempel cair biru transparan) serta Tanda Tangan sendiri; pada tab Penjualan atur jumlah digit nomor dokumen & prefix; pada tab Backup Google Sheet & Drive atur URL Google Sheet dan backup database otomatis ke Google Drive.',
    '',
    0,
    1
),
(
    'faq-roles-security',
    'PENGATURAN',
    'Apa perbedaan hak akses antara Owner, Staff Admin, dan Superadmin?',
    'hak akses, role, staff admin, owner, superadmin, izin, profit disembunyikan, anti fraud, user, ganti password',
    'Owner memiliki akses penuh ke seluruh operasional, laporan profit, pengaturan perusahaan, rekening bank, dan manajemen user. Staff Admin dapat mengelola operasional harian lengkap (penawaran, PO, surat jalan, pembelian, stok, follow-up customer), namun informasi sensitif seperti profit/margin, Smart Bisnis AI, dan perubahan rekening/pengaturan dibatasi demi keamanan. Superadmin memiliki akses pemeliharaan penuh termasuk edit nomor dokumen dan fitur auto-login dukungan teknis.',
    '',
    0,
    1
);
