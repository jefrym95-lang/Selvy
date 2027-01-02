use anyhow::Context;
use chrono::Utc;
use selvy_domain::{
    AuditLog, BankAccount, CompanySettings, Customer, CustomerProductPrice, EffectiveProductPrice,
    Product, SyncLog, Unit, resolve_customer_product_price,
};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

pub struct SettingsRepo;

impl SettingsRepo {
    pub async fn get_company(pool: &SqlitePool) -> anyhow::Result<CompanySettings> {
        let r = sqlx::query(
            "SELECT company_name, business_desc, address, city, phone, email,
                    tax_id, website,
                    signatory_name, signatory_title,
                    quotation_prefix, invoice_prefix, do_prefix,
                    purchase_prefix, expense_prefix, doc_seq_digits,
                    default_tax_rate_bps, default_dp_percent_bps,
                    currency_symbol, payment_terms_days, default_price_policy,
                    quotation_validity_days, quotation_notes, invoice_notes, delivery_notes_default,
                    print_show_letterhead, print_show_bank_on_invoice, print_show_signatory, print_paper_size,
                    ui_density, default_unit_code, enable_quick_guide,
                    gsheets_backup_spreadsheet_id, gsheets_sync_enabled, gsheets_sync_interval_secs,
                    gdrive_backup_folder_id, gdrive_apps_script_url, gdrive_apps_script_secret,
                    gdrive_service_account_json, gdrive_db_backup_enabled, gdrive_db_backup_retention,
                    theme_palette, theme_custom_primary,
                    logo_data_url, signature_data_url, stamp_show, stamp_subtext,
                    quotation_intro, quotation_closing, invoice_intro, invoice_closing,
                    delivery_intro, delivery_footer_nb, bank_transfer_label, signatory_greeting,
                    updated_at
             FROM company_settings WHERE id = 1",
        )
        .fetch_one(pool)
        .await
        .context("Company settings tidak ditemukan")?;

        Ok(CompanySettings {
            company_name: r.get("company_name"),
            business_desc: r.get("business_desc"),
            address: r.get("address"),
            city: r.get("city"),
            phone: r.get("phone"),
            email: r.get("email"),
            tax_id: r.get("tax_id"),
            website: r.get("website"),
            signatory_name: r.get("signatory_name"),
            signatory_title: r.get("signatory_title"),
            quotation_prefix: r.get("quotation_prefix"),
            invoice_prefix: r.get("invoice_prefix"),
            do_prefix: r.get("do_prefix"),
            purchase_prefix: r.get("purchase_prefix"),
            expense_prefix: r.get("expense_prefix"),
            doc_seq_digits: r.get::<i32, _>("doc_seq_digits").clamp(3, 8),
            default_tax_rate_bps: r.get("default_tax_rate_bps"),
            default_dp_percent_bps: r.get("default_dp_percent_bps"),
            currency_symbol: r.get("currency_symbol"),
            payment_terms_days: r.get("payment_terms_days"),
            default_price_policy: r.get("default_price_policy"),
            quotation_validity_days: r.get("quotation_validity_days"),
            quotation_notes: r.get("quotation_notes"),
            invoice_notes: r.get("invoice_notes"),
            delivery_notes_default: r.get("delivery_notes_default"),
            print_show_letterhead: r.get::<i64, _>("print_show_letterhead") != 0,
            print_show_bank_on_invoice: r.get::<i64, _>("print_show_bank_on_invoice") != 0,
            print_show_signatory: r.get::<i64, _>("print_show_signatory") != 0,
            print_paper_size: r.get("print_paper_size"),
            ui_density: r.get("ui_density"),
            default_unit_code: r.get("default_unit_code"),
            enable_quick_guide: r.get::<i64, _>("enable_quick_guide") != 0,
            gsheets_backup_spreadsheet_id: r.get("gsheets_backup_spreadsheet_id"),
            gsheets_sync_enabled: r.get::<i64, _>("gsheets_sync_enabled") != 0,
            gsheets_sync_interval_secs: r.get("gsheets_sync_interval_secs"),
            gdrive_backup_folder_id: r.get("gdrive_backup_folder_id"),
            gdrive_apps_script_url: r.get("gdrive_apps_script_url"),
            gdrive_apps_script_secret: r.get("gdrive_apps_script_secret"),
            gdrive_service_account_json: r.get("gdrive_service_account_json"),
            gdrive_db_backup_enabled: r.get::<i64, _>("gdrive_db_backup_enabled") != 0,
            gdrive_db_backup_retention: r.get::<i32, _>("gdrive_db_backup_retention"),
            theme_palette: r.get("theme_palette"),
            theme_custom_primary: r.get("theme_custom_primary"),
            logo_data_url: r.get("logo_data_url"),
            signature_data_url: r.get("signature_data_url"),
            stamp_show: r.get::<i64, _>("stamp_show") != 0,
            stamp_subtext: r.get("stamp_subtext"),
            quotation_intro: r.get("quotation_intro"),
            quotation_closing: r.get("quotation_closing"),
            invoice_intro: r.get("invoice_intro"),
            invoice_closing: r.get("invoice_closing"),
            delivery_intro: r.get("delivery_intro"),
            delivery_footer_nb: r.get("delivery_footer_nb"),
            bank_transfer_label: r.get("bank_transfer_label"),
            signatory_greeting: r.get("signatory_greeting"),
            updated_at: r.get("updated_at"),
        })
    }

