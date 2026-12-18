use std::{
    env, fs,
    path::{Path, PathBuf},
};

use crate::playback::Repeat;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const SWATCHES: [(u32, &str); 8] = [
    (0xcbb7ff, "Сиреневый"),
    (0x84b0ff, "Синий"),
    (0x54d7ef, "Голубой"),
    (0x62ddb1, "Мятный"),
    (0xb7dc67, "Лаймовый"),
    (0xffbf68, "Оранжевый"),
    (0xff858b, "Коралловый"),
    (0xf39bd5, "Розовый"),
];

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub light: bool,
    pub accent: u32,
    pub winter: bool,
    pub shuffle: bool,
    pub repeat: Repeat,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            light: false,
            accent: SWATCHES[0].0,
            winter: true,
            shuffle: false,
            repeat: Repeat::None,
        }
    }
}

pub fn app_dir() -> Result<PathBuf> {
    let local = PathBuf::from(env::var_os("LOCALAPPDATA").context("LOCALAPPDATA недоступна")?);
    Ok(profile_path(&local))
}

fn profile_path(local: &Path) -> PathBuf {
    let current = local.join(crate::brand::SHORT_NAME);
    [
        current.clone(),
        local.join("VkMusicDesktop"),
        local.join("BVM"),
    ]
    .into_iter()
    .find(|path| path.is_dir())
    .unwrap_or(current)
}

impl Settings {
    pub fn load() -> Self {
        app_dir()
            .ok()
            .and_then(|path| fs::read(path.join("settings.json")).ok())
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .filter(|s| s.accent <= 0xffffff)
            .unwrap_or_default()
    }

    pub fn save(self) -> Result<()> {
        self.write_to(&app_dir()?)
    }

    fn write_to(self, folder: &Path) -> Result<()> {
        fs::create_dir_all(folder)?;
        let tmp = folder.join(format!("settings-{}.tmp", std::process::id()));
        fs::write(&tmp, serde_json::to_vec_pretty(&self)?)?;
        fs::rename(tmp, folder.join("settings.json"))?;
        Ok(())
    }

    pub fn palette(self) -> Palette {
        let (background, panel, stroke, text, muted, disabled, hover, danger) = if self.light {
            (
                0xffffff, 0xf5f6fa, 0xdfe1e9, 0x191a23, 0x575c6c, 0x85899a, 0xeff0f5, 0xb51e41,
            )
        } else {
            (
                0x000000, 0x15151a, 0x30313c, 0xf6f4ff, 0xb2b1c2, 0x808196, 0x282932, 0xffa1b5,
            )
        };
        let accent = self.accent;
        // Keep the user's exact button color. Derive a legible shade for links and sliders.
        let ink = if luminance(accent) > 0.179 {
            0x000000
        } else {
            0xffffff
        };
        let mut mark = accent;
        for _ in 0..12 {
            if contrast(mark, panel) >= 5.2 {
                break;
            }
            mark = mix(mark, text, 0.12);
        }
        Palette {
            background,
            panel,
            stroke,
            text,
            muted,
            disabled,
            hover,
            danger,
            accent,
            ink,
            mark,
            tint: mix(panel, mark, 0.14),
            tint_hover: mix(panel, mark, 0.23),
            selection: mix(background, mark, 0.33),
            accent_hover: mix(accent, if ink == 0xffffff { 0 } else { 0xffffff }, 0.18),
            gradient_start: mix(panel, mark, 0.16),
            gradient_end: mix(panel, mark, 0.62),
            warning: mix(panel, danger, 0.12),
        }
    }
}

pub fn parse_hex(text: &str) -> Option<u32> {
    let text = text.trim();
    let hex = text.strip_prefix('#').unwrap_or(text);
    if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

fn mix(a: u32, b: u32, weight: f64) -> u32 {
    let part = |shift: u32| {
        let x = f64::from((a >> shift) & 255);
        let y = f64::from((b >> shift) & 255);
        (x + (y - x) * weight).round() as u32
    };
    (part(16) << 16) | (part(8) << 8) | part(0)
}

fn luminance(color: u32) -> f64 {
    let part = |shift: u32| {
        let x = f64::from((color >> shift) & 255) / 255.;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
}

fn contrast(a: u32, b: u32) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub background: u32,
    pub panel: u32,
    pub stroke: u32,
    pub text: u32,
    pub muted: u32,
    pub disabled: u32,
    pub hover: u32,
    pub danger: u32,
    pub accent: u32,
    pub ink: u32,
    pub mark: u32,
    pub tint: u32,
    pub tint_hover: u32,
    pub selection: u32,
    pub accent_hover: u32,
    pub gradient_start: u32,
    pub gradient_end: u32,
    pub warning: u32,
}

impl gpui::Global for Palette {}

pub fn palette(cx: &gpui::App) -> Palette {
    *cx.global::<Palette>()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_selection_preserves_existing_sessions() {
        let root = env::temp_dir().join(format!("belyash-mp-profile-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let current = root.join("Belyash MP");
        let previous = root.join("BVM");
        assert_eq!(profile_path(&root), current);
        fs::create_dir(&previous).unwrap();
        assert_eq!(profile_path(&root), previous);
        fs::create_dir(&current).unwrap();
        assert_eq!(profile_path(&root), current);
        fs::remove_dir(current).unwrap();
        fs::remove_dir(previous).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn custom_colors_are_checked_and_readable() {
        assert_eq!(parse_hex(" #01fAcE "), Some(0x01face));
        assert_eq!(parse_hex("000000"), Some(0));
        for invalid in ["#", "zzzzzz", "123", "11223344", "-10000", "ffffff!"] {
            assert!(parse_hex(invalid).is_none());
        }
        for light in [true, false] {
            for accent in SWATCHES
                .map(|s| s.0)
                .into_iter()
                .chain([0, 0xffffff, 0x101116, 0x777777, 0xf5f6fa])
            {
                let p = Settings {
                    light,
                    accent,
                    ..Default::default()
                }
                .palette();
                assert!(contrast(p.mark, p.panel) > 4.5);
                assert!(contrast(p.mark, p.background) > 4.5);
                assert!(contrast(p.ink, p.accent) > 4.5);
            }
        }
    }
    #[test]
    fn existing_settings_keep_colors_and_enable_the_winter_calendar() {
        let prefs: Settings = serde_json::from_str(r#"{"light":true,"accent":123456}"#).unwrap();
        assert!(prefs.light && prefs.winter && !prefs.shuffle);
        assert_eq!(prefs.accent, 123456);
        assert_eq!(prefs.repeat, Repeat::None);
    }

    #[test]
    fn settings_roundtrip() {
        let dir = env::temp_dir().join(format!("belyash-mp-prefs-test-{}", std::process::id()));
        Settings::default().write_to(&dir).unwrap();
        let prefs = Settings {
            light: true,
            accent: 0x165ca1,
            winter: false,
            shuffle: true,
            repeat: Repeat::Audio,
        };
        prefs.write_to(&dir).unwrap();
        let path = dir.join("settings.json");
        assert_eq!(
            serde_json::from_slice::<Settings>(&fs::read(&path).unwrap()).unwrap(),
            prefs
        );
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
