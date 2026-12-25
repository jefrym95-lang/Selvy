use anyhow::{Context, anyhow};
use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use chrono::{Duration, Utc};
use rand::RngCore;
use selvy_domain::{User, UserRole};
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

pub struct AuthRepo;

impl AuthRepo {
    /// Ensures at least one OWNER user exists so the app is usable on fresh deploy.
    pub async fn ensure_default_owner(
        pool: &SqlitePool,
        username: &str,
        password: &str,
        full_name: &str,
    ) -> anyhow::Result<bool> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(pool)
            .await?;
        if count > 0 {
            return Ok(false);
        }
        let now = Utc::now().to_rfc3339();
        let id = Uuid::new_v4().to_string();
        let password_hash = hash_password(password)?;
        sqlx::query(
            "INSERT INTO users (id, username, full_name, email, password_hash, role, is_active, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, 'OWNER', 1, ?, ?)",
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

    pub async fn authenticate(
        pool: &SqlitePool,
        username: &str,
        password: &str,
    ) -> anyhow::Result<Option<User>> {
        let row = sqlx::query(
            "SELECT id, username, full_name, email, password_hash, role, is_active, created_at
             FROM users WHERE username = ? AND is_active = 1",
        )
        .bind(username.trim())
        .fetch_optional(pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };

        let hash: String = row.get("password_hash");
        if !verify_password(password, &hash) {
            return Ok(None);
        }

        let role_str: String = row.get("role");
        let role = UserRole::parse(&role_str).unwrap_or(UserRole::Sales);
        Ok(Some(User {
            id: row.get("id"),
            username: row.get("username"),
            full_name: row.get("full_name"),
            email: row.get("email"),
            role,
            is_active: row.get::<i64, _>("is_active") != 0,
            created_at: row.get("created_at"),
        }))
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
            "INSERT INTO sessions (token_hash, user_id, expires_at, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(&token_hash)
        .bind(user_id)
        .bind(&expires_at)
        .bind(now.to_rfc3339())
        .execute(pool)
        .await?;
        Ok(token)
    }

    pub async fn get_user_by_session(
        pool: &SqlitePool,
        token: &str,
    ) -> anyhow::Result<Option<User>> {
        let token_hash = hash_token(token);
        let now = Utc::now().to_rfc3339();
        let row = sqlx::query(
            "SELECT u.id, u.username, u.full_name, u.email, u.role, u.is_active, u.created_at
             FROM sessions s
             JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = ? AND s.expires_at > ? AND u.is_active = 1",
        )
        .bind(&token_hash)
        .bind(&now)
        .fetch_optional(pool)
        .await?;

        Ok(row.map(|r| {
            let role_str: String = r.get("role");
            User {
                id: r.get("id"),
                username: r.get("username"),
                full_name: r.get("full_name"),
                email: r.get("email"),
                role: UserRole::parse(&role_str).unwrap_or(UserRole::Sales),
                is_active: r.get::<i64, _>("is_active") != 0,
                created_at: r.get("created_at"),
            }
        }))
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
            "SELECT id, username, full_name, email, role, is_active, created_at
             FROM users ORDER BY created_at ASC",
        )
        .fetch_all(pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let role_str: String = r.get("role");
                User {
                    id: r.get("id"),
                    username: r.get("username"),
                    full_name: r.get("full_name"),
                    email: r.get("email"),
                    role: UserRole::parse(&role_str).unwrap_or(UserRole::Sales),
                    is_active: r.get::<i64, _>("is_active") != 0,
                    created_at: r.get("created_at"),
                }
            })
            .collect())
    }

    pub async fn create_user(
        pool: &SqlitePool,
        username: &str,
        full_name: &str,
        email: &str,
        password: &str,
        role: UserRole,
    ) -> anyhow::Result<User> {
        let now = Utc::now().to_rfc3339();
        let id = Uuid::new_v4().to_string();
        let hash = hash_password(password)?;
        sqlx::query(
            "INSERT INTO users (id, username, full_name, email, password_hash, role, is_active, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(&id)
        .bind(username.trim())
        .bind(full_name.trim())
        .bind(email.trim())
        .bind(&hash)
        .bind(role.as_str())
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
            role,
            is_active: true,
            created_at: now,
        })
    }

    pub async fn toggle_user_active(
        pool: &SqlitePool,
        user_id: &str,
        active: bool,
    ) -> anyhow::Result<()> {
        sqlx::query("UPDATE users SET is_active = ?, updated_at = ? WHERE id = ?")
            .bind(if active { 1 } else { 0 })
            .bind(Utc::now().to_rfc3339())
            .bind(user_id)
            .execute(pool)
            .await?;
        Ok(())
    }
}