    pub async fn update_company(
        pool: &SqlitePool,
        s: &CompanySettings,
    ) -> anyhow::Result<CompanySettings> {
        let now = Utc::now().to_rfc3339();
        let palette = sanitize_palette(&s.theme_palette);
        let custom_hex = sanitize_hex_color(&s.theme_custom_primary);
        let density = match s.ui_density.trim().to_lowercase().as_str() {
            "compact" => "compact",
            _ => "comfortable",
        };
        let paper_size = match s.print_paper_size.trim().to_uppercase().as_str() {
            "LETTER" => "LETTER",
            "HALF_A4" => "HALF_A4",
            _ => "A4",
        };
        let price_policy = match s.default_price_policy.trim().to_uppercase().as_str() {
            "CATALOG" => "CATALOG",
            _ => "HIGHEST",
        };
        let currency = if s.currency_symbol.trim().is_empty() {
            "Rp"
        } else {
            s.currency_symbol.trim()
        };
        let default_unit = normalize_unit(&s.default_unit_code);
        let _ = Self::ensure_unit(pool, &default_unit).await;

        let quo_pfx = selvy_domain::sanitize_prefix(&s.quotation_prefix, "SDJ");
        let inv_pfx = selvy_domain::sanitize_prefix(&s.invoice_prefix, "INV");
        let do_pfx = selvy_domain::sanitize_prefix(&s.do_prefix, "DO");
        let pb_pfx = selvy_domain::sanitize_prefix(&s.purchase_prefix, "PB");
        let by_pfx = selvy_domain::sanitize_prefix(&s.expense_prefix, "BY");
        let clean_logo = sanitize_logo_data_url(&s.logo_data_url);
        let clean_sig = sanitize_logo_data_url(&s.signature_data_url);
        let clean_sheet_id =
            crate::importer::extract_spreadsheet_id(&s.gsheets_backup_spreadsheet_id);
        let clean_folder_id =
            crate::gsheets_sync::extract_drive_folder_id(&s.gdrive_backup_folder_id);
        let clean_script_url = s.gdrive_apps_script_url.trim();
        let valid_script_url = if clean_script_url.starts_with("https://script.google.com/")
            || clean_script_url.starts_with("https://script.googleusercontent.com/")
        {
            clean_script_url
        } else {
            ""
        };

        sqlx::query(
            "UPDATE company_settings SET
                company_name = ?, business_desc = ?, address = ?, city = ?, phone = ?, email = ?,
                tax_id = ?, website = ?,
                signatory_name = ?, signatory_title = ?,
                quotation_prefix = ?, invoice_prefix = ?, do_prefix = ?,
                purchase_prefix = ?, expense_prefix = ?, doc_seq_digits = ?,
                default_tax_rate_bps = ?, default_dp_percent_bps = ?,
                currency_symbol = ?, payment_terms_days = ?, default_price_policy = ?,
                quotation_validity_days = ?, quotation_notes = ?, invoice_notes = ?, delivery_notes_default = ?,
                print_show_letterhead = ?, print_show_bank_on_invoice = ?, print_show_signatory = ?, print_paper_size = ?,
                ui_density = ?, default_unit_code = ?, enable_quick_guide = ?,
                gsheets_backup_spreadsheet_id = ?, gsheets_sync_enabled = ?, gsheets_sync_interval_secs = ?,
                gdrive_backup_folder_id = ?, gdrive_apps_script_url = ?, gdrive_apps_script_secret = ?,
                gdrive_service_account_json = ?, gdrive_db_backup_enabled = ?, gdrive_db_backup_retention = ?,
                theme_palette = ?, theme_custom_primary = ?,
                logo_data_url = ?, signature_data_url = ?, stamp_show = ?, stamp_subtext = ?,
                quotation_intro = ?, quotation_closing = ?, invoice_intro = ?, invoice_closing = ?,
                delivery_intro = ?, delivery_footer_nb = ?, bank_transfer_label = ?, signatory_greeting = ?,
                updated_at = ?
             WHERE id = 1",
        )
        .bind(s.company_name.trim())
        .bind(s.business_desc.trim())
        .bind(s.address.trim())
        .bind(s.city.trim())
        .bind(s.phone.trim())
        .bind(s.email.trim())
        .bind(s.tax_id.trim())
        .bind(s.website.trim())
        .bind(s.signatory_name.trim())
        .bind(s.signatory_title.trim())
        .bind(&quo_pfx)
        .bind(&inv_pfx)
        .bind(&do_pfx)
        .bind(&pb_pfx)
        .bind(&by_pfx)
        .bind(s.doc_seq_digits.clamp(3, 8))
        .bind(s.default_tax_rate_bps.clamp(0, 10_000))
        .bind(s.default_dp_percent_bps.clamp(0, 10_000))
        .bind(currency)
        .bind(s.payment_terms_days.clamp(0, 365))
        .bind(price_policy)
        .bind(s.quotation_validity_days.clamp(1, 365))
        .bind(s.quotation_notes.trim())
        .bind(s.invoice_notes.trim())
        .bind(s.delivery_notes_default.trim())
        .bind(if s.print_show_letterhead { 1 } else { 0 })
        .bind(if s.print_show_bank_on_invoice { 1 } else { 0 })
        .bind(if s.print_show_signatory { 1 } else { 0 })
        .bind(paper_size)
        .bind(density)
        .bind(&default_unit)
        .bind(if s.enable_quick_guide { 1 } else { 0 })
        .bind(&clean_sheet_id)
        .bind(if s.gsheets_sync_enabled { 1 } else { 0 })
        .bind(s.gsheets_sync_interval_secs.max(60))
        .bind(&clean_folder_id)
        .bind(valid_script_url)
        .bind(s.gdrive_apps_script_secret.trim())
        .bind(s.gdrive_service_account_json.trim())
        .bind(if s.gdrive_db_backup_enabled { 1 } else { 0 })
        .bind(s.gdrive_db_backup_retention.clamp(1, 90))
        .bind(&palette)
        .bind(&custom_hex)
        .bind(&clean_logo)
        .bind(&clean_sig)
        .bind(if s.stamp_show { 1 } else { 0 })
        .bind(s.stamp_subtext.trim())
        .bind(s.quotation_intro.trim())
        .bind(s.quotation_closing.trim())
        .bind(s.invoice_intro.trim())
        .bind(s.invoice_closing.trim())
        .bind(s.delivery_intro.trim())
        .bind(s.delivery_footer_nb.trim())
        .bind(s.bank_transfer_label.trim())
        .bind(s.signatory_greeting.trim())
        .bind(&now)
        .execute(pool)
        .await?;
        Self::get_company(pool).await
    }

