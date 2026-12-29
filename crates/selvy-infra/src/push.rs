use std::time::Duration;

use anyhow::{Context, anyhow};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{NaiveDate, Utc};
use ring::{
    aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral},
    hkdf::{HKDF_SHA256, KeyType, Salt},
    rand::{SecureRandom, SystemRandom},
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use selvy_domain::format_idr;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppNotification {
    pub id: String,
    pub dedup_key: String,
    pub event_type: String,
    pub severity: String,
    pub title: String,
    pub body: String,
    pub url: String,
    pub actor_name: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct StoredPushSub {
    pub id: String,
    pub user_id: String,
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
}

struct LenKeyType(usize);
impl KeyType for LenKeyType {
    fn len(&self) -> usize {
        self.0
    }
}

fn hkdf_expand_bytes(
    prk: &ring::hkdf::Prk,
    info: &[u8],
    out_len: usize,
) -> anyhow::Result<Vec<u8>> {
    let info_arr = [info];
    let okm = prk
        .expand(&info_arr, LenKeyType(out_len))
        .map_err(|_| anyhow!("HKDF expand gagal"))?;
    let mut buf = vec![0u8; out_len];
    okm.fill(&mut buf).map_err(|_| anyhow!("HKDF fill gagal"))?;
    Ok(buf)
}

/// Encrypts a Web Push payload according to RFC 8291 (`aes128gcm`) + RFC 8188.
pub fn encrypt_web_push_payload(
    ua_public_b64: &str,
    auth_secret_b64: &str,
    plaintext: &[u8],
) -> anyhow::Result<Vec<u8>> {
    let ua_public = decode_b64_flexible(ua_public_b64)?;
    let auth_secret = decode_b64_flexible(auth_secret_b64)?;
    if ua_public.len() != 65 || ua_public[0] != 0x04 {
        return Err(anyhow!("p256dh public key tidak valid"));
    }
    if auth_secret.len() != 16 {
        return Err(anyhow!("auth secret tidak valid"));
    }

    let rng = SystemRandom::new();
    let mut salt = [0u8; 16];
    rng.fill(&mut salt)
        .map_err(|_| anyhow!("Gagal membuat salt acak"))?;

    let as_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng)
        .map_err(|_| anyhow!("Gagal membuat ephemeral ECDH P-256 key"))?;
    let as_pub = as_priv
        .compute_public_key()
        .map_err(|_| anyhow!("Gagal menghitung public key ephemeral"))?;
    let as_pub_bytes = as_pub.as_ref().to_vec();

    let peer_pub = UnparsedPublicKey::new(&ECDH_P256, &ua_public);
    let ecdh_secret = agree_ephemeral(as_priv, &peer_pub, |shared| shared.to_vec())
        .map_err(|_| anyhow!("ECDH key agreement gagal"))?;

    // RFC 8291 Section 3.3: IKM = HKDF-Expand(HKDF-Extract(auth_secret, ecdh_secret), "WebPush: info\0" || ua_public || as_public, 32)
    let prk_key = Salt::new(HKDF_SHA256, &auth_secret).extract(&ecdh_secret);
    let mut key_info = Vec::with_capacity(14 + 65 + 65);
    key_info.extend_from_slice(b"WebPush: info\0");
    key_info.extend_from_slice(&ua_public);
    key_info.extend_from_slice(&as_pub_bytes);
    let ikm = hkdf_expand_bytes(&prk_key, &key_info, 32)?;

    // RFC 8291 Section 3.4: CEK (16 bytes) & Nonce (12 bytes)
    let prk_msg = Salt::new(HKDF_SHA256, &salt).extract(&ikm);
    let cek = hkdf_expand_bytes(&prk_msg, b"Content-Encoding: aes128gcm\0", 16)?;
    let nonce_vec = hkdf_expand_bytes(&prk_msg, b"Content-Encoding: nonce\0", 12)?;
    let mut nonce_arr = [0u8; 12];
    nonce_arr.copy_from_slice(&nonce_vec);

    // RFC 8188 record: plaintext || 0x02 (delimiter for final record)
    let mut record = Vec::with_capacity(plaintext.len() + 1 + 16);
    record.extend_from_slice(plaintext);
    record.push(0x02);

    let unbound = UnboundKey::new(&AES_128_GCM, &cek)
        .map_err(|_| anyhow!("Gagal inisialisasi kunci AES-128-GCM"))?;
    let key = LessSafeKey::new(unbound);
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_arr),
        Aad::empty(),
        &mut record,
    )
    .map_err(|_| anyhow!("Enkripsi AES-128-GCM gagal"))?;

    // RFC 8188 Content-Coding Header: salt(16) || rs(4) || idlen(1=65) || keyid(65) || ciphertext
    let mut body = Vec::with_capacity(16 + 4 + 1 + 65 + record.len());
    body.extend_from_slice(&salt);
    body.extend_from_slice(&4096u32.to_be_bytes());
    body.push(as_pub_bytes.len() as u8);
    body.extend_from_slice(&as_pub_bytes);
    body.extend_from_slice(&record);
    Ok(body)
}

