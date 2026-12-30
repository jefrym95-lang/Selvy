-- Superadmin Auto-Login (User Impersonation) support
ALTER TABLE sessions ADD COLUMN impersonator_user_id TEXT;