    pub async fn update_theme_palette(
        pool: &SqlitePool,
        palette: &str,
        custom_primary: &str,
    ) -> anyhow::Result<CompanySettings> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE company_settings SET theme_palette = ?, theme_custom_primary = ?, updated_at = ? WHERE id = 1",
        )
        .bind(sanitize_palette(palette))
        .bind(sanitize_hex_color(custom_primary))
        .bind(&now)
        .execute(pool)
        .await?;
        Self::get_company(pool).await
    }

    pub async fn list_bank_accounts(pool: &SqlitePool) -> anyhow::Result<Vec<BankAccount>> {
        let rows = sqlx::query(
            "SELECT id, bank_name, account_number, account_holder, is_active, sort_order
             FROM bank_accounts WHERE is_active = 1 ORDER BY sort_order ASC, bank_name ASC",
        )
        .fetch_all(pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| BankAccount {
                id: r.get("id"),
                bank_name: r.get("bank_name"),
                account_number: r.get("account_number"),
                account_holder: r.get("account_holder"),
                is_active: r.get::<i64, _>("is_active") != 0,
                sort_order: r.get("sort_order"),
            })
            .collect())
    }

    pub async fn list_all_bank_accounts(pool: &SqlitePool) -> anyhow::Result<Vec<BankAccount>> {
        let rows = sqlx::query(
            "SELECT id, bank_name, account_number, account_holder, is_active, sort_order
             FROM bank_accounts ORDER BY is_active DESC, sort_order ASC, bank_name ASC",
        )
        .fetch_all(pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| BankAccount {
                id: r.get("id"),
                bank_name: r.get("bank_name"),
                account_number: r.get("account_number"),
                account_holder: r.get("account_holder"),
                is_active: r.get::<i64, _>("is_active") != 0,
                sort_order: r.get("sort_order"),
            })
            .collect())
    }

    pub async fn create_bank_account(
        pool: &SqlitePool,
        bank_name: &str,
        account_number: &str,
        account_holder: &str,
        sort_order: Option<i32>,
    ) -> anyhow::Result<BankAccount> {
        let bank_name = bank_name.trim();
        let account_number = account_number.trim();
        let account_holder = account_holder.trim();
        if bank_name.is_empty() || account_number.is_empty() || account_holder.is_empty() {
            anyhow::bail!("Nama bank, nomor rekening, dan atas nama wajib diisi.");
        }
        let id = Uuid::new_v4().to_string();
        let final_order = match sort_order.filter(|&n| n > 0) {
            Some(n) => n,
            None => {
                let max_order: i32 =
                    sqlx::query_scalar("SELECT COALESCE(MAX(sort_order), 0) FROM bank_accounts")
                        .fetch_one(pool)
                        .await?;
                max_order + 1
            }
        };
        sqlx::query(
            "INSERT INTO bank_accounts (id, bank_name, account_number, account_holder, is_active, sort_order)
             VALUES (?, ?, ?, ?, 1, ?)",
        )
        .bind(&id)
        .bind(bank_name)
        .bind(account_number)
        .bind(account_holder)
        .bind(final_order)
        .execute(pool)
        .await?;
        Ok(BankAccount {
            id,
            bank_name: bank_name.to_string(),
            account_number: account_number.to_string(),
            account_holder: account_holder.to_string(),
            is_active: true,
            sort_order: final_order,
        })
    }

    pub async fn update_bank_account(
        pool: &SqlitePool,
        id: &str,
        bank_name: &str,
        account_number: &str,
        account_holder: &str,
        sort_order: Option<i32>,
    ) -> anyhow::Result<()> {
        let bank_name = bank_name.trim();
        let account_number = account_number.trim();
        let account_holder = account_holder.trim();
        if bank_name.is_empty() || account_number.is_empty() || account_holder.is_empty() {
            anyhow::bail!("Nama bank, nomor rekening, dan atas nama wajib diisi.");
        }
        let existing_order: Option<i32> =
            sqlx::query_scalar("SELECT sort_order FROM bank_accounts WHERE id = ?")
                .bind(id)
                .fetch_optional(pool)
                .await?;
        let Some(prev_order) = existing_order else {
            anyhow::bail!("Rekening bank tidak ditemukan.");
        };
        let final_order = sort_order.filter(|&n| n >= 0).unwrap_or(prev_order);
        sqlx::query(
            "UPDATE bank_accounts
             SET bank_name = ?, account_number = ?, account_holder = ?, sort_order = ?
             WHERE id = ?",
        )
        .bind(bank_name)
        .bind(account_number)
        .bind(account_holder)
        .bind(final_order)
        .bind(id)
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn toggle_bank_account(pool: &SqlitePool, id: &str) -> anyhow::Result<bool> {
        let current: Option<i64> =
            sqlx::query_scalar("SELECT is_active FROM bank_accounts WHERE id = ?")
                .bind(id)
                .fetch_optional(pool)
                .await?;
        let Some(active) = current else {
            anyhow::bail!("Rekening bank tidak ditemukan.");
        };
        let next_active = active == 0;
        sqlx::query("UPDATE bank_accounts SET is_active = ? WHERE id = ?")
            .bind(if next_active { 1 } else { 0 })
            .bind(id)
            .execute(pool)
            .await?;
        Ok(next_active)
    }

    pub async fn delete_bank_account(pool: &SqlitePool, id: &str) -> anyhow::Result<()> {
        let used_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM payments WHERE bank_account_id = ?")
                .bind(id)
                .fetch_one(pool)
                .await?;
        if used_count > 0 {
            anyhow::bail!(
                "Rekening sudah dipakai pada {used_count} riwayat pembayaran — gunakan tombol Nonaktifkan agar histori tetap aman."
            );
        }
        let res = sqlx::query("DELETE FROM bank_accounts WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await?;
        if res.rows_affected() == 0 {
            anyhow::bail!("Rekening bank tidak ditemukan.");
        }
        Ok(())
    }

    pub async fn list_units(pool: &SqlitePool) -> anyhow::Result<Vec<Unit>> {
        let rows = sqlx::query(
            "SELECT code, name, is_active FROM units WHERE is_active = 1 ORDER BY code ASC",
        )
        .fetch_all(pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| Unit {
                code: r.get("code"),
                name: r.get("name"),
                is_active: r.get::<i64, _>("is_active") != 0,
            })
            .collect())
    }

    pub async fn create_unit(pool: &SqlitePool, raw_code: &str, name: &str) -> anyhow::Result<()> {
        let code = normalize_unit(raw_code);
        let label = if name.trim().is_empty() {
            code.clone()
        } else {
            name.trim().to_string()
        };
        sqlx::query(
            "INSERT INTO units (code, name, is_active) VALUES (?, ?, 1)
             ON CONFLICT(code) DO UPDATE SET name = excluded.name, is_active = 1",
        )
        .bind(&code)
        .bind(&label)
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn ensure_unit(pool: &SqlitePool, raw_unit: &str) -> anyhow::Result<String> {
        let code = normalize_unit(raw_unit);
        sqlx::query("INSERT OR IGNORE INTO units (code, name, is_active) VALUES (?, ?, 1)")
            .bind(&code)
            .bind(&code)
            .execute(pool)
            .await?;
        Ok(code)
    }
}

pub fn normalize_unit(raw: &str) -> String {
    let trimmed = raw.trim().to_uppercase();
    if trimmed.is_empty() {
        "PCS".to_string()
    } else {
        trimmed
    }
}

pub struct CustomerRepo;

impl CustomerRepo {
    pub async fn next_code(pool: &SqlitePool) -> anyhow::Result<String> {
        let rows = sqlx::query("SELECT code FROM customers")
            .fetch_all(pool)
            .await?;
        let mut max_num: u32 = 0;
        for r in rows {
            let code: String = r.get("code");
            if let Some(num_str) = code.to_uppercase().strip_prefix("ID")
                && let Ok(n) = num_str.trim().parse::<u32>()
                && n > max_num
            {
                max_num = n;
            }
        }
        Ok(format!("ID{:03}", max_num + 1))
    }

    pub async fn list(pool: &SqlitePool, search: Option<&str>) -> anyhow::Result<Vec<Customer>> {
        let rows = if let Some(q) = search.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.trim());
            sqlx::query(
                "SELECT id, code, name, address, district, city, phone, pic_name, pic_phone, alt_phone,
                        pic_birthday, birthday_note, payment_terms_days, is_active, created_at, updated_at
                 FROM customers
                 WHERE is_active = 1 AND (name LIKE ? OR code LIKE ? OR pic_name LIKE ? OR city LIKE ?)
                 ORDER BY code ASC",
            )
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .fetch_all(pool)
            .await?
        } else {
            sqlx::query(
                "SELECT id, code, name, address, district, city, phone, pic_name, pic_phone, alt_phone,
                        pic_birthday, birthday_note, payment_terms_days, is_active, created_at, updated_at
                 FROM customers WHERE is_active = 1 ORDER BY code ASC",
            )
            .fetch_all(pool)
            .await?
        };

        Ok(rows.into_iter().map(row_to_customer).collect())
    }

    pub async fn count_filtered(pool: &SqlitePool, search: Option<&str>) -> anyhow::Result<i64> {
        let count: i64 = if let Some(q) = search.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.trim());
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM customers
                 WHERE is_active = 1 AND (name LIKE ? OR code LIKE ? OR pic_name LIKE ? OR city LIKE ?)",
            )
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .fetch_one(pool)
            .await?
        } else {
            sqlx::query_scalar("SELECT COUNT(*) FROM customers WHERE is_active = 1")
                .fetch_one(pool)
                .await?
        };
        Ok(count)
    }

    pub async fn list_paged(
        pool: &SqlitePool,
        search: Option<&str>,
        limit: Option<i64>,
        offset: i64,
    ) -> anyhow::Result<Vec<Customer>> {
        let mut qb = sqlx::QueryBuilder::new(
            "SELECT id, code, name, address, district, city, phone, pic_name, pic_phone, alt_phone,
                    pic_birthday, birthday_note, payment_terms_days, is_active, created_at, updated_at
             FROM customers
             WHERE is_active = 1",
        );
        if let Some(q) = search.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.trim());
            qb.push(" AND (name LIKE ")
                .push_bind(pat.clone())
                .push(" OR code LIKE ")
                .push_bind(pat.clone())
                .push(" OR pic_name LIKE ")
                .push_bind(pat.clone())
                .push(" OR city LIKE ")
                .push_bind(pat)
                .push(")");
        }
        qb.push(" ORDER BY code ASC");
        if let Some(lim) = limit {
            qb.push(" LIMIT ").push_bind(lim);
            if offset > 0 {
                qb.push(" OFFSET ").push_bind(offset);
            }
        }
        let rows = qb.build().fetch_all(pool).await?;
        Ok(rows.into_iter().map(row_to_customer).collect())
    }

    pub async fn get_by_id(pool: &SqlitePool, id: &str) -> anyhow::Result<Option<Customer>> {
        let row = sqlx::query(
            "SELECT id, code, name, address, district, city, phone, pic_name, pic_phone, alt_phone,
                    pic_birthday, birthday_note, payment_terms_days, is_active, created_at, updated_at
             FROM customers WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(pool)
        .await?;
        Ok(row.map(row_to_customer))
    }

    pub async fn get_by_code(pool: &SqlitePool, code: &str) -> anyhow::Result<Option<Customer>> {
        let row = sqlx::query(
            "SELECT id, code, name, address, district, city, phone, pic_name, pic_phone, alt_phone,
                    pic_birthday, birthday_note, payment_terms_days, is_active, created_at, updated_at
             FROM customers WHERE code = ?",
        )
        .bind(code.trim())
        .fetch_optional(pool)
        .await?;
        Ok(row.map(row_to_customer))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert(
        pool: &SqlitePool,
        id: Option<&str>,
        code: Option<&str>,
        name: &str,
        address: &str,
        district: &str,
        city: &str,
        phone: &str,
        pic_name: &str,
        pic_phone: &str,
        pic_birthday: Option<&str>,
        birthday_note: &str,
    ) -> anyhow::Result<Customer> {
        let now = Utc::now().to_rfc3339();
        let bday = pic_birthday
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(existing_id) = id.filter(|s| !s.trim().is_empty()) {
            sqlx::query(
                "UPDATE customers SET name = ?, address = ?, district = ?, city = ?, phone = ?,
                        pic_name = ?, pic_phone = ?, pic_birthday = ?, birthday_note = ?, updated_at = ?
                 WHERE id = ?",
            )
            .bind(name.trim())
            .bind(address.trim())
            .bind(district.trim())
            .bind(city.trim())
            .bind(phone.trim())
            .bind(pic_name.trim())
            .bind(pic_phone.trim())
            .bind(&bday)
            .bind(birthday_note.trim())
            .bind(&now)
            .bind(existing_id)
            .execute(pool)
            .await?;
            return Self::get_by_id(pool, existing_id)
                .await?
                .context("Customer tidak ditemukan setelah update");
        }

        let new_id = Uuid::new_v4().to_string();
        let final_code = match code.map(|c| c.trim()).filter(|c| !c.is_empty()) {
            Some(c) => c.to_uppercase(),
            None => Self::next_code(pool).await?,
        };
        sqlx::query(
            "INSERT INTO customers (id, code, name, address, district, city, phone, pic_name, pic_phone,
                                    pic_birthday, birthday_note, is_active, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(&new_id)
        .bind(&final_code)
        .bind(name.trim())
        .bind(address.trim())
        .bind(district.trim())
        .bind(city.trim())
        .bind(phone.trim())
        .bind(pic_name.trim())
        .bind(pic_phone.trim())
        .bind(&bday)
        .bind(birthday_note.trim())
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;

        Self::get_by_id(pool, &new_id)
            .await?
            .context("Customer tidak ditemukan setelah insert")
    }

    pub async fn set_alt_phone(pool: &SqlitePool, id: &str, alt_phone: &str) -> anyhow::Result<()> {
        sqlx::query("UPDATE customers SET alt_phone = ? WHERE id = ?")
            .bind(alt_phone.trim())
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn set_payment_terms(
        pool: &SqlitePool,
        id: &str,
        payment_terms_days: Option<i32>,
    ) -> anyhow::Result<()> {
        let clamped = payment_terms_days.map(|d| d.clamp(0, 365));
        sqlx::query("UPDATE customers SET payment_terms_days = ? WHERE id = ?")
            .bind(clamped)
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn deactivate(pool: &SqlitePool, id: &str) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE customers SET is_active = 0, updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }
}

fn row_to_customer(r: sqlx::sqlite::SqliteRow) -> Customer {
    Customer {
        id: r.get("id"),
        code: r.get("code"),
        name: r.get("name"),
        address: r.get("address"),
        district: r.get("district"),
        city: r.get("city"),
        phone: r.get("phone"),
        pic_name: r.get("pic_name"),
        pic_phone: r.get("pic_phone"),
        alt_phone: r.try_get("alt_phone").unwrap_or_default(),
        pic_birthday: r.get("pic_birthday"),
        birthday_note: r.get("birthday_note"),
        payment_terms_days: r.try_get("payment_terms_days").ok().flatten(),
        is_active: r.get::<i64, _>("is_active") != 0,
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    }
}

pub struct ProductRepo;

impl ProductRepo {
    pub async fn next_sku(pool: &SqlitePool) -> anyhow::Result<String> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM products")
            .fetch_one(pool)
            .await?;
        let mut n = count + 1;
        loop {
            let candidate = format!("PRD-{n:04}");
            let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM products WHERE sku = ?")
                .bind(&candidate)
                .fetch_one(pool)
                .await?;
            if exists == 0 {
                return Ok(candidate);
            }
            n += 1;
        }
    }

    pub async fn list(
        pool: &SqlitePool,
        search: Option<&str>,
        limit: i64,
    ) -> anyhow::Result<Vec<Product>> {
        let rows = if let Some(q) = search.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.trim());
            sqlx::query(
                "SELECT id, sku, name, unit_code, sell_price, buy_price,
                        CAST(stock_qty AS REAL) AS stock_qty,
                        CAST(min_stock_qty AS REAL) AS min_stock_qty,
                        track_stock, is_active, created_at, updated_at
                 FROM products
                 WHERE is_active = 1 AND (name LIKE ? OR sku LIKE ? OR unit_code LIKE ?)
                 ORDER BY name ASC LIMIT ?",
            )
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .bind(limit)
            .fetch_all(pool)
            .await?
        } else {
            sqlx::query(
                "SELECT id, sku, name, unit_code, sell_price, buy_price,
                        CAST(stock_qty AS REAL) AS stock_qty,
                        CAST(min_stock_qty AS REAL) AS min_stock_qty,
                        track_stock, is_active, created_at, updated_at
                 FROM products WHERE is_active = 1 ORDER BY name ASC LIMIT ?",
            )
            .bind(limit)
            .fetch_all(pool)
            .await?
        };

        Ok(rows.into_iter().map(row_to_product).collect())
    }

    pub async fn count_active(pool: &SqlitePool) -> anyhow::Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT COUNT(*) FROM products WHERE is_active = 1")
                .fetch_one(pool)
                .await?,
        )
    }

    pub async fn count_filtered(pool: &SqlitePool, search: Option<&str>) -> anyhow::Result<i64> {
        let count: i64 = if let Some(q) = search.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.trim());
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM products
                 WHERE is_active = 1 AND (name LIKE ? OR sku LIKE ? OR unit_code LIKE ?)",
            )
            .bind(&pat)
            .bind(&pat)
            .bind(&pat)
            .fetch_one(pool)
            .await?
        } else {
            sqlx::query_scalar("SELECT COUNT(*) FROM products WHERE is_active = 1")
                .fetch_one(pool)
                .await?
        };
        Ok(count)
    }

    pub async fn list_paged(
        pool: &SqlitePool,
        search: Option<&str>,
        limit: Option<i64>,
        offset: i64,
    ) -> anyhow::Result<Vec<Product>> {
        let mut qb = sqlx::QueryBuilder::new(
            "SELECT id, sku, name, unit_code, sell_price, buy_price,
                    CAST(stock_qty AS REAL) AS stock_qty,
                    CAST(min_stock_qty AS REAL) AS min_stock_qty,
                    track_stock, is_active, created_at, updated_at
             FROM products WHERE is_active = 1",
        );
        if let Some(q) = search.filter(|s| !s.trim().is_empty()) {
            let pat = format!("%{}%", q.trim());
            qb.push(" AND (name LIKE ")
                .push_bind(pat.clone())
                .push(" OR sku LIKE ")
                .push_bind(pat.clone())
                .push(" OR unit_code LIKE ")
                .push_bind(pat)
                .push(")");
        }
        qb.push(" ORDER BY name ASC");
        if let Some(lim) = limit {
            qb.push(" LIMIT ").push_bind(lim);
            if offset > 0 {
                qb.push(" OFFSET ").push_bind(offset);
            }
        }
        let rows = qb.build().fetch_all(pool).await?;
        Ok(rows.into_iter().map(row_to_product).collect())
    }

    pub async fn get_by_id(pool: &SqlitePool, id: &str) -> anyhow::Result<Option<Product>> {
        let row = sqlx::query(
            "SELECT id, sku, name, unit_code, sell_price, buy_price,
                    CAST(stock_qty AS REAL) AS stock_qty,
                    CAST(min_stock_qty AS REAL) AS min_stock_qty,
                    track_stock, is_active, created_at, updated_at
             FROM products WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(pool)
        .await?;
        Ok(row.map(row_to_product))
    }

    pub async fn upsert(
        pool: &SqlitePool,
        id: Option<&str>,
        sku: Option<&str>,
        name: &str,
        unit_code: &str,
        sell_price: i64,
        buy_price: i64,
    ) -> anyhow::Result<Product> {
        let now = Utc::now().to_rfc3339();
        let unit = SettingsRepo::ensure_unit(pool, unit_code).await?;
        let clean_name = name
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_uppercase();

        if let Some(existing_id) = id.filter(|s| !s.trim().is_empty()) {
            sqlx::query(
                "UPDATE products SET name = ?, unit_code = ?, sell_price = ?, buy_price = ?, updated_at = ?
                 WHERE id = ?",
            )
            .bind(&clean_name)
            .bind(&unit)
            .bind(sell_price.max(0))
            .bind(buy_price.max(0))
            .bind(&now)
            .bind(existing_id)
            .execute(pool)
            .await?;
            return Self::get_by_id(pool, existing_id)
                .await?
                .context("Produk tidak ditemukan setelah update");
        }

        let new_id = Uuid::new_v4().to_string();
        let final_sku = match sku.map(|s| s.trim()).filter(|s| !s.is_empty()) {
            Some(s) => s.to_uppercase(),
            None => Self::next_sku(pool).await?,
        };
        sqlx::query(
            "INSERT INTO products (id, sku, name, unit_code, sell_price, buy_price, is_active, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(&new_id)
        .bind(&final_sku)
        .bind(&clean_name)
        .bind(&unit)
        .bind(sell_price.max(0))
        .bind(buy_price.max(0))
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;

        Self::get_by_id(pool, &new_id)
            .await?
            .context("Produk tidak ditemukan setelah insert")
    }

    pub async fn deactivate(pool: &SqlitePool, id: &str) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE products SET is_active = 0, updated_at = ? WHERE id = ?")
            .bind(&now)
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }
}

