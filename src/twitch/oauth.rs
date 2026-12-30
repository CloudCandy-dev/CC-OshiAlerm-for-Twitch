//! Twitch ログイン（ユーザー認証）
//!
//! 1. ブラウザ方式（Implicit Grant）
//!    登録済みのリダイレクト URL（http://localhost）でローカルに小さな HTTP サーバーを立て、
//!    認証後にブラウザから渡される `#access_token=...` を受け取る。Client Secret 不要。
//! 2. デバイスコード方式（Device Code Grant）
//!    表示したコードを twitch.tv/activate に入力してもらう。ポート 80 が使えない環境向け。

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::api::{Api, DevicePoll, TokenResponse, AUTH_BASE, SCOPES};
use crate::{i18n, platform};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

pub fn random_state() -> String {
    let mut s = String::new();
    for _ in 0..2 {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        s.push_str(&format!("{:016x}", h.finish()));
    }
    s
}

pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

fn get<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// "http://localhost:3000/callback" → (3000, "/callback")
pub fn parse_redirect(uri: &str) -> Result<(u16, String), String> {
    let rest = uri.strip_prefix("http://").ok_or("redirect URI must start with http://")?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().map_err(|_| "invalid port")?),
        None => (hostport, 80),
    };
    if !matches!(host, "localhost" | "127.0.0.1") {
        return Err("redirect URI host must be localhost".into());
    }
    Ok((port, path))
}

enum Handled {
    Continue,
    Done(Result<TokenResponse, String>),
}

