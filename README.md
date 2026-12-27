# Sistem Manajemen Penjualan, Order, Invoicing & Dashboard — PT. SILEM DELAPAN JAYA

Aplikasi manajemen operasional B2B berstandar industri yang dibangun dengan **Rust** (`Axum` + `Tokio` + `SQLx SQLite WAL` + `Askama` + `printpdf` + `rust_xlsxwriter`). Ringan (`< 25 MB` RAM runtime), sangat cepat, 100% berbasis SQL untuk seluruh transaksi, serta dilengkapi **Google Sheet Backup Mirror satu arah (Read-Only)** sebagai cadangan laporan pihak ke-3 apabila server hosting mengalami gangguan.

## Fitur Utama

1. **Siklus Order Terpadu (sesuai alur KKM):**
   - `Draft Prospek` → `Penawaran Terkirim` (`KKM-...`) → `PO Diterima` (otomatis terbit `INV-...` & `DO-...`) → `Pengiriman / Surat Jalan` → `Pembayaran` (`DP` / `Termin` / `Pelunasan` / `Full`) → `Lunas`.
   - **Immutable Price & Cost Snapshot:** Harga jual dan HPP terkunci di tiap transaksi sehingga perubahan harga di Master Barang tidak merusak histori invoice lama.
   - **Fitur PPN & DP (Default 0%):** Default 0% sesuai operasional saat ini, dapat diubah secara global di menu **Pengaturan** atau per order (persen maupun nominal tetap).
2. **Cetak Dokumen Native PDF & Print A4:**
   - **Surat Penawaran**, **Surat Jalan / Tanda Terima Barang**, dan **Invoice** (dengan info rekening BCA & Mandiri, multi-halaman otomatis untuk ratusan item).
3. **Executive Dashboard & Laporan:**
   - KPI bulanan + perbandingan Month-over-Month (`M` vs `M-1`), tabel & grafik 12 bulan (dengan kalkulasi HPP/COGS akurat), funnel konversi Prospek → PO → Bayar, Top 10 Barang & Customer, Aging Piutang, Aging Prospek, Reminder Ulang Tahun PIC, dan Export Excel (`.xlsx`).
4. **Google Sheet Backup Mirror (Pihak Ke-3 Read-Only):**
   - Sinkronisasi otomatis satu arah di background (atau manual 1-klik dari Pengaturan) ke Google Sheet cadangan berisi 6 tab: `RINGKASAN_DASHBOARD`, `LAPORAN_ORDER`, `LAPORAN_PIUTANG`, `LAPORAN_PEMBAYARAN`, `MASTER_CUSTOMER`, `MASTER_BARANG`.
   - Jika Google Sheet API sedang offline, aplikasi SQL tetap berjalan 100% normal.
5. **Keamanan & Operasional Standar Industri:**
   - Password hashing **Argon2id**, HTTP-only session cookies, **RBAC** (`OWNER`, `SALES`, `FINANCE`, `WAREHOUSE`), **Audit Trail**, health check (`/health/live`, `/health/ready`), metrics (`/metrics`), dan backup atomik database (`selvy-cli backup-db`).

## Menjalankan Secara Lokal

```bash
cp .env.example .env
cargo run --bin selvy-cli -- migrate
cargo run --bin selvy-server
```

Buka `http://localhost:8080` (login default: `admin` / `SelvyKKM2026!`, segera ganti password di produksi).

## Deployment ke Hosting / VPS (Docker)

```bash
cp .env.example .env
# Edit .env (set password admin kuat & opsional GOOGLE_SERVICE_ACCOUNT_JSON)
docker compose up -d --build
```

## Mengaktifkan Auto-Sync Google Sheet Backup di Hosting

1. Buat Google Cloud Service Account (gratis) dan download file JSON key-nya (`service-account.json`).
2. Share Google Sheet Backup (`SELVY - LAPORAN BACKUP KKM (READ-ONLY)`) ke email `client_email` milik Service Account tersebut dengan akses **Editor**.
3. Letakkan `service-account.json` di server hosting, set `GOOGLE_SERVICE_ACCOUNT_JSON=/app/service-account.json` di `.env` (dan aktifkan volume mount di `docker-compose.yml`).
4. Masuk ke menu **Pengaturan & Backup** di aplikasi Selvy, centang **Aktifkan Sinkronisasi Otomatis**, lalu klik **Simpan** atau uji dengan tombol **Sync ke Google Sheet Backup Sekarang**.