/// Builds a VAPID `Authorization: vapid t=..., k=...` header per RFC 8292 (ES256).
pub fn build_vapid_authorization(
    pkcs8_bytes: &[u8],
    public_key_b64: &str,
    endpoint: &str,
    subject: &str,
) -> anyhow::Result<String> {
    let audience = extract_origin(endpoint)?;
    let exp = Utc::now().timestamp() + 12 * 3600;
    let hdr_b64 = URL_SAFE_NO_PAD.encode(r#"{"typ":"JWT","alg":"ES256"}"#);
    let claims = serde_json::json!({
        "aud": audience,
        "exp": exp,
        "sub": subject,
    });
    let claims_b64 = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    let signing_input = format!("{hdr_b64}.{claims_b64}");

    let rng = SystemRandom::new();
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8_bytes, &rng)
        .map_err(|_| anyhow!("VAPID PKCS#8 key tidak valid"))?;
    let sig = kp
        .sign(&rng, signing_input.as_bytes())
        .map_err(|_| anyhow!("Gagal menandatangani VAPID JWT"))?;
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());
    Ok(format!(
        "vapid t={signing_input}.{sig_b64}, k={public_key_b64}"
    ))
}

fn decode_b64_flexible(raw: &str) -> anyhow::Result<Vec<u8>> {
    let trimmed = raw.trim().trim_end_matches('=');
    let normalized = trimmed.replace('+', "-").replace('/', "_");
    URL_SAFE_NO_PAD
        .decode(normalized.as_bytes())
        .context("Base64URL tidak valid")
}

fn extract_origin(endpoint: &str) -> anyhow::Result<String> {
    let url = reqwest::Url::parse(endpoint).context("URL endpoint push tidak valid")?;
    let scheme = url.scheme();
    let host = url.host_str().context("Endpoint tidak memiliki host")?;
    if let Some(port) = url.port() {
        Ok(format!("{scheme}://{host}:{port}"))
    } else {
        Ok(format!("{scheme}://{host}"))
    }
}

pub struct PushRepo;