fn row_to_product(r: sqlx::sqlite::SqliteRow) -> Product {
    Product {
        id: r.get("id"),
        sku: r.get("sku"),
        name: r.get("name"),
        unit_code: r.get("unit_code"),
        sell_price: r.get("sell_price"),
        buy_price: r.get("buy_price"),
        stock_qty: r.try_get::<f64, _>("stock_qty").unwrap_or(0.0),
        min_stock_qty: r.try_get::<f64, _>("min_stock_qty").unwrap_or(0.0),
        track_stock: r.try_get::<i64, _>("track_stock").unwrap_or(1) != 0,
        is_active: r.get::<i64, _>("is_active") != 0,
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    }
}

pub struct AuditRepo;

impl AuditRepo {
    pub async fn log(
        pool: &SqlitePool,
        entity_type: &str,
        entity_id: &str,
        action: &str,
        actor_id: Option<&str>,
        actor_name: &str,
        detail: serde_json::Value,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO audit_logs (id, entity_type, entity_id, action, actor_id, actor_name, detail_json, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(entity_type)
        .bind(entity_id)
        .bind(action)
        .bind(actor_id)
        .bind(actor_name)
        .bind(detail.to_string())
        .bind(Utc::now().to_rfc3339())
        .execute(pool)
        .await?;
        crate::push::PushRepo::maybe_notify_from_audit(
            pool,
            entity_type,
            entity_id,
            action,
            actor_name,
            &detail,
        )
        .await;
        Ok(())
    }

    pub async fn list_recent(pool: &SqlitePool, limit: i64) -> anyhow::Result<Vec<AuditLog>> {
        let rows = sqlx::query(
            "SELECT id, entity_type, entity_id, action, actor_name, detail_json, created_at
             FROM audit_logs ORDER BY created_at DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| AuditLog {
                id: r.get("id"),
                entity_type: r.get("entity_type"),
                entity_id: r.get("entity_id"),
                action: r.get("action"),
                actor_name: r.get("actor_name"),
                detail_json: r.get("detail_json"),
                created_at: r.get("created_at"),
            })
            .collect())
    }
}

