//! 設定データモデルと読み書き
//!
//! 旧形式の config.json5 を読み込んだ場合は自動で新形式へ移行する。
//! 秘密情報（Client Secret・トークン）はここには保存せず secrets.rs で暗号化保存する。

use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::paths;

pub const CONFIG_VERSION: u32 = 2;
pub const MIN_INTERVAL_SECONDS: u32 = 30;
pub const MAX_INTERVAL_SECONDS: u32 = 3600;
/// Twitch ログイン方式で使う、このアプリ用に登録された Client ID
pub const DEFAULT_LOGIN_CLIENT_ID: &str = "07x0ceo917f3qvl0djd7p6ibsp29so";
/// Twitch Developer Console に登録した OAuth リダイレクト URL
pub const DEFAULT_REDIRECT_URI: &str = "http://localhost";
pub const DEFAULT_BROWSER_URL: &str = "https://twitch.tv/{channel}";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub general: General,
    pub alarm: Alarm,
    pub monitor: Monitor,
    pub auth: Auth,
    pub channels: Vec<Channel>,
    pub advanced: Advanced,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    pub language: String,
    /// "system" / "light" / "dark" / 追加テーマの ID
    pub theme: String,
    /// 表示倍率（%）。0 は自動
    pub ui_scale: u32,
    pub auto_start: bool,
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub always_on_top: bool,
    pub window_width: u32,
    pub window_height: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AlarmMode {
    #[default]
    All,
    PriorityOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Alarm {
    pub enabled: bool,
    /// 空文字列なら内蔵のアラーム音
    pub sound_path: String,
    /// 0〜100
    pub volume: u32,
    /// 0 なら停止するまで鳴らし続ける
    pub duration_minutes: u32,
    pub loop_sound: bool,
    pub fade_in_seconds: u32,
    pub mode: AlarmMode,
    pub quiet_hours: QuietHours,
    pub toast: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct QuietHours {
    pub enabled: bool,
    pub start: String,
    pub end: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Monitor {
    pub enabled: bool,
    pub interval_seconds: u32,
    pub alert_on_startup: bool,
    pub reconnect_grace_minutes: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    #[default]
    Login,
    AppToken,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LoginMethod {
    #[default]
    Browser,
    DeviceCode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Auth {
    pub mode: AuthMode,
    pub login_method: LoginMethod,
    /// APIキー方式の Client ID（Secret は secrets.dat）
    pub client_id: String,
    /// ログイン方式の Client ID（通常は変更不要）
    pub login_client_id: String,
    pub redirect_uri: String,
    /// ログイン中のユーザー（表示用）
    pub user_login: String,
    pub user_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Channel {
    /// Twitch のログイン名（小文字）
    pub login: String,
    /// 表示名（API から取得してキャッシュ）
    pub display_name: String,
    pub enabled: bool,
    /// 小さいほど高優先度
    pub priority: u32,
    pub actions: Actions,
    pub browser_url: String,
    /// 空文字列なら共通のアラーム音
    pub sound_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Actions {
    pub alarm: bool,
    pub open_browser: bool,
    pub toast: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Advanced {
    /// error / warn / info / debug
    pub log_level: String,
    pub font_family: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            general: General::default(),
            alarm: Alarm::default(),
            monitor: Monitor::default(),
            auth: Auth::default(),
            channels: Vec::new(),
            advanced: Advanced::default(),
        }
    }
}

impl Default for General {
    fn default() -> Self {
        Self {
            language: "ja".into(),
            theme: "system".into(),
            ui_scale: 0,
            auto_start: false,
            start_minimized: false,
            close_to_tray: true,
            always_on_top: false,
            window_width: 560,
            window_height: 680,
        }
    }
}

impl Default for Alarm {
    fn default() -> Self {
        Self {
            enabled: true,
            sound_path: String::new(),
            volume: 80,
            duration_minutes: 5,
            loop_sound: true,
            fade_in_seconds: 0,
            mode: AlarmMode::All,
            quiet_hours: QuietHours::default(),
            toast: true,
        }
    }
}

impl Default for QuietHours {
    fn default() -> Self {
        Self { enabled: false, start: "00:00".into(), end: "07:00".into() }
    }
}

impl Default for Monitor {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_seconds: 60,
            alert_on_startup: false,
            reconnect_grace_minutes: 10,
        }
    }
}

impl Default for Auth {
    fn default() -> Self {
        Self {
            mode: AuthMode::Login,
            login_method: LoginMethod::Browser,
            client_id: String::new(),
            login_client_id: DEFAULT_LOGIN_CLIENT_ID.into(),
            redirect_uri: DEFAULT_REDIRECT_URI.into(),
            user_login: String::new(),
            user_id: String::new(),
        }
    }
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            login: String::new(),
            display_name: String::new(),
            enabled: true,
            priority: 1,
            actions: Actions::default(),
            browser_url: DEFAULT_BROWSER_URL.into(),
            sound_path: String::new(),
        }
    }
}

impl Default for Actions {
    fn default() -> Self {
        Self { alarm: true, open_browser: false, toast: true }
    }
}

impl Default for Advanced {
    fn default() -> Self {
        Self { log_level: "info".into(), font_family: "Yu Gothic UI".into() }
    }
}

impl Channel {
    pub fn new(login: &str) -> Self {
        Self { login: login.to_lowercase(), ..Default::default() }
    }

    pub fn label(&self) -> &str {
        if self.display_name.is_empty() { &self.login } else { &self.display_name }
    }

    pub fn open_url(&self) -> String {
        let template = if self.browser_url.trim().is_empty() { DEFAULT_BROWSER_URL } else { &self.browser_url };
        template.replace("{channel}", &self.login)
    }
}

impl Auth {
    pub fn login_client_id(&self) -> &str {
        if self.login_client_id.trim().is_empty() { DEFAULT_LOGIN_CLIENT_ID } else { self.login_client_id.trim() }
    }

    pub fn redirect_uri(&self) -> &str {
        if self.redirect_uri.trim().is_empty() { DEFAULT_REDIRECT_URI } else { self.redirect_uri.trim() }
    }
}

impl QuietHours {
    /// 現在時刻がおやすみ時間帯か（日付をまたぐ指定にも対応）
    pub fn is_active_at(&self, minutes_of_day: u32) -> bool {
        if !self.enabled {
            return false;
        }
        let (Some(start), Some(end)) = (parse_hhmm(&self.start), parse_hhmm(&self.end)) else {
            return false;
        };
        if start == end {
            return false;
        }
        if start < end {
            (start..end).contains(&minutes_of_day)
        } else {
            minutes_of_day >= start || minutes_of_day < end
        }
    }

    pub fn is_active_now(&self) -> bool {
        use chrono::Timelike;
        let now = chrono::Local::now();
        self.is_active_at(now.hour() * 60 + now.minute())
    }
}

/// "HH:MM" を 0 時からの分に変換
pub fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let h: u32 = h.trim().parse().ok()?;
    let m: u32 = m.trim().parse().ok()?;
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Twitch のログイン名として妥当か（英数字と _、25 文字以内）
pub fn is_valid_login(s: &str) -> bool {
    !s.is_empty() && s.len() <= 25 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// 入力された文字列（名前・@名前・URL）からログイン名を取り出す
pub fn normalize_login(input: &str) -> String {
    let mut s = input.trim();
    if let Some(idx) = s.find("twitch.tv/") {
        s = &s[idx + "twitch.tv/".len()..];
    }
    let s = s.trim_start_matches('@');
    let s = s.split(['/', '?', '#']).next().unwrap_or("");
    s.trim().to_lowercase()
}

impl Config {
    /// 範囲外の値を補正する
    pub fn sanitize(&mut self) {
        self.version = CONFIG_VERSION;
        let m = &mut self.monitor;
        m.interval_seconds = m.interval_seconds.clamp(MIN_INTERVAL_SECONDS, MAX_INTERVAL_SECONDS);
        m.reconnect_grace_minutes = m.reconnect_grace_minutes.min(120);
        let a = &mut self.alarm;
        a.volume = a.volume.min(100);
        a.duration_minutes = a.duration_minutes.min(180);
        a.fade_in_seconds = a.fade_in_seconds.min(30);
        if !matches!(self.general.ui_scale, 0 | 100 | 125 | 150 | 175 | 200) {
            self.general.ui_scale = 0;
        }
        self.general.window_width = self.general.window_width.clamp(420, 4000);
        self.general.window_height = self.general.window_height.clamp(480, 4000);

        // 重複・不正な配信者を除去し、優先度順に並べる
        let mut seen = std::collections::HashSet::new();
        self.channels.retain_mut(|c| {
            c.login = c.login.trim().to_lowercase();
            c.priority = c.priority.clamp(1, 99);
            is_valid_login(&c.login) && seen.insert(c.login.clone())
        });
        self.channels.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.login.cmp(&b.login)));
    }
}


pub struct Loaded {
    pub config: Config,
    /// 旧形式の設定に平文で入っていた Client Secret（secrets へ移行する）
    pub legacy_secret: Option<String>,
}

pub fn load() -> Loaded {
    let path = &paths::get().config_file;
    let Ok(text) = std::fs::read_to_string(path) else {
        let mut config = Config::default();
        config.general.language = crate::platform::system_language().into();
        return Loaded { config, legacy_secret: None };
    };
    match parse(&text) {
        Ok(loaded) => loaded,
        Err(e) => {
            // 破損時はバックアップを残してデフォルトで起動する
            let backup = path.with_extension("json5.broken");
            let _ = std::fs::copy(path, &backup);
            log::error!("config.json5 の読み込みに失敗したためデフォルト設定で起動します: {e}");
            Loaded { config: Config::default(), legacy_secret: None }
        }
    }
}

fn parse(text: &str) -> Result<Loaded, String> {
    let value: serde_json::Value = json5::from_str(text).map_err(|e| e.to_string())?;
    let is_legacy = value.get("version").is_none() && value.get("check_interval_seconds").is_some();
    if is_legacy {
        let legacy: LegacyConfig = serde_json::from_value(value).map_err(|e| e.to_string())?;
        log::info!("旧形式の設定ファイルを新形式に移行します");
        let (mut config, secret) = legacy.migrate();
        config.sanitize();
        return Ok(Loaded { config, legacy_secret: secret });
    }
    let mut config: Config = serde_json::from_value(value).map_err(|e| e.to_string())?;
    config.sanitize();
    Ok(Loaded { config, legacy_secret: None })
}

pub fn save(config: &Config) -> std::io::Result<()> {
    write_atomic(&paths::get().config_file, &to_json5(config))
}

fn to_json5(config: &Config) -> String {
    let body = serde_json::to_string_pretty(config).unwrap_or_else(|_| "{}".into());
    format!(
        "// CC-OshiAlerm 設定ファイル (JSON5)\n\
         // 通常はアプリの設定画面から変更してください。\n\
         // Client Secret やログイントークンはこのファイルではなく secrets.dat に暗号化して保存されます。\n{body}\n"
    )
}

pub fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    write_atomic_bytes(path, contents.as_bytes())
}

