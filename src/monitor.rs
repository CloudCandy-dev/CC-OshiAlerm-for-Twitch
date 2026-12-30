//! 配信監視スレッド
//!
//! 一定間隔で Helix API に問い合わせ、オフライン→配信中 への変化を検知してアクションを実行する。
//! - 起動時に既に配信中の配信者を通知するかは設定で選ぶ
//! - 同じ配信の再接続（started_at が同じ）や猶予時間内の再開は通知しない
//! - 存在しないログイン名は /users で検出して「見つかりません」と表示する

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::Shared;
use crate::audio::{AudioHandle, PlayRequest};
use crate::config::{AlarmMode, AuthMode, Channel, Config};
use crate::twitch::api::{ApiError, Stream};
use crate::twitch::auth::{AuthState, CredError, Creds};
use crate::twitch::Api;
use crate::{i18n, notify, platform};

pub enum Cmd {
    /// 今すぐチェック
    CheckNow,
    /// 設定が変わった（認証情報の再評価を含む）
    Reconfigure,
    Shutdown,
}

#[derive(Debug, Clone, Default)]
pub struct ChannelStatus {
    pub live: bool,
    pub display_name: String,
    pub title: String,
    pub game: String,
    pub viewers: u64,
    pub started_at: String,
    pub not_found: bool,
}

#[derive(Debug, Clone)]
pub enum Health {
    Ok,
    Checking,
    Paused,
    NoChannels,
    NotConfigured(AuthMode),
    LoginExpired,
    AuthFailed,
    Network,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub statuses: HashMap<String, ChannelStatus>,
    pub health: Health,
    pub checked_at: Option<chrono::DateTime<chrono::Local>>,
}

#[derive(Debug, Clone, Default)]
struct ChanState {
    live: bool,
    started_at: String,
    offline_since: Option<Instant>,
}

pub fn spawn(shared: Arc<Shared>, audio: AudioHandle, on_update: impl Fn(Snapshot) + Send + 'static) -> Sender<Cmd> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("monitor".into())
        .spawn(move || {
            let mut m = Monitor {
                api: Api::new(),
                auth: AuthState::default(),
                shared,
                audio,
                states: HashMap::new(),
                statuses: HashMap::new(),
                users: HashMap::new(),
                first_check: true,
                last_checked: None,
            };
            m.run(rx, on_update);
        })
        .expect("spawn monitor thread");
    tx
}

struct Monitor {
    api: Api,
    auth: AuthState,
    shared: Arc<Shared>,
    audio: AudioHandle,
    states: HashMap<String, ChanState>,
    statuses: HashMap<String, ChannelStatus>,
    /// login → 表示名（None は存在しないユーザー）
    users: HashMap<String, Option<String>>,
    first_check: bool,
    last_checked: Option<chrono::DateTime<chrono::Local>>,
}

