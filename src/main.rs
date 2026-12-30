//! CC-OshiAlerm（CC-推しアラーム）
//! Twitch の配信開始をアラームで知らせる Windows 常駐アプリ

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod config;
mod i18n;
mod logger;
mod monitor;
mod notify;
mod paths;
mod platform;
mod secrets;
mod theme;
mod tray;
mod twitch;

slint::include_modules!();

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let start_hidden = args.iter().any(|a| a == "--minimized" || a == "--autostart");

    // 既に起動していれば既存のウィンドウを前面に出して終了
    let Some(instance) = platform::SingleInstance::acquire() else {
        return;
    };

    let paths = paths::get();
    let loaded = config::load();
    logger::init(paths.logs_dir.clone(), &loaded.config.advanced.log_level);
    log::info!("CC-OshiAlerm v{} starting (data: {})", env!("CARGO_PKG_VERSION"), paths.root.display());

    // 表示倍率（0 は Windows の設定に従う）
    if loaded.config.general.ui_scale > 0 {
        std::env::set_var("SLINT_SCALE_FACTOR", format!("{}", loaded.config.general.ui_scale as f32 / 100.0));
    }

    if let Err(e) = app::run(loaded, instance, start_hidden) {
        log::error!("fatal: {e}");
    }
}
