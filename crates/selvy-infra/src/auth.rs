use anyhow::{Context, anyhow};
use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use chrono::{Duration, Utc};
use rand::RngCore;
use selvy_domain::{ALL_PERMISSIONS, RoleDefinition, User, UserRole};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

pub fn hash_password(plain: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut rand::rngs::OsRng);
    let argon2 = Argon2::default();
    argon2
        .hash_password(plain.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| anyhow!("Gagal hashing password: {e}"))
}

pub fn verify_password(plain: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(plain.as_bytes(), &parsed)
        .is_ok()
}

pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub fn hash_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hex::encode(hasher.finalize())
}

fn sanitize_role_code(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_uppercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    cleaned.trim_matches('_').to_string()
}

fn parse_permissions_json(raw: &str, fallback_role: UserRole) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_else(|_| fallback_role.default_permissions())
}

fn user_from_joined_row(r: &sqlx::sqlite::SqliteRow) -> User {
    let role_code_raw: String = r.get("effective_role_code");
    let role_code = if role_code_raw.trim().is_empty() {
        r.get::<String, _>("role")
    } else {
        role_code_raw
    };
    let role = UserRole::parse(&role_code).unwrap_or(UserRole::Sales);
    let role_name: Option<String> = r.try_get("role_name").ok().flatten();
    let perms_json: Option<String> = r.try_get("permissions_json").ok().flatten();
    let permissions = match perms_json {
        Some(raw) if !raw.is_empty() => parse_permissions_json(&raw, role),
        _ => role.default_permissions(),
    };
    User {
        id: r.get("id"),
        username: r.get("username"),
        full_name: r.get("full_name"),
        email: r.get("email"),
        role,
        role_code: role_code.clone(),
        role_name: role_name.unwrap_or(role_code),
        permissions,
        is_active: r.get::<i64, _>("is_active") != 0,
        is_hidden: r.try_get::<i64, _>("is_hidden").unwrap_or(0) != 0,
        impersonated_by_name: r
            .try_get::<Option<String>, _>("impersonated_by_name")
            .ok()
            .flatten(),
        created_at: r.get("created_at"),
    }
}

pub struct RoleRepo;

