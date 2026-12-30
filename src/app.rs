//! アプリ本体: UI とバックグラウンドスレッド（監視・音声）・設定を結びつける
//!
//! スレッド構成
//! - メインスレッド: Slint のイベントループ + トレイアイコン（Controller はここだけで触る）
//! - monitor: Twitch API のポーリング（monitor.rs）
//! - audio:   アラーム再生（audio.rs）
//! - 一時スレッド: ログイン・接続テスト・フォロー取り込み・通知
//!
//! 他スレッドから UI を更新する時は `post()` でメインスレッドに処理を送る。

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, RwLock};

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::audio::{self, AlarmState, AudioHandle};
use crate::config::{self, AlarmMode, AuthMode, Channel, Config, LoginMethod};
use crate::monitor::{self, Health, Snapshot};
use crate::platform::{self, SingleInstance};
use crate::secrets::{self, Secrets};
use crate::theme::{self, ThemeDef};
use crate::tray::{Tray, TrayAction};
use crate::twitch::{oauth, Api};
use crate::{i18n, logger, paths, ChannelRow, Draft, I18n, MainWindow, StreamerRow, Tip};

const SCALES: [u32; 6] = [0, 100, 125, 150, 175, 200];
const LOG_LEVELS: [&str; 4] = ["error", "warn", "info", "debug"];

/// スレッド間で共有する状態
pub struct Shared {
    pub config: RwLock<Config>,
    pub secrets: Mutex<Secrets>,
}

impl Shared {
    pub fn config(&self) -> Config {
        self.config.read().unwrap().clone()
    }
}

thread_local! {
    static CONTROLLER: RefCell<Option<Rc<Controller>>> = const { RefCell::new(None) };
}

/// 任意のスレッドからメインスレッドの Controller に処理を送る
pub fn post(f: impl FnOnce(&Rc<Controller>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(c) = CONTROLLER.with(|c| c.borrow().clone()) {
            f(&c);
        }
    });
}

pub struct Controller {
    ui: MainWindow,
    shared: Arc<Shared>,
    monitor: Sender<monitor::Cmd>,
    audio: AudioHandle,
    tray: RefCell<Option<Tray>>,
    streamers: Rc<VecModel<StreamerRow>>,
    draft_channels: Rc<VecModel<ChannelRow>>,
    snapshot: RefCell<Option<Snapshot>>,
    alarm: RefCell<AlarmState>,
    langs: RefCell<Vec<i18n::LangInfo>>,
    themes: RefCell<Vec<ThemeDef>>,
    /// 設定画面で選択中のアラーム音（表示用文字列とは別に実パスを保持）
    draft_sound: RefCell<String>,
    login_cancel: RefCell<Option<Arc<AtomicBool>>>,
}

pub fn run(loaded: config::Loaded, instance: SingleInstance, start_hidden: bool) -> Result<(), slint::PlatformError> {
    let mut secrets = secrets::load();
    if let Some(s) = loaded.legacy_secret {
        secrets.client_secret = s;
        if let Err(e) = secrets::save(&secrets) {
            log::error!("failed to migrate client secret: {e}");
        }
        // 平文の Secret を設定ファイルから消す
        let _ = config::save(&loaded.config);
    }
    let cfg = loaded.config;
    i18n::init(&cfg.general.language);
    platform::refresh_auto_start(cfg.general.auto_start);

    let shared = Arc::new(Shared { config: RwLock::new(cfg.clone()), secrets: Mutex::new(secrets) });
    let ui = MainWindow::new()?;

    let audio = audio::spawn(|state| post(move |c| c.on_alarm_state(state)));
    let monitor = monitor::spawn(shared.clone(), audio.clone(), |snap| post(move |c| c.on_snapshot(snap)));

    let ctrl = Rc::new(Controller {
        ui,
        shared,
        monitor,
        audio,
        tray: RefCell::new(None),
        streamers: Rc::new(VecModel::default()),
        draft_channels: Rc::new(VecModel::default()),
        snapshot: RefCell::new(None),
        alarm: RefCell::new(AlarmState::default()),
        langs: RefCell::new(Vec::new()),
        themes: RefCell::new(Vec::new()),
        draft_sound: RefCell::new(String::new()),
        login_cancel: RefCell::new(None),
    });
    CONTROLLER.with(|c| *c.borrow_mut() = Some(ctrl.clone()));
    ctrl.init();

    instance.listen(|| post(|c| c.show_window()));

    let hidden = start_hidden || cfg.general.start_minimized;
    if !hidden || ctrl.tray.borrow().is_none() {
        ctrl.show_window();
    }
    log::info!("application started");

    slint::run_event_loop_until_quit()?;

    ctrl.shutdown();
    CONTROLLER.with(|c| c.borrow_mut().take());
    log::info!("application exited");
    Ok(())
}

/// Weak 参照でコールバックを作るためのマクロ（Controller ↔ UI の循環参照を避ける）
macro_rules! cb {
    ($self:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
        let weak = Rc::downgrade($self);
        move |$($arg),*| {
            if let Some($c) = weak.upgrade() {
                $body
            }
        }
    }};
}