impl PushRepo {
    /// Returns the persistent VAPID `(pkcs8_bytes, public_key_b64)`, generating it once automatically.
    pub async fn ensure_vapid_keys(pool: &SqlitePool) -> anyhow::Result<(Vec<u8>, String)> {
        if let Some(row) =
            sqlx::query("SELECT pkcs8_b64, public_key_b64 FROM push_vapid_keys WHERE id = 1")
                .fetch_optional(pool)
                .await?
        {
            let pkcs8_b64: String = row.get("pkcs8_b64");
            let public_key_b64: String = row.get("public_key_b64");
            if let Ok(pkcs8) = URL_SAFE_NO_PAD.decode(pkcs8_b64.as_bytes())
                && !public_key_b64.is_empty()
            {
                return Ok((pkcs8, public_key_b64));
            }
        }

        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|_| anyhow!("Gagal membuat VAPID P-256 keypair"))?;
        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .map_err(|_| anyhow!("Gagal memuat VAPID keypair"))?;
        let public_key_b64 = URL_SAFE_NO_PAD.encode(kp.public_key().as_ref());
        let pkcs8_b64 = URL_SAFE_NO_PAD.encode(pkcs8.as_ref());
        let now = Utc::now().to_rfc3339();

        sqlx::query(
            "INSERT INTO push_vapid_keys (id, pkcs8_b64, public_key_b64, created_at)
             VALUES (1, ?, ?, ?)
             ON CONFLICT(id) DO NOTHING",
        )
        .bind(&pkcs8_b64)
        .bind(&public_key_b64)
        .bind(&now)
        .execute(pool)
        .await?;