fn page(body_message: &str, forward: bool) -> String {
    let title = i18n::tr("oauth_page_title");
    let script = if forward {
        format!(
            r#"<script>
const p = location.hash.length > 1 ? location.hash.slice(1) : location.search.slice(1);
if (p) {{
  fetch('/__cc_oauth_callback?' + p).then(r => r.text()).then(t => {{
    document.getElementById('m').textContent = t;
    history.replaceState(null, '', location.pathname);
  }});
}}
</script>"#
        )
    } else {
        String::new()
    };
    format!(
        r#"<!DOCTYPE html><html lang="ja"><head><meta charset="utf-8"><title>{title}</title>
<style>body{{margin:0;height:100vh;display:flex;align-items:center;justify-content:center;background:#F5FBFD;
font-family:"Segoe UI","Yu Gothic UI",sans-serif;color:#1A1A2E}}
.card{{background:#fff;border:1px solid #B2EBF2;border-radius:12px;padding:32px 40px;box-shadow:0 2px 8px rgba(0,184,212,.1);text-align:center;max-width:480px}}
h1{{color:#00B8D4;font-size:20px;margin:0 0 16px}}</style></head>
<body><div class="card"><h1>{title}</h1><p id="m">{body_message}</p></div>{script}</body></html>"#
    )
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn handle(mut stream: TcpStream, expected_state: &str) -> Handled {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let request = String::from_utf8_lossy(&buf);
    let target = request.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    if path == "/favicon.ico" {
        respond(&mut stream, "404 Not Found", "text/plain", "");
        return Handled::Continue;
    }
    if path != "/__cc_oauth_callback" {
        respond(&mut stream, "200 OK", "text/html", &page(&i18n::tr("oauth_waiting"), true));
        return Handled::Continue;
    }

    let params = parse_query(query);
    if get(&params, "state") != Some(expected_state) {
        respond(&mut stream, "400 Bad Request", "text/plain", &i18n::tr("oauth_error"));
        return Handled::Continue;
    }
    if let Some(err) = get(&params, "error") {
        respond(&mut stream, "200 OK", "text/plain", &i18n::tr("oauth_error"));
        let desc = get(&params, "error_description").unwrap_or(err).to_string();
        return Handled::Done(Err(desc));
    }
    match get(&params, "access_token") {
        Some(token) if !token.is_empty() => {
            respond(&mut stream, "200 OK", "text/plain", &i18n::tr("oauth_success"));
            Handled::Done(Ok(TokenResponse { access_token: token.to_string(), refresh_token: None, expires_in: None }))
        }
        _ => {
            respond(&mut stream, "400 Bad Request", "text/plain", &i18n::tr("oauth_error"));
            Handled::Continue
        }
    }
}

/// ブラウザ方式でログインし、アクセストークンを返す
pub fn browser_login(client_id: &str, redirect_uri: &str, cancel: &AtomicBool) -> Result<TokenResponse, String> {
    let (port, _path) = parse_redirect(redirect_uri)?;
    let listeners: Vec<TcpListener> = [format!("127.0.0.1:{port}"), format!("[::1]:{port}")]
        .iter()
        .filter_map(|addr| TcpListener::bind(addr).ok())
        .collect();
    if listeners.is_empty() {
        return Err(i18n::trf("port_in_use", &[("port", &port.to_string())]));
    }
    for l in &listeners {
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
    }

    let state = random_state();
    let url = format!(
        "{AUTH_BASE}/authorize?response_type=token&client_id={}&redirect_uri={}&scope={}&state={}&force_verify=true",
        percent_encode(client_id),
        percent_encode(redirect_uri),
        percent_encode(SCOPES),
        state
    );
    platform::open(&url);

    wait_for_token(&listeners, &state, cancel, Instant::now() + LOGIN_TIMEOUT)
}

fn wait_for_token(
    listeners: &[TcpListener],
    state: &str,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<TokenResponse, String> {
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err(i18n::tr("login_cancelled"));
        }
        let mut accepted = false;
        for l in listeners {
            match l.accept() {
                Ok((stream, _)) => {
                    accepted = true;
                    if let Handled::Done(result) = handle(stream, state) {
                        return result;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => log::debug!("accept error: {e}"),
            }
        }
        if !accepted {
            std::thread::sleep(Duration::from_millis(60));
        }
    }
    Err("timeout".into())
}

/// デバイスコード方式でログインする。on_code にユーザーコードと URL が渡される
pub fn device_login(
    api: &Api,
    client_id: &str,
    cancel: &AtomicBool,
    on_code: impl FnOnce(String, String),
) -> Result<TokenResponse, String> {
    let start = api.device_start(client_id).map_err(|e| e.to_string())?;
    platform::open(&start.verification_uri);
    on_code(start.user_code.clone(), start.verification_uri.clone());

    let mut interval = Duration::from_secs(start.interval.max(1));
    let deadline = Instant::now() + Duration::from_secs(start.expires_in.max(60));
    while Instant::now() < deadline {
        let wake = Instant::now() + interval;
        while Instant::now() < wake {
            if cancel.load(Ordering::Relaxed) {
                return Err(i18n::tr("login_cancelled"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        match api.device_poll(client_id, &start.device_code) {
            Ok(DevicePoll::Done(t)) => return Ok(t),
            Ok(DevicePoll::Pending) => {}
            Ok(DevicePoll::SlowDown) => interval += Duration::from_secs(5),
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("timeout".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_parsing() {
        assert_eq!(parse_redirect("http://localhost").unwrap(), (80, "/".into()));
        assert_eq!(parse_redirect("http://localhost:3000/cb").unwrap(), (3000, "/cb".into()));
        assert!(parse_redirect("https://example.com").is_err());
    }

    #[test]
    fn query_roundtrip() {
        let enc = percent_encode("http://localhost user:read");
        assert_eq!(enc, "http%3A%2F%2Flocalhost%20user%3Aread");
        assert_eq!(percent_decode(&enc), "http://localhost user:read");
        let q = parse_query("access_token=abc&scope=user%3Aread%3Afollows&state=xyz");
        assert_eq!(get(&q, "access_token"), Some("abc"));
        assert_eq!(get(&q, "scope"), Some("user:read:follows"));
        assert_eq!(percent_decode("100%"), "100%");
    }
    fn request(port: u16, path: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn local_callback_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let cancel = AtomicBool::new(false);
        let client = std::thread::spawn(move || {
            // リダイレクト先のページ → 不正な state → 正しいトークン の順にアクセス
            let page = request(port, "/");
            assert!(page.contains("__cc_oauth_callback"));
            let bad = request(port, "/__cc_oauth_callback?access_token=evil&state=wrong");
            assert!(bad.starts_with("HTTP/1.1 400"));
            let ok = request(port, "/__cc_oauth_callback?access_token=tok123&scope=user%3Aread%3Afollows&state=S1&token_type=bearer");
            assert!(ok.starts_with("HTTP/1.1 200"));
        });
        let result = wait_for_token(&[listener], "S1", &cancel, Instant::now() + Duration::from_secs(10));
        client.join().unwrap();
        assert_eq!(result.unwrap().access_token, "tok123");
    }

    #[test]
    fn local_callback_server_reports_denial() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let cancel = AtomicBool::new(false);
        let client = std::thread::spawn(move || {
            request(port, "/__cc_oauth_callback?error=access_denied&error_description=The+user+denied&state=S2");
        });
        let result = wait_for_token(&[listener], "S2", &cancel, Instant::now() + Duration::from_secs(10));
        client.join().unwrap();
        assert_eq!(result.unwrap_err(), "The user denied");
    }
}
