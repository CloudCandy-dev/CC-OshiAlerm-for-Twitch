//! Twitch Helix / OAuth API クライアント（同期 HTTP、tokio 不要）

use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::time::Duration;
use ureq::http::Response;
use ureq::Body;

pub const AUTH_BASE: &str = "https://id.twitch.tv/oauth2";
pub const HELIX_BASE: &str = "https://api.twitch.tv/helix";
/// フォロー中チャンネルの取り込みに必要なスコープ
pub const SCOPES: &str = "user:read:follows";
const PAGE_SIZE: usize = 100;

#[derive(Debug)]
pub enum ApiError {
    /// トークンが無効・期限切れ（401）
    Unauthorized(String),
    Http(u16, String),
    Network(String),
    Parse(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Unauthorized(m) => write!(f, "unauthorized: {m}"),
            ApiError::Http(s, m) => write!(f, "HTTP {s}: {m}"),
            ApiError::Network(m) => write!(f, "network: {m}"),
            ApiError::Parse(m) => write!(f, "parse: {m}"),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub expires_in: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ValidateResponse {
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub login: Option<String>,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub expires_in: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Stream {
    pub user_login: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub game_name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub viewer_count: u64,
    #[serde(default)]
    pub started_at: String,
    #[serde(rename = "type", default)]
    pub kind: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub login: String,
    #[serde(default)]
    pub display_name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Followed {
    pub broadcaster_login: String,
    #[serde(default)]
    pub broadcaster_name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    #[serde(default = "default_interval")]
    pub interval: u64,
}

fn default_interval() -> u64 {
    5
}

pub enum DevicePoll {
    Pending,
    SlowDown,
    Done(TokenResponse),
}

#[derive(Deserialize)]
struct DataResponse<T> {
    data: Vec<T>,
    #[serde(default)]
    pagination: Option<Pagination>,
}

#[derive(Deserialize)]
struct Pagination {
    #[serde(default)]
    cursor: Option<String>,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    message: String,
}

pub struct Api {
    agent: ureq::Agent,
}

impl Default for Api {
    fn default() -> Self {
        Self::new()
    }
}

impl Api {
    pub fn new() -> Self {
        use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(20)))
            .user_agent(concat!("CC-OshiAlerm/", env!("CARGO_PKG_VERSION")))
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build();
        Self { agent: config.into() }
    }

    fn read<T: DeserializeOwned>(result: Result<Response<Body>, ureq::Error>) -> Result<T, ApiError> {
        let mut resp = result.map_err(|e| ApiError::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let text = resp.body_mut().read_to_string().unwrap_or_default();
            let message = serde_json::from_str::<ErrorBody>(&text).map(|b| b.message).unwrap_or(text);
            return Err(if status == 401 { ApiError::Unauthorized(message) } else { ApiError::Http(status, message) });
        }
        resp.body_mut().read_json::<T>().map_err(|e| ApiError::Parse(e.to_string()))
    }

    fn helix_get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        client_id: &str,
        token: &str,
    ) -> Result<DataResponse<T>, ApiError> {
        let mut req = self
            .agent
            .get(format!("{HELIX_BASE}{path}"))
            .header("Client-Id", client_id)
            .header("Authorization", format!("Bearer {token}"));
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        Self::read(req.call())
    }


    /// Client Credentials Flow（APIキー方式）
    pub fn app_token(&self, client_id: &str, client_secret: &str) -> Result<TokenResponse, ApiError> {
        Self::read(self.agent.post(format!("{AUTH_BASE}/token")).send_form([
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("grant_type", "client_credentials"),
        ]))
    }

    /// トークンの検証。Twitch はユーザートークンを 1 時間ごとに検証することを求めている
    pub fn validate(&self, token: &str) -> Result<ValidateResponse, ApiError> {
        Self::read(
            self.agent
                .get(format!("{AUTH_BASE}/validate"))
                .header("Authorization", format!("OAuth {token}"))
                .call(),
        )
    }

    /// パブリッククライアントのリフレッシュ（Client Secret 不要）
    pub fn refresh(&self, client_id: &str, refresh_token: &str) -> Result<TokenResponse, ApiError> {
        Self::read(self.agent.post(format!("{AUTH_BASE}/token")).send_form([
            ("client_id", client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ]))
    }

    pub fn revoke(&self, client_id: &str, token: &str) {
        let _ = self
            .agent
            .post(format!("{AUTH_BASE}/revoke"))
            .send_form([("client_id", client_id), ("token", token)]);
    }

    pub fn device_start(&self, client_id: &str) -> Result<DeviceStart, ApiError> {
        Self::read(
            self.agent
                .post(format!("{AUTH_BASE}/device"))
                .send_form([("client_id", client_id), ("scopes", SCOPES)]),
        )
    }

    pub fn device_poll(&self, client_id: &str, device_code: &str) -> Result<DevicePoll, ApiError> {
        let result = self.agent.post(format!("{AUTH_BASE}/token")).send_form([
            ("client_id", client_id),
            ("scopes", SCOPES),
            ("device_code", device_code),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ]);
        match Self::read::<TokenResponse>(result) {
            Ok(t) => Ok(DevicePoll::Done(t)),
            Err(ApiError::Http(400, m)) if m.contains("authorization_pending") => Ok(DevicePoll::Pending),
            Err(ApiError::Http(400, m)) if m.contains("slow_down") => Ok(DevicePoll::SlowDown),
            Err(e) => Err(e),
        }
    }


    /// 配信中のストリームを取得（100 件ずつ分割して問い合わせ）
    pub fn get_streams(&self, client_id: &str, token: &str, logins: &[String]) -> Result<Vec<Stream>, ApiError> {
        let mut out = Vec::new();
        for chunk in logins.chunks(PAGE_SIZE) {
            let mut query: Vec<(&str, &str)> = chunk.iter().map(|l| ("user_login", l.as_str())).collect();
            query.push(("first", "100"));
            let resp: DataResponse<Stream> = self.helix_get("/streams", &query, client_id, token)?;
            out.extend(resp.data.into_iter().filter(|s| s.kind == "live"));
        }
        Ok(out)
    }

    pub fn get_users(&self, client_id: &str, token: &str, logins: &[String]) -> Result<Vec<User>, ApiError> {
        let mut out = Vec::new();
        for chunk in logins.chunks(PAGE_SIZE) {
            let query: Vec<(&str, &str)> = chunk.iter().map(|l| ("login", l.as_str())).collect();
            let resp: DataResponse<User> = self.helix_get("/users", &query, client_id, token)?;
            out.extend(resp.data);
        }
        Ok(out)
    }

    /// フォロー中のチャンネル（user:read:follows が必要）
    pub fn get_followed(&self, client_id: &str, token: &str, user_id: &str) -> Result<Vec<Followed>, ApiError> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..50 {
            let mut query = vec![("user_id", user_id), ("first", "100")];
            if let Some(c) = cursor.as_deref() {
                query.push(("after", c));
            }
            let resp: DataResponse<Followed> = self.helix_get("/channels/followed", &query, client_id, token)?;
            let done = resp.data.is_empty();
            out.extend(resp.data);
            cursor = resp.pagination.and_then(|p| p.cursor).filter(|c| !c.is_empty());
            if done || cursor.is_none() {
                break;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 実際の Twitch に接続する（`cargo test -- --ignored`）
    #[test]
    #[ignore]
    fn live_twitch_endpoints() {
        let api = Api::new();
        assert!(matches!(api.validate("invalid-token"), Err(ApiError::Unauthorized(_))));
        let start = api.device_start(crate::config::DEFAULT_LOGIN_CLIENT_ID).expect("device flow");
        assert!(!start.user_code.is_empty());
        assert!(matches!(
            api.device_poll(crate::config::DEFAULT_LOGIN_CLIENT_ID, &start.device_code),
            Ok(DevicePoll::Pending)
        ));
        assert!(matches!(api.get_streams("x", "y", &["a".into()]), Err(ApiError::Unauthorized(_))));
    }
}
