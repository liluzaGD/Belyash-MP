use std::{
    env, fs,
    path::{Path, PathBuf},
};

use crate::playback::Repeat;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub(crate) mod tokens;

/// Logical pixels before the Windows display scale is applied.
/// Keep the same reading sizes in compact windows. Adjust spacing instead.
pub mod type_size {
    use gpui::{Pixels, px};

    pub const META: Pixels = px(14.);
    pub const CONTROL: Pixels = px(15.);
    pub const BODY: Pixels = px(16.);
    pub const LEAD: Pixels = px(18.);
    pub const SECTION: Pixels = px(22.);
    pub const PAGE: Pixels = px(28.);
    pub const DISPLAY: Pixels = px(40.);
}

pub const SWATCHES: [(u32, &str); 9] = [
    (tokens::BRAND_BLUE, "Лазурный"),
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
    pub prefer_explicit: bool,
    pub shuffle: bool,
    pub repeat: Repeat,
    // Keep the last audible level when the user mutes the player.
    pub volume_percent: u8,
    pub muted: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            light: false,
            accent: SWATCHES[0].0,
            winter: true,
            prefer_explicit: true,
            shuffle: false,
            repeat: Repeat::None,
            volume_percent: 75,
            muted: false,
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
    pub fn volume_level(self) -> f64 {
        if self.muted {
            0.
        } else {
            f64::from(self.volume_percent.clamp(1, 100)) / 100.
        }
    }

    pub fn remember_volume(&mut self, level: f64) {
        let percent = (level.clamp(0., 1.) * 100.).round() as u8;
        self.muted = percent == 0;
        if !self.muted {
            self.volume_percent = percent;
        }
    }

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
        let (background, panel, elevated, stroke, text, secondary, muted, disabled, hover, danger) =
            if self.light {
                (
                    0xffffff, 0xf6f6f7, 0xe9eaed, 0xd4d5da, 0x131313, 0x353535, 0x57595f, 0x75767b,
                    0xdfe1e6, 0xa62225,
                )
            } else {
                (
                    tokens::BG_PAGE,
                    tokens::BG_SURFACE,
                    tokens::BG_ELEV,
                    tokens::BG_DIVIDER,
                    tokens::FG_PRIMARY,
                    tokens::FG_SECONDARY,
                    tokens::FG_TERTIARY,
                    tokens::FG_MUTED,
                    0x262626,
                    tokens::ALERT_FG,
                )
            };
        let accent = self.accent;
        let standard = accent == tokens::BRAND_BLUE && !self.light;
        // Exact user color for the swatch and progress, contrast-adjusted for text.
        let ink = if luminance(accent) > 0.179 {
            0x000000
        } else {
            0xffffff
        };
        let mut mark = if standard {
            tokens::BRAND_BLUE_LIGHT
        } else {
            accent
        };
        for _ in 0..12 {
            if contrast(mark, elevated) >= 5.2 && contrast(mark, mix(panel, mark, 0.12)) >= 4.5 {
                break;
            }
            mark = mix(mark, text, 0.12);
        }
        Palette {
            background,
            panel,
            elevated,
            stroke,
            text,
            secondary,
            muted,
            disabled,
            hover,
            danger,
            accent,
            ink,
            mark,
            action: if self.light {
                tokens::ACTION_FG
            } else {
                tokens::ACTION_BG
            },
            on_action: if self.light {
                tokens::ACTION_BG
            } else {
                tokens::ACTION_FG
            },
            action_hover: if self.light { 0x333333 } else { 0xd4d4d4 },
            active_bg: mix(panel, mark, 0.12),
            active_border: mix(panel, mark, 0.45),
            tonal: if standard {
                tokens::BRAND_BLUE_DEEP
            } else {
                mix(panel, mark, 0.18)
            },
            on_tonal: if standard {
                tokens::BRAND_BLUE_SOFT
            } else {
                mark
            },
            tint: mix(panel, accent, 0.14),
            tint_hover: mix(panel, accent, 0.23),
            progress: if contrast(accent, stroke) >= 3. {
                accent
            } else {
                mark
            },
            selection: mix(elevated, mark, 0.33),
            warning: if self.light {
                0xffe6e3
            } else {
                mix(panel, tokens::DANGER_BG, 0.25)
            },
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
    pub action: u32,
    pub on_action: u32,
    pub action_hover: u32,
    pub elevated: u32,
    pub secondary: u32,
    pub active_bg: u32,
    pub active_border: u32,
    pub tonal: u32,
    pub on_tonal: u32,
    pub progress: u32,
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
                assert!(contrast(p.mark, p.active_bg) >= 4.5);
                assert_eq!(p.active_bg, mix(p.panel, p.mark, 0.12));
                assert_eq!(p.active_border, mix(p.panel, p.mark, 0.45));
                assert!(contrast(p.ink, p.accent) > 4.5);
            }
        }
    }
    #[test]
    fn existing_settings_keep_colors_and_enable_the_winter_calendar() {
        let prefs: Settings = serde_json::from_str(r#"{"light":true,"accent":123456}"#).unwrap();
        assert!(prefs.light && prefs.winter && !prefs.shuffle);
        assert!(prefs.prefer_explicit);
        assert_eq!(prefs.accent, 123456);
        assert_eq!(prefs.repeat, Repeat::None);
        assert_eq!(prefs.volume_level(), 0.75);
    }

    #[test]
    fn volume_and_mute_survive_reopening() {
        let reopen = |prefs: Settings| -> Settings {
            serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap()
        };
        for level in [0.01, 0.23, 0.75, 1.0] {
            let mut prefs = Settings::default();
            prefs.remember_volume(level);
            let mut reopened = reopen(prefs);
            assert_eq!(reopened.volume_level(), level);
            reopened.remember_volume(0.);
            let mut muted = reopen(reopened);
            assert_eq!(muted.volume_level(), 0.);
            muted.muted = false;
            assert_eq!(muted.volume_level(), level);
            muted.remember_volume(0.);
            muted.remember_volume(0.42);
            assert_eq!(reopen(muted).volume_level(), 0.42);
        }
    }

    #[test]
    fn default_theme_keeps_actions_distinct_from_the_accent() {
        let p = Settings::default().palette();
        assert_eq!((p.background, p.panel, p.elevated), (0, 0x131313, 0x1f1f1f));
        assert_eq!((p.action, p.on_action), (0xffffff, 0x131313));
        assert_eq!((p.progress, p.mark), (0x0f98d9, 0x8bceff));
        for light in [true, false] {
            let p = Settings {
                light,
                ..Settings::default()
            }
            .palette();
            assert!(contrast(p.action, p.on_action) >= 4.5);
            assert!(contrast(p.mark, p.active_bg) >= 4.5);
            assert!(contrast(p.muted, p.elevated) >= 4.5);
        }
    }

    #[test]
    fn settings_roundtrip() {
        let dir = env::temp_dir().join(format!("belyash-mp-prefs-test-{}", std::process::id()));
        Settings::default().write_to(&dir).unwrap();
        let prefs = Settings {
            light: true,
            accent: 0x165ca1,
            winter: false,
            prefer_explicit: false,
            shuffle: true,
            repeat: Repeat::Audio,
            volume_percent: 37,
            muted: true,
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