pub struct SyncLogRepo;

impl SyncLogRepo {
    #[allow(clippy::too_many_arguments)]
    pub async fn record(
        pool: &SqlitePool,
        spreadsheet_id: &str,
        status: &str,
        orders_synced: i64,
        customers_synced: i64,
        products_synced: i64,
        duration_ms: i64,
        error_message: &str,
    ) -> anyhow::Result<SyncLog> {
        let id = Uuid::new_v4().to_string();
        let synced_at = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO sync_logs (id, target, spreadsheet_id, status, orders_synced, customers_synced, products_synced, duration_ms, error_message, synced_at)
             VALUES (?, 'GOOGLE_SHEETS', ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(spreadsheet_id)
        .bind(status)
        .bind(orders_synced)
        .bind(customers_synced)
        .bind(products_synced)
        .bind(duration_ms)
        .bind(error_message)
        .bind(&synced_at)
        .execute(pool)
        .await?;

        Ok(SyncLog {
            id,
            target: "GOOGLE_SHEETS".to_string(),
            spreadsheet_id: spreadsheet_id.to_string(),
            status: status.to_string(),
            orders_synced,
            customers_synced,
            products_synced,
            duration_ms,
            error_message: error_message.to_string(),
            synced_at,
        })
    }

    pub async fn latest(pool: &SqlitePool) -> anyhow::Result<Option<SyncLog>> {
        let r = sqlx::query(
            "SELECT id, target, spreadsheet_id, status, orders_synced, customers_synced, products_synced, duration_ms, error_message, synced_at
             FROM sync_logs ORDER BY synced_at DESC LIMIT 1",
        )
        .fetch_optional(pool)
        .await?;

        Ok(r.map(|r| SyncLog {
            id: r.get("id"),
            target: r.get("target"),
            spreadsheet_id: r.get("spreadsheet_id"),
            status: r.get("status"),
            orders_synced: r.get("orders_synced"),
            customers_synced: r.get("customers_synced"),
            products_synced: r.get("products_synced"),
            duration_ms: r.get("duration_ms"),
            error_message: r.get("error_message"),
            synced_at: r.get("synced_at"),
        }))
    }

    pub async fn list_recent(pool: &SqlitePool, limit: i64) -> anyhow::Result<Vec<SyncLog>> {
        let rows = sqlx::query(
            "SELECT id, target, spreadsheet_id, status, orders_synced, customers_synced, products_synced, duration_ms, error_message, synced_at
             FROM sync_logs ORDER BY synced_at DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| SyncLog {
                id: r.get("id"),
                target: r.get("target"),
                spreadsheet_id: r.get("spreadsheet_id"),
                status: r.get("status"),
                orders_synced: r.get("orders_synced"),
                customers_synced: r.get("customers_synced"),
                products_synced: r.get("products_synced"),
                duration_ms: r.get("duration_ms"),
                error_message: r.get("error_message"),
                synced_at: r.get("synced_at"),
            })
            .collect())
    }
}