impl Monitor {
    fn run(&mut self, rx: Receiver<Cmd>, on_update: impl Fn(Snapshot)) {
        loop {
            let cfg = self.shared.config();
            let health = if !cfg.monitor.enabled {
                Health::Paused
            } else {
                if self.last_checked.is_none() {
                    on_update(self.snapshot(Health::Checking));
                }
                self.check(&cfg)
            };
            let ok = matches!(health, Health::Ok);
            on_update(self.snapshot(health));

            // エラー時は少し早めに再試行する
            let mut wait = Duration::from_secs(cfg.monitor.interval_seconds as u64);
            if !ok && cfg.monitor.enabled {
                wait = wait.min(Duration::from_secs(60));
            }
            match rx.recv_timeout(wait) {
                Ok(Cmd::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(Cmd::Reconfigure) => self.auth.invalidate(),
                Ok(Cmd::CheckNow) | Err(RecvTimeoutError::Timeout) => {}
            }
            // 連打されたコマンドはまとめて処理
            while let Ok(cmd) = rx.try_recv() {
                match cmd {
                    Cmd::Shutdown => return,
                    Cmd::Reconfigure => self.auth.invalidate(),
                    Cmd::CheckNow => {}
                }
            }
        }
    }

    fn snapshot(&self, health: Health) -> Snapshot {
        Snapshot { statuses: self.statuses.clone(), health, checked_at: self.last_checked }
    }

    /// 401 の場合はトークンを取り直して 1 回だけ再試行する
    fn call<T>(&mut self, cfg: &Config, f: impl Fn(&Api, &Creds) -> Result<T, ApiError>) -> Result<T, Health> {
        for attempt in 0..2 {
            let creds = self.auth.get(&self.api, cfg, &self.shared).map_err(|e| match e {
                CredError::NotConfigured => Health::NotConfigured(cfg.auth.mode),
                CredError::LoginExpired => Health::LoginExpired,
                CredError::AuthFailed(m) => {
                    log::error!("authentication failed: {m}");
                    Health::AuthFailed
                }
                CredError::Network(m) => {
                    log::warn!("network error during auth: {m}");
                    Health::Network
                }
            })?;
            match f(&self.api, &creds) {
                Ok(v) => return Ok(v),
                Err(ApiError::Unauthorized(m)) if attempt == 0 => {
                    log::info!("got 401 ({m}); refreshing credentials");
                    self.auth.invalidate();
                }
                Err(ApiError::Unauthorized(_)) => {
                    return Err(if cfg.auth.mode == AuthMode::Login { Health::LoginExpired } else { Health::AuthFailed })
                }
                Err(ApiError::Network(m)) => {
                    log::warn!("network error: {m}");
                    return Err(Health::Network);
                }
                Err(e) => {
                    log::error!("Twitch API error: {e}");
                    return Err(Health::Error(e.to_string()));
                }
            }
        }
        Err(Health::AuthFailed)
    }

    fn check(&mut self, cfg: &Config) -> Health {
        let enabled: Vec<&Channel> = cfg.channels.iter().filter(|c| c.enabled).collect();
        let enabled_logins: HashSet<&str> = enabled.iter().map(|c| c.login.as_str()).collect();
        // 削除・無効化された配信者の状態を破棄（再度有効化した時に誤検知しないため）
        self.states.retain(|k, _| enabled_logins.contains(k.as_str()));
        self.statuses.retain(|k, _| enabled_logins.contains(k.as_str()));
        if enabled.is_empty() {
            self.first_check = false;
            return Health::NoChannels;
        }

        // 表示名の解決（未取得の配信者のみ）
        let unknown: Vec<String> =
            enabled.iter().filter(|c| !self.users.contains_key(&c.login)).map(|c| c.login.clone()).collect();
        if !unknown.is_empty() {
            match self.call(cfg, |api, c| api.get_users(&c.client_id, &c.token, &unknown)) {
                Ok(users) => {
                    for u in users {
                        self.users.insert(u.login.to_lowercase(), Some(u.display_name));
                    }
                    for login in unknown {
                        self.users.entry(login).or_insert(None);
                    }
                }
                Err(h) => return h,
            }
        }

        let logins: Vec<String> = enabled
            .iter()
            .filter(|c| !matches!(self.users.get(&c.login), Some(None)))
            .map(|c| c.login.clone())
            .collect();
        let streams = match self.call(cfg, |api, c| api.get_streams(&c.client_id, &c.token, &logins)) {
            Ok(s) => s,
            Err(h) => return h,
        };
        let live: HashMap<String, Stream> = streams.into_iter().map(|s| (s.user_login.to_lowercase(), s)).collect();

        let grace = Duration::from_secs(cfg.monitor.reconnect_grace_minutes as u64 * 60);
        let started = detect_started(
            &mut self.states,
            &enabled.iter().map(|c| c.login.clone()).collect::<Vec<_>>(),
            &live,
            Instant::now(),
            grace,
            self.first_check && cfg.monitor.alert_on_startup,
        );
        self.first_check = false;

        // 表示用ステータスを更新
        for ch in &enabled {
            let user = self.users.get(&ch.login);
            let mut st = ChannelStatus {
                not_found: matches!(user, Some(None)),
                display_name: user.cloned().flatten().unwrap_or_default(),
                ..Default::default()
            };
            if let Some(s) = live.get(&ch.login) {
                st.live = true;
                st.title = s.title.clone();
                st.game = s.game_name.clone();
                st.viewers = s.viewer_count;
                st.started_at = s.started_at.clone();
                if !s.user_name.is_empty() {
                    st.display_name = s.user_name.clone();
                }
            }
            self.statuses.insert(ch.login.clone(), st);
        }
        self.last_checked = Some(chrono::Local::now());

        if !started.is_empty() {
            let chans: Vec<&Channel> = enabled.iter().copied().filter(|c| started.contains(&c.login)).collect();
            self.fire(cfg, &chans);
        }
        Health::Ok
    }

    fn fire(&self, cfg: &Config, started: &[&Channel]) {
        let top = match cfg.alarm.mode {
            AlarmMode::PriorityOnly => started.iter().map(|c| c.priority).min(),
            AlarmMode::All => None,
        };
        let quiet = cfg.alarm.quiet_hours.is_active_now();

        for ch in started {
            let status = self.statuses.get(&ch.login).cloned().unwrap_or_default();
            let name = if status.display_name.is_empty() { ch.label().to_string() } else { status.display_name.clone() };
            log::info!("stream started: {} ({})", ch.login, status.title);

            if cfg.alarm.toast && ch.actions.toast {
                let mut body = status.title.clone();
                if !status.game.is_empty() {
                    body = format!("{body}\n{}", status.game);
                }
                notify::show(i18n::trf("toast_title", &[("name", &name)]), body);
            }

            // 「最優先のみ」では最も優先度が高い配信者だけがアラームとブラウザ起動を行う
            if top.is_some_and(|p| ch.priority != p) {
                continue;
            }
            if ch.actions.alarm && cfg.alarm.enabled {
                if quiet {
                    log::info!("alarm suppressed by quiet hours: {}", ch.login);
                } else {
                    self.audio.play(build_play_request(cfg, ch, &name, false));
                }
            }
            if ch.actions.open_browser {
                platform::open(&ch.open_url());
            }
        }
    }
}

pub fn build_play_request(cfg: &Config, ch: &Channel, name: &str, test: bool) -> PlayRequest {
    let path = if !ch.sound_path.is_empty() { &ch.sound_path } else { &cfg.alarm.sound_path };
    PlayRequest {
        path: (!path.is_empty()).then(|| path.into()),
        volume: cfg.alarm.volume as f32 / 100.0,
        duration: (cfg.alarm.duration_minutes > 0).then(|| Duration::from_secs(cfg.alarm.duration_minutes as u64 * 60)),
        looped: cfg.alarm.loop_sound,
        fade_in: Duration::from_secs(cfg.alarm.fade_in_seconds as u64),
        priority: ch.priority,
        respect_priority: cfg.alarm.mode == AlarmMode::PriorityOnly,
        channel: name.to_string(),
        test,
    }
}

/// 状態遷移から「新たに配信を開始した」配信者を求める
fn detect_started(
    states: &mut HashMap<String, ChanState>,
    logins: &[String],
    live: &HashMap<String, Stream>,
    now: Instant,
    grace: Duration,
    alert_already_live: bool,
) -> Vec<String> {
    let mut started = Vec::new();
    for login in logins {
        let stream = live.get(login);
        match (states.get(login), stream) {
            // 初めて観測した時点で配信中: 起動時のみ設定に従う
            (None, Some(_)) => {
                if alert_already_live {
                    started.push(login.clone());
                }
            }
            (Some(prev), Some(s)) if !prev.live => {
                let same_stream = !prev.started_at.is_empty() && prev.started_at == s.started_at;
                let within_grace = prev.offline_since.is_some_and(|t| now.duration_since(t) < grace);
                if same_stream || within_grace {
                    log::info!("{login}: reconnect detected, notification suppressed");
                } else {
                    started.push(login.clone());
                }
            }
            _ => {}
        }

        let st = states.entry(login.clone()).or_default();
        match stream {
            Some(s) => {
                st.live = true;
                st.started_at = s.started_at.clone();
                st.offline_since = None;
            }
            None => {
                if st.live {
                    st.offline_since = Some(now);
                }
                st.live = false;
            }
        }
    }
    started
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(login: &str, started_at: &str) -> Stream {
        Stream {
            user_login: login.into(),
            user_name: login.into(),
            game_name: String::new(),
            title: String::new(),
            viewer_count: 1,
            started_at: started_at.into(),
            kind: "live".into(),
        }
    }

    #[test]
    fn detects_transitions() {
        let logins = vec!["a".to_string(), "b".to_string()];
        let mut states = HashMap::new();
        let t0 = Instant::now();
        let grace = Duration::from_secs(600);

        // 起動時: a は配信中 → 設定オフなら通知しない
        let live: HashMap<_, _> = [("a".to_string(), stream("a", "T1"))].into();
        assert!(detect_started(&mut states, &logins, &live, t0, grace, false).is_empty());

        // b が配信開始 → 通知
        let live: HashMap<_, _> =
            [("a".to_string(), stream("a", "T1")), ("b".to_string(), stream("b", "T2"))].into();
        assert_eq!(detect_started(&mut states, &logins, &live, t0, grace, false), vec!["b"]);

        // b が一瞬落ちて同じ配信で復帰 → 通知しない
        let live: HashMap<_, _> = [("a".to_string(), stream("a", "T1"))].into();
        detect_started(&mut states, &logins, &live, t0, grace, false);
        let live: HashMap<_, _> =
            [("a".to_string(), stream("a", "T1")), ("b".to_string(), stream("b", "T2"))].into();
        assert!(detect_started(&mut states, &logins, &live, t0 + Duration::from_secs(30), grace, false).is_empty());

        // b が終了し、猶予時間後に新しい配信 → 通知
        let live: HashMap<_, _> = HashMap::new();
        let t1 = t0 + Duration::from_secs(60);
        detect_started(&mut states, &logins, &live, t1, grace, false);
        let live: HashMap<_, _> = [("b".to_string(), stream("b", "T3"))].into();
        assert_eq!(detect_started(&mut states, &logins, &live, t1 + Duration::from_secs(700), grace, false), vec!["b"]);
    }

    #[test]
    fn alerts_on_startup_when_enabled() {
        let logins = vec!["a".to_string()];
        let mut states = HashMap::new();
        let live: HashMap<_, _> = [("a".to_string(), stream("a", "T1"))].into();
        assert_eq!(detect_started(&mut states, &logins, &live, Instant::now(), Duration::ZERO, true), vec!["a"]);
    }
}
