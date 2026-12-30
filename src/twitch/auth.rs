//! 監視スレッドで使う認証情報の管理
//!
//! - APIキー方式: Client Credentials で App Access Token を取得し、期限まで使い回す
//! - ログイン方式: 保存済みユーザートークンを使用。1 時間ごとに /validate で検証し、
//!   期限切れならリフレッシュ（デバイスコード方式のみ）、できなければ再ログインを要求

use std::time::{Duration, Instant};

use super::api::{Api, ApiError};
use crate::app::Shared;
use crate::config::{AuthMode, Config};
use crate::secrets;

const VALIDATE_INTERVAL: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone)]
pub enum CredError {
    /// APIキー未入力 / 未ログイン
    NotConfigured,
    /// ログインの有効期限切れ
    LoginExpired,
    /// APIキーが間違っている
    AuthFailed(String),
    Network(String),
}

pub struct Creds {
    pub client_id: String,
    pub token: String,
}

#[derive(Default)]
pub struct AuthState {
    app_token: Option<(String, Instant)>,
    app_key: String,
    last_validate: Option<Instant>,
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

impl AuthState {
    /// 401 を受け取った時に呼ぶ。次回は取り直し／再検証する
    pub fn invalidate(&mut self) {
        self.app_token = None;
        self.last_validate = None;
    }

    pub fn get(&mut self, api: &Api, cfg: &Config, shared: &Shared) -> Result<Creds, CredError> {
        match cfg.auth.mode {
            AuthMode::AppToken => self.app(api, cfg, shared),
            AuthMode::Login => self.user(api, cfg, shared),
        }
    }

    fn app(&mut self, api: &Api, cfg: &Config, shared: &Shared) -> Result<Creds, CredError> {
        let client_id = cfg.auth.client_id.trim().to_string();
        let secret = shared.secrets.lock().unwrap().client_secret.clone();
        if client_id.is_empty() || secret.is_empty() {
            return Err(CredError::NotConfigured);
        }
        let key = format!("{client_id}\n{secret}");
        if key != self.app_key {
            self.app_key = key;
            self.app_token = None;
        }
        if let Some((token, expires)) = &self.app_token {
            if Instant::now() < *expires {
                return Ok(Creds { client_id, token: token.clone() });
            }
        }
        match api.app_token(&client_id, &secret) {
            Ok(t) => {
                // 期限の 5 分前に更新する
                let ttl = t.expires_in.unwrap_or(3600).max(600) as u64 - 300;
                self.app_token = Some((t.access_token.clone(), Instant::now() + Duration::from_secs(ttl)));
                Ok(Creds { client_id, token: t.access_token })
            }
            Err(ApiError::Network(m)) => Err(CredError::Network(m)),
            Err(e) => Err(CredError::AuthFailed(e.to_string())),
        }
    }

    fn user(&mut self, api: &Api, cfg: &Config, shared: &Shared) -> Result<Creds, CredError> {
        let client_id = cfg.auth.login_client_id().to_string();
        let (token, refresh, expires_at) = {
            let s = shared.secrets.lock().unwrap();
            (s.access_token.clone(), s.refresh_token.clone(), s.expires_at)
        };
        if token.is_empty() {
            return Err(CredError::NotConfigured);
        }

        let expired = expires_at > 0 && now_unix() >= expires_at - 60;
        let needs_validate = self.last_validate.is_none_or(|t| t.elapsed() >= VALIDATE_INTERVAL);
        if !expired && !needs_validate {
            return Ok(Creds { client_id, token });
        }

        if !expired {
            match api.validate(&token) {
                Ok(info) => {
                    self.last_validate = Some(Instant::now());
                    if info.expires_in > 0 {
                        let mut s = shared.secrets.lock().unwrap();
                        s.expires_at = now_unix() + info.expires_in;
                        let _ = secrets::save(&s);
                    }
                    return Ok(Creds { client_id, token });
                }
                Err(ApiError::Unauthorized(_)) => {}
                // ネットワーク不調時は検証を後回しにして手持ちのトークンで続行
                Err(ApiError::Network(_)) => return Ok(Creds { client_id, token }),
                Err(e) => log::warn!("token validation failed: {e}"),
            }
        }

        // 期限切れ: リフレッシュを試みる
        if !refresh.is_empty() {
            match api.refresh(&client_id, &refresh) {
                Ok(t) => {
                    let mut s = shared.secrets.lock().unwrap();
                    s.access_token = t.access_token.clone();
                    if let Some(r) = t.refresh_token {
                        s.refresh_token = r;
                    }
                    s.expires_at = t.expires_in.map(|e| now_unix() + e).unwrap_or(0);
                    let _ = secrets::save(&s);
                    self.last_validate = Some(Instant::now());
                    log::info!("user token refreshed");
                    return Ok(Creds { client_id, token: t.access_token });
                }
                Err(ApiError::Network(m)) => return Err(CredError::Network(m)),
                Err(e) => log::warn!("token refresh failed: {e}"),
            }
        }

        log::warn!("user token expired; re-login required");
        let mut s = shared.secrets.lock().unwrap();
        s.clear_user_token();
        let _ = secrets::save(&s);
        Err(CredError::LoginExpired)
    }
}
