-- Custom uploaded owner signature image (PNG/WebP/JPG data URL)
ALTER TABLE company_settings ADD COLUMN signature_data_url TEXT NOT NULL DEFAULT '';