fn sanitize_palette(raw: &str) -> String {
    match raw.trim().to_lowercase().as_str() {
        "cobalt-navy" | "marine-teal" | "emerald-exec" | "amber-industrial" | "crimson-steel"
        | "slate-mono" | "custom" => raw.trim().to_lowercase(),
        _ => "cobalt-navy".to_string(),
    }
}

fn sanitize_hex_color(raw: &str) -> String {
    let s = raw.trim();
    if s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit()) {
        s.to_lowercase()
    } else {
        String::new()
    }
}

/// Manages per-customer product price overrides while guaranteeing default fallback
/// to the highest selling price across master & overrides.
pub struct CustomerPriceRepo;

impl CustomerPriceRepo {
    pub async fn list(
        pool: &SqlitePool,
        customer_id: Option<&str>,
    ) -> anyhow::Result<Vec<CustomerProductPrice>> {
        let sql_base = "SELECT cpp.id, cpp.customer_id, c.code AS customer_code, c.name AS customer_name,
                               cpp.product_id, p.sku AS product_sku, p.name AS product_name, p.unit_code,
                               MAX(p.sell_price, COALESCE((SELECT MAX(c2.custom_price) FROM customer_product_prices c2 WHERE c2.product_id = p.id), 0)) AS default_highest_price,
                               cpp.custom_price, cpp.notes, cpp.updated_at
                        FROM customer_product_prices cpp
                        JOIN customers c ON c.id = cpp.customer_id
                        JOIN products p ON p.id = cpp.product_id";

        let rows = if let Some(cid) = customer_id.filter(|s| !s.trim().is_empty()) {
            sqlx::query(&format!(
                "{sql_base} WHERE cpp.customer_id = ? ORDER BY p.name ASC"
            ))
            .bind(cid.trim())
            .fetch_all(pool)
            .await?
        } else {
            sqlx::query(&format!(
                "{sql_base} ORDER BY c.name ASC, p.name ASC LIMIT 500"
            ))
            .fetch_all(pool)
            .await?
        };

        Ok(rows
            .into_iter()
            .map(|r| CustomerProductPrice {
                id: r.get("id"),
                customer_id: r.get("customer_id"),
                customer_code: r.get("customer_code"),
                customer_name: r.get("customer_name"),
                product_id: r.get("product_id"),
                product_sku: r.get("product_sku"),
                product_name: r.get("product_name"),
                unit_code: r.get("unit_code"),
                default_highest_price: r.get("default_highest_price"),
                custom_price: r.get("custom_price"),
                notes: r.get("notes"),
                updated_at: r.get("updated_at"),
            })
            .collect())
    }

