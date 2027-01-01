-- Custom company logo, liquid-blue stamp controls, and editable key document texts
ALTER TABLE company_settings ADD COLUMN logo_data_url TEXT NOT NULL DEFAULT '';
ALTER TABLE company_settings ADD COLUMN stamp_show INTEGER NOT NULL DEFAULT 1;
ALTER TABLE company_settings ADD COLUMN stamp_subtext TEXT NOT NULL DEFAULT '';
ALTER TABLE company_settings ADD COLUMN quotation_intro TEXT NOT NULL DEFAULT 'Dengan hormat, melalui surat ini kami bermaksud memberikan penawaran harga barang/jasa sebagai berikut:';
ALTER TABLE company_settings ADD COLUMN quotation_closing TEXT NOT NULL DEFAULT 'Untuk informasi lebih lanjut atau konfirmasi PO, silakan hubungi kami. Atas perhatian dan kerjasamanya, kami ucapkan terima kasih.';
ALTER TABLE company_settings ADD COLUMN invoice_intro TEXT NOT NULL DEFAULT 'Dengan hormat, bersama ini kami kirimkan tagihan atas pesanan barang/jasa dengan rincian sebagai berikut:';
ALTER TABLE company_settings ADD COLUMN invoice_closing TEXT NOT NULL DEFAULT 'Demikian atas perhatian dan kerjasama yang baik selama ini, kami ucapkan terima kasih.';
ALTER TABLE company_settings ADD COLUMN delivery_intro TEXT NOT NULL DEFAULT 'Dengan hormat, surat pengantar ini sebagai tanda terima pengiriman barang dengan rincian sebagai berikut:';
ALTER TABLE company_settings ADD COLUMN delivery_footer_nb TEXT NOT NULL DEFAULT 'Mohon tanda terima dokumen ini dapat dikirimkan kembali setelah berkas diterima dengan baik.';
ALTER TABLE company_settings ADD COLUMN bank_transfer_label TEXT NOT NULL DEFAULT 'Pembayaran dapat ditransfer ke rekening berikut:';
ALTER TABLE company_settings ADD COLUMN signatory_greeting TEXT NOT NULL DEFAULT 'Hormat kami,';