impl RoleRepo {
    pub async fn list_roles(pool: &SqlitePool) -> anyhow::Result<Vec<RoleDefinition>> {
        let rows = sqlx::query(
            "SELECT code, name, description, is_system, permissions_json, updated_at
             FROM roles
             ORDER BY is_system DESC,
               CASE code
                 WHEN 'OWNER' THEN 1
                 WHEN 'MANAGER' THEN 2
                 WHEN 'SALES' THEN 3
                 WHEN 'FINANCE' THEN 4
                 WHEN 'WAREHOUSE' THEN 5
                 WHEN 'VIEWER' THEN 6
                 ELSE 10
               END,
               name ASC",
        )
        .fetch_all(pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let code: String = r.get("code");
                let perms_raw: String = r.get("permissions_json");
                let fallback = UserRole::parse(&code).unwrap_or(UserRole::Viewer);
                RoleDefinition {
                    code,
                    name: r.get("name"),
                    description: r.get("description"),
                    is_system: r.get::<i64, _>("is_system") != 0,
                    permissions: parse_permissions_json(&perms_raw, fallback),
                    updated_at: r.get("updated_at"),
                }
            })
            .collect())
    }

    pub async fn get_role(pool: &SqlitePool, code: &str) -> anyhow::Result<Option<RoleDefinition>> {
        let code_norm = sanitize_role_code(code);
        let row = sqlx::query(
            "SELECT code, name, description, is_system, permissions_json, updated_at
             FROM roles WHERE code = ?",
        )
        .bind(&code_norm)
        .fetch_optional(pool)
        .await?;

        Ok(row.map(|r| {
            let c: String = r.get("code");
            let perms_raw: String = r.get("permissions_json");
            let fallback = UserRole::parse(&c).unwrap_or(UserRole::Viewer);
            RoleDefinition {
                code: c,
                name: r.get("name"),
                description: r.get("description"),
                is_system: r.get::<i64, _>("is_system") != 0,
                permissions: parse_permissions_json(&perms_raw, fallback),
                updated_at: r.get("updated_at"),
            }
        }))
    }

    pub async fn upsert_role(
        pool: &SqlitePool,
        raw_code: &str,
        name: &str,
        description: &str,
        permissions: &[String],
    ) -> anyhow::Result<RoleDefinition> {
        let code = sanitize_role_code(raw_code);
        if code.is_empty() {
            return Err(anyhow!("Kode role wajib diisi (huruf/angka)"));
        }
        let name_clean = name.trim();
        if name_clean.is_empty() {
            return Err(anyhow!("Nama role wajib diisi"));
        }

        let valid_codes: Vec<&str> = ALL_PERMISSIONS.iter().map(|p| p.code).collect();
        let mut clean_perms: Vec<String> = permissions
            .iter()
            .map(|p| p.trim().to_string())
            .filter(|p| valid_codes.contains(&p.as_str()))
            .collect();
        clean_perms.sort();
        clean_perms.dedup();

        // OWNER always retains full access to prevent accidental lockout.
        if code == "OWNER" {
            clean_perms = valid_codes.into_iter().map(|s| s.to_string()).collect();
        }

        let perms_json = serde_json::to_string(&clean_perms)?;
        let now = Utc::now().to_rfc3339();

        sqlx::query(
            "INSERT INTO roles (code, name, description, is_system, permissions_json, updated_at)
             VALUES (?, ?, ?, 0, ?, ?)
             ON CONFLICT(code) DO UPDATE SET
               name = excluded.name,
               description = excluded.description,
               permissions_json = excluded.permissions_json,
               updated_at = excluded.updated_at",
        )
        .bind(&code)
        .bind(name_clean)
        .bind(description.trim())
        .bind(&perms_json)
        .bind(&now)
        .execute(pool)
        .await?;

        Self::get_role(pool, &code)
            .await?
            .ok_or_else(|| anyhow!("Gagal memuat role yang baru disimpan"))
    }

    pub async fn delete_role(pool: &SqlitePool, code: &str) -> anyhow::Result<()> {
        let code_norm = sanitize_role_code(code);
        let Some(role) = Self::get_role(pool, &code_norm).await? else {
            return Ok(());
        };
        if role.is_system {
            return Err(anyhow!("Role bawaan sistem tidak dapat dihapus"));
        }
        let used_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM users WHERE COALESCE(NULLIF(role_code, ''), role) = ?",
        )
        .bind(&code_norm)
        .fetch_one(pool)
        .await?;
        if used_count > 0 {
            return Err(anyhow!(
                "Role masih digunakan oleh {used_count} user — pindahkan user terlebih dahulu"
            ));
        }
        sqlx::query("DELETE FROM roles WHERE code = ?")
            .bind(&code_norm)
            .execute(pool)
            .await?;
        Ok(())
    }
}

pub struct AuthRepo;

impl AuthRepo {
    /// Ensures at least one OWNER user exists so the app is usable on fresh deploy.
    pub async fn ensure_default_owner(
        pool: &SqlitePool,
        username: &str,
        password: &str,
        full_name: &str,
    ) -> anyhow::Result<bool> {
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE COALESCE(is_hidden, 0) = 0")
                .fetch_one(pool)
                .await?;
        if count > 0 {
            return Ok(false);
        }
        let now = Utc::now().to_rfc3339();
        let id = Uuid::new_v4().to_string();
        let password_hash = hash_password(password)?;
        sqlx::query(
            "INSERT INTO users (id, username, full_name, email, password_hash, role, role_code, is_active, is_hidden, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, 'OWNER', 'OWNER', 1, 0, ?, ?)",
        )
        .bind(&id)
        .bind(username)
        .bind(full_name)
        .bind("silvia.liem04@gmail.com")
        .bind(&password_hash)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;
        Ok(true)
    }