        // Re-read in case of concurrent init
        let row = sqlx::query("SELECT pkcs8_b64, public_key_b64 FROM push_vapid_keys WHERE id = 1")
            .fetch_one(pool)
            .await?;
        let stored_pkcs8: String = row.get("pkcs8_b64");
        let stored_pub: String = row.get("public_key_b64");
        let bytes = URL_SAFE_NO_PAD.decode(stored_pkcs8.as_bytes())?;
        Ok((bytes, stored_pub))
    }

    pub async fn upsert_subscription(
        pool: &SqlitePool,
        user_id: &str,
        endpoint: &str,
        p256dh: &str,
        auth: &str,
        user_agent: &str,
    ) -> anyhow::Result<()> {
        let ep = endpoint.trim();
        if !ep.starts_with("https://") {
            return Err(anyhow!("Endpoint Web Push harus menggunakan HTTPS"));
        }
        // Validate keys early
        let _ = decode_b64_flexible(p256dh)?;
        let _ = decode_b64_flexible(auth)?;

        let now = Utc::now().to_rfc3339();
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO push_subscriptions (id, user_id, endpoint, p256dh, auth, user_agent, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(endpoint) DO UPDATE SET
                user_id = excluded.user_id,
                p256dh = excluded.p256dh,
                auth = excluded.auth,
                user_agent = excluded.user_agent,
                updated_at = excluded.updated_at",
        )
        .bind(&id)
        .bind(user_id)
        .bind(ep)
        .bind(p256dh.trim())
        .bind(auth.trim())
        .bind(user_agent.trim().chars().take(180).collect::<String>())
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn delete_subscription(pool: &SqlitePool, endpoint: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM push_subscriptions WHERE endpoint = ?")
            .bind(endpoint.trim())
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn count_subscriptions(pool: &SqlitePool, user_id: &str) -> i64 {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM push_subscriptions WHERE user_id = ?")
            .bind(user_id)
            .fetch_one(pool)
            .await
            .unwrap_or(0)
    }

    pub async fn list_all_subscriptions(pool: &SqlitePool) -> anyhow::Result<Vec<StoredPushSub>> {
        let rows = sqlx::query(
            "SELECT id, user_id, endpoint, p256dh, auth FROM push_subscriptions ORDER BY updated_at DESC",
        )
        .fetch_all(pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| StoredPushSub {
                id: r.get("id"),
                user_id: r.get("user_id"),
                endpoint: r.get("endpoint"),
                p256dh: r.get("p256dh"),
                auth: r.get("auth"),
            })
            .collect())
    }

    pub async fn list_recent_events(
        pool: &SqlitePool,
        limit: i64,
    ) -> anyhow::Result<Vec<AppNotification>> {
        let rows = sqlx::query(
            "SELECT id, dedup_key, event_type, severity, title, body, url, actor_name, created_at
             FROM app_notifications
             ORDER BY created_at DESC
             LIMIT ?",
        )
        .bind(limit.clamp(1, 200))
        .fetch_all(pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| AppNotification {
                id: r.get("id"),
                dedup_key: r.get("dedup_key"),
                event_type: r.get("event_type"),
                severity: r.get("severity"),
                title: r.get("title"),
                body: r.get("body"),
                url: r.get("url"),
                actor_name: r.get("actor_name"),
                created_at: r.get("created_at"),
            })
            .collect())
    }

    /// Records a business notification with strict `dedup_key` anti-spam protection.
    /// Returns `Ok(true)` if this is a NEW event (and dispatches Web Push in background),
    /// or `Ok(false)` if an identical `dedup_key` was already sent (zero duplicate spam!).
    #[allow(clippy::too_many_arguments)]
    pub async fn emit_event(
        pool: &SqlitePool,
        dedup_key: &str,
        event_type: &str,
        severity: &str,
        title: &str,
        body: &str,
        url: &str,
        actor_name: &str,
    ) -> anyhow::Result<bool> {
        let id = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let res = sqlx::query(
            "INSERT OR IGNORE INTO app_notifications (
                id, dedup_key, event_type, severity, title, body, url, actor_name, created_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(dedup_key.trim())
        .bind(event_type.trim())
        .bind(severity.trim())
        .bind(title.trim())
        .bind(body.trim())
        .bind(url.trim())
        .bind(actor_name.trim())
        .bind(&now)
        .execute(pool)
        .await?;

        if res.rows_affected() == 0 {
            return Ok(false);
        }

        // Keep notification history tidy (latest 500 events)
        let _ = sqlx::query(
            "DELETE FROM app_notifications WHERE id NOT IN (
                SELECT id FROM app_notifications ORDER BY created_at DESC LIMIT 500
             )",
        )
        .execute(pool)
        .await;

        let pool_bg = pool.clone();
        let payload = serde_json::json!({
            "title": title.trim(),
            "body": body.trim(),
            "url": url.trim(),
            "tag": dedup_key.trim(),
        })
        .to_string();
        tokio::spawn(async move {
            let _ = Self::dispatch_push_to_all(&pool_bg, &payload).await;
        });

        Ok(true)
    }

    /// Sends a single test Web Push immediately to a specific user's subscribed devices.
    pub async fn send_test_push(
        pool: &SqlitePool,
        user_id: &str,
        company_name: &str,
    ) -> anyhow::Result<usize> {
        let subs: Vec<StoredPushSub> = sqlx::query(
            "SELECT id, user_id, endpoint, p256dh, auth FROM push_subscriptions WHERE user_id = ?",
        )
        .bind(user_id)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|r| StoredPushSub {
            id: r.get("id"),
            user_id: r.get("user_id"),
            endpoint: r.get("endpoint"),
            p256dh: r.get("p256dh"),
            auth: r.get("auth"),
        })
        .collect();
        if subs.is_empty() {
            return Ok(0);
        }
        let payload = serde_json::json!({
            "title": format!("{company_name} — Push Background Aktif"),
            "body": "Notifikasi transaksi & keterlambatan akan masuk otomatis walau aplikasi ditutup.",
            "url": "/notifications",
            "tag": format!("push_test_{user_id}"),
        })
        .to_string();
        Self::dispatch_push_to_subs(pool, &subs, &payload).await
    }

    async fn dispatch_push_to_all(pool: &SqlitePool, payload_json: &str) -> anyhow::Result<usize> {
        let subs = Self::list_all_subscriptions(pool).await?;
        if subs.is_empty() {
            return Ok(0);
        }
        Self::dispatch_push_to_subs(pool, &subs, payload_json).await
    }

    async fn dispatch_push_to_subs(
        pool: &SqlitePool,
        subs: &[StoredPushSub],
        payload_json: &str,
    ) -> anyhow::Result<usize> {
        let (pkcs8, pub_b64) = Self::ensure_vapid_keys(pool).await?;
        let subject =
            sqlx::query_scalar::<_, String>("SELECT email FROM company_settings WHERE id = 1")
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .filter(|e| e.contains('@'))
                .map(|e| format!("mailto:{}", e.trim()))
                .unwrap_or_else(|| "mailto:admin@ptsilemdelapanjaya.com".to_string());

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .build()?;

        let mut sent = 0usize;
        for sub in subs {
            let Ok(encrypted) =
                encrypt_web_push_payload(&sub.p256dh, &sub.auth, payload_json.as_bytes())
            else {
                continue;
            };
            let Ok(auth_hdr) = build_vapid_authorization(&pkcs8, &pub_b64, &sub.endpoint, &subject)
            else {
                continue;
            };
            match client
                .post(&sub.endpoint)
                .header("Authorization", auth_hdr)
                .header("Content-Encoding", "aes128gcm")
                .header("Content-Type", "application/octet-stream")
                .header("TTL", "86400")
                .header("Urgency", "high")
                .body(encrypted)
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if (200..300).contains(&status) {
                        sent += 1;
                    } else if status == 404 || status == 410 {
                        // Subscription expired or revoked -> auto-clean
                        let _ = Self::delete_subscription(pool, &sub.endpoint).await;
                    }
                }
                Err(e) => {
                    tracing::debug!(error = %e, "Gagal mengirim Web Push ke endpoint");
                }
            }
        }
        Ok(sent)
    }

    /// Maps ERP audit events into human-friendly, strictly deduplicated background Web Push notifications.
    pub async fn maybe_notify_from_audit(
        pool: &SqlitePool,
        entity_type: &str,
        entity_id: &str,
        action: &str,
        actor_name: &str,
        detail: &serde_json::Value,
    ) {
        let bucket_5m = Utc::now().timestamp() / 300;
        let s = |k: &str| detail.get(k).and_then(|v| v.as_str()).unwrap_or("").trim();
        let n = |k: &str| detail.get(k).and_then(|v| v.as_i64()).unwrap_or(0);

        let mapped: Option<(String, &str, String, String, String)> = match action {
            "CREATE_ORDER" => {
                let qno = s("quotation_no");
                let cust = s("customer");
                let total = format_idr(n("grand_total"));
                Some((
                    format!("order_created:{entity_id}"),
                    "info",
                    format!("Penawaran Baru: {qno}"),
                    format!("{cust} • {total} (oleh {actor_name})"),
                    format!("/orders/{entity_id}"),
                ))
            }
            "EDIT_ORDER_ITEMS" => Some((
                format!("order_items_edit:{entity_id}:{bucket_5m}"),
                "warn",
                "Revisi Item Penawaran".into(),
                format!("Daftar barang order diperbarui oleh {actor_name}"),
                format!("/orders/{entity_id}"),
            )),
            "OWNER_APPROVE_QUOTATION" => Some((
                format!("order_acc:{entity_id}:{bucket_5m}"),
                "info",
                "Penawaran Disetujui Owner".into(),
                format!("Penawaran telah di-ACC oleh {actor_name}"),
                format!("/orders/{entity_id}"),
            )),
            "OWNER_REJECT_QUOTATION" => Some((
                format!("order_rej:{entity_id}:{bucket_5m}"),
                "warn",
                "Penawaran Perlu Revisi".into(),
                format!("Penawaran ditolak/minta revisi oleh {actor_name}"),
                format!("/orders/{entity_id}"),
            )),
            "PO_RECEIVED" => {
                let po = s("po_number");
                let inv = s("invoice_no");
                Some((
                    format!("po_received:{entity_id}:{po}"),
                    "info",
                    format!("PO Diterima: {inv}"),
                    format!("No. PO {po} diterima (oleh {actor_name})"),
                    format!("/orders/{entity_id}"),
                ))
            }
            "UPDATE_DELIVERY" => {
                let st = s("status");
                let sender = s("sender_name");
                let extra = if sender.is_empty() {
                    String::new()
                } else {
                    format!(" • Supir/Pengirim: {sender}")
                };
                Some((
                    format!("delivery_upd:{entity_id}:{st}:{bucket_5m}"),
                    "info",
                    "Update Surat Jalan".into(),
                    format!("Status pengiriman: {st}{extra} (oleh {actor_name})"),
                    format!("/orders/{entity_id}"),
                ))
            }
            "PARTIAL_DELIVERY_CREATED" => {
                let did = s("delivery_id");
                let dno = s("do_no");
                let batch = n("batch_no");
                Some((
                    format!("partial_do_created:{did}"),
                    "info",
                    format!("Surat Jalan Parsial #{batch}: {dno}"),
                    format!("Pengiriman bertahap diterbitkan oleh {actor_name}"),
                    format!("/orders/{entity_id}"),
                ))
            }
            "PARTIAL_DELIVERY_CONFIRMED" => {
                let did = s("delivery_id");
                let recv = s("receiver_name");
                Some((
                    format!("partial_do_confirmed:{did}"),
                    "info",
                    "Surat Jalan Parsial Diterima".into(),
                    format!(
                        "Barang dikonfirmasi diterima{} (oleh {actor_name})",
                        if recv.is_empty() {
                            String::new()
                        } else {
                            format!(" oleh {recv}")
                        }
                    ),
                    format!("/orders/{entity_id}"),
                ))
            }
            "RECORD_PAYMENT" => {
                let amt = n("amount");
                let amt_str = format_idr(amt);
                let ps = s("payment_status");
                Some((
                    format!("order_pay:{entity_id}:{amt}:{bucket_5m}"),
                    "info",
                    format!("Pembayaran Masuk: {amt_str}"),
                    format!("Status bayar: {ps} (dicatat oleh {actor_name})"),
                    format!("/orders/{entity_id}"),
                ))
            }
            "CANCEL_ORDER" => Some((
                format!("order_cancel:{entity_id}:{bucket_5m}"),
                "warn",
                "Order Dibatalkan / Ditolak".into(),
                format!("Order diperbarui ke batal/ditolak oleh {actor_name}"),
                format!("/orders/{entity_id}"),
            )),
            "CREATE_PURCHASE" => {
                let pno = s("purchase_no");
                let sup = s("supplier_name");
                let tot = format_idr(n("grand_total"));
                Some((
                    format!("purchase_created:{entity_id}"),
                    "info",
                    format!("Pembelian Baru: {pno}"),
                    format!("{sup} • {tot} (oleh {actor_name})"),
                    format!("/purchases/{entity_id}"),
                ))
            }
            "RECEIVE_PURCHASE" => Some((
                format!("purchase_received:{entity_id}"),
                "info",
                "Barang Pembelian Diterima".into(),
                format!("Stok & HPP diperbarui oleh {actor_name}"),
                format!("/purchases/{entity_id}"),
            )),
            "RECORD_PURCHASE_PAYMENT" => {
                let amt = n("amount");
                Some((
                    format!("purchase_pay:{entity_id}:{amt}:{bucket_5m}"),
                    "info",
                    format!("Bayar Supplier: {}", format_idr(amt)),
                    format!("Pembayaran supplier dicatat oleh {actor_name}"),
                    format!("/purchases/{entity_id}"),
                ))
            }
            "SAVE_EXPENSE" => {
                let eno = s("expense_no");
                let desc = s("description");
                let amt = format_idr(n("amount"));
                Some((
                    format!("expense_saved:{entity_id}:{bucket_5m}"),
                    "info",
                    format!("Biaya Operasional: {eno}"),
                    format!("{desc} • {amt} (oleh {actor_name})"),
                    "/expenses".into(),
                ))
            }
            "SAVE_CUSTOMER" => {
                let name = s("name");
                let code = s("code");
                Some((
                    format!("customer_saved:{entity_id}:{bucket_5m}"),
                    "info",
                    format!("Data Customer: {code}"),
                    format!("{name} disimpan oleh {actor_name}"),
                    "/customers".into(),
                ))
            }
            "SAVE_PRODUCT" => {
                let name = s("name");
                Some((
                    format!("product_saved:{entity_id}:{bucket_5m}"),
                    "info",
                    "Data Barang Diperbarui".into(),
                    format!("{name} disimpan oleh {actor_name}"),
                    "/products".into(),
                ))
            }
            _ => {
                let _ = entity_type;
                None
            }
        };

        if let Some((dedup_key, severity, title, body, url)) = mapped {
            let _ = Self::emit_event(
                pool, &dedup_key, action, severity, &title, &body, &url, actor_name,
            )
            .await;
        }
    }

    /// Checks overdue invoices (using each customer's own payment_terms_days) and emits
    /// AT MOST ONE deduplicated push summary per day so overdue alerts never spam.
    pub async fn check_and_notify_overdue(pool: &SqlitePool) -> anyhow::Result<bool> {
        let today = Utc::now().date_naive();
        let today_str = today.format("%Y-%m-%d").to_string();
        let default_terms: i32 = sqlx::query_scalar::<_, i32>(
            "SELECT payment_terms_days FROM company_settings WHERE id = 1",
        )
        .fetch_optional(pool)
        .await?
        .unwrap_or(14);

        let rows = sqlx::query(
            "SELECT o.id, COALESCE(o.invoice_no, o.quotation_no) AS doc_no,
                    c.name AS customer_name,
                    COALESCE(o.invoice_date, o.order_date) AS ref_date,
                    o.remaining_amount AS amount,
                    c.payment_terms_days AS cust_terms
             FROM orders o
             JOIN customers c ON c.id = o.customer_id
             WHERE o.status IN ('PO_RECEIVED','DELIVERING','DELIVERED','PAID')
               AND o.payment_status != 'PAID'
               AND o.remaining_amount > 0",
        )
        .fetch_all(pool)
        .await?;

        let mut overdue_cnt = 0usize;
        let mut overdue_sum = 0i64;
        for r in rows {
            let ref_date: String = r.get("ref_date");
            let amount: i64 = r.get("amount");
            let terms_days = r
                .try_get::<Option<i32>, _>("cust_terms")
                .ok()
                .flatten()
                .unwrap_or(default_terms)
                .max(0);
            let is_late = NaiveDate::parse_from_str(&ref_date, "%Y-%m-%d")
                .map(|d| today > d + chrono::Duration::days(terms_days as i64))
                .unwrap_or(false);
            if is_late {
                overdue_cnt += 1;
                overdue_sum += amount;
            }
        }

        if overdue_cnt == 0 {
            return Ok(false);
        }

        // Strict daily anti-spam dedup key: fires AT MOST ONCE per calendar day
        let dedup_key = format!("overdue_daily_summary:{today_str}");
        Self::emit_event(
            pool,
            &dedup_key,
            "OVERDUE_SUMMARY",
            "danger",
            &format!("⚠ {overdue_cnt} Invoice Terlambat Bayar"),
            &format!(
                "Total tunggakan melewati jatuh tempo customer: {}. Ketuk untuk membuka daftar tagihan.",
                format_idr(overdue_sum)
            ),
            "/notifications?tab=overdue",
            "Sistem Jatuh Tempo",
        )
        .await
    }
}

