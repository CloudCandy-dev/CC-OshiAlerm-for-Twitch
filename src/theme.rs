//! テーマ（配色）の読み込みと適用
//!
//! ライト・ダーク・さくらは exe に内蔵。データフォルダの themes/*.json5 で追加・上書きできる。
//! "system" を選ぶと Windows のアプリモード（ライト/ダーク）に追従する。

use std::collections::HashMap;
use serde::Deserialize;
use slint::{Color, ComponentHandle};

use crate::{i18n, paths, platform, MainWindow, Theme};

pub const SYSTEM_THEME_ID: &str = "system";

const BUILTIN: &[(&str, &str)] = &[
    ("light", include_str!("../assets/themes/light.json5")),
    ("dark", include_str!("../assets/themes/dark.json5")),
    ("sakura", include_str!("../assets/themes/sakura.json5")),
];

#[derive(Clone, Deserialize)]
pub struct ThemeDef {
    #[serde(skip)]
    pub id: String,
    #[serde(default, rename = "displayName")]
    pub display_name: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub dark: bool,
    #[serde(default)]
    pub colors: HashMap<String, String>,
}

impl ThemeDef {
    /// 言語ファイルに theme_<id> があればそれを、なければファイル内の表示名を使う
    pub fn label(&self) -> String {
        if let Some(t) = i18n::tr_has(&format!("theme_{}", self.id)) {
            return t;
        }
        if !self.display_name.is_empty() { self.display_name.clone() } else if !self.name.is_empty() { self.name.clone() } else { self.id.clone() }
    }
}

fn parse(id: &str, text: &str) -> Option<ThemeDef> {
    let mut def: ThemeDef = json5::from_str(text).ok()?;
    def.id = id.to_string();
    Some(def)
}

/// 選択肢の一覧（先頭は「システムに合わせる」用に None）
pub fn available() -> Vec<ThemeDef> {
    let mut themes: Vec<ThemeDef> = BUILTIN.iter().filter_map(|(id, t)| parse(id, t)).collect();
    if let Ok(entries) = std::fs::read_dir(&paths::get().themes_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json5") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            match std::fs::read_to_string(&path).ok().and_then(|t| parse(id, &t)) {
                Some(def) => {
                    if let Some(existing) = themes.iter_mut().find(|t| t.id == def.id) {
                        *existing = def;
                    } else {
                        themes.push(def);
                    }
                }
                None => log::warn!("テーマファイルを読み込めませんでした: {}", path.display()),
            }
        }
    }
    themes
}

pub fn resolve(id: &str) -> ThemeDef {
    let themes = available();
    let target = if id == SYSTEM_THEME_ID {
        if platform::system_prefers_dark() { "dark" } else { "light" }
    } else {
        id
    };
    themes
        .iter()
        .find(|t| t.id == target)
        .or_else(|| themes.iter().find(|t| t.id == "light"))
        .cloned()
        .unwrap_or_else(|| parse("light", BUILTIN[0].1).expect("builtin theme"))
}

pub fn apply(ui: &MainWindow, def: &ThemeDef, font_family: &str) {
    let t = ui.global::<Theme>();
    let base = parse(if def.dark { "dark" } else { "light" }, if def.dark { BUILTIN[1].1 } else { BUILTIN[0].1 })
        .expect("builtin theme");
    let get = |key: &str| -> Color {
        def.colors
            .get(key)
            .and_then(|s| parse_color(s))
            .or_else(|| base.colors.get(key).and_then(|s| parse_color(s)))
            .unwrap_or(Color::from_rgb_u8(255, 0, 255))
    };
    t.set_primary(get("primary"));
    t.set_primary_light(get("primaryLight"));
    t.set_primary_dark(get("primaryDark"));
    t.set_background(get("background"));
    t.set_surface(get("surface"));
    t.set_surface_hover(get("surfaceHover"));
    t.set_border(get("border"));
    t.set_border_light(get("borderLight"));
    t.set_text(get("text"));
    t.set_text_secondary(get("textSecondary"));
    t.set_text_on_primary(get("textOnPrimary"));
    t.set_success(get("success"));
    t.set_error(get("error"));
    t.set_warning(get("warning"));
    t.set_shadow(get("shadow"));
    t.set_muted(get("muted"));
    t.set_overlay(get("overlay"));
    if !font_family.trim().is_empty() {
        t.set_font_family(font_family.trim().into());
    }
}

/// "#RGB" "#RRGGBB" "#RRGGBBAA" "rgb(r,g,b)" "rgba(r,g,b,a)" を解釈する
pub fn parse_color(s: &str) -> Option<Color> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#') {
        let v = |i: usize, len: usize| u8::from_str_radix(&hex[i..i + len], 16).ok();
        return match hex.len() {
            3 => Some(Color::from_rgb_u8(v(0, 1)? * 17, v(1, 1)? * 17, v(2, 1)? * 17)),
            6 => Some(Color::from_rgb_u8(v(0, 2)?, v(2, 2)?, v(4, 2)?)),
            8 => Some(Color::from_argb_u8(v(6, 2)?, v(0, 2)?, v(2, 2)?, v(4, 2)?)),
            _ => None,
        };
    }
    let inner = s.strip_prefix("rgba(").or_else(|| s.strip_prefix("rgb("))?.strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    let c = |i: usize| parts.get(i).and_then(|p| p.parse::<f32>().ok());
    let (r, g, b) = (c(0)?, c(1)?, c(2)?);
    let a = if parts.len() > 3 { c(3)? } else { 1.0 };
    Some(Color::from_argb_u8((a.clamp(0.0, 1.0) * 255.0).round() as u8, r as u8, g as u8, b as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_colors() {
        assert_eq!(parse_color("#00B8D4"), Some(Color::from_rgb_u8(0, 0xB8, 0xD4)));
        assert_eq!(parse_color("#fff"), Some(Color::from_rgb_u8(255, 255, 255)));
        assert_eq!(parse_color("rgba(0, 184, 212, 0.1)").map(|c| c.alpha()), Some(26));
        assert!(parse_color("blue").is_none());
    }

    #[test]
    fn builtin_themes_parse() {
        for (id, text) in BUILTIN {
            let t = parse(id, text).expect(id);
            for key in ["primary", "background", "surface", "text", "muted", "overlay"] {
                assert!(t.colors.get(key).and_then(|c| parse_color(c)).is_some(), "{id}: {key}");
            }
        }
    }
}
