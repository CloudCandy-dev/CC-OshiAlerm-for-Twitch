//! システムトレイ常駐

use std::sync::Arc;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::i18n;

#[derive(Debug, Clone, Copy)]
pub enum TrayAction {
    Show,
    StopAlarm,
    CheckNow,
    TogglePause,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    show: MenuItem,
    stop: MenuItem,
    check: MenuItem,
    pause: CheckMenuItem,
    quit: MenuItem,
}

fn load_icon() -> Option<Icon> {
    // build.rs で exe に埋め込んだアイコン（リソース ID 1）
    Icon::from_resource(1, Some((32, 32))).ok()
}

impl Tray {
    pub fn new(on_action: impl Fn(TrayAction) + Send + Sync + 'static) -> Result<Self, String> {
        let show = MenuItem::with_id("show", i18n::tr("tray_show"), true, None);
        let stop = MenuItem::with_id("stop", i18n::tr("tray_stop_alarm"), false, None);
        let check = MenuItem::with_id("check", i18n::tr("tray_check_now"), true, None);
        let pause = CheckMenuItem::with_id("pause", i18n::tr("tray_pause"), true, false, None);
        let quit = MenuItem::with_id("quit", i18n::tr("tray_quit"), true, None);
        let menu = Menu::new();
        menu.append_items(&[&show, &stop, &PredefinedMenuItem::separator(), &check, &pause, &PredefinedMenuItem::separator(), &quit])
            .map_err(|e| e.to_string())?;

        let mut builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip(i18n::tr("app_title"));
        if let Some(icon) = load_icon() {
            builder = builder.with_icon(icon);
        }
        let icon = builder.build().map_err(|e| e.to_string())?;

        let on_action = Arc::new(on_action);
        let menu_handler = on_action.clone();
        MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
            let action = match e.id.0.as_str() {
                "show" => TrayAction::Show,
                "stop" => TrayAction::StopAlarm,
                "check" => TrayAction::CheckNow,
                "pause" => TrayAction::TogglePause,
                "quit" => TrayAction::Quit,
                _ => return,
            };
            menu_handler(action);
        }));
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| match e {
            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
            | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => on_action(TrayAction::Show),
            _ => {}
        }));

        Ok(Self { icon, show, stop, check, pause, quit })
    }

    pub fn refresh_labels(&self) {
        self.show.set_text(i18n::tr("tray_show"));
        self.stop.set_text(i18n::tr("tray_stop_alarm"));
        self.check.set_text(i18n::tr("tray_check_now"));
        self.pause.set_text(i18n::tr("tray_pause"));
        self.quit.set_text(i18n::tr("tray_quit"));
    }

    pub fn set_tooltip(&self, text: &str) {
        let _ = self.icon.set_tooltip(Some(text));
    }

    pub fn set_alarm_active(&self, active: bool) {
        self.stop.set_enabled(active);
    }

    pub fn set_paused(&self, paused: bool) {
        self.pause.set_checked(paused);
    }
}