    pub async fn upsert(
        pool: &SqlitePool,
        customer_id: &str,
        product_id: &str,
        custom_price: i64,
        notes: &str,
    ) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339();
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO customer_product_prices (id, customer_id, product_id, custom_price, notes, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(customer_id, product_id) DO UPDATE SET
                custom_price = excluded.custom_price,
                notes = excluded.notes,
                updated_at = excluded.updated_at",
        )
        .bind(&id)
        .bind(customer_id.trim())
        .bind(product_id.trim())
        .bind(custom_price.max(0))
        .bind(notes.trim())
        .bind(&now)
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn delete(pool: &SqlitePool, id: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM customer_product_prices WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Returns the complete active product catalog with effective prices for a specific customer.
    /// Any product without a customer-specific price automatically uses the HIGHEST known price.
    pub async fn effective_catalog_for_customer(
        pool: &SqlitePool,
        customer_id: Option<&str>,
    ) -> anyhow::Result<Vec<EffectiveProductPrice>> {
        let cid = customer_id.unwrap_or("").trim();
        let rows = sqlx::query(
            "SELECT p.id AS product_id, p.sku, p.name, p.unit_code, p.buy_price, p.sell_price,
                    COALESCE((SELECT MAX(c_all.custom_price) FROM customer_product_prices c_all WHERE c_all.product_id = p.id), 0) AS max_custom_price,
                    COALESCE((SELECT MAX(oi.unit_price_snapshot) FROM order_items oi WHERE oi.product_id = p.id), 0) AS max_hist_price,
                    (SELECT c_one.custom_price FROM customer_product_prices c_one WHERE c_one.product_id = p.id AND c_one.customer_id = ? LIMIT 1) AS cust_price
             FROM products p
             WHERE p.is_active = 1
             ORDER BY p.name ASC",
        )
        .bind(cid)
        .fetch_all(pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let sell_price: i64 = r.get("sell_price");
                let max_custom: i64 = r.get("max_custom_price");
                let max_hist: i64 = r.get("max_hist_price");
                let highest = sell_price.max(max_custom).max(max_hist);
                let cust_price: Option<i64> = r.get("cust_price");
                let (effective_price, is_custom_price) =
                    resolve_customer_product_price(sell_price, highest, cust_price);
                EffectiveProductPrice {
                    product_id: r.get("product_id"),
                    sku: r.get("sku"),
                    name: r.get("name"),
                    unit_code: r.get("unit_code"),
                    buy_price: r.get("buy_price"),
                    default_highest_price: highest,
                    effective_price,
                    is_custom_price,
                }
            })
            .collect())
    }
}

fn sanitize_logo_data_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 800_000 {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    let ok_prefix = lower.starts_with("data:image/png;base64,")
        || lower.starts_with("data:image/jpeg;base64,")
        || lower.starts_with("data:image/jpg;base64,")
        || lower.starts_with("data:image/webp;base64,");
    if ok_prefix {
        trimmed.to_string()
    } else {
        String::new()
    }
}
