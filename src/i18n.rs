//! 多言語対応
//!
//! 日本語・英語は exe に内蔵。データフォルダの languages/*.json5 を置くと
//! 言語を追加したり、内蔵の文言を上書きしたりできる。

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

use crate::paths;

const BUILTIN: &[(&str, &str)] = &[
    ("ja", include_str!("../assets/languages/ja.json5")),
    ("en", include_str!("../assets/languages/en.json5")),
];

#[derive(Clone)]
pub struct LangInfo {
    pub id: String,
    pub name: String,
}

struct Lang {
    info: LangInfo,
    strings: HashMap<String, String>,
}

struct State {
    langs: Vec<Lang>,
    current: usize,
}

static STATE: OnceLock<RwLock<State>> = OnceLock::new();

fn parse(text: &str) -> Option<HashMap<String, String>> {
    let value: HashMap<String, serde_json::Value> = json5::from_str(text).ok()?;
    Some(
        value
            .into_iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
            .collect(),
    )
}

fn load_all() -> Vec<Lang> {
    let mut langs: Vec<Lang> = Vec::new();
    let mut add = |id: String, strings: HashMap<String, String>| {
        if let Some(existing) = langs.iter_mut().find(|l| l.info.id == id) {
            existing.strings.extend(strings);
            if let Some(n) = existing.strings.get("__displayName") {
                existing.info.name = n.clone();
            }
        } else {
            let name = strings.get("__displayName").cloned().unwrap_or_else(|| id.clone());
            langs.push(Lang { info: LangInfo { id, name }, strings });
        }
    };

    for (id, text) in BUILTIN {
        if let Some(map) = parse(text) {
            add(id.to_string(), map);
        }
    }

    if let Ok(entries) = std::fs::read_dir(&paths::get().languages_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json5") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()).map(str::to_string) else { continue };
            match std::fs::read_to_string(&path).ok().and_then(|t| parse(&t)) {
                Some(map) => add(id, map),
                None => log::warn!("言語ファイルを読み込めませんでした: {}", path.display()),
            }
        }
    }
    langs
}

pub fn init(lang_id: &str) {
    let langs = load_all();
    let current = langs.iter().position(|l| l.info.id == lang_id).unwrap_or(0);
    let _ = STATE.set(RwLock::new(State { langs, current }));
}

fn state() -> &'static RwLock<State> {
    STATE.get_or_init(|| RwLock::new(State { langs: load_all(), current: 0 }))
}

pub fn available() -> Vec<LangInfo> {
    state().read().unwrap().langs.iter().map(|l| l.info.clone()).collect()
}

pub fn set_language(id: &str) {
    let mut s = state().write().unwrap();
    if let Some(i) = s.langs.iter().position(|l| l.info.id == id) {
        s.current = i;
    }
}

pub fn current_id() -> String {
    let s = state().read().unwrap();
    s.langs[s.current].info.id.clone()
}

/// 現在の言語 → 英語 → 日本語 → キーそのもの の順で探す
pub fn tr(key: &str) -> String {
    let s = state().read().unwrap();
    if let Some(v) = s.langs.get(s.current).and_then(|l| l.strings.get(key)) {
        return v.clone();
    }
    for fallback in ["en", "ja"] {
        if let Some(v) = s.langs.iter().find(|l| l.info.id == fallback).and_then(|l| l.strings.get(key)) {
            return v.clone();
        }
    }
    key.to_string()
}

pub fn tr_has(key: &str) -> Option<String> {
    let s = state().read().unwrap();
    s.langs.get(s.current).and_then(|l| l.strings.get(key)).cloned()
}

/// `{name}` 形式のプレースホルダを置き換える
pub fn trf(key: &str, args: &[(&str, &str)]) -> String {
    let mut text = tr(key);
    for (k, v) in args {
        text = text.replace(&format!("{{{k}}}"), v);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_languages_have_same_keys() {
        let ja = parse(BUILTIN[0].1).unwrap();
        let en = parse(BUILTIN[1].1).unwrap();
        let mut missing: Vec<_> = ja.keys().filter(|k| !en.contains_key(*k)).collect();
        missing.extend(en.keys().filter(|k| !ja.contains_key(*k)));
        assert!(missing.is_empty(), "keys missing in one language: {missing:?}");
    }

    #[test]
    fn ui_keys_exist() {
        let ja = parse(BUILTIN[0].1).unwrap();
        let ui = [
            include_str!("../ui/app.slint"),
            include_str!("../ui/settings.slint"),
        ];
        for src in ui {
            for part in src.split("I18n.t(\"").skip(1) {
                let key = part.split('"').next().unwrap();
                assert!(ja.contains_key(key), "missing i18n key: {key}");
            }
        }
    }
}
