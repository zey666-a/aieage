//! Admin passphrase authentication, HMAC-signed HttpOnly session cookies,
//! and CSRF protection (design doc 06 §0 & §2.1).

use argon2::{Argon2, PasswordHash, PasswordVerifier};
use axum::http::{header, HeaderMap, StatusCode};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hmac::{Hmac, KeyInit, Mac};
use radar_core::clock;
use radar_core::config::AdminConfig;
use radar_db::repo::admin;
use radar_db::Db;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::ApiError;

type HmacSha256 = Hmac<Sha256>;

pub const COOKIE_NAME: &str = "radar_session";

pub fn verify_password(hash_str: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash_str) else { return false };
    Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok()
}

pub fn token_hash(token: &str) -> String {
    let mut h = Sha256::new();
    h.update(token.as_bytes());
    hex::encode(h.finalize())
}

pub fn sign_cookie(admin_cfg: &AdminConfig, session_id: &str, token: &str) -> String {
    let payload = format!("{session_id}.{token}");
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(admin_cfg.session_signing_key.expose().as_bytes())
        .expect("hmac accepts any key length");
    mac.update(payload.as_bytes());
    let sig = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    format!("{payload}.{sig}")
}

pub fn verify_cookie(admin_cfg: &AdminConfig, cookie_val: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = cookie_val.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let payload = format!("{}.{}", parts[0], parts[1]);
    let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).ok()?;
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(admin_cfg.session_signing_key.expose().as_bytes()).ok()?;
    mac.update(payload.as_bytes());
    let expected = mac.finalize().into_bytes();
    if expected.as_slice().ct_eq(&sig_bytes).into() {
        Some((parts[0].to_string(), parts[1].to_string()))
    } else {
        None
    }
}

pub fn csrf_for_session(admin_cfg: &AdminConfig, session_id: &str) -> String {
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(admin_cfg.session_signing_key.expose().as_bytes())
        .expect("hmac accepts any key length");
    mac.update(b"csrf:");
    mac.update(session_id.as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

pub fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

pub struct AuthenticatedAdmin {
    pub session_id: String,
    pub expires_at: String,
    pub csrf_token: String,
}

pub async fn require_admin(
    db: &Db,
    admin_cfg: Option<&AdminConfig>,
    headers: &HeaderMap,
    check_csrf: bool,
) -> Result<AuthenticatedAdmin, ApiError> {
    let cfg = admin_cfg.ok_or_else(|| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "admin_auth_not_configured", "管理员认证未配置"))?;
    let raw_cookie = extract_cookie(headers, COOKIE_NAME).ok_or_else(|| ApiError::unauthorized("未登录或会话已过期"))?;
    let (sid, token) = verify_cookie(cfg, &raw_cookie).ok_or_else(|| ApiError::unauthorized("无效的会话凭证"))?;

    let row = admin::session_by_hash(db, &token_hash(&token))
        .await?
        .ok_or_else(|| ApiError::unauthorized("会话不存在或已注销"))?;
    if row.id != sid {
        return Err(ApiError::unauthorized("会话不匹配"));
    }
    let now_sql = clock::fmt_sql(&clock::now());
    if row.expires_at <= now_sql {
        let _ = admin::session_revoke(db, &row.id).await;
        return Err(ApiError::unauthorized("会话已过期"));
    }

    let expected_csrf = csrf_for_session(cfg, &row.id);
    if check_csrf {
        let got = headers
            .get("x-csrf-token")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| ApiError::forbidden("csrf_failed", "缺少 X-CSRF-Token"))?;
        if got.as_bytes().ct_eq(expected_csrf.as_bytes()).unwrap_u8() != 1 {
            return Err(ApiError::forbidden("csrf_failed", "CSRF 校验失败"));
        }
    }

    let _ = admin::session_touch(db, &row.id, &now_sql).await;
    Ok(AuthenticatedAdmin {
        session_id: row.id,
        expires_at: row.expires_at,
        csrf_token: expected_csrf,
    })
}

pub fn set_cookie_header(val: &str, max_age_secs: u64, secure: bool) -> String {
    let mut s = format!("{COOKIE_NAME}={val}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}");
    if secure {
        s.push_str("; Secure");
    }
    s
}

pub fn clear_cookie_header(secure: bool) -> String {
    let mut s = format!("{COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    if secure {
        s.push_str("; Secure");
    }
    s
}

pub fn client_ip(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1")
        .to_string()
}