impl Controller {
    fn init(self: &Rc<Self>) {
        let ui = &self.ui;
        let cfg = self.shared.config();

        ui.global::<I18n>().on_tr(|key, _rev| i18n::tr(&key).into());
        ui.set_streamers(ModelRc::from(self.streamers.clone()));
        ui.global::<Draft>().set_channels(ModelRc::from(self.draft_channels.clone()));

        self.apply_theme(&cfg.general.theme);
        ui.set_on_top(cfg.general.always_on_top);
        ui.set_paused(!cfg.monitor.enabled);
        ui.window().set_size(slint::LogicalSize::new(
            cfg.general.window_width as f32,
            cfg.general.window_height as f32,
        ));

        ui.on_open_settings(cb!(self, |c| c.open_settings()));
        ui.on_stop_alarm(cb!(self, |c| c.audio.stop()));
        ui.on_check_now(cb!(self, |c| {
            let _ = c.monitor.send(monitor::Cmd::CheckNow);
        }));
        ui.on_toggle_pause(cb!(self, |c| c.toggle_pause()));
        ui.on_open_stream(|login| platform::open(&format!("https://www.twitch.tv/{login}")));
        ui.on_status_clicked(cb!(self, |c| c.on_status_clicked()));

        let weak = Rc::downgrade(self);
        ui.window().on_close_requested(move || {
            if let Some(c) = weak.upgrade() {
                c.remember_window_size();
                let to_tray = c.shared.config().general.close_to_tray && c.tray.borrow().is_some();
                if !to_tray {
                    let _ = slint::quit_event_loop();
                }
            }
            slint::CloseRequestResponse::HideWindow
        });

        self.init_settings_callbacks();

        match Tray::new(|action| post(move |c| c.on_tray(action))) {
            Ok(tray) => {
                tray.set_paused(!cfg.monitor.enabled);
                *self.tray.borrow_mut() = Some(tray);
            }
            Err(e) => log::error!("failed to create tray icon: {e}"),
        }
        self.refresh_streamers();
        self.refresh_status();
    }

    fn init_settings_callbacks(self: &Rc<Self>) {
        let d = self.ui.global::<Draft>();
        d.on_save(cb!(self, |c| c.save_settings()));
        d.on_cancel(cb!(self, |c| c.cancel_settings()));
        d.on_language_changed(cb!(self, |c, i| c.preview_language(i)));
        d.on_theme_changed(cb!(self, |c, i| {
            if let Some(t) = c.themes.borrow().get(i as usize).map(|t| t.id.clone()) {
                c.apply_theme(&t);
            } else {
                c.apply_theme(theme::SYSTEM_THEME_ID);
            }
        }));
        d.on_pick_sound(cb!(self, |c| {
            if let Some(p) = pick_audio_file() {
                *c.draft_sound.borrow_mut() = p;
                c.update_draft_sound_label();
            }
        }));
        d.on_reset_sound(cb!(self, |c| {
            c.draft_sound.borrow_mut().clear();
            c.update_draft_sound_label();
        }));
        d.on_test_sound(cb!(self, |c| c.test_sound()));
        d.on_add_channel(cb!(self, |c, text| c.add_channel(&text)));
        d.on_remove_channel(cb!(self, |c, i| {
            if (i as usize) < c.draft_channels.row_count() {
                c.draft_channels.remove(i as usize);
            }
        }));
        d.on_channel_bool(cb!(self, |c, i, field, v| c.edit_channel(i, |row| match field.as_str() {
            "enabled" => row.enabled = v,
            "alarm" => row.alarm = v,
            "browser" => row.browser = v,
            "toast" => row.toast = v,
            "expanded" => row.expanded = v,
            _ => {}
        })));
        d.on_channel_int(cb!(self, |c, i, field, v| c.edit_channel(i, |row| {
            if field.as_str() == "priority" {
                row.priority = v;
            }
        })));
        d.on_channel_text(cb!(self, |c, i, field, v| c.edit_channel(i, |row| match field.as_str() {
            "url" => row.url = v.clone(),
            "sound" => row.sound = v.clone(),
            _ => {}
        })));
        d.on_pick_channel_sound(cb!(self, |c, i| {
            if let Some(p) = pick_audio_file() {
                c.edit_channel(i, |row| row.sound = p.clone().into());
            }
        }));
        d.on_login(cb!(self, |c| c.start_login()));
        d.on_cancel_login(cb!(self, |c| {
            if let Some(flag) = c.login_cancel.borrow().as_ref() {
                flag.store(true, Ordering::Relaxed);
            }
        }));
        d.on_logout(cb!(self, |c| c.logout()));
        d.on_import_follows(cb!(self, |c| c.import_follows()));
        d.on_test_connection(cb!(self, |c| c.test_connection()));
        d.on_open_data_dir(|| platform::open_path(&paths::get().root));
        d.on_open_log_dir(|| platform::open_path(&paths::get().logs_dir));
        d.on_open_url(|url| platform::open(&url));
    }


