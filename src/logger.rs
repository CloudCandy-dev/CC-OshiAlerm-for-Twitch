//! ファイルロガー
//!
//! 形式: `[YYYY-MM-DD HH:MM:SS] [LEVEL] message`
//! logs/app.log に出力し、1MB を超えたら app.1.log〜app.4.log へローテーション（最大 5 ファイル）

use log::{Level, LevelFilter, Log, Metadata, Record};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_SIZE: u64 = 1024 * 1024;
const MAX_BACKUPS: usize = 4;

struct FileLogger {
    dir: PathBuf,
    file: Mutex<Option<File>>,
}

impl FileLogger {
    fn path(&self, index: usize) -> PathBuf {
        if index == 0 { self.dir.join("app.log") } else { self.dir.join(format!("app.{index}.log")) }
    }

    fn open(&self) -> Option<File> {
        OpenOptions::new().create(true).append(true).open(self.path(0)).ok()
    }

    fn rotate_if_needed(&self, file: &mut Option<File>) {
        let size = file.as_ref().and_then(|f| f.metadata().ok()).map(|m| m.len()).unwrap_or(0);
        if size < MAX_SIZE {
            return;
        }
        *file = None;
        let _ = std::fs::remove_file(self.path(MAX_BACKUPS));
        for i in (0..MAX_BACKUPS).rev() {
            let _ = std::fs::rename(self.path(i), self.path(i + 1));
        }
        *file = self.open();
    }
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::max_level()
            && (metadata.target().split("::").next() == Some(env!("CARGO_CRATE_NAME")) || metadata.level() <= Level::Warn)
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!(
            "[{}] [{}] {}\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            record.level(),
            record.args()
        );
        #[cfg(debug_assertions)]
        eprint!("{line}");
        let mut guard = self.file.lock().unwrap();
        self.rotate_if_needed(&mut guard);
        if guard.is_none() {
            *guard = self.open();
        }
        if let Some(f) = guard.as_mut() {
            let _ = f.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {
        if let Some(f) = self.file.lock().unwrap().as_mut() {
            let _ = f.flush();
        }
    }
}

pub fn parse_level(s: &str) -> LevelFilter {
    match s.to_ascii_lowercase().as_str() {
        "error" => LevelFilter::Error,
        "warn" => LevelFilter::Warn,
        "debug" => LevelFilter::Debug,
        _ => LevelFilter::Info,
    }
}

pub fn init(dir: PathBuf, level: &str) {
    let logger = FileLogger { dir, file: Mutex::new(None) };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(parse_level(level));
    }
}

pub fn set_level(level: &str) {
    log::set_max_level(parse_level(level));
}