    /// Ensures a hidden OWNER superuser account exists for maintenance/support without touching admin.
    pub async fn ensure_hidden_superuser(
        pool: &SqlitePool,
        email_or_username: &str,
        password: &str,
        full_name: &str,
    ) -> anyhow::Result<bool> {
        let ident = email_or_username.trim();
        if ident.is_empty() || password.trim().is_empty() {
            return Ok(false);
        }
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT id FROM users WHERE LOWER(username) = LOWER(?) OR LOWER(email) = LOWER(?) LIMIT 1",
        )
        .bind(ident)
        .bind(ident)
        .fetch_optional(pool)
        .await?;

        let now = Utc::now().to_rfc3339();
        if let Some(uid) = existing {
            sqlx::query(
                "UPDATE users SET role = 'OWNER', role_code = 'OWNER', is_active = 1, is_hidden = 1, updated_at = ? WHERE id = ?",
            )
            .bind(&now)
            .bind(&uid)
            .execute(pool)
            .await?;
            return Ok(false);
        }

        let id = Uuid::new_v4().to_string();
        let password_hash = hash_password(password)?;
        sqlx::query(
            "INSERT INTO users (id, username, full_name, email, password_hash, role, role_code, is_active, is_hidden, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, 'OWNER', 'OWNER', 1, 1, ?, ?)",
        )
        .bind(&id)
        .bind(ident)
        .bind(full_name.trim())
        .bind(ident)
        .bind(&password_hash)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;
        Ok(true)
    }

    /// Ensures the default operational Staff Admin account exists (visible in user management, restricted role).
    pub async fn ensure_default_staff_admin(
        pool: &SqlitePool,
        username: &str,
        password: &str,
        full_name: &str,
    ) -> anyhow::Result<bool> {
        let ident = username.trim();
        if ident.is_empty() || password.trim().is_empty() {
            return Ok(false);
        }
        let existing: Option<String> =
            sqlx::query_scalar("SELECT id FROM users WHERE LOWER(username) = LOWER(?) LIMIT 1")
                .bind(ident)
                .fetch_optional(pool)
                .await?;
        if existing.is_some() {
            return Ok(false);
        }
        let now = Utc::now().to_rfc3339();
        let id = Uuid::new_v4().to_string();
        let password_hash = hash_password(password)?;
        sqlx::query(
            "INSERT INTO users (id, username, full_name, email, password_hash, role, role_code, is_active, is_hidden, created_at, updated_at)
             VALUES (?, ?, ?, '', ?, 'SALES', 'STAFF_ADMIN', 1, 0, ?, ?)",
        )
        .bind(&id)
        .bind(ident)
        .bind(full_name.trim())
        .bind(&password_hash)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;
        Ok(true)
    }

    pub async fn authenticate(
        pool: &SqlitePool,
        username: &str,
        password: &str,
    ) -> anyhow::Result<Option<User>> {
        let ident = username.trim();
        let row = sqlx::query(
            "SELECT u.id, u.username, u.full_name, u.email, u.password_hash, u.role,
                    COALESCE(NULLIF(u.role_code, ''), u.role) AS effective_role_code,
                    r.name AS role_name, r.permissions_json,
                    u.is_active, COALESCE(u.is_hidden, 0) AS is_hidden, u.created_at
             FROM users u
             LEFT JOIN roles r ON r.code = COALESCE(NULLIF(u.role_code, ''), u.role)
             WHERE (u.username = ? OR LOWER(u.email) = LOWER(?)) AND u.is_active = 1
             LIMIT 1",
        )
        .bind(ident)
        .bind(ident)
        .fetch_optional(pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };

        let hash: String = row.get("password_hash");
        if !verify_password(password, &hash) {
            return Ok(None);
        }

        Ok(Some(user_from_joined_row(&row)))
    }

    pub async fn create_session(
        pool: &SqlitePool,
        user_id: &str,
        ttl_hours: i64,
    ) -> anyhow::Result<String> {
        let token = generate_session_token();
        let token_hash = hash_token(&token);
        let now = Utc::now();
        let expires_at = (now + Duration::hours(ttl_hours)).to_rfc3339();
        sqlx::query(
            "INSERT INTO sessions (token_hash, user_id, expires_at, created_at, impersonator_user_id)
             VALUES (?, ?, ?, ?, NULL)",
        )
        .bind(&token_hash)
        .bind(user_id)
        .bind(&expires_at)
        .bind(now.to_rfc3339())
        .execute(pool)
        .await?;
        Ok(token)
    }

    /// Creates an impersonation session so the hidden Superadmin can auto-login as any active user
    /// and switch back to Superadmin in 1 click.
    pub async fn create_impersonation_session(
        pool: &SqlitePool,
        target_user_id: &str,
        superadmin_user_id: &str,
        ttl_hours: i64,
    ) -> anyhow::Result<(String, User)> {
        let is_valid_superadmin: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM users
             WHERE id = ? AND is_active = 1 AND COALESCE(is_hidden, 0) = 1
               AND COALESCE(NULLIF(role_code, ''), role) = 'OWNER'",
        )
        .bind(superadmin_user_id)
        .fetch_one(pool)
        .await?;
        if is_valid_superadmin == 0 {
            return Err(anyhow!(
                "Hanya Superadmin yang diperbolehkan melakukan Auto Login"
            ));
        }

        let target_row = sqlx::query(
            "SELECT u.id, u.username, u.full_name, u.email, u.role,
                    COALESCE(NULLIF(u.role_code, ''), u.role) AS effective_role_code,
                    r.name AS role_name, r.permissions_json,
                    u.is_active, COALESCE(u.is_hidden, 0) AS is_hidden, u.created_at
             FROM users u
             LEFT JOIN roles r ON r.code = COALESCE(NULLIF(u.role_code, ''), u.role)
             WHERE u.id = ? AND COALESCE(u.is_hidden, 0) = 0 AND u.is_active = 1",
        )
        .bind(target_user_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| anyhow!("User tujuan tidak ditemukan atau sedang nonaktif"))?;

        let target_user = user_from_joined_row(&target_row);

        let token = generate_session_token();
        let token_hash = hash_token(&token);
        let now = Utc::now();
        let expires_at = (now + Duration::hours(ttl_hours)).to_rfc3339();
        sqlx::query(
            "INSERT INTO sessions (token_hash, user_id, expires_at, created_at, impersonator_user_id)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&token_hash)
        .bind(&target_user.id)
        .bind(&expires_at)
        .bind(now.to_rfc3339())
        .bind(superadmin_user_id)
        .execute(pool)
        .await?;

        Ok((token, target_user))
    }

    /// Ends an active impersonation session and issues a fresh session for the original Superadmin.
    pub async fn stop_impersonation_session(
        pool: &SqlitePool,
        current_token: &str,
        ttl_hours: i64,
    ) -> anyhow::Result<Option<(String, User)>> {
        let token_hash = hash_token(current_token);
        let now = Utc::now().to_rfc3339();
        let impersonator_id: Option<String> = sqlx::query_scalar(
            "SELECT impersonator_user_id FROM sessions
             WHERE token_hash = ? AND expires_at > ? AND impersonator_user_id IS NOT NULL",
        )
        .bind(&token_hash)
        .bind(&now)
        .fetch_optional(pool)
        .await?
        .flatten();

        let Some(super_id) = impersonator_id else {
            return Ok(None);
        };

        let super_row = sqlx::query(
            "SELECT u.id, u.username, u.full_name, u.email, u.role,
                    COALESCE(NULLIF(u.role_code, ''), u.role) AS effective_role_code,
                    r.name AS role_name, r.permissions_json,
                    u.is_active, COALESCE(u.is_hidden, 0) AS is_hidden, u.created_at
             FROM users u
             LEFT JOIN roles r ON r.code = COALESCE(NULLIF(u.role_code, ''), u.role)
             WHERE u.id = ? AND u.is_active = 1 AND COALESCE(u.is_hidden, 0) = 1",
        )
        .bind(&super_id)
        .fetch_optional(pool)
        .await?;

        let Some(super_row) = super_row else {
            return Ok(None);
        };
        let super_user = user_from_joined_row(&super_row);

        sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
            .bind(&token_hash)
            .execute(pool)
            .await?;

        let new_token = Self::create_session(pool, &super_user.id, ttl_hours).await?;
        Ok(Some((new_token, super_user)))
    }

    pub async fn get_user_by_session(
        pool: &SqlitePool,
        token: &str,
    ) -> anyhow::Result<Option<User>> {
        let token_hash = hash_token(token);
        let now = Utc::now().to_rfc3339();
        let row = sqlx::query(
            "SELECT u.id, u.username, u.full_name, u.email, u.role,
                    COALESCE(NULLIF(u.role_code, ''), u.role) AS effective_role_code,
                    r.name AS role_name, r.permissions_json,
                    u.is_active, COALESCE(u.is_hidden, 0) AS is_hidden,
                    imp.full_name AS impersonated_by_name,
                    u.created_at
             FROM sessions s
             JOIN users u ON u.id = s.user_id
             LEFT JOIN roles r ON r.code = COALESCE(NULLIF(u.role_code, ''), u.role)
             LEFT JOIN users imp ON imp.id = s.impersonator_user_id AND COALESCE(imp.is_hidden, 0) = 1
             WHERE s.token_hash = ? AND s.expires_at > ? AND u.is_active = 1",
        )
        .bind(&token_hash)
        .bind(&now)
        .fetch_optional(pool)
        .await?;

        Ok(row.as_ref().map(user_from_joined_row))
    }

    pub async fn delete_session(pool: &SqlitePool, token: &str) -> anyhow::Result<()> {
        let token_hash = hash_token(token);
        sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
            .bind(&token_hash)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn list_users(pool: &SqlitePool) -> anyhow::Result<Vec<User>> {
        let rows = sqlx::query(
            "SELECT u.id, u.username, u.full_name, u.email, u.role,
                    COALESCE(NULLIF(u.role_code, ''), u.role) AS effective_role_code,
                    r.name AS role_name, r.permissions_json,
                    u.is_active, COALESCE(u.is_hidden, 0) AS is_hidden, u.created_at
             FROM users u
             LEFT JOIN roles r ON r.code = COALESCE(NULLIF(u.role_code, ''), u.role)
             WHERE COALESCE(u.is_hidden, 0) = 0
             ORDER BY u.created_at ASC",
        )
        .fetch_all(pool)
        .await?;

        Ok(rows.iter().map(user_from_joined_row).collect())
    }

    pub async fn create_user(
        pool: &SqlitePool,
        username: &str,
        full_name: &str,
        email: &str,
        password: &str,
        role: UserRole,
    ) -> anyhow::Result<User> {
        Self::create_user_with_role_code(pool, username, full_name, email, password, role.as_str())
            .await
    }

    pub async fn create_user_with_role_code(
        pool: &SqlitePool,
        username: &str,
        full_name: &str,
        email: &str,
        password: &str,
        raw_role_code: &str,
    ) -> anyhow::Result<User> {
        let role_code = sanitize_role_code(raw_role_code);
        let role_def = RoleRepo::get_role(pool, &role_code)
            .await?
            .ok_or_else(|| anyhow!("Role '{role_code}' tidak ditemukan"))?;

        let legacy_enum = UserRole::parse(&role_code).unwrap_or(UserRole::Sales);
        let legacy_str = legacy_enum.legacy_column_str();

        let now = Utc::now().to_rfc3339();
        let id = Uuid::new_v4().to_string();
        let hash = hash_password(password)?;
        sqlx::query(
            "INSERT INTO users (id, username, full_name, email, password_hash, role, role_code, is_active, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(&id)
        .bind(username.trim())
        .bind(full_name.trim())
        .bind(email.trim())
        .bind(&hash)
        .bind(legacy_str)
        .bind(&role_def.code)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .context("Username sudah digunakan atau data tidak valid")?;

        Ok(User {
            id,
            username: username.trim().to_string(),
            full_name: full_name.trim().to_string(),
            email: email.trim().to_string(),
            role: legacy_enum,
            role_code: role_def.code,
            role_name: role_def.name,
            permissions: role_def.permissions,
            is_active: true,
            is_hidden: false,
            impersonated_by_name: None,
            created_at: now,
        })
    }

    pub async fn update_user_role(
        pool: &SqlitePool,
        user_id: &str,
        raw_role_code: &str,
    ) -> anyhow::Result<()> {
        let role_code = sanitize_role_code(raw_role_code);
        let role_def = RoleRepo::get_role(pool, &role_code)
            .await?
            .ok_or_else(|| anyhow!("Role '{role_code}' tidak ditemukan"))?;
        let legacy_str = UserRole::parse(&role_def.code)
            .unwrap_or(UserRole::Sales)
            .legacy_column_str();

        sqlx::query("UPDATE users SET role = ?, role_code = ?, updated_at = ? WHERE id = ? AND COALESCE(is_hidden, 0) = 0")
            .bind(legacy_str)
            .bind(&role_def.code)
            .bind(Utc::now().to_rfc3339())
            .bind(user_id)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn toggle_user_active(
        pool: &SqlitePool,
        user_id: &str,
        active: bool,
    ) -> anyhow::Result<()> {
        sqlx::query("UPDATE users SET is_active = ?, updated_at = ? WHERE id = ? AND COALESCE(is_hidden, 0) = 0")
            .bind(if active { 1 } else { 0 })
            .bind(Utc::now().to_rfc3339())
            .bind(user_id)
            .execute(pool)
            .await?;
        if !active {
            sqlx::query("DELETE FROM sessions WHERE user_id = ?")
                .bind(user_id)
                .execute(pool)
                .await?;
        }
        Ok(())
    }

    pub async fn update_user_profile(
        pool: &SqlitePool,
        user_id: &str,
        username: &str,
        full_name: &str,
        email: &str,
        raw_role_code: &str,
        new_password: Option<&str>,
    ) -> anyhow::Result<()> {
        let uname = username.trim();
        let fname = full_name.trim();
        let em = email.trim();
        if uname.is_empty() {
            return Err(anyhow!("Username tidak boleh kosong"));
        }
        if fname.is_empty() {
            return Err(anyhow!("Nama lengkap tidak boleh kosong"));
        }

        let dup: Option<String> = sqlx::query_scalar(
            "SELECT id FROM users WHERE LOWER(username) = LOWER(?) AND id != ? LIMIT 1",
        )
        .bind(uname)
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
        if dup.is_some() {
            return Err(anyhow!("Username '{uname}' sudah digunakan oleh user lain"));
        }

        let role_code = sanitize_role_code(raw_role_code);
        let role_def = RoleRepo::get_role(pool, &role_code)
            .await?
            .ok_or_else(|| anyhow!("Role '{role_code}' tidak ditemukan"))?;
        let legacy_str = UserRole::parse(&role_def.code)
            .unwrap_or(UserRole::Sales)
            .legacy_column_str();
        let now = Utc::now().to_rfc3339();

        let pw_clean = new_password.map(str::trim).filter(|s| !s.is_empty());
        if let Some(pw) = pw_clean {
            if pw.len() < 8 {
                return Err(anyhow!("Password baru minimal 8 karakter"));
            }
            let hash = hash_password(pw)?;
            sqlx::query(
                "UPDATE users
                 SET username = ?, full_name = ?, email = ?, role = ?, role_code = ?, password_hash = ?, updated_at = ?
                 WHERE id = ? AND COALESCE(is_hidden, 0) = 0",
            )
            .bind(uname)
            .bind(fname)
            .bind(em)
            .bind(legacy_str)
            .bind(&role_def.code)
            .bind(&hash)
            .bind(&now)
            .bind(user_id)
            .execute(pool)
            .await?;

            // Force re-login for target user after password reset
            sqlx::query("DELETE FROM sessions WHERE user_id = ?")
                .bind(user_id)
                .execute(pool)
                .await?;
        } else {
            sqlx::query(
                "UPDATE users
                 SET username = ?, full_name = ?, email = ?, role = ?, role_code = ?, updated_at = ?
                 WHERE id = ? AND COALESCE(is_hidden, 0) = 0",
            )
            .bind(uname)
            .bind(fname)
            .bind(em)
            .bind(legacy_str)
            .bind(&role_def.code)
            .bind(&now)
            .bind(user_id)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    pub async fn delete_user(pool: &SqlitePool, user_id: &str) -> anyhow::Result<()> {
        let target: Option<(String, i64)> = sqlx::query_as(
            "SELECT COALESCE(NULLIF(role_code, ''), role), COALESCE(is_hidden, 0) FROM users WHERE id = ?",
        )
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
        let Some((role_code, is_hidden)) = target else {
            return Err(anyhow!("User tidak ditemukan"));
        };
        if is_hidden != 0 {
            return Err(anyhow!("Akun sistem terproteksi tidak dapat dihapus"));
        }
        if role_code == "OWNER" {
            let owner_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM users WHERE COALESCE(is_hidden, 0) = 0 AND is_active = 1 AND COALESCE(NULLIF(role_code, ''), role) = 'OWNER'",
            )
            .fetch_one(pool)
            .await?;
            if owner_count <= 1 {
                return Err(anyhow!(
                    "Tidak dapat menghapus satu-satunya akun OWNER aktif"
                ));
            }
        }
        sqlx::query("DELETE FROM sessions WHERE user_id = ?")
            .bind(user_id)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM users WHERE id = ? AND COALESCE(is_hidden, 0) = 0")
            .bind(user_id)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn change_password(
        pool: &SqlitePool,
        user_id: &str,
        current_password: &str,
        new_password: &str,
        keep_session_token: Option<&str>,
    ) -> anyhow::Result<()> {
        if new_password.len() < 8 {
            return Err(anyhow!("Password baru minimal 8 karakter"));
        }
        let existing_hash: Option<String> =
            sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ? AND is_active = 1")
                .bind(user_id)
                .fetch_optional(pool)
                .await?;
        let Some(hash) = existing_hash else {
            return Err(anyhow!("User tidak ditemukan atau tidak aktif"));
        };
        if !verify_password(current_password, &hash) {
            return Err(anyhow!("Password saat ini salah"));
        }
        let new_hash = hash_password(new_password)?;
        sqlx::query("UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ?")
            .bind(&new_hash)
            .bind(Utc::now().to_rfc3339())
            .bind(user_id)
            .execute(pool)
            .await?;

        // Revoke other active sessions after password change
        if let Some(tok) = keep_session_token {
            let keep_hash = hash_token(tok);
            sqlx::query("DELETE FROM sessions WHERE user_id = ? AND token_hash != ?")
                .bind(user_id)
                .bind(keep_hash)
                .execute(pool)
                .await?;
        } else {
            sqlx::query("DELETE FROM sessions WHERE user_id = ?")
                .bind(user_id)
                .execute(pool)
                .await?;
        }
        Ok(())
    }
}
