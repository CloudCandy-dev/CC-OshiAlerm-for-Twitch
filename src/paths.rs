//! データ保存先の解決
//!
//! 通常は `%APPDATA%\CC-OshiAlerm` を使う。
//! 実行ファイルと同じフォルダに `portable.txt` があればポータブルモードとして
//! `<exe のフォルダ>\data` に保存する（USB メモリ等で持ち運ぶ用途）。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const APP_DIR_NAME: &str = "CC-OshiAlerm";

pub struct Paths {
    pub root: PathBuf,
    pub config_file: PathBuf,
    pub secrets_file: PathBuf,
    pub logs_dir: PathBuf,
    pub languages_dir: PathBuf,
    pub themes_dir: PathBuf,
}

static PATHS: OnceLock<Paths> = OnceLock::new();

pub fn get() -> &'static Paths {
    PATHS.get_or_init(resolve)
}

fn resolve() -> Paths {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));

    let root = if exe_dir.join("portable.txt").exists() {
        exe_dir.join("data")
    } else {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| exe_dir.clone())
            .join(APP_DIR_NAME)
    };

    let paths = Paths {
        config_file: root.join("config.json5"),
        secrets_file: root.join("secrets.dat"),
        logs_dir: root.join("logs"),
        languages_dir: root.join("languages"),
        themes_dir: root.join("themes"),
        root,
    };

    for dir in [&paths.root, &paths.logs_dir, &paths.languages_dir, &paths.themes_dir] {
        let _ = std::fs::create_dir_all(dir);
    }
    paths
}
