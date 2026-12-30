//! Windows 固有の処理（URL を開く・自動起動・多重起動防止・ダークモード判定）

use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject, INFINITE};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, IsIconic, SetForegroundWindow, ShowWindow, ASFW_ANY, SW_RESTORE, SW_SHOW,
    SW_SHOWNORMAL,
};
use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};
use winreg::RegKey;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "CC-OshiAlerm";
const SHOW_EVENT_NAME: &str = "Local\\CC-OshiAlerm-ShowWindow";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 既定のブラウザ等で URL / ファイル / フォルダを開く
pub fn open(target: &str) {
    if target.is_empty() {
        return;
    }
    let op = wide("open");
    let file = wide(target);
    // SAFETY: 文字列は呼び出し中有効な NUL 終端 UTF-16
    unsafe {
        ShellExecuteW(null_mut(), op.as_ptr(), file.as_ptr(), null(), null(), SW_SHOWNORMAL);
    }
}

pub fn open_path(path: &Path) {
    open(&path.to_string_lossy());
}

pub fn set_auto_start(enabled: bool) -> std::io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu.create_subkey(RUN_KEY)?;
    if enabled {
        let exe = std::env::current_exe()?;
        key.set_value(RUN_VALUE, &format!("\"{}\" --autostart", exe.display()))
    } else {
        match key.delete_value(RUN_VALUE) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

/// レジストリに登録済みの自動起動パスが現在の exe と違えば更新する（exe を移動した場合の対策）
pub fn refresh_auto_start(enabled: bool) {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let current: Option<String> = hkcu
        .open_subkey_with_flags(RUN_KEY, KEY_QUERY_VALUE | KEY_SET_VALUE)
        .ok()
        .and_then(|k| k.get_value(RUN_VALUE).ok());
    let expected = std::env::current_exe().ok().map(|e| format!("\"{}\" --autostart", e.display()));
    let needs_update = match (enabled, &current) {
        (true, Some(cur)) => Some(cur) != expected.as_ref(),
        (true, None) => true,
        (false, Some(_)) => true,
        (false, None) => false,
    };
    if needs_update {
        if let Err(e) = set_auto_start(enabled) {
            log::warn!("自動起動の登録を更新できませんでした: {e}");
        }
    }
}

/// Windows の表示言語が日本語なら "ja"、それ以外は "en"
pub fn system_language() -> &'static str {
    const LANG_JAPANESE: u16 = 0x11;
    // SAFETY: 引数なしで LANGID を返すだけの API
    let lang = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    if lang & 0x3ff == LANG_JAPANESE { "ja" } else { "en" }
}

/// Windows の「アプリモード」がダークかどうか
pub fn system_prefers_dark() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"))
        .map(|v| v == 0)
        .unwrap_or(false)
}

/// 多重起動防止。2 つ目の起動は既存のウィンドウを前面に出して終了する
pub struct SingleInstance {
    event: usize,
}

impl SingleInstance {
    /// 最初のインスタンスなら Some。既に起動中なら既存インスタンスに通知して None
    pub fn acquire() -> Option<Self> {
        let name = wide(SHOW_EVENT_NAME);
        // SAFETY: 名前付き自動リセットイベントを作成する
        unsafe {
            let handle: HANDLE = CreateEventW(null(), 0, 0, name.as_ptr());
            if handle.is_null() {
                // 作成できない環境でもアプリ自体は起動させる
                return Some(Self { event: 0 });
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                AllowSetForegroundWindow(ASFW_ANY);
                SetEvent(handle);
                return None;
            }
            Some(Self { event: handle as usize })
        }
    }

    /// 2 つ目の起動を待ち受け、検知したら callback を呼ぶ
    pub fn listen(self, callback: impl Fn() + Send + 'static) {
        if self.event == 0 {
            return;
        }
        let event = self.event;
        std::thread::Builder::new()
            .name("single-instance".into())
            .spawn(move || loop {
                // SAFETY: プロセス終了まで有効なイベントハンドル
                let r = unsafe { WaitForSingleObject(event as HANDLE, INFINITE) };
                if r != 0 {
                    break;
                }
                callback();
            })
            .ok();
    }
}

/// Slint のウィンドウを最前面に出す
pub fn bring_to_front(window: &slint::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = window.window_handle();
    let Ok(h) = handle.window_handle() else { return };
    if let RawWindowHandle::Win32(w) = h.as_raw() {
        let hwnd = w.hwnd.get() as _;
        // SAFETY: Slint が保持している有効なウィンドウハンドル
        unsafe {
            ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
            SetForegroundWindow(hwnd);
        }
    }
}