    pub fn show_window(&self) {
        if let Err(e) = self.ui.show() {
            log::error!("failed to show window: {e}");
            return;
        }
        platform::bring_to_front(self.ui.window());
    }

    fn remember_window_size(&self) {
        let size = self.ui.window().size();
        let scale = self.ui.window().scale_factor();
        if size.width == 0 || size.height == 0 || scale <= 0.0 {
            return;
        }
        let (w, h) = ((size.width as f32 / scale) as u32, (size.height as f32 / scale) as u32);
        let mut cfg = self.shared.config.write().unwrap();
        if cfg.general.window_width != w || cfg.general.window_height != h {
            cfg.general.window_width = w;
            cfg.general.window_height = h;
            let _ = config::save(&cfg);
        }
    }

    fn on_tray(&self, action: TrayAction) {
        match action {
            TrayAction::Show => self.show_window(),
            TrayAction::StopAlarm => self.audio.stop(),
            TrayAction::CheckNow => {
                let _ = self.monitor.send(monitor::Cmd::CheckNow);
            }
            TrayAction::TogglePause => self.toggle_pause(),
            TrayAction::Quit => {
                self.remember_window_size();
                let _ = slint::quit_event_loop();
            }
        }
    }

    fn shutdown(&self) {
        let _ = self.monitor.send(monitor::Cmd::Shutdown);
        self.audio.shutdown();
        if let Some(flag) = self.login_cancel.borrow().as_ref() {
            flag.store(true, Ordering::Relaxed);
        }
        self.tray.borrow_mut().take();
    }

    fn toggle_pause(&self) {
        let enabled = {
            let mut cfg = self.shared.config.write().unwrap();
            cfg.monitor.enabled = !cfg.monitor.enabled;
            let _ = config::save(&cfg);
            cfg.monitor.enabled
        };
        self.ui.set_paused(!enabled);
        if let Some(t) = self.tray.borrow().as_ref() {
            t.set_paused(!enabled);
        }
        let _ = self.monitor.send(monitor::Cmd::CheckNow);
    }

    fn on_status_clicked(&self) {
        let needs_account = matches!(
            self.snapshot.borrow().as_ref().map(|s| &s.health),
            Some(Health::NotConfigured(_) | Health::LoginExpired | Health::AuthFailed)
        );
        if needs_account {
            self.ui.global::<Draft>().set_tab(3);
            self.open_settings();
        }
    }


    fn on_snapshot(&self, snap: Snapshot) {
        *self.snapshot.borrow_mut() = Some(snap);
        self.refresh_streamers();
        self.refresh_status();
    }

    fn on_alarm_state(&self, state: AlarmState) {
        let d = self.ui.global::<Draft>();
        d.set_testing(state.active && state.test);
        let ringing = state.active && !state.test;
        self.ui.set_alarm_active(ringing);
        *self.alarm.borrow_mut() = state;
        self.refresh_alarm_text();
        if let Some(t) = self.tray.borrow().as_ref() {
            t.set_alarm_active(ringing);
        }
        if ringing && !self.ui.window().is_visible() {
            self.show_window();
        }
        self.refresh_status();
    }

    fn refresh_alarm_text(&self) {
        let alarm = self.alarm.borrow();
        let text = if alarm.channel.is_empty() {
            i18n::tr("alarm_started")
        } else {
            i18n::trf("alarm_ringing", &[("name", &alarm.channel)])
        };
        self.ui.set_alarm_text(text.into());
    }

