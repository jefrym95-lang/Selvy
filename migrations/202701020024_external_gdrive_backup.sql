-- External Google Drive & Google Apps Script backup configuration
ALTER TABLE company_settings ADD COLUMN gdrive_backup_folder_id TEXT NOT NULL DEFAULT '';
ALTER TABLE company_settings ADD COLUMN gdrive_apps_script_url TEXT NOT NULL DEFAULT '';
ALTER TABLE company_settings ADD COLUMN gdrive_apps_script_secret TEXT NOT NULL DEFAULT '';
ALTER TABLE company_settings ADD COLUMN gdrive_service_account_json TEXT NOT NULL DEFAULT '';
ALTER TABLE company_settings ADD COLUMN gdrive_db_backup_enabled INTEGER NOT NULL DEFAULT 0;
ALTER TABLE company_settings ADD COLUMN gdrive_db_backup_retention INTEGER NOT NULL DEFAULT 14;