/// Spawns a background server worker that periodically checks overdue invoices (every hour)
/// and dispatches a deduplicated daily Web Push alert even when no browser is open.
pub fn spawn_overdue_push_worker(pool: SqlitePool) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(15)).await;
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        loop {
            interval.tick().await;
            if let Err(e) = PushRepo::check_and_notify_overdue(&pool).await {
                tracing::debug!(error = %e, "Overdue push worker error");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey as SigUnparsedPublicKey};

    #[test]
    fn test_web_push_aes128gcm_encrypt_and_vapid_jwt() {
        let rng = SystemRandom::new();
        // Generate simulated browser UA ECDH P-256 keypair + 16-byte auth secret
        let ua_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
        let ua_pub = ua_priv.compute_public_key().unwrap();
        let mut auth_secret = [0u8; 16];
        rng.fill(&mut auth_secret).unwrap();

        let ua_pub_b64 = URL_SAFE_NO_PAD.encode(ua_pub.as_ref());
        let auth_b64 = URL_SAFE_NO_PAD.encode(auth_secret);
        let plaintext = br#"{"title":"Order Baru","body":"SDJ-2612-001","url":"/orders/1"}"#;

        let encrypted = encrypt_web_push_payload(&ua_pub_b64, &auth_b64, plaintext).unwrap();
        // Verify RFC 8188 header structure: 16 salt + 4 rs + 1 idlen(65) + 65 pubkey + ciphertext
        assert!(encrypted.len() > 86 + plaintext.len());
        let salt = &encrypted[0..16];
        let rs = u32::from_be_bytes(encrypted[16..20].try_into().unwrap());
        assert_eq!(rs, 4096);
        assert_eq!(encrypted[20], 65);
        let as_pub_bytes = &encrypted[21..86];
        let mut ciphertext = encrypted[86..].to_vec();

        // Decrypt using UA private key to prove 100% RFC 8291 interoperability!
        let peer_as = UnparsedPublicKey::new(&ECDH_P256, as_pub_bytes);
        let ecdh = agree_ephemeral(ua_priv, &peer_as, |s| s.to_vec()).unwrap();
        let prk_key = Salt::new(HKDF_SHA256, &auth_secret).extract(&ecdh);
        let mut key_info = Vec::new();
        key_info.extend_from_slice(b"WebPush: info\0");
        key_info.extend_from_slice(ua_pub.as_ref());
        key_info.extend_from_slice(as_pub_bytes);
        let ikm = hkdf_expand_bytes(&prk_key, &key_info, 32).unwrap();
        let prk_msg = Salt::new(HKDF_SHA256, salt).extract(&ikm);
        let cek = hkdf_expand_bytes(&prk_msg, b"Content-Encoding: aes128gcm\0", 16).unwrap();
        let nonce_vec = hkdf_expand_bytes(&prk_msg, b"Content-Encoding: nonce\0", 12).unwrap();
        let mut nonce_arr = [0u8; 12];
        nonce_arr.copy_from_slice(&nonce_vec);
        let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &cek).unwrap());
        let dec = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_arr),
                Aad::empty(),
                &mut ciphertext,
            )
            .unwrap();
        assert_eq!(dec.last().copied(), Some(0x02));
        assert_eq!(&dec[..dec.len() - 1], plaintext);

        // Verify VAPID ES256 JWT signature
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let pub_b64 = URL_SAFE_NO_PAD.encode(kp.public_key().as_ref());
        let hdr = build_vapid_authorization(
            pkcs8.as_ref(),
            &pub_b64,
            "https://fcm.googleapis.com/fcm/send/test-token",
            "mailto:admin@ptsilemdelapanjaya.com",
        )
        .unwrap();
        assert!(hdr.starts_with("vapid t="));
        let token = hdr
            .strip_prefix("vapid t=")
            .unwrap()
            .split(", k=")
            .next()
            .unwrap();
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        let signing_input = format!("{}.{}", parts[0], parts[1]);
        let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        let verifier =
            SigUnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, kp.public_key().as_ref());
        verifier
            .verify(signing_input.as_bytes(), &sig_bytes)
            .unwrap();
    }
}