    fn refresh_streamers(&self) {
        let cfg = self.shared.config();
        let snap = self.snapshot.borrow();
        let now = chrono::Utc::now();
        let mut rows: Vec<(bool, u32, StreamerRow)> = cfg
            .channels
            .iter()
            .map(|ch| {
                let st = snap.as_ref().and_then(|s| s.statuses.get(&ch.login));
                let live = ch.enabled && st.is_some_and(|s| s.live);
                let name = st
                    .map(|s| s.display_name.clone())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| ch.label().to_string());
                let info = st.filter(|s| s.live).map(|s| format_info(s, now)).unwrap_or_default();
                let row = StreamerRow {
                    login: ch.login.clone().into(),
                    name: name.into(),
                    live,
                    title: st.map(|s| s.title.clone()).unwrap_or_default().into(),
                    info: info.into(),
                    enabled: ch.enabled,
                    not_found: ch.enabled && st.is_some_and(|s| s.not_found),
                };
                (live, ch.priority, row)
            })
            .collect();
        // 配信中を上に、次に優先度順
        rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        self.streamers.set_vec(rows.into_iter().map(|r| r.2).collect::<Vec<_>>());
    }

    fn refresh_status(&self) {
        let cfg = self.shared.config();
        let snap = self.snapshot.borrow();
        let live_count = snap.as_ref().map(|s| s.statuses.values().filter(|s| s.live).count()).unwrap_or(0);
        let enabled_count = cfg.channels.iter().filter(|c| c.enabled).count();

        let (text, kind) = match snap.as_ref().map(|s| &s.health) {
            None | Some(Health::Checking) => (i18n::tr("status_checking"), 0),
            Some(Health::Ok) => (
                i18n::trf("status_ok", &[("count", &enabled_count.to_string()), ("live", &live_count.to_string())]),
                0,
            ),
            Some(Health::Paused) => (i18n::tr("status_paused"), 3),
            Some(Health::NoChannels) => (i18n::tr("status_no_channels"), 3),
            Some(Health::NotConfigured(AuthMode::Login)) => (i18n::tr("status_need_login"), 1),
            Some(Health::NotConfigured(AuthMode::AppToken)) => (i18n::tr("status_need_apikey"), 1),
            Some(Health::LoginExpired) => (i18n::tr("status_login_expired"), 2),
            Some(Health::AuthFailed) => (i18n::tr("status_auth_failed"), 2),
            Some(Health::Network) => (i18n::tr("status_network"), 1),
            Some(Health::Error(e)) => (i18n::trf("status_error", &[("err", e)]), 2),
        };
        self.ui.set_status_text(text.into());
        self.ui.set_status_kind(kind);
        let last = snap
            .as_ref()
            .and_then(|s| s.checked_at)
            .map(|t| i18n::trf("last_check", &[("time", &t.format("%H:%M:%S").to_string())]))
            .unwrap_or_default();
        self.ui.set_last_check(last.into());

        if let Some(tray) = self.tray.borrow().as_ref() {
            let mut tip = i18n::tr("app_title");
            if self.alarm.borrow().active && !self.alarm.borrow().test {
                tip = format!("{tip}\n🔔 {}", self.ui.get_alarm_text());
            } else if live_count > 0 {
                tip = format!("{tip}\n{}", i18n::trf("tray_tooltip_live", &[("live", &live_count.to_string())]));
            }
            tray.set_tooltip(&tip);
        }
    }

    fn apply_theme(&self, id: &str) {
        let cfg = self.shared.config();
        theme::apply(&self.ui, &theme::resolve(id), &cfg.advanced.font_family);
    }

    fn bump_language(&self) {
        let g = self.ui.global::<I18n>();
        g.set_rev(g.get_rev() + 1);
        if let Some(t) = self.tray.borrow().as_ref() {
            t.refresh_labels();
        }
        self.refresh_alarm_text();
        self.refresh_streamers();
        self.refresh_status();
    }


    fn open_settings(&self) {
        let cfg = self.shared.config();
        let secrets = self.shared.secrets.lock().unwrap().clone();
        let d = self.ui.global::<Draft>();
        d.set_error(SharedString::new());
        d.set_channel_message(SharedString::new());
        d.set_account_message(SharedString::new());
        d.set_new_channel(SharedString::new());

        self.fill_choice_lists(&cfg.general.language, &cfg.general.theme);
        d.set_scale_index(SCALES.iter().position(|s| *s == cfg.general.ui_scale).unwrap_or(0) as i32);
        d.set_auto_start(cfg.general.auto_start);
        d.set_start_minimized(cfg.general.start_minimized);
        d.set_close_to_tray(cfg.general.close_to_tray);
        d.set_always_on_top(cfg.general.always_on_top);

        let a = &cfg.alarm;
        d.set_alarm_enabled(a.enabled);
        *self.draft_sound.borrow_mut() = a.sound_path.clone();
        self.update_draft_sound_label();
        d.set_volume(a.volume as f32);
        d.set_alarm_duration(a.duration_minutes as i32);
        d.set_alarm_loop(a.loop_sound);
        d.set_fade_in(a.fade_in_seconds as i32);
        d.set_alarm_mode(if a.mode == AlarmMode::PriorityOnly { 1 } else { 0 });
        d.set_quiet_enabled(a.quiet_hours.enabled);
        d.set_quiet_start(a.quiet_hours.start.clone().into());
        d.set_quiet_end(a.quiet_hours.end.clone().into());
        d.set_toast_enabled(a.toast);

        let m = &cfg.monitor;
        d.set_monitor_enabled(m.enabled);
        d.set_interval(m.interval_seconds as i32);
        d.set_alert_on_startup(m.alert_on_startup);
        d.set_grace(m.reconnect_grace_minutes as i32);

        self.draft_channels.set_vec(cfg.channels.iter().map(channel_to_row).collect::<Vec<_>>());

        d.set_auth_mode(if cfg.auth.mode == AuthMode::AppToken { 1 } else { 0 });
        d.set_login_method(if cfg.auth.login_method == LoginMethod::DeviceCode { 1 } else { 0 });
        d.set_client_id(cfg.auth.client_id.clone().into());
        d.set_client_secret(secrets.client_secret.clone().into());
        d.set_redirect_uri(cfg.auth.redirect_uri().into());
        self.refresh_account(&cfg, &secrets);

        d.set_log_levels(ModelRc::new(VecModel::from(
            ["Error", "Warn", "Info", "Debug"].iter().map(|s| SharedString::from(*s)).collect::<Vec<_>>(),
        )));
        d.set_log_level_index(LOG_LEVELS.iter().position(|l| *l == cfg.advanced.log_level).unwrap_or(2) as i32);
        d.set_data_dir(paths::get().root.display().to_string().into());
        d.set_version(env!("CARGO_PKG_VERSION").into());

        self.ui.global::<Tip>().set_visible(false);
        self.ui.set_settings_open(true);
        self.show_window();
    }

    fn fill_choice_lists(&self, lang_id: &str, theme_id: &str) {
        let d = self.ui.global::<Draft>();
        let langs = i18n::available();
        d.set_languages(model_of(langs.iter().map(|l| l.name.clone())));
        d.set_language_index(langs.iter().position(|l| l.id == lang_id).unwrap_or(0) as i32);
        *self.langs.borrow_mut() = langs;

        // 先頭は「システムに合わせる」
        let themes = theme::available();
        let mut labels = vec![i18n::tr("theme_system")];
        labels.extend(themes.iter().map(|t| t.label()));
        d.set_themes(model_of(labels.into_iter()));
        let idx = if theme_id == theme::SYSTEM_THEME_ID {
            0
        } else {
            themes.iter().position(|t| t.id == theme_id).map(|i| i + 1).unwrap_or(1)
        };
        d.set_theme_index(idx as i32);
        // インデックス 0 = system のため 1 つずらして保持
        let mut with_system: Vec<ThemeDef> = Vec::with_capacity(themes.len() + 1);
        with_system.push(ThemeDef {
            id: theme::SYSTEM_THEME_ID.into(),
            display_name: String::new(),
            name: String::new(),
            dark: false,
            colors: Default::default(),
        });
        with_system.extend(themes);
        *self.themes.borrow_mut() = with_system;

        let mut scales = vec![i18n::tr("scale_auto")];
        scales.extend(SCALES[1..].iter().map(|s| format!("{s}%")));
        d.set_scales(model_of(scales.into_iter()));
    }

    fn preview_language(&self, index: i32) {
        let Some(id) = self.langs.borrow().get(index as usize).map(|l| l.id.clone()) else { return };
        i18n::set_language(&id);
        let d = self.ui.global::<Draft>();
        let (theme_idx, scale_idx) = (d.get_theme_index(), d.get_scale_index());
        let theme_id = self.themes.borrow().get(theme_idx as usize).map(|t| t.id.clone()).unwrap_or_default();
        self.fill_choice_lists(&id, &theme_id);
        d.set_scale_index(scale_idx);
        self.update_draft_sound_label();
        self.bump_language();
    }

    fn update_draft_sound_label(&self) {
        let p = self.draft_sound.borrow();
        let label = if p.is_empty() { i18n::tr("default_sound") } else { p.clone() };
        self.ui.global::<Draft>().set_alarm_sound(label.into());
    }

    fn cancel_settings(&self) {
        let cfg = self.shared.config();
        if i18n::current_id() != cfg.general.language {
            i18n::set_language(&cfg.general.language);
            self.bump_language();
        }
        self.apply_theme(&cfg.general.theme);
        if self.alarm.borrow().test {
            self.audio.stop();
        }
        self.ui.global::<Tip>().set_visible(false);
        self.ui.set_settings_open(false);
    }

    fn edit_channel(&self, index: i32, f: impl FnOnce(&mut ChannelRow)) {
        let i = index as usize;
        if let Some(mut row) = self.draft_channels.row_data(i) {
            f(&mut row);
            self.draft_channels.set_row_data(i, row);
        }
    }

    fn add_channel(&self, text: &str) {
        let d = self.ui.global::<Draft>();
        let login = config::normalize_login(text);
        if login.is_empty() {
            return;
        }
        if !config::is_valid_login(&login) {
            d.set_channel_message(i18n::tr("error_invalid_name").into());
            return;
        }
        if self.draft_channels.iter().any(|r| r.login.as_str() == login) {
            d.set_channel_message(i18n::trf("error_duplicate", &[("name", &login)]).into());
            return;
        }
        self.draft_channels.push(channel_to_row(&Channel::new(&login)));
        d.set_new_channel(SharedString::new());
        d.set_channel_message(SharedString::new());
    }

    fn test_sound(&self) {
        if self.alarm.borrow().active {
            self.audio.stop();
            return;
        }
        let d = self.ui.global::<Draft>();
        let mut cfg = self.shared.config();
        cfg.alarm.sound_path = self.draft_sound.borrow().clone();
        cfg.alarm.volume = d.get_volume().round() as u32;
        cfg.alarm.fade_in_seconds = d.get_fade_in().max(0) as u32;
        cfg.alarm.loop_sound = d.get_alarm_loop();
        let ch = Channel::new("test");
        self.audio.play(monitor::build_play_request(&cfg, &ch, "", true));
    }

    /// Draft の内容を検証して Config を作る
    fn collect_draft(&self) -> Result<(Config, String), String> {
        let d = self.ui.global::<Draft>();
        let mut cfg = self.shared.config();

        if let Some(l) = self.langs.borrow().get(d.get_language_index() as usize) {
            cfg.general.language = l.id.clone();
        }
        if let Some(t) = self.themes.borrow().get(d.get_theme_index() as usize) {
            cfg.general.theme = t.id.clone();
        }
        cfg.general.ui_scale = SCALES.get(d.get_scale_index() as usize).copied().unwrap_or(0);
        cfg.general.auto_start = d.get_auto_start();
        cfg.general.start_minimized = d.get_start_minimized();
        cfg.general.close_to_tray = d.get_close_to_tray();
        cfg.general.always_on_top = d.get_always_on_top();

        let a = &mut cfg.alarm;
        a.enabled = d.get_alarm_enabled();
        a.sound_path = self.draft_sound.borrow().clone();
        a.volume = d.get_volume().round().clamp(0.0, 100.0) as u32;
        a.duration_minutes = d.get_alarm_duration().max(0) as u32;
        a.loop_sound = d.get_alarm_loop();
        a.fade_in_seconds = d.get_fade_in().max(0) as u32;
        a.mode = if d.get_alarm_mode() == 1 { AlarmMode::PriorityOnly } else { AlarmMode::All };
        a.quiet_hours.enabled = d.get_quiet_enabled();
        let (qs, qe) = (d.get_quiet_start().trim().to_string(), d.get_quiet_end().trim().to_string());
        if a.quiet_hours.enabled && (config::parse_hhmm(&qs).is_none() || config::parse_hhmm(&qe).is_none()) {
            return Err(i18n::tr("error_quiet_time"));
        }
        let norm = |s: &str| config::parse_hhmm(s).map(|m| format!("{:02}:{:02}", m / 60, m % 60)).unwrap_or_else(|| s.to_string());
        a.quiet_hours.start = norm(&qs);
        a.quiet_hours.end = norm(&qe);
        a.toast = d.get_toast_enabled();

        let m = &mut cfg.monitor;
        m.enabled = d.get_monitor_enabled();
        m.interval_seconds = d.get_interval().max(0) as u32;
        m.alert_on_startup = d.get_alert_on_startup();
        m.reconnect_grace_minutes = d.get_grace().max(0) as u32;

        // 既存の表示名キャッシュを引き継ぐ
        let old: std::collections::HashMap<String, String> =
            cfg.channels.iter().map(|c| (c.login.clone(), c.display_name.clone())).collect();
        cfg.channels = self
            .draft_channels
            .iter()
            .map(|r| {
                let mut ch = row_to_channel(&r);
                if ch.display_name.is_empty() {
                    ch.display_name = old.get(&ch.login).cloned().unwrap_or_default();
                }
                ch
            })
            .collect();

        cfg.auth.mode = if d.get_auth_mode() == 1 { AuthMode::AppToken } else { AuthMode::Login };
        cfg.auth.login_method = if d.get_login_method() == 1 { LoginMethod::DeviceCode } else { LoginMethod::Browser };
        cfg.auth.client_id = d.get_client_id().trim().to_string();
        cfg.advanced.log_level = LOG_LEVELS.get(d.get_log_level_index() as usize).unwrap_or(&"info").to_string();

        cfg.sanitize();
        Ok((cfg, d.get_client_secret().trim().to_string()))
    }

    fn save_settings(&self) {
        let d = self.ui.global::<Draft>();
        let (cfg, client_secret) = match self.collect_draft() {
            Ok(v) => v,
            Err(e) => {
                d.set_error(e.into());
                return;
            }
        };
        let old = self.shared.config();

        if let Err(e) = config::save(&cfg) {
            d.set_error(i18n::trf("error_save_failed", &[("err", &e.to_string())]).into());
            return;
        }
        {
            let mut s = self.shared.secrets.lock().unwrap();
            if s.client_secret != client_secret {
                s.client_secret = client_secret;
                if let Err(e) = secrets::save(&s) {
                    log::error!("failed to save secrets: {e}");
                }
            }
        }
        *self.shared.config.write().unwrap() = cfg.clone();

        if old.general.auto_start != cfg.general.auto_start {
            if let Err(e) = platform::set_auto_start(cfg.general.auto_start) {
                log::error!("failed to set auto start: {e}");
                d.set_error(i18n::trf("error_autostart", &[("err", &e.to_string())]).into());
            }
        }
        if old.advanced.log_level != cfg.advanced.log_level {
            logger::set_level(&cfg.advanced.log_level);
        }
        i18n::set_language(&cfg.general.language);
        self.bump_language();
        self.apply_theme(&cfg.general.theme);
        self.ui.set_on_top(cfg.general.always_on_top);
        self.ui.set_paused(!cfg.monitor.enabled);
        if let Some(t) = self.tray.borrow().as_ref() {
            t.set_paused(!cfg.monitor.enabled);
        }
        if self.alarm.borrow().test {
            self.audio.stop();
        }
        log::info!("settings saved");

        let _ = self.monitor.send(monitor::Cmd::Reconfigure);
        self.refresh_streamers();
        self.refresh_status();
        if d.get_error().is_empty() {
            self.ui.global::<Tip>().set_visible(false);
            self.ui.set_settings_open(false);
        }
    }


    fn refresh_account(&self, cfg: &Config, secrets: &Secrets) {
        let d = self.ui.global::<Draft>();
        let logged_in = !secrets.access_token.is_empty();
        d.set_logged_in(logged_in);
        d.set_account_name(if logged_in { cfg.auth.user_login.clone() } else { String::new() }.into());
    }

    fn set_account_message(&self, text: String, error: bool) {
        let d = self.ui.global::<Draft>();
        d.set_account_message(text.into());
        d.set_account_message_error(error);
    }

    fn start_login(&self) {
        let d = self.ui.global::<Draft>();
        if d.get_login_busy() {
            return;
        }
        let cfg = self.shared.config();
        let method = if d.get_login_method() == 1 { LoginMethod::DeviceCode } else { LoginMethod::Browser };
        let client_id = cfg.auth.login_client_id().to_string();
        let redirect = cfg.auth.redirect_uri().to_string();
        let cancel = Arc::new(AtomicBool::new(false));
        *self.login_cancel.borrow_mut() = Some(cancel.clone());
        d.set_login_busy(true);
        d.set_device_code(SharedString::new());
        d.set_device_url(SharedString::new());
        self.set_account_message(String::new(), false);

        std::thread::Builder::new()
            .name("login".into())
            .spawn(move || {
                let api = Api::new();
                let result = match method {
                    LoginMethod::Browser => oauth::browser_login(&client_id, &redirect, &cancel),
                    LoginMethod::DeviceCode => oauth::device_login(&api, &client_id, &cancel, |code, url| {
                        post(move |c| {
                            let d = c.ui.global::<Draft>();
                            d.set_device_code(code.into());
                            d.set_device_url(url.into());
                        })
                    }),
                };
                let result = result.and_then(|tok| {
                    let info = api.validate(&tok.access_token).map_err(|e| e.to_string())?;
                    if !info.client_id.is_empty() && info.client_id != client_id {
                        return Err("client_id mismatch".to_string());
                    }
                    Ok((tok, info))
                });
                post(move |c| c.finish_login(result));
            })
            .ok();
    }

    fn finish_login(
        &self,
        result: Result<(crate::twitch::api::TokenResponse, crate::twitch::api::ValidateResponse), String>,
    ) {
        let d = self.ui.global::<Draft>();
        d.set_login_busy(false);
        d.set_device_code(SharedString::new());
        self.login_cancel.borrow_mut().take();
        match result {
            Ok((tok, info)) => {
                let login = info.login.clone().unwrap_or_default();
                let now = chrono::Utc::now().timestamp();
                {
                    let mut s = self.shared.secrets.lock().unwrap();
                    s.access_token = tok.access_token;
                    s.refresh_token = tok.refresh_token.unwrap_or_default();
                    let expires_in = if info.expires_in > 0 { info.expires_in } else { tok.expires_in.unwrap_or(0) };
                    s.expires_at = if expires_in > 0 { now + expires_in } else { 0 };
                    if let Err(e) = secrets::save(&s) {
                        log::error!("failed to save token: {e}");
                    }
                }
                {
                    let mut cfg = self.shared.config.write().unwrap();
                    cfg.auth.user_login = login.clone();
                    cfg.auth.user_id = info.user_id.unwrap_or_default();
                    cfg.auth.mode = AuthMode::Login;
                    let _ = config::save(&cfg);
                }
                d.set_auth_mode(0);
                log::info!("logged in as {login}");
                self.set_account_message(i18n::trf("login_success", &[("name", &login)]), false);
                let cfg = self.shared.config();
                let secrets = self.shared.secrets.lock().unwrap().clone();
                self.refresh_account(&cfg, &secrets);
                let _ = self.monitor.send(monitor::Cmd::Reconfigure);
            }
            Err(e) => {
                log::warn!("login failed: {e}");
                let cancelled = e == i18n::tr("login_cancelled");
                let msg = if cancelled { e } else { i18n::trf("login_failed", &[("err", &e)]) };
                self.set_account_message(msg, !cancelled);
            }
        }
    }

    fn logout(&self) {
        let token = {
            let mut s = self.shared.secrets.lock().unwrap();
            let t = s.access_token.clone();
            s.clear_user_token();
            let _ = secrets::save(&s);
            t
        };
        let client_id = {
            let mut cfg = self.shared.config.write().unwrap();
            cfg.auth.user_login.clear();
            cfg.auth.user_id.clear();
            let _ = config::save(&cfg);
            cfg.auth.login_client_id().to_string()
        };
        if !token.is_empty() {
            std::thread::spawn(move || Api::new().revoke(&client_id, &token));
        }
        let cfg = self.shared.config();
        self.refresh_account(&cfg, &Secrets::default());
        self.set_account_message(i18n::tr("logout_done"), false);
        let _ = self.monitor.send(monitor::Cmd::Reconfigure);
    }

    fn test_connection(&self) {
        let d = self.ui.global::<Draft>();
        let (id, secret) = (d.get_client_id().trim().to_string(), d.get_client_secret().trim().to_string());
        if id.is_empty() || secret.is_empty() {
            self.set_account_message(i18n::tr("error_api_missing"), true);
            return;
        }
        self.set_account_message(i18n::tr("status_checking"), false);
        std::thread::spawn(move || {
            let result = Api::new().app_token(&id, &secret);
            post(move |c| match result {
                Ok(_) => c.set_account_message(i18n::tr("connection_ok"), false),
                Err(e) => c.set_account_message(i18n::trf("connection_failed", &[("err", &e.to_string())]), true),
            });
        });
    }

    fn import_follows(&self) {
        let d = self.ui.global::<Draft>();
        let cfg = self.shared.config();
        let token = self.shared.secrets.lock().unwrap().access_token.clone();
        if token.is_empty() || cfg.auth.user_id.is_empty() {
            return;
        }
        d.set_importing(true);
        d.set_channel_message(SharedString::new());
        let client_id = cfg.auth.login_client_id().to_string();
        let user_id = cfg.auth.user_id.clone();
        std::thread::spawn(move || {
            let result = Api::new().get_followed(&client_id, &token, &user_id);
            post(move |c| c.finish_import(result));
        });
    }

    fn finish_import(&self, result: Result<Vec<crate::twitch::api::Followed>, crate::twitch::api::ApiError>) {
        let d = self.ui.global::<Draft>();
        d.set_importing(false);
        match result {
            Ok(list) => {
                let existing: HashSet<String> = self.draft_channels.iter().map(|r| r.login.to_string()).collect();
                let mut added = 0;
                for f in list {
                    let login = f.broadcaster_login.to_lowercase();
                    if existing.contains(&login) || !config::is_valid_login(&login) {
                        continue;
                    }
                    let mut ch = Channel::new(&login);
                    ch.display_name = f.broadcaster_name;
                    self.draft_channels.push(channel_to_row(&ch));
                    added += 1;
                }
                let msg = if added == 0 {
                    i18n::tr("import_none")
                } else {
                    i18n::trf("added_channels", &[("n", &added.to_string())])
                };
                d.set_channel_message(msg.into());
            }
            Err(e) => {
                log::warn!("import follows failed: {e}");
                d.set_channel_message(i18n::trf("import_failed", &[("err", &e.to_string())]).into());
            }
        }
    }
}