pub fn write_atomic_bytes(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}

// 旧形式（v0.1）からの移行

#[derive(Deserialize)]
struct LegacyConfig {
    language: Option<String>,
    theme: Option<String>,
    auto_start: Option<bool>,
    minimize_to_tray: Option<bool>,
    client_id: Option<String>,
    client_secret: Option<String>,
    check_interval_seconds: Option<u32>,
    alarm_sound_path: Option<String>,
    alarm_duration_minutes: Option<u32>,
    alarm_all_streamers: Option<bool>,
    #[serde(default)]
    channels: Vec<LegacyChannel>,
}

#[derive(Deserialize)]
struct LegacyChannel {
    name: String,
    priority: Option<u32>,
    #[serde(default)]
    actions: Vec<serde_json::Value>,
}

impl LegacyConfig {
    fn migrate(self) -> (Config, Option<String>) {
        let mut c = Config::default();
        if let Some(v) = self.language { c.general.language = v; }
        if let Some(v) = self.theme { c.general.theme = v; }
        if let Some(v) = self.auto_start { c.general.auto_start = v; }
        if let Some(v) = self.minimize_to_tray { c.general.close_to_tray = v; }
        if let Some(v) = self.check_interval_seconds { c.monitor.interval_seconds = v; }
        if let Some(v) = self.alarm_duration_minutes { c.alarm.duration_minutes = v; }
        if let Some(v) = self.alarm_all_streamers {
            c.alarm.mode = if v { AlarmMode::All } else { AlarmMode::PriorityOnly };
        }
        if let Some(p) = self.alarm_sound_path {
            // 旧版の既定音は内蔵音に置き換える
            if Path::new(&p).is_absolute() && Path::new(&p).exists() {
                c.alarm.sound_path = p;
            }
        }
        let id = self.client_id.unwrap_or_default();
        let secret = self.client_secret.filter(|s| !s.is_empty());
        if !id.is_empty() && secret.is_some() {
            c.auth.mode = AuthMode::AppToken;
        }
        c.auth.client_id = id;

        c.channels = self
            .channels
            .into_iter()
            .map(|lc| {
                let mut ch = Channel::new(&lc.name);
                ch.priority = lc.priority.unwrap_or(1);
                if !lc.actions.is_empty() {
                    ch.actions.alarm = false;
                    for a in &lc.actions {
                        match a.get("type").and_then(|t| t.as_str()) {
                            Some("alarm") => ch.actions.alarm = true,
                            Some("open_browser") => {
                                ch.actions.open_browser = true;
                                if let Some(url) = a.get("url").and_then(|u| u.as_str()) {
                                    if !url.is_empty() {
                                        ch.browser_url = url.to_string();
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                ch
            })
            .collect();
        (c, secret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_wraps_midnight() {
        let q = QuietHours { enabled: true, start: "23:00".into(), end: "07:00".into() };
        assert!(q.is_active_at(23 * 60 + 30));
        assert!(q.is_active_at(3 * 60));
        assert!(!q.is_active_at(7 * 60));
        assert!(!q.is_active_at(12 * 60));
        let q = QuietHours { enabled: true, start: "01:00".into(), end: "05:00".into() };
        assert!(q.is_active_at(60));
        assert!(!q.is_active_at(5 * 60));
    }

    #[test]
    fn normalize_login_accepts_urls() {
        assert_eq!(normalize_login("https://www.twitch.tv/Rio_Shinohana?x=1"), "rio_shinohana");
        assert_eq!(normalize_login(" @Poyxo_ "), "poyxo_");
        assert_eq!(normalize_login("twitch.tv/abc/videos"), "abc");
        assert!(is_valid_login("abc_123"));
        assert!(!is_valid_login("abc-123"));
        assert!(!is_valid_login(""));
    }

    #[test]
    fn migrates_legacy_config() {
        let legacy = r#"{
            "language": "en", "theme": "dark", "auto_start": true, "minimize_to_tray": false,
            "client_id": "id", "client_secret": "secret", "check_interval_seconds": 10,
            "alarm_sound_path": "default/default.mp3", "alarm_duration_minutes": 3,
            "alarm_all_streamers": false,
            "channels": [
                { "name": "Foo", "priority": 2, "actions": [ { "type": "open_browser", "url": "" } ] },
                { "name": "bar" }
            ]
        }"#;
        let loaded = parse(legacy).unwrap();
        let c = loaded.config;
        assert_eq!(loaded.legacy_secret.as_deref(), Some("secret"));
        assert_eq!(c.general.language, "en");
        assert!(!c.general.close_to_tray);
        assert_eq!(c.monitor.interval_seconds, MIN_INTERVAL_SECONDS);
        assert_eq!(c.alarm.mode, AlarmMode::PriorityOnly);
        assert_eq!(c.auth.mode, AuthMode::AppToken);
        assert_eq!(c.channels[0].login, "bar");
        assert_eq!(c.channels[1].login, "foo");
        assert!(!c.channels[1].actions.alarm);
        assert!(c.channels[1].actions.open_browser);
        assert_eq!(c.channels[1].open_url(), "https://twitch.tv/foo");
    }

    #[test]
    fn roundtrip_new_format() {
        let mut c = Config::default();
        c.channels.push(Channel::new("abc"));
        let text = to_json5(&c);
        let loaded = parse(&text).unwrap();
        assert_eq!(loaded.config.channels.len(), 1);
        assert!(loaded.legacy_secret.is_none());
    }
}