fn model_of(items: impl Iterator<Item = String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(items.map(SharedString::from).collect::<Vec<_>>()))
}

fn pick_audio_file() -> Option<String> {
    rfd::FileDialog::new()
        .add_filter("Audio", &["mp3", "wav", "ogg", "flac"])
        .pick_file()
        .map(|p| p.display().to_string())
}

fn channel_to_row(ch: &Channel) -> ChannelRow {
    ChannelRow {
        login: ch.login.clone().into(),
        display_name: ch.display_name.clone().into(),
        enabled: ch.enabled,
        priority: ch.priority as i32,
        alarm: ch.actions.alarm,
        browser: ch.actions.open_browser,
        toast: ch.actions.toast,
        url: ch.browser_url.clone().into(),
        sound: ch.sound_path.clone().into(),
        expanded: false,
    }
}

fn row_to_channel(r: &ChannelRow) -> Channel {
    Channel {
        login: r.login.to_string(),
        display_name: r.display_name.to_string(),
        enabled: r.enabled,
        priority: r.priority.max(1) as u32,
        actions: config::Actions { alarm: r.alarm, open_browser: r.browser, toast: r.toast },
        browser_url: r.url.to_string(),
        sound_path: r.sound.to_string(),
    }
}

fn format_info(s: &monitor::ChannelStatus, now: chrono::DateTime<chrono::Utc>) -> String {
    let uptime = chrono::DateTime::parse_from_rfc3339(&s.started_at)
        .ok()
        .map(|t| (now - t.with_timezone(&chrono::Utc)).num_minutes().max(0))
        .map(|mins| {
            if mins >= 60 {
                i18n::trf("uptime_fmt", &[("h", &(mins / 60).to_string()), ("m", &(mins % 60).to_string())])
            } else {
                i18n::trf("uptime_min_fmt", &[("m", &mins.to_string())])
            }
        })
        .unwrap_or_default();
    let viewers = s.viewers.to_string();
    let game = if s.game.is_empty() { "-" } else { &s.game };
    i18n::trf("viewers_fmt", &[("game", game), ("viewers", &viewers), ("uptime", &uptime)])
}
