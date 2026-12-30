use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
#[cfg(test)]
use std::sync::Condvar;
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use rune::text::{InstalledFamily, installed_families};
use rune::{
    Chord, Color, El, Family, Icon, Key, Orientation, ScrollSpec, TextEdit, TextStyle, Tx, col, el,
    icon, rich, row, text, text_input,
};
use rune_kit::syntax::{Highlighter, SyntaxTheme};
use rune_kit::{
    Button, ButtonVariant, Combobox, ComboboxOption, ComboboxState, ControlSize, IconButton,
    IconButtonVariant, Keybind, KeybindVariant, Kit, Loader, Placement, ScrollBar, glyphs,
};

use crate::State;
use crate::default_editor::{DefaultEditorError, DefaultEditorStatus};
use crate::folder_tree::SidebarMode;
use crate::i18n::{
    Language, default_editor_error_message, shortcut_clear_label, shortcut_conflict_message,
    shortcut_conflict_replace_label, shortcut_conflict_swap_label, shortcut_instructions,
    shortcut_invalid_key_message, shortcut_recording_label, shortcut_reset_label, strings,
    theme_preset_name,
};
use crate::shortcuts::{ShortcutAction, ShortcutConfig};
use crate::ui::{subtle_horizontal_rule, subtle_vertical_rule, surface};
use crate::worker::{SingleThreadWorker, WorkerFlushHandle, WorkerPolicy};

pub const BUNDLED_BASE_LATIN_FONT: &str = "Inter";
pub const BUNDLED_CODE_FONT: &str = "Geist Mono";

#[cfg(target_os = "windows")]
pub const DEFAULT_BASE_FONT: &str = "Inter, \"Microsoft YaHei UI\", \"Segoe UI\", sans-serif";
#[cfg(target_os = "windows")]
pub const DEFAULT_CODE_FONT: &str = "\"Geist Mono\", \"Microsoft YaHei UI\", ui-monospace";

#[cfg(target_os = "macos")]
pub const DEFAULT_BASE_FONT: &str = "Inter, \"PingFang SC\", \"Hiragino Sans GB\", sans-serif";
#[cfg(target_os = "macos")]
pub const DEFAULT_CODE_FONT: &str = "\"Geist Mono\", \"PingFang SC\", ui-monospace";

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub const DEFAULT_BASE_FONT: &str =
    "Inter, \"Noto Sans CJK SC\", \"Source Han Sans SC\", sans-serif";
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub const DEFAULT_CODE_FONT: &str = "\"Geist Mono\", \"Noto Sans CJK SC\", ui-monospace";

const BUNDLED_FONT_BYTES: &[&[u8]] = &[include_bytes!("../assets/fonts/GeistMono[wght].ttf")];

static BUNDLED_FONTS_REGISTERED: Once = Once::new();

/// Registers the bundled monospace font (`Geist Mono`) once per process.
///
/// `Inter` stays supplied by `rune`'s built-in font collection so `AppSpec::fonts` can remain
/// empty and multi-window runtimes keep using `SharedDefaultFonts`. CJK text falls back to
/// platform-native system fonts.
pub fn register_bundled_fonts() {
    BUNDLED_FONTS_REGISTERED.call_once(|| {
        for bytes in BUNDLED_FONT_BYTES {
            let families = rune::text::add_font(*bytes);
            debug_assert!(!families.is_empty(), "bundled font failed to register");
        }
    });
}

pub static SETTINGS_ICON: Icon = Icon {
    name: "mdx-settings-gear",
    view: 24.0,
    body: concat!(
        r#"<circle cx="12" cy="12" r="3" stroke="currentColor" stroke-width="1.8"/>"#,
        r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
    ),
};

static APPEARANCE_ICON: Icon = Icon {
    name: "mdx-appearance",
    view: 16.0,
    body: concat!(
        r#"<circle cx="8" cy="8" r="5.75" stroke="currentColor" stroke-width="1.35"/>"#,
        r#"<path d="M8 2.25A5.75 5.75 0 0 1 8 13.75Z" fill="currentColor"/>"#,
    ),
};

static GENERAL_ICON: Icon = Icon {
    name: "mdx-general",
    view: 16.0,
    body: concat!(
        r#"<path d="M2.5 4.75h11M2.5 11.25h11" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
        r#"<circle cx="5.5" cy="4.75" r="1.5" fill="currentColor"/>"#,
        r#"<circle cx="10.5" cy="11.25" r="1.5" fill="currentColor"/>"#,
    ),
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Light,
    Dark,
    System,
}

impl Theme {
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::Light => false,
            Self::Dark => true,
            Self::System => system_dark,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemePreset {
    #[default]
    Light,
    Dark,
    Sepia,
    Nord,
    SolarizedLight,
    SolarizedDark,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemePalette {
    pub page: Color,
    pub bg_base: Color,
    pub layer_01: Color,
    pub layer_02: Color,
    pub text_base: Color,
    pub text_muted: Color,
    pub text_faint: Color,
    pub text_accent: Color,
    pub border_base: Color,
    pub border_muted: Color,
    pub border_focus: Color,
    pub icon_faint: Color,
    pub danger_fg: Color,
    pub danger_border: Color,
    pub warning_fg: Color,
    pub warning_border: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AlertTokens {
    pub accent_hex: &'static str,
    pub fg_hex: &'static str,
    pub bg_css: &'static str,
    pub bg_alpha: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportThemeTokens {
    pub bg: &'static str,
    pub surface: &'static str,
    pub fg: &'static str,
    pub fg_muted: &'static str,
    pub border: &'static str,
    pub soft_fill: &'static str,
    pub code_bg: &'static str,
    pub inline_code_bg: &'static str,
    pub link: &'static str,
    pub quote_border: &'static str,
}

fn hex_color(hex: &str) -> Color {
    rune::color::hex(hex).expect("valid preset hex color")
}

impl ThemePreset {
    pub const ALL: [Self; 6] = [
        Self::Light,
        Self::Dark,
        Self::Sepia,
        Self::Nord,
        Self::SolarizedLight,
        Self::SolarizedDark,
    ];

    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark | Self::Nord | Self::SolarizedDark)
    }

    pub fn from_kit(k: &Kit) -> Self {
        let close = |a: Color, b: Color| {
            (a.r - b.r).abs() < 1e-3 && (a.g - b.g).abs() < 1e-3 && (a.b - b.b).abs() < 1e-3
        };
        for preset in Self::ALL {
            if preset.is_dark() == k.dark && close(k.c.page, preset.native_palette().page) {
                return preset;
            }
        }
        if k.dark { Self::Dark } else { Self::Light }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::Sepia => "sepia",
            Self::Nord => "nord",
            Self::SolarizedLight => "solarized-light",
            Self::SolarizedDark => "solarized-dark",
        }
    }

    pub const fn card_key(self) -> &'static str {
        match self {
            Self::Light => "theme-card-light",
            Self::Dark => "theme-card-dark",
            Self::Sepia => "theme-card-sepia",
            Self::Nord => "theme-card-nord",
            Self::SolarizedLight => "theme-card-solarized-light",
            Self::SolarizedDark => "theme-card-solarized-dark",
        }
    }

    pub const fn sanitize_light(self) -> Self {
        if self.is_dark() { Self::Light } else { self }
    }

    pub const fn sanitize_dark(self) -> Self {
        if self.is_dark() { self } else { Self::Dark }
    }

    pub fn native_palette(self) -> ThemePalette {
        match self {
            Self::Light => {
                let text_base = rune::oklch(0.225, 0.006, 265.0);
                ThemePalette {
                    page: hex_color("#ffffff"),
                    bg_base: hex_color("#ffffff"),
                    layer_01: rune::oklch(0.958, 0.004, 265.0),
                    layer_02: hex_color("#e4e6eb"),
                    text_base,
                    text_muted: hex_color("#52565e"),
                    text_faint: hex_color("#5f646d"),
                    text_accent: hex_color("#175cc0"),
                    border_base: hex_color("#757a82"),
                    border_muted: text_base.alpha(0.56),
                    border_focus: hex_color("#175cc0"),
                    icon_faint: hex_color("#696e77"),
                    danger_fg: hex_color("#b42318"),
                    danger_border: hex_color("#c8372d"),
                    warning_fg: hex_color("#7a4f00"),
                    warning_border: hex_color("#8c5e00"),
                }
            }
            Self::Dark => {
                let text_base = rune::oklch(0.955, 0.003, 265.0);
                ThemePalette {
                    page: rune::oklch(0.185, 0.004, 265.0),
                    bg_base: rune::oklch(0.232, 0.005, 265.0),
                    layer_01: rune::oklch(0.185, 0.004, 265.0),
                    layer_02: hex_color("#28292b"),
                    text_base,
                    text_muted: hex_color("#b2b6bd"),
                    text_faint: hex_color("#9ca1aa"),
                    text_accent: hex_color("#6cb0ff"),
                    border_base: hex_color("#7d818a"),
                    border_muted: text_base.alpha(0.52),
                    border_focus: hex_color("#6cb0ff"),
                    icon_faint: hex_color("#8c919a"),
                    danger_fg: hex_color("#ff8b85"),
                    danger_border: hex_color("#f06b65"),
                    warning_fg: hex_color("#f5c242"),
                    warning_border: hex_color("#d9a326"),
                }
            }
            Self::Sepia => {
                let text_base = hex_color("#33261a");
                ThemePalette {
                    page: hex_color("#f6f0e4"),
                    bg_base: hex_color("#f1e9da"),
                    layer_01: hex_color("#ebe1ce"),
                    layer_02: hex_color("#e3d7c0"),
                    text_base,
                    text_muted: hex_color("#544230"),
                    text_faint: hex_color("#63503d"),
                    text_accent: hex_color("#8e4312"),
                    border_base: hex_color("#7a6854"),
                    border_muted: text_base.alpha(0.60),
                    border_focus: hex_color("#8e4312"),
                    icon_faint: hex_color("#73614d"),
                    danger_fg: hex_color("#9e221b"),
                    danger_border: hex_color("#b5332b"),
                    warning_fg: hex_color("#6e4700"),
                    warning_border: hex_color("#805600"),
                }
            }
            Self::Nord => {
                let text_base = hex_color("#eceff4");
                ThemePalette {
                    page: hex_color("#2e3440"),
                    bg_base: hex_color("#272c36"),
                    layer_01: hex_color("#3b4252"),
                    layer_02: hex_color("#434c5e"),
                    text_base,
                    text_muted: hex_color("#cfd7e3"),
                    text_faint: hex_color("#b8c2d2"),
                    text_accent: hex_color("#98cedc"),
                    border_base: hex_color("#9aa5b8"),
                    border_muted: text_base.alpha(0.60),
                    border_focus: hex_color("#98cedc"),
                    icon_faint: hex_color("#a4afc2"),
                    danger_fg: hex_color("#ffa6a8"),
                    danger_border: hex_color("#f08286"),
                    warning_fg: hex_color("#f2d080"),
                    warning_border: hex_color("#ddb55c"),
                }
            }
            Self::SolarizedLight => {
                let text_base = hex_color("#2f444c");
                ThemePalette {
                    page: hex_color("#fdf6e3"),
                    bg_base: hex_color("#f5eedb"),
                    layer_01: hex_color("#eee8d5"),
                    layer_02: hex_color("#e5dec9"),
                    text_base,
                    text_muted: hex_color("#43565d"),
                    text_faint: hex_color("#4f6269"),
                    text_accent: hex_color("#146296"),
                    border_base: hex_color("#6d7b7f"),
                    border_muted: text_base.alpha(0.64),
                    border_focus: hex_color("#146296"),
                    icon_faint: hex_color("#65757a"),
                    danger_fg: hex_color("#a31f24"),
                    danger_border: hex_color("#b83034"),
                    warning_fg: hex_color("#6e4c00"),
                    warning_border: hex_color("#805a00"),
                }
            }
            Self::SolarizedDark => {
                let text_base = hex_color("#d3dfdf");
                ThemePalette {
                    page: hex_color("#002b36"),
                    bg_base: hex_color("#00252f"),
                    layer_01: hex_color("#073642"),
                    layer_02: hex_color("#0d4452"),
                    text_base,
                    text_muted: hex_color("#b2c5c8"),
                    text_faint: hex_color("#9db3b7"),
                    text_accent: hex_color("#67b8f0"),
                    border_base: hex_color("#7f979c"),
                    border_muted: text_base.alpha(0.58),
                    border_focus: hex_color("#67b8f0"),
                    icon_faint: hex_color("#8aa1a6"),
                    danger_fg: hex_color("#ff958e"),
                    danger_border: hex_color("#f2726b"),
                    warning_fg: hex_color("#f0c24b"),
                    warning_border: hex_color("#d6a52e"),
                }
            }
        }
    }

    pub(crate) const fn alert_tokens(self, alert: crate::rich_md::AlertKind) -> AlertTokens {
        use crate::rich_md::AlertKind;
        match (self, alert) {
            (Self::Light, AlertKind::Note) => AlertTokens {
                accent_hex: "#0969da",
                fg_hex: "#0969da",
                bg_css: "rgba(9, 105, 218, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::Light, AlertKind::Tip) => AlertTokens {
                accent_hex: "#1a7f37",
                fg_hex: "#146c2e",
                bg_css: "rgba(26, 127, 55, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::Light, AlertKind::Important) => AlertTokens {
                accent_hex: "#8250df",
                fg_hex: "#7240cf",
                bg_css: "rgba(130, 80, 223, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::Light, AlertKind::Warning) => AlertTokens {
                accent_hex: "#8a5a00",
                fg_hex: "#825400",
                bg_css: "rgba(138, 90, 0, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::Light, AlertKind::Caution) => AlertTokens {
                accent_hex: "#cf222e",
                fg_hex: "#bf1e29",
                bg_css: "rgba(207, 34, 46, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::Dark, AlertKind::Note) => AlertTokens {
                accent_hex: "#4493f8",
                fg_hex: "#6cb6ff",
                bg_css: "rgba(68, 147, 248, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::Dark, AlertKind::Tip) => AlertTokens {
                accent_hex: "#3fb950",
                fg_hex: "#56d364",
                bg_css: "rgba(63, 185, 80, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::Dark, AlertKind::Important) => AlertTokens {
                accent_hex: "#a371f7",
                fg_hex: "#d2b3ff",
                bg_css: "rgba(163, 113, 247, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::Dark, AlertKind::Warning) => AlertTokens {
                accent_hex: "#d29922",
                fg_hex: "#e3b341",
                bg_css: "rgba(210, 153, 34, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::Dark, AlertKind::Caution) => AlertTokens {
                accent_hex: "#f85149",
                fg_hex: "#ff7b72",
                bg_css: "rgba(248, 81, 73, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::Sepia, AlertKind::Note) => AlertTokens {
                accent_hex: "#0c5ec2",
                fg_hex: "#0a54ad",
                bg_css: "rgba(12, 94, 194, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::Sepia, AlertKind::Tip) => AlertTokens {
                accent_hex: "#176d2f",
                fg_hex: "#14612a",
                bg_css: "rgba(23, 109, 47, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::Sepia, AlertKind::Important) => AlertTokens {
                accent_hex: "#6e3ec8",
                fg_hex: "#6335b8",
                bg_css: "rgba(110, 62, 200, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::Sepia, AlertKind::Warning) => AlertTokens {
                accent_hex: "#7f5200",
                fg_hex: "#764c00",
                bg_css: "rgba(127, 82, 0, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::Sepia, AlertKind::Caution) => AlertTokens {
                accent_hex: "#b51d28",
                fg_hex: "#a81923",
                bg_css: "rgba(181, 29, 40, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::Nord, AlertKind::Note) => AlertTokens {
                accent_hex: "#6cb4ff",
                fg_hex: "#8ec5ff",
                bg_css: "rgba(108, 180, 255, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::Nord, AlertKind::Tip) => AlertTokens {
                accent_hex: "#57cc68",
                fg_hex: "#7ce089",
                bg_css: "rgba(87, 204, 104, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::Nord, AlertKind::Important) => AlertTokens {
                accent_hex: "#b88cff",
                fg_hex: "#d8beff",
                bg_css: "rgba(184, 140, 255, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::Nord, AlertKind::Warning) => AlertTokens {
                accent_hex: "#e3b03b",
                fg_hex: "#f0c869",
                bg_css: "rgba(227, 176, 59, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::Nord, AlertKind::Caution) => AlertTokens {
                accent_hex: "#ff7570",
                fg_hex: "#ffa39e",
                bg_css: "rgba(255, 117, 112, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::SolarizedLight, AlertKind::Note) => AlertTokens {
                accent_hex: "#0b62ca",
                fg_hex: "#0a58b5",
                bg_css: "rgba(11, 98, 202, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::SolarizedLight, AlertKind::Tip) => AlertTokens {
                accent_hex: "#167331",
                fg_hex: "#13662b",
                bg_css: "rgba(22, 115, 49, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::SolarizedLight, AlertKind::Important) => AlertTokens {
                accent_hex: "#7443cf",
                fg_hex: "#6939c2",
                bg_css: "rgba(116, 67, 207, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::SolarizedLight, AlertKind::Warning) => AlertTokens {
                accent_hex: "#845600",
                fg_hex: "#7a4f00",
                bg_css: "rgba(132, 86, 0, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::SolarizedLight, AlertKind::Caution) => AlertTokens {
                accent_hex: "#be1f2a",
                fg_hex: "#b01b25",
                bg_css: "rgba(190, 31, 42, 0.07)",
                bg_alpha: 0.07,
            },
            (Self::SolarizedDark, AlertKind::Note) => AlertTokens {
                accent_hex: "#55a2ff",
                fg_hex: "#7cc0ff",
                bg_css: "rgba(85, 162, 255, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::SolarizedDark, AlertKind::Tip) => AlertTokens {
                accent_hex: "#4ac75c",
                fg_hex: "#68dd78",
                bg_css: "rgba(74, 199, 92, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::SolarizedDark, AlertKind::Important) => AlertTokens {
                accent_hex: "#b082ff",
                fg_hex: "#d4b8ff",
                bg_css: "rgba(176, 130, 255, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::SolarizedDark, AlertKind::Warning) => AlertTokens {
                accent_hex: "#dfa62c",
                fg_hex: "#edc155",
                bg_css: "rgba(223, 166, 44, 0.12)",
                bg_alpha: 0.12,
            },
            (Self::SolarizedDark, AlertKind::Caution) => AlertTokens {
                accent_hex: "#ff6b63",
                fg_hex: "#ff948d",
                bg_css: "rgba(255, 107, 99, 0.12)",
                bg_alpha: 0.12,
            },
        }
    }

    pub const fn export_tokens(self) -> ExportThemeTokens {
        match self {
            Self::Light => ExportThemeTokens {
                bg: "#ffffff",
                surface: "#fafafa",
                fg: "#18181b",
                fg_muted: "#52525b",
                border: "rgba(24, 24, 27, 0.55)",
                soft_fill: "rgba(24, 24, 27, 0.04)",
                code_bg: "rgba(24, 24, 27, 0.036)",
                inline_code_bg: "rgba(24, 24, 27, 0.06)",
                link: "#175cc0",
                quote_border: "rgba(24, 24, 27, 0.55)",
            },
            Self::Dark => ExportThemeTokens {
                bg: "#18181b",
                surface: "#202024",
                fg: "#f4f4f5",
                fg_muted: "#a1a1aa",
                border: "rgba(244, 244, 245, 0.52)",
                soft_fill: "rgba(244, 244, 245, 0.075)",
                code_bg: "rgba(244, 244, 245, 0.09)",
                inline_code_bg: "rgba(244, 244, 245, 0.12)",
                link: "#6cb0ff",
                quote_border: "rgba(244, 244, 245, 0.55)",
            },
            Self::Sepia => ExportThemeTokens {
                bg: "#f6f0e4",
                surface: "#efe6d5",
                fg: "#33261a",
                fg_muted: "#544230",
                border: "rgba(51, 38, 26, 0.58)",
                soft_fill: "rgba(51, 38, 26, 0.05)",
                code_bg: "rgba(51, 38, 26, 0.055)",
                inline_code_bg: "rgba(51, 38, 26, 0.08)",
                link: "#8e4312",
                quote_border: "rgba(142, 67, 18, 0.78)",
            },
            Self::Nord => ExportThemeTokens {
                bg: "#2e3440",
                surface: "#3b4252",
                fg: "#eceff4",
                fg_muted: "#cfd7e3",
                border: "rgba(216, 222, 233, 0.58)",
                soft_fill: "rgba(216, 222, 233, 0.08)",
                code_bg: "#3b4252",
                inline_code_bg: "rgba(216, 222, 233, 0.12)",
                link: "#98cedc",
                quote_border: "rgba(152, 206, 220, 0.72)",
            },
            Self::SolarizedLight => ExportThemeTokens {
                bg: "#fdf6e3",
                surface: "#eee8d5",
                fg: "#2f444c",
                fg_muted: "#43565d",
                border: "rgba(47, 68, 76, 0.62)",
                soft_fill: "rgba(47, 68, 76, 0.05)",
                code_bg: "#eee8d5",
                inline_code_bg: "rgba(47, 68, 76, 0.08)",
                link: "#146296",
                quote_border: "rgba(20, 98, 150, 0.78)",
            },
            Self::SolarizedDark => ExportThemeTokens {
                bg: "#002b36",
                surface: "#073642",
                fg: "#d3dfdf",
                fg_muted: "#b2c5c8",
                border: "rgba(211, 223, 223, 0.56)",
                soft_fill: "rgba(211, 223, 223, 0.075)",
                code_bg: "#073642",
                inline_code_bg: "rgba(211, 223, 223, 0.11)",
                link: "#67b8f0",
                quote_border: "rgba(103, 184, 240, 0.68)",
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsSection {
    #[default]
    Appearance,
    General,
    Shortcuts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DefaultEditorFeedback {
    OpenedSystemSettings,
    Failed(DefaultEditorError),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultEditorUiState {
    pub status: Option<DefaultEditorStatus>,
    pub checking: bool,
    pub setting: bool,
    pub feedback: Option<DefaultEditorFeedback>,
    pub error_details_open: bool,
}

pub const TEXT_SCALE_MIN: f32 = 0.75;
pub const TEXT_SCALE_MAX: f32 = 2.0;
pub const TEXT_SCALE_DEFAULT: f32 = 1.0;
pub const EFFECTIVE_TEXT_SCALE_MIN: f32 = 0.5;
pub const EFFECTIVE_TEXT_SCALE_MAX: f32 = 3.0;
pub const TEXT_SCALE_STEPS: &[f32] = &[0.75, 0.85, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

pub fn sanitize_text_scale(scale: f32) -> f32 {
    if !scale.is_finite() || scale <= 0.0 {
        TEXT_SCALE_DEFAULT
    } else {
        scale.clamp(TEXT_SCALE_MIN, TEXT_SCALE_MAX)
    }
}

pub fn effective_text_scale(system_scale: f32, app_scale: f32) -> f32 {
    let sys = if system_scale.is_finite() && system_scale > 0.0 {
        system_scale
    } else {
        1.0
    };
    let app = sanitize_text_scale(app_scale);
    (sys * app).clamp(EFFECTIVE_TEXT_SCALE_MIN, EFFECTIVE_TEXT_SCALE_MAX)
}

pub fn step_text_scale_up(current: f32) -> f32 {
    let cur = sanitize_text_scale(current);
    TEXT_SCALE_STEPS
        .iter()
        .copied()
        .find(|&step| step > cur + 1e-4)
        .unwrap_or(TEXT_SCALE_MAX)
}

pub fn step_text_scale_down(current: f32) -> f32 {
    let cur = sanitize_text_scale(current);
    TEXT_SCALE_STEPS
        .iter()
        .rev()
        .copied()
        .find(|&step| step < cur - 1e-4)
        .unwrap_or(TEXT_SCALE_MIN)
}

pub const LINE_HEIGHT_MIN: f32 = 1.4;
pub const LINE_HEIGHT_MAX: f32 = 2.0;
pub const LINE_HEIGHT_DEFAULT: f32 = 1.65;
pub const LINE_HEIGHT_STEPS: &[f32] = &[1.4, 1.5, 1.65, 1.8, 1.9, 2.0];

pub fn sanitize_line_height(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(LINE_HEIGHT_MIN, LINE_HEIGHT_MAX)
    } else {
        LINE_HEIGHT_DEFAULT
    }
}

pub fn line_height_scale(value: f32) -> f32 {
    let clamped = sanitize_line_height(value);
    if (clamped - LINE_HEIGHT_DEFAULT).abs() < 1e-4 {
        1.0
    } else {
        clamped / LINE_HEIGHT_DEFAULT
    }
}

pub fn step_line_height_up(current: f32) -> f32 {
    let cur = sanitize_line_height(current);
    LINE_HEIGHT_STEPS
        .iter()
        .copied()
        .find(|&step| step > cur + 1e-4)
        .unwrap_or(LINE_HEIGHT_MAX)
}

pub fn step_line_height_down(current: f32) -> f32 {
    let cur = sanitize_line_height(current);
    LINE_HEIGHT_STEPS
        .iter()
        .rev()
        .copied()
        .find(|&step| step < cur - 1e-4)
        .unwrap_or(LINE_HEIGHT_MIN)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProseWidth {
    Narrow,
    #[default]
    Standard,
    Wide,
    Full,
}

impl ProseWidth {
    pub const ALL: &'static [ProseWidth] = &[Self::Narrow, Self::Standard, Self::Wide, Self::Full];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Narrow => "narrow",
            Self::Standard => "standard",
            Self::Wide => "wide",
            Self::Full => "full",
        }
    }

    pub const fn max_width(self) -> Option<f32> {
        match self {
            Self::Narrow => Some(640.0),
            Self::Standard => Some(760.0),
            Self::Wide => Some(960.0),
            Self::Full => None,
        }
    }

    pub const fn estimation_width(self) -> f32 {
        match self {
            Self::Narrow => 640.0,
            Self::Standard => 760.0,
            Self::Wide => 960.0,
            Self::Full => 1120.0,
        }
    }

    pub fn label(self, lang: Language) -> &'static str {
        let t = strings(lang);
        match self {
            Self::Narrow => t.prose_width_narrow,
            Self::Standard => t.prose_width_standard,
            Self::Wide => t.prose_width_wide,
            Self::Full => t.prose_width_full,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppearanceSettings {
    pub theme: Theme,
    pub light_preset: ThemePreset,
    pub dark_preset: ThemePreset,
    pub language: Language,
    pub base_font: Option<String>,
    pub code_font: Option<String>,
    pub text_scale: f32,
    pub export_css_path: Option<PathBuf>,
    pub prose_width: ProseWidth,
    pub line_height: f32,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            light_preset: ThemePreset::Light,
            dark_preset: ThemePreset::Dark,
            language: Language::default(),
            base_font: None,
            code_font: None,
            text_scale: TEXT_SCALE_DEFAULT,
            export_css_path: None,
            prose_width: ProseWidth::default(),
            line_height: LINE_HEIGHT_DEFAULT,
        }
    }
}

impl AppearanceSettings {
    pub fn active_preset(&self, system_dark: bool) -> ThemePreset {
        if self.theme.is_dark(system_dark) {
            self.dark_preset.sanitize_dark()
        } else {
            self.light_preset.sanitize_light()
        }
    }

    pub fn select_preset(&mut self, preset: ThemePreset) {
        if preset.is_dark() {
            self.theme = Theme::Dark;
            self.dark_preset = preset;
        } else {
            self.theme = Theme::Light;
            self.light_preset = preset;
        }
    }
}

pub const AUTO_SAVE_INTERVAL_MIN_SECS: u64 = 5;
pub const AUTO_SAVE_INTERVAL_MAX_SECS: u64 = 3600;
pub const AUTO_SAVE_INTERVAL_DEFAULT_SECS: u64 = 300;
pub const AUTO_SAVE_INTERVAL_OPTIONS_SECS: &[u64] = &[30, 60, 120, 300, 600];

pub fn sanitize_auto_save_interval_secs(secs: u64) -> u64 {
    if secs == 0 {
        AUTO_SAVE_INTERVAL_DEFAULT_SECS
    } else {
        secs.clamp(AUTO_SAVE_INTERVAL_MIN_SECS, AUTO_SAVE_INTERVAL_MAX_SECS)
    }
}

pub const SPLIT_RATIO_DEFAULT: f32 = 0.5;
pub const SPLIT_RATIO_MIN: f32 = 0.15;
pub const SPLIT_RATIO_MAX: f32 = 0.85;

pub const DEFAULT_ATTACHMENT_SUBFOLDER: &str = "assets";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttachmentFolderMode {
    SameFolder,
    #[default]
    Subfolder,
    CustomFolder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentSettings {
    pub folder_mode: AttachmentFolderMode,
    pub subfolder: String,
    pub custom_folder: Option<PathBuf>,
    pub copy_dropped_images: bool,
}

impl Default for AttachmentSettings {
    fn default() -> Self {
        Self {
            folder_mode: AttachmentFolderMode::Subfolder,
            subfolder: DEFAULT_ATTACHMENT_SUBFOLDER.to_owned(),
            custom_folder: None,
            copy_dropped_images: false,
        }
    }
}

pub fn sanitize_attachment_subfolder(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return DEFAULT_ATTACHMENT_SUBFOLDER.to_owned();
    }
    let normalized = trimmed.replace('\\', "/");
    if normalized.starts_with('/') {
        return DEFAULT_ATTACHMENT_SUBFOLDER.to_owned();
    }
    let mut parts: Vec<String> = Vec::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => {
                let Some(s) = seg.to_str() else {
                    return DEFAULT_ATTACHMENT_SUBFOLDER.to_owned();
                };
                let s = s.trim();
                if s.is_empty()
                    || s == "."
                    || s == ".."
                    || s.chars().any(|c| {
                        c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
                    })
                {
                    return DEFAULT_ATTACHMENT_SUBFOLDER.to_owned();
                }
                parts.push(s.to_owned());
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return DEFAULT_ATTACHMENT_SUBFOLDER.to_owned();
            }
        }
    }
    if parts.is_empty() {
        DEFAULT_ATTACHMENT_SUBFOLDER.to_owned()
    } else {
        parts.join("/")
    }
}

pub fn sanitize_split_ratio(ratio: f32) -> f32 {
    if !ratio.is_finite() {
        SPLIT_RATIO_DEFAULT
    } else {
        ratio.clamp(SPLIT_RATIO_MIN, SPLIT_RATIO_MAX)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedConfig {
    pub theme: Theme,
    pub light_preset: ThemePreset,
    pub dark_preset: ThemePreset,
    pub language: Language,
    pub base_font: Option<String>,
    pub code_font: Option<String>,
    pub text_scale: f32,
    pub export_css_path: Option<PathBuf>,
    pub prose_width: ProseWidth,
    pub line_height: f32,
    pub focus_mode: bool,
    pub typewriter_mode: bool,
    pub shortcuts: ShortcutConfig,
    pub outline_width: f32,
    pub split_ratio: f32,
    pub sidebar_mode: SidebarMode,
    pub window_width: Option<f32>,
    pub window_height: Option<f32>,
    pub window_maximized: bool,
    pub last_seen_version: Option<String>,
    pub pending_changelog: Option<crate::updater::PendingChangelog>,
    pub recent: Vec<PathBuf>,
    pub recent_folders: Vec<PathBuf>,
    pub auto_save_enabled: bool,
    pub auto_save_interval_secs: u64,
    pub restore_session_on_startup: bool,
    pub auto_pair_enabled: bool,
    pub spellcheck_enabled: bool,
    pub spellcheck_language: String,
    pub custom_dictionary_words: Vec<String>,
    pub auto_update_links_on_rename: bool,
    pub attachment_folder_mode: AttachmentFolderMode,
    pub attachment_subfolder: String,
    pub attachment_custom_folder: Option<PathBuf>,
    pub copy_dropped_images: bool,
}

impl Default for PersistedConfig {
    fn default() -> Self {
        Self {
            theme: Theme::Light,
            light_preset: ThemePreset::Light,
            dark_preset: ThemePreset::Dark,
            language: Language::default(),
            base_font: None,
            code_font: None,
            text_scale: TEXT_SCALE_DEFAULT,
            export_css_path: None,
            prose_width: ProseWidth::default(),
            line_height: LINE_HEIGHT_DEFAULT,
            focus_mode: false,
            typewriter_mode: false,
            shortcuts: ShortcutConfig::default(),
            outline_width: 236.0,
            split_ratio: SPLIT_RATIO_DEFAULT,
            sidebar_mode: SidebarMode::default(),
            window_width: None,
            window_height: None,
            window_maximized: false,
            last_seen_version: None,
            pending_changelog: None,
            recent: Vec::new(),
            recent_folders: Vec::new(),
            auto_save_enabled: false,
            auto_save_interval_secs: AUTO_SAVE_INTERVAL_DEFAULT_SECS,
            restore_session_on_startup: true,
            auto_pair_enabled: true,
            spellcheck_enabled: true,
            spellcheck_language: crate::spellcheck::DEFAULT_SPELLCHECK_LANGUAGE.to_owned(),
            custom_dictionary_words: Vec::new(),
            auto_update_links_on_rename: true,
            attachment_folder_mode: AttachmentFolderMode::default(),
            attachment_subfolder: DEFAULT_ATTACHMENT_SUBFOLDER.to_owned(),
            attachment_custom_folder: None,
            copy_dropped_images: false,
        }
    }
}

pub fn default_config_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".config")))
            .map(|dir| dir.join("mdx").join("config.json"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|p| PathBuf::from(p).join("Library/Application Support/mdx/config.json"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
            .map(|dir| dir.join("mdx").join("config.json"))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConfigLoadOutcome {
    Loaded(Box<PersistedConfig>),
    Missing,
    Corrupt(String),
    Unreadable(String),
}

impl ConfigLoadOutcome {
    pub fn as_loaded(&self) -> Option<&PersistedConfig> {
        match self {
            Self::Loaded(cfg) => Some(cfg),
            Self::Missing | Self::Corrupt(_) | Self::Unreadable(_) => None,
        }
    }

    #[cfg(test)]
    pub fn into_loaded(self) -> Option<PersistedConfig> {
        match self {
            Self::Loaded(cfg) => Some(*cfg),
            Self::Missing | Self::Corrupt(_) | Self::Unreadable(_) => None,
        }
    }

    #[cfg(test)]
    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }
}

pub fn load_config_from(path: &Path) -> ConfigLoadOutcome {
    let raw = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return ConfigLoadOutcome::Missing;
        }
        Err(err) => return ConfigLoadOutcome::Unreadable(err.to_string()),
    };
    match serde_json::from_slice(&raw) {
        Ok(cfg) => ConfigLoadOutcome::Loaded(Box::new(cfg)),
        Err(err) => ConfigLoadOutcome::Corrupt(err.to_string()),
    }
}

fn config_backup_candidate(path: &Path, timestamp_secs: u64, attempt: usize) -> PathBuf {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("config");
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty());
    let suffix = if attempt == 0 {
        format!("corrupt-{timestamp_secs}")
    } else {
        format!("corrupt-{timestamp_secs}-{attempt}")
    };
    let file_name = match ext {
        Some(ext) => format!("{stem}.{suffix}.{ext}"),
        None => format!("{stem}.{suffix}"),
    };
    parent.join(file_name)
}

pub fn backup_config_file(path: &Path) -> std::io::Result<PathBuf> {
    let timestamp_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    match std::fs::File::open(path) {
        Ok(mut src) => {
            for attempt in 0..10_000 {
                let candidate = config_backup_candidate(path, timestamp_secs, attempt);
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&candidate)
                {
                    Ok(mut dst) => {
                        let copy_result = (|| -> std::io::Result<()> {
                            std::io::copy(&mut src, &mut dst)?;
                            dst.flush()?;
                            dst.sync_all()?;
                            Ok(())
                        })();
                        match copy_result {
                            Ok(()) => return Ok(candidate),
                            Err(err) => {
                                drop(dst);
                                let _ = std::fs::remove_file(&candidate);
                                return Err(err);
                            }
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(err) => return Err(err),
                }
            }
            Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "could not allocate unique config backup filename",
            ))
        }
        Err(open_err) => {
            for attempt in 0..10_000 {
                let candidate = config_backup_candidate(path, timestamp_secs, attempt);
                match std::fs::hard_link(path, &candidate) {
                    Ok(()) => return Ok(candidate),
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(_) => return Err(open_err),
                }
            }
            Err(open_err)
        }
    }
}

pub fn save_config_to(path: &Path, cfg: &PersistedConfig) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let bytes = serde_json::to_vec_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".mdx-cfg-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    tmp.as_file_mut().write_all(&bytes)?;
    tmp.as_file_mut().flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub(crate) struct ConfigWriteJob {
    path: PathBuf,
    cfg: PersistedConfig,
    wake_handle: Option<rune::AppHandle<State>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ConfigWriteResult {
    pub(crate) cfg: PersistedConfig,
    pub(crate) outcome: Result<(), String>,
}

pub(crate) struct ConfigWriterPolicy;

impl WorkerPolicy for ConfigWriterPolicy {
    type Queue = Option<ConfigWriteJob>;
    type Job = ConfigWriteJob;
    type EnqueueOutput = ();
    type Result = ConfigWriteResult;
    type Wake = Option<rune::AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-config-writer";
    const CLEAR_PENDING_ON_DROP: bool = false;

    fn enqueue(queue: &mut Self::Queue, mut job: Self::Job) {
        if job.wake_handle.is_none()
            && let Some(prev) = queue.take()
        {
            job.wake_handle = prev.wake_handle;
        }
        *queue = Some(job);
    }
    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        let outcome = save_config_to(&job.path, &job.cfg).map_err(|e| e.to_string());
        Some((
            ConfigWriteResult {
                cfg: job.cfg,
                outcome,
            },
            job.wake_handle,
        ))
    }
    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.update_if(|s, _tx| s.apply_completed_config_writes());
        }
    }
}

pub(crate) type ConfigFlushHandle = WorkerFlushHandle<ConfigWriterPolicy>;

#[derive(Default)]
pub(crate) struct ConfigWriter {
    worker: SingleThreadWorker<ConfigWriterPolicy>,
}

impl ConfigWriter {
    pub(crate) fn new() -> Self {
        Self {
            worker: SingleThreadWorker::new(),
        }
    }
    pub(crate) fn enqueue(
        &mut self,
        path: PathBuf,
        cfg: PersistedConfig,
        wake_handle: Option<rune::AppHandle<State>>,
    ) {
        self.worker.enqueue(ConfigWriteJob {
            path,
            cfg,
            wake_handle,
        });
    }
    pub(crate) fn drain_completed(&self) -> Vec<ConfigWriteResult> {
        self.worker.drain_completed()
    }
    pub(crate) fn has_pending_or_in_flight(&self) -> bool {
        self.worker.has_pending_or_in_flight()
    }
    pub(crate) fn flush_handle(&self) -> ConfigFlushHandle {
        self.worker.flush_handle()
    }
    pub(crate) fn flush(&self) {
        self.worker.flush();
    }
    #[cfg(test)]
    pub(crate) fn writes_completed(&self) -> usize {
        self.worker.jobs_completed()
    }
    #[cfg(test)]
    pub(crate) fn has_worker(&self) -> bool {
        self.worker.has_worker()
    }
}

impl AppearanceSettings {
    pub fn font_families(&self) -> (String, String) {
        let sans = match self
            .base_font
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => format!("{}, {DEFAULT_BASE_FONT}", quote_css_family(name)),
            None => DEFAULT_BASE_FONT.to_owned(),
        };
        let mono = match self
            .code_font
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => format!("{}, {DEFAULT_CODE_FONT}", quote_css_family(name)),
            None => DEFAULT_CODE_FONT.to_owned(),
        };
        (sans, mono)
    }
}

fn quote_css_family(name: &str) -> String {
    let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

pub fn apply_fonts(appearance: &AppearanceSettings, tx: &mut Tx) {
    let (sans, mono) = appearance.font_families();
    tx.set_font_families(sans, mono);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutRecordingError {
    Conflict {
        action: ShortcutAction,
        owner: ShortcutAction,
        chord: Chord,
    },
    InvalidKey(ShortcutAction),
}

impl ShortcutRecordingError {
    pub const fn action(self) -> ShortcutAction {
        match self {
            Self::Conflict { action, .. } | Self::InvalidKey(action) => action,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SettingsDialogState {
    pub section: SettingsSection,
    pub code_font_picker: ComboboxState,
    pub base_font_picker: ComboboxState,
    pub default_editor: DefaultEditorUiState,
    pub recording_shortcut: Option<ShortcutAction>,
    pub shortcut_error: Option<ShortcutRecordingError>,
    pub custom_dict_input: TextEdit,
    pub attachment_subfolder_edit: TextEdit,
    pub attachment_subfolder_notice: Option<String>,
}

impl Default for SettingsDialogState {
    fn default() -> Self {
        Self {
            section: SettingsSection::default(),
            code_font_picker: ComboboxState::default(),
            base_font_picker: ComboboxState::default(),
            default_editor: DefaultEditorUiState::default(),
            recording_shortcut: None,
            shortcut_error: None,
            custom_dict_input: TextEdit::default(),
            attachment_subfolder_edit: TextEdit::new(DEFAULT_ATTACHMENT_SUBFOLDER),
            attachment_subfolder_notice: None,
        }
    }
}

struct BundledFamilyEntry {
    name: &'static str,
    monospace: bool,
}

const BUNDLED_FAMILY_ENTRIES: &[BundledFamilyEntry] = &[
    BundledFamilyEntry {
        name: BUNDLED_BASE_LATIN_FONT,
        monospace: false,
    },
    BundledFamilyEntry {
        name: BUNDLED_CODE_FONT,
        monospace: true,
    },
];

fn build_font_options_from<'a>(
    families: impl IntoIterator<Item = (&'a str, bool)>,
    lang: Language,
    mono_first: bool,
) -> Vec<ComboboxOption> {
    let t = strings(lang);
    let families = families.into_iter();
    let (lower, _) = families.size_hint();
    let mut options = vec![ComboboxOption::new("", t.font_default)];
    let mut seen: HashSet<String> = HashSet::with_capacity(BUNDLED_FAMILY_ENTRIES.len() + lower);
    let mut mono = Vec::new();
    let mut proportional = Vec::new();

    let mut push_family = |name: &str, is_mono: bool| {
        let name = name.trim();
        if name.is_empty() || !seen.insert(name.to_ascii_lowercase()) {
            return;
        }
        let opt = if is_mono {
            ComboboxOption::new(name, name).detail(t.font_monospace)
        } else {
            ComboboxOption::new(name, name)
        };
        if is_mono {
            mono.push(opt);
        } else {
            proportional.push(opt);
        }
    };

    for entry in BUNDLED_FAMILY_ENTRIES {
        push_family(entry.name, entry.monospace);
    }
    for (name, is_mono) in families {
        push_family(name, is_mono);
    }

    if mono_first {
        options.extend(mono);
        options.extend(proportional);
    } else {
        options.extend(proportional);
        options.extend(mono);
    }
    options
}

fn build_font_options(
    families: &[InstalledFamily],
    lang: Language,
    mono_first: bool,
) -> Vec<ComboboxOption> {
    build_font_options_from(
        families
            .iter()
            .map(|family| (family.name(), family.monospace())),
        lang,
        mono_first,
    )
}

fn build_code_font_options(families: &[InstalledFamily], lang: Language) -> Vec<ComboboxOption> {
    build_font_options(families, lang, true)
}

fn build_base_font_options(families: &[InstalledFamily], lang: Language) -> Vec<ComboboxOption> {
    build_font_options(families, lang, false)
}

struct LoadedFontOptions {
    code: [Vec<ComboboxOption>; 2],
    base: [Vec<ComboboxOption>; 2],
}

fn build_loaded_font_options<'a>(
    families: impl IntoIterator<Item = (&'a str, bool)> + Clone,
) -> LoadedFontOptions {
    LoadedFontOptions {
        code: [
            build_font_options_from(families.clone(), Language::Zh, true),
            build_font_options_from(families.clone(), Language::En, true),
        ],
        base: [
            build_font_options_from(families.clone(), Language::Zh, false),
            build_font_options_from(families, Language::En, false),
        ],
    }
}

fn load_system_font_options() -> LoadedFontOptions {
    let families = installed_families();
    build_loaded_font_options(
        families
            .iter()
            .map(|family| (family.name(), family.monospace())),
    )
}

type FontWakeCallback = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct FontCatalogState {
    started: bool,
    loaded: bool,
    #[cfg(test)]
    notified: bool,
    waker: Option<FontWakeCallback>,
}

struct FontCatalog {
    bundled_code: [OnceLock<Vec<ComboboxOption>>; 2],
    bundled_base: [OnceLock<Vec<ComboboxOption>>; 2],
    loaded: OnceLock<LoadedFontOptions>,
    state: Mutex<FontCatalogState>,
    #[cfg(test)]
    ready_cvar: Condvar,
}

impl FontCatalog {
    fn new() -> Self {
        Self {
            bundled_code: [OnceLock::new(), OnceLock::new()],
            bundled_base: [OnceLock::new(), OnceLock::new()],
            loaded: OnceLock::new(),
            state: Mutex::new(FontCatalogState::default()),
            #[cfg(test)]
            ready_cvar: Condvar::new(),
        }
    }

    fn is_loaded(&self) -> bool {
        self.loaded.get().is_some()
    }

    fn ensure_loading<F>(self: &Arc<Self>, wake: Option<FontWakeCallback>, loader: F)
    where
        F: FnOnce() -> LoadedFontOptions + Send + 'static,
    {
        if self.is_loaded() {
            return;
        }
        let should_spawn = {
            let mut inner = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if inner.loaded {
                return;
            }
            if inner.waker.is_none()
                && let Some(wake) = wake
            {
                inner.waker = Some(wake);
            }
            if inner.started {
                false
            } else {
                inner.started = true;
                true
            }
        };
        if !should_spawn {
            return;
        }
        let catalog = Arc::clone(self);
        if std::thread::Builder::new()
            .name("mdx-font-loader".to_owned())
            .spawn(move || {
                let options = loader();
                catalog.finish_loading(options);
            })
            .is_err()
        {
            let mut inner = self.state.lock().unwrap_or_else(|e| e.into_inner());
            inner.started = false;
        }
    }

    fn finish_loading(&self, options: LoadedFontOptions) {
        let _ = self.loaded.set(options);
        let waker = {
            let mut inner = self.state.lock().unwrap_or_else(|e| e.into_inner());
            inner.loaded = true;
            inner.waker.take()
        };
        if let Some(wake) = waker {
            wake();
        }
        #[cfg(test)]
        {
            let mut inner = self.state.lock().unwrap_or_else(|e| e.into_inner());
            inner.notified = true;
            self.ready_cvar.notify_all();
        }
    }

    fn code_options(&self, lang: Language) -> &[ComboboxOption] {
        if let Some(loaded) = self.loaded.get() {
            return &loaded.code[lang.index()];
        }
        self.bundled_code[lang.index()].get_or_init(|| build_code_font_options(&[], lang))
    }

    fn base_options(&self, lang: Language) -> &[ComboboxOption] {
        if let Some(loaded) = self.loaded.get() {
            return &loaded.base[lang.index()];
        }
        self.bundled_base[lang.index()].get_or_init(|| build_base_font_options(&[], lang))
    }

    #[cfg(test)]
    fn wait_until_loaded(&self) {
        let mut inner = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while !inner.notified {
            inner = self
                .ready_cvar
                .wait(inner)
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn global_font_catalog() -> &'static Arc<FontCatalog> {
    static CATALOG: OnceLock<Arc<FontCatalog>> = OnceLock::new();
    CATALOG.get_or_init(|| Arc::new(FontCatalog::new()))
}

fn make_font_wake(handle: rune::AppHandle<State>) -> FontWakeCallback {
    Box::new(move || {
        handle.update_if(|s, tx| {
            let settings_open = s.settings.is_some()
                || s.other_windows
                    .values()
                    .any(|window| window.settings.is_some());
            if settings_open {
                tx.wake_after(Duration::ZERO);
            }
            settings_open
        });
    })
}

pub(crate) fn preload_system_fonts(handle: Option<rune::AppHandle<State>>) {
    let catalog = global_font_catalog();
    if catalog.is_loaded() {
        return;
    }
    catalog.ensure_loading(handle.map(make_font_wake), load_system_font_options);
}

fn ensure_system_fonts_loading(handle: Option<&rune::AppHandle<State>>) {
    let catalog = global_font_catalog();
    if catalog.is_loaded() {
        return;
    }
    catalog.ensure_loading(
        handle.cloned().map(make_font_wake),
        load_system_font_options,
    );
}

#[cfg(test)]
pub(crate) fn wait_for_system_fonts() {
    let catalog = global_font_catalog();
    catalog.ensure_loading(None, load_system_font_options);
    catalog.wait_until_loaded();
}

#[cfg(test)]
std::thread_local! {
    static FORCE_SYSTEM_FONTS_LOADED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_system_fonts_loaded_override(loaded: Option<bool>) {
    FORCE_SYSTEM_FONTS_LOADED.with(|c| c.set(loaded));
}

fn system_fonts_loaded() -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCE_SYSTEM_FONTS_LOADED.with(|c| c.get()) {
        return forced;
    }
    global_font_catalog().is_loaded()
}

fn code_font_options(lang: Language) -> &'static [ComboboxOption] {
    let catalog = global_font_catalog();
    catalog.ensure_loading(None, load_system_font_options);
    catalog.code_options(lang)
}

fn base_font_options(lang: Language) -> &'static [ComboboxOption] {
    let catalog = global_font_catalog();
    catalog.ensure_loading(None, load_system_font_options);
    catalog.base_options(lang)
}

#[allow(clippy::too_many_arguments)]
fn theme_card(
    k: &Kit,
    preset: ThemePreset,
    title: &'static str,
    preview_title: &'static str,
    preview_body: &'static str,
    system_badge: &'static str,
    appearance: &AppearanceSettings,
    system_dark: bool,
) -> El {
    let key = preset.card_key();
    let card_dark = preset.is_dark();
    let is_system = appearance.theme == Theme::System;
    let active_preset = appearance.active_preset(system_dark);
    let selected = !is_system && active_preset == preset;
    let system_active = is_system && active_preset == preset;
    let surface = surface::surface_tokens(k);

    let preview_kit =
        crate::ui::kit_with_preset(preset, sanitize_text_scale(appearance.text_scale));
    let preview_hairline =
        preview_kit.alpha(preview_kit.c.text_base, if card_dark { 0.14 } else { 0.08 });
    let code_bg = preview_kit.alpha(
        preview_kit.c.text_base,
        if card_dark { 0.08 } else { 0.035 },
    );

    let snippet = ["fn greet(name: &str) {", "  println!(\"Hi!\");"];
    let syntax = SyntaxTheme::from_kit(&preview_kit);
    let heading_style = TextStyle::new(preview_kit.text_size(9.5), 600.0)
        .family(Family::Sans)
        .lh(preview_kit.text_size(12.0));
    let body_style = TextStyle::new(preview_kit.text_size(8.5), 400.0)
        .family(Family::Sans)
        .lh(preview_kit.text_size(11.0));
    let code_style = TextStyle::new(preview_kit.text_size(8.5), 400.0)
        .family(Family::Mono)
        .lh(preview_kit.text_size(11.0));
    let line_num_style = TextStyle::new(preview_kit.text_size(8.0), 400.0)
        .family(Family::Mono)
        .lh(preview_kit.text_size(11.0));
    let line_num_w = preview_kit.text_size(8.5).round();

    let mut code_lines = col().key(format!("{key}-preview-code")).w_full().gap(1.0);
    for (idx, line) in snippet.iter().enumerate() {
        let highlights = Highlighter::builtin().highlight(Some("rust"), line);
        let spans = syntax.spans(&highlights, 0);
        code_lines = code_lines.child(
            row()
                .w_full()
                .center_y()
                .gap(4.0)
                .child(
                    text(format!("{}", idx + 1))
                        .font(line_num_style)
                        .color(preview_kit.c.text_faint)
                        .w(line_num_w),
                )
                .child(
                    rich(*line, spans)
                        .font(code_style)
                        .color(preview_kit.c.text_base)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }

    let preview_surface = col()
        .w_full()
        .mx(5.0)
        .mb(5.0)
        .padding(5.0)
        .gap(2.5)
        .radius(6.0)
        .fill(preview_kit.c.page)
        .border(0.5, preview_hairline)
        .clip_rounded(7.0)
        .a11y_hidden()
        .child(
            text(preview_title)
                .key(format!("{key}-preview-heading"))
                .font(heading_style)
                .color(preview_kit.c.text_base)
                .w_full()
                .truncate(),
        )
        .child(
            text(preview_body)
                .key(format!("{key}-preview-body"))
                .font(body_style)
                .color(preview_kit.c.text_muted)
                .w_full()
                .truncate(),
        )
        .child(
            col()
                .w_full()
                .padding(4.0)
                .radius(4.0)
                .fill(code_bg)
                .border(0.5, preview_hairline)
                .child(code_lines),
        );

    let mut card_header = row()
        .w_full()
        .flex_wrap()
        .px(8.0)
        .py(4.0)
        .gap(4.0)
        .center_y()
        .justify_between()
        .a11y_hidden()
        .child(
            text(title)
                .font(k.ty.ui_compact)
                .color(k.c.text_base)
                .wrap()
                .min_w(0.0),
        );
    if selected {
        card_header = card_header.child(
            icon(k.glyph.check, 12.0)
                .key(format!("{key}-check"))
                .color(k.c.text_accent),
        );
    } else if system_active {
        let badge_style = k.text(TextStyle::new(10.5, 500.0).lh(14.0));
        let badge = crate::ui::accent_badge_palette(k);
        card_header = card_header.child(
            row()
                .key(format!("{key}-system-active"))
                .center_y()
                .gap(4.0)
                .px(6.0)
                .py(2.0)
                .radius(999.0)
                .min_w(0.0)
                .fill(badge.bg)
                .child(el().w(6.0).h(6.0).radius(999.0).fill(badge.fg))
                .child(
                    text(system_badge)
                        .font(badge_style)
                        .color(badge.fg)
                        .wrap()
                        .min_w(0.0),
                ),
        );
    }

    let mut card = col()
        .key(key)
        .grow(1.0)
        .min_w(0.0)
        .radius(10.0)
        .fill(surface.recessed)
        .hover(k.c.hover)
        .press(k.c.pressed)
        .child(card_header)
        .child(row().w_full().child(preview_surface.grow(1.0).min_w(0.0)));
    if selected {
        card = card.border(2.0, k.c.border_focus);
    }
    crate::ui::accessible_option_button(card, title, selected, true, k, move |s: &mut State| {
        s.appearance.select_preset(preset);
        s.persist_config();
    })
}

fn close_code_font_picker(s: &mut State) {
    if let Some(dialog) = &mut s.settings {
        dialog.code_font_picker.close();
    }
}

fn close_base_font_picker(s: &mut State) {
    if let Some(dialog) = &mut s.settings {
        dialog.base_font_picker.close();
    }
}

fn promote_picker_modal(
    mut picker_layer: Vec<El>,
    on_close: fn(&mut State),
    overlays: &mut Vec<El>,
) {
    if let Some(surface) = picker_layer.pop() {
        overlays.push(surface.modal(true, on_close));
    }
}

pub(crate) const SETTINGS_NARROW_BREAKPOINT: f32 = 540.0;

fn settings_row(key: &'static str, narrow: bool, label: El, control: El) -> El {
    if narrow {
        col().key(key).w_full().gap(8.0).child(label).child(control)
    } else {
        row()
            .key(key)
            .w_full()
            .center_y()
            .justify_between()
            .gap(16.0)
            .child(label)
            .child(control)
    }
}

fn compact_choice_button(
    label: impl Into<String>,
    selected: bool,
    btn_kit: &Kit,
    surface: surface::SurfaceTokens,
) -> Button {
    if selected {
        Button::new(label)
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Regular)
            .skin(surface::primary_skin(btn_kit, surface))
    } else {
        Button::new(label)
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Regular)
            .skin(surface::secondary_skin(btn_kit, surface.card))
    }
}

pub fn settings_dialog(
    s: &State,
    k: &Kit,
    system_dark: bool,
    reduced_motion: bool,
    viewport: [f32; 2],
    overlays: &mut Vec<El>,
) {
    let Some(dialog) = &s.settings else {
        return;
    };

    let lang = s.appearance.language;
    let t = strings(lang);
    let surface = surface::surface_tokens(k);
    let btn_kit = surface::compact_button_kit(k, 24.0, 10.0);
    let mut code_picker_overlays = Vec::new();
    let mut base_picker_overlays = Vec::new();

    let dialog_w = crate::ui::scaled_dialog_width(k, 780.0, viewport);
    let dialog_h = k
        .text_size(540.0)
        .round()
        .min((viewport[1] - 40.0).max(320.0));
    let is_narrow = dialog_w < SETTINGS_NARROW_BREAKPOINT;
    let sidebar_w = k.text_size(196.0).min((dialog_w * 0.34).max(160.0)).round();
    let content_px = if is_narrow { 16.0 } else { 28.0 };
    let content_panel_w = if is_narrow {
        dialog_w
    } else {
        dialog_w - sidebar_w - 1.0
    };
    let available_content_w = (content_panel_w - content_px * 2.0).max(120.0);
    let max_font_picker_w = crate::ui::scaled_width(k, 240.0);
    let font_picker_w = if is_narrow {
        available_content_w.min(max_font_picker_w)
    } else {
        (available_content_w * 0.6)
            .min(max_font_picker_w)
            .max(120.0)
            .min(available_content_w)
    };
    let nav_icon_size = k.text_size(15.0).min(24.0);
    let heading_style = TextStyle {
        size: k.text_size(15.0),
        weight: 600.0,
        line_height: k.text_size(22.0),
        ..k.ty.ui_medium
    };

    let header = row()
        .w_full()
        .min_h(k.text_size(52.0).round())
        .px(20.0)
        .py(8.0)
        .center_y()
        .justify_between()
        .child(text(t.settings).font(heading_style).color(k.c.text_base))
        .child(
            IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label(t.close_settings)
                .on_press(|s: &mut State, tx: &mut Tx| s.close_settings(tx))
                .build(k)
                .key("settings-close"),
        );

    let nav_active_bg = surface::secondary_fill(k, surface.recessed);
    let nav_item = |key: &'static str, active: bool, glyph: &'static Icon, label: &'static str| {
        let mut item = row()
            .key(key)
            .min_h(k.text_size(32.0).round())
            .px(10.0)
            .py(4.0)
            .center_y()
            .gap(8.0)
            .radius(8.0)
            .fill(if active {
                nav_active_bg
            } else {
                Color::TRANSPARENT
            })
            .hover(k.c.hover)
            .press(k.c.pressed)
            .child(
                icon(glyph, nav_icon_size)
                    .color(k.c.text_base)
                    .a11y_hidden(),
            )
            .child(
                text(label)
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .a11y_hidden(),
            );
        if !is_narrow {
            item = item.w_full();
        }
        item
    };

    let nav_appearance = crate::ui::accessible_tab(
        nav_item(
            "settings-nav-appearance",
            dialog.section == SettingsSection::Appearance,
            &APPEARANCE_ICON,
            t.appearance,
        ),
        t.appearance,
        dialog.section == SettingsSection::Appearance,
        Some("settings-content"),
        true,
        k,
        |s: &mut State| {
            if let Some(dialog) = &mut s.settings {
                dialog.recording_shortcut = None;
                dialog.shortcut_error = None;
                dialog.section = SettingsSection::Appearance;
            }
        },
    );
    let nav_general = crate::ui::accessible_tab(
        nav_item(
            "settings-nav-general",
            dialog.section == SettingsSection::General,
            &GENERAL_ICON,
            t.general,
        ),
        t.general,
        dialog.section == SettingsSection::General,
        Some("settings-content"),
        true,
        k,
        |s: &mut State| {
            if let Some(dialog) = &mut s.settings {
                dialog.code_font_picker.close();
                dialog.base_font_picker.close();
                dialog.recording_shortcut = None;
                dialog.shortcut_error = None;
                dialog.section = SettingsSection::General;
            }
        },
    );
    let nav_shortcuts = crate::ui::accessible_tab(
        nav_item(
            "settings-nav-shortcuts",
            dialog.section == SettingsSection::Shortcuts,
            &glyphs::KEYBOARD,
            t.shortcuts,
        ),
        t.shortcuts,
        dialog.section == SettingsSection::Shortcuts,
        Some("settings-content"),
        true,
        k,
        |s: &mut State| {
            if let Some(dialog) = &mut s.settings {
                dialog.code_font_picker.close();
                dialog.base_font_picker.close();
                dialog.recording_shortcut = None;
                dialog.shortcut_error = None;
                dialog.section = SettingsSection::Shortcuts;
            }
        },
    );

    let sidebar = if is_narrow {
        row()
            .key("settings-sidebar")
            .role("tablist")
            .orientation(Orientation::Horizontal)
            .w_full()
            .flex_wrap()
            .px(10.0)
            .py(8.0)
            .gap(4.0)
            .fill(surface.recessed)
            .child(nav_appearance)
            .child(nav_general)
            .child(nav_shortcuts)
    } else {
        col()
            .key("settings-sidebar")
            .role("tablist")
            .orientation(Orientation::Vertical)
            .w(sidebar_w)
            .h_full()
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .px(10.0)
            .py(12.0)
            .gap(4.0)
            .fill(surface.recessed)
            .child(nav_appearance)
            .child(nav_general)
            .child(nav_shortcuts)
    };

    let section_body = match dialog.section {
        SettingsSection::Appearance => {
            ensure_system_fonts_loading(s.primary_handle.as_ref());
            let is_system = s.appearance.theme == Theme::System;

            let system_toggle = crate::ui::with_pressed_state(
                if is_system {
                    surface::compact_primary_button(t.follow_system, &btn_kit, surface)
                } else {
                    surface::compact_secondary_button(t.follow_system, &btn_kit, surface.card)
                }
                .on_press(move |s: &mut State| {
                    s.appearance.theme = if s.appearance.theme == Theme::System {
                        if system_dark {
                            Theme::Dark
                        } else {
                            Theme::Light
                        }
                    } else {
                        Theme::System
                    };
                    s.persist_config();
                })
                .build(&btn_kit)
                .key("theme-system"),
                is_system,
            );

            let theme_cards = col()
                .w_full()
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .items_stretch()
                        .gap(10.0)
                        .child(theme_card(
                            k,
                            ThemePreset::Light,
                            theme_preset_name(lang, ThemePreset::Light),
                            t.markdown_preview_sample,
                            t.markdown_preview_body,
                            t.follow_system,
                            &s.appearance,
                            system_dark,
                        ))
                        .child(theme_card(
                            k,
                            ThemePreset::Sepia,
                            theme_preset_name(lang, ThemePreset::Sepia),
                            t.markdown_preview_sample,
                            t.markdown_preview_body,
                            t.follow_system,
                            &s.appearance,
                            system_dark,
                        ))
                        .child(theme_card(
                            k,
                            ThemePreset::SolarizedLight,
                            theme_preset_name(lang, ThemePreset::SolarizedLight),
                            t.markdown_preview_sample,
                            t.markdown_preview_body,
                            t.follow_system,
                            &s.appearance,
                            system_dark,
                        )),
                )
                .child(
                    row()
                        .w_full()
                        .items_stretch()
                        .gap(10.0)
                        .child(theme_card(
                            k,
                            ThemePreset::Dark,
                            theme_preset_name(lang, ThemePreset::Dark),
                            t.markdown_preview_sample,
                            t.markdown_preview_body,
                            t.follow_system,
                            &s.appearance,
                            system_dark,
                        ))
                        .child(theme_card(
                            k,
                            ThemePreset::Nord,
                            theme_preset_name(lang, ThemePreset::Nord),
                            t.markdown_preview_sample,
                            t.markdown_preview_body,
                            t.follow_system,
                            &s.appearance,
                            system_dark,
                        ))
                        .child(theme_card(
                            k,
                            ThemePreset::SolarizedDark,
                            theme_preset_name(lang, ThemePreset::SolarizedDark),
                            t.markdown_preview_sample,
                            t.markdown_preview_body,
                            t.follow_system,
                            &s.appearance,
                            system_dark,
                        )),
                );

            let lang_zh = crate::ui::with_selected_state(
                if lang == Language::Zh {
                    surface::compact_primary_button(t.lang_zh, &btn_kit, surface)
                } else {
                    surface::compact_secondary_button(t.lang_zh, &btn_kit, surface.card)
                }
                .on_press(|s: &mut State| {
                    s.appearance.language = Language::Zh;
                    s.persist_config();
                })
                .build(&btn_kit)
                .key("lang-zh"),
                lang == Language::Zh,
            );

            let lang_en = crate::ui::with_selected_state(
                if lang == Language::En {
                    surface::compact_primary_button(t.lang_en, &btn_kit, surface)
                } else {
                    surface::compact_secondary_button(t.lang_en, &btn_kit, surface.card)
                }
                .on_press(|s: &mut State| {
                    s.appearance.language = Language::En;
                    s.persist_config();
                })
                .build(&btn_kit)
                .key("lang-en"),
                lang == Language::En,
            );

            let code_font_picker = Combobox::new(
                "code-font-picker",
                &dialog.code_font_picker,
                code_font_options(lang),
                |s: &mut State| {
                    &mut s
                        .settings
                        .as_mut()
                        .expect("settings dialog is open")
                        .code_font_picker
                },
            )
            .label(t.code_font)
            .current(Some(s.appearance.code_font.as_deref().unwrap_or("")))
            .current_label(Some(
                s.appearance.code_font.as_deref().unwrap_or(t.font_default),
            ))
            .search_placeholder(t.search_fonts)
            .empty_message(t.no_fonts_found)
            .width(font_picker_w)
            .max_height(220.0)
            .placement(Placement::BottomEnd)
            .on_choose(|s, id, tx| {
                s.appearance.code_font = (!id.is_empty()).then(|| id.to_owned());
                apply_fonts(&s.appearance, tx);
                s.persist_config();
            })
            .build(k, &mut code_picker_overlays);

            let base_font_picker = Combobox::new(
                "base-font-picker",
                &dialog.base_font_picker,
                base_font_options(lang),
                |s: &mut State| {
                    &mut s
                        .settings
                        .as_mut()
                        .expect("settings dialog is open")
                        .base_font_picker
                },
            )
            .label(t.base_font)
            .current(Some(s.appearance.base_font.as_deref().unwrap_or("")))
            .current_label(Some(
                s.appearance.base_font.as_deref().unwrap_or(t.font_default),
            ))
            .search_placeholder(t.search_fonts)
            .empty_message(t.no_fonts_found)
            .width(font_picker_w)
            .max_height(220.0)
            .placement(Placement::BottomEnd)
            .on_choose(|s, id, tx| {
                s.appearance.base_font = (!id.is_empty()).then(|| id.to_owned());
                apply_fonts(&s.appearance, tx);
                s.persist_config();
            })
            .build(k, &mut base_picker_overlays);

            let cur_scale = sanitize_text_scale(s.appearance.text_scale);
            let scale_pct = format!("{}%", (cur_scale * 100.0).round() as u32);
            let can_zoom_out = cur_scale > TEXT_SCALE_MIN + 1e-4;
            let can_zoom_in = cur_scale < TEXT_SCALE_MAX - 1e-4;
            let is_default_scale = (cur_scale - TEXT_SCALE_DEFAULT).abs() < 1e-4;

            let zoom_out_btn = surface::compact_secondary_button("-", &btn_kit, surface.card)
                .disabled(!can_zoom_out)
                .on_press(|s: &mut State| {
                    s.zoom_out();
                })
                .build(&btn_kit)
                .label(t.shortcut_zoom_out)
                .key("text-scale-decrease");

            let zoom_in_btn = surface::compact_secondary_button("+", &btn_kit, surface.card)
                .disabled(!can_zoom_in)
                .on_press(|s: &mut State| {
                    s.zoom_in();
                })
                .build(&btn_kit)
                .label(t.shortcut_zoom_in)
                .key("text-scale-increase");

            let zoom_reset_btn = Button::new(t.shortcut_reset)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .disabled(is_default_scale)
                .on_press(|s: &mut State| {
                    s.zoom_reset();
                })
                .build(&btn_kit)
                .label(t.shortcut_zoom_reset)
                .key("text-scale-reset");

            let scale_readout = crate::ui::status_region(
                row()
                    .key("text-scale-value")
                    .min_w(k.text_size(48.0).round())
                    .px(4.0)
                    .center()
                    .child(text(scale_pct).font(k.ty.ui_medium).color(k.c.text_base)),
            );

            let has_export_css = s.appearance.export_css_path.is_some();
            let export_css_choose_btn =
                surface::compact_secondary_button(t.export_css_choose, &btn_kit, surface.card)
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        crate::app::request_pick_export_css(s, tx);
                    })
                    .build(&btn_kit)
                    .key("export-css-choose");
            let export_css_clear_btn = Button::new(t.export_css_clear)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .disabled(!has_export_css)
                .on_press(|s: &mut State| {
                    s.appearance.export_css_path = None;
                    s.persist_config();
                })
                .build(&btn_kit)
                .key("export-css-clear");
            let export_css_path_display = s
                .appearance
                .export_css_path
                .as_ref()
                .map(|p| p.display().to_string());
            let export_css_readout = match export_css_path_display {
                Some(path_text) => text(path_text)
                    .key("export-css-path")
                    .font(k.ty.ui_compact)
                    .color(k.c.text_muted)
                    .wrap()
                    .w_full(),
                None => text(t.export_css_none)
                    .key("export-css-path")
                    .font(k.ty.ui_compact)
                    .color(k.c.text_faint)
                    .w_full(),
            };

            let mut font_section = col().w_full().gap(12.0);
            if !system_fonts_loaded() {
                font_section = font_section.child(
                    row()
                        .key("font-loading-indicator")
                        .role("status")
                        .label(t.loading_system_fonts)
                        .w_full()
                        .center_y()
                        .gap(8.0)
                        .child(
                            Loader::new()
                                .size(13.0)
                                .color(k.c.icon_muted)
                                .paused(reduced_motion)
                                .build(k)
                                .a11y_hidden(),
                        )
                        .child(
                            text(t.loading_system_fonts)
                                .font(k.ty.ui_compact)
                                .color(k.c.text_muted)
                                .a11y_hidden(),
                        ),
                );
            }
            font_section = font_section
                .child(settings_row(
                    "setting-code-font",
                    is_narrow,
                    text(t.code_font).font(k.ty.ui_medium).color(k.c.text_base),
                    code_font_picker,
                ))
                .child(settings_row(
                    "setting-base-font",
                    is_narrow,
                    text(t.base_font).font(k.ty.ui_medium).color(k.c.text_base),
                    base_font_picker,
                ));

            let current_prose_width = s.appearance.prose_width;
            let mut prose_width_buttons = row().flex_wrap().center_y().gap(6.0);
            for &preset in ProseWidth::ALL {
                let selected = current_prose_width == preset;
                let btn = crate::ui::with_selected_state(
                    if selected {
                        surface::compact_primary_button(preset.label(lang), &btn_kit, surface)
                    } else {
                        surface::compact_secondary_button(
                            preset.label(lang),
                            &btn_kit,
                            surface.card,
                        )
                    }
                    .on_press(move |s: &mut State| {
                        s.set_prose_width(preset);
                    })
                    .build(&btn_kit)
                    .key(format!("prose-width-{}", preset.id())),
                    selected,
                );
                prose_width_buttons = prose_width_buttons.child(btn);
            }

            let cur_lh = sanitize_line_height(s.appearance.line_height);
            let lh_text = format!("{cur_lh:.2}");
            let can_lh_down = cur_lh > LINE_HEIGHT_MIN + 1e-4;
            let can_lh_up = cur_lh < LINE_HEIGHT_MAX - 1e-4;
            let is_default_lh = (cur_lh - LINE_HEIGHT_DEFAULT).abs() < 1e-4;

            let lh_down_btn = surface::compact_secondary_button("-", &btn_kit, surface.card)
                .disabled(!can_lh_down)
                .on_press(|s: &mut State| {
                    s.step_line_height_down();
                })
                .build(&btn_kit)
                .label(t.line_height_decrease)
                .key("line-height-decrease");

            let lh_up_btn = surface::compact_secondary_button("+", &btn_kit, surface.card)
                .disabled(!can_lh_up)
                .on_press(|s: &mut State| {
                    s.step_line_height_up();
                })
                .build(&btn_kit)
                .label(t.line_height_increase)
                .key("line-height-increase");

            let lh_reset_btn = Button::new(t.shortcut_reset)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .disabled(is_default_lh)
                .on_press(|s: &mut State| {
                    s.reset_line_height();
                })
                .build(&btn_kit)
                .label(t.line_height_reset)
                .key("line-height-reset");

            let lh_readout = crate::ui::status_region(
                row()
                    .key("line-height-value")
                    .min_w(k.text_size(48.0).round())
                    .px(4.0)
                    .center()
                    .child(text(lh_text).font(k.ty.ui_medium).color(k.c.text_base)),
            );

            let focus_mode_enabled = s.focus_mode;
            let focus_mode_toggle = crate::ui::with_pressed_state(
                if focus_mode_enabled {
                    surface::compact_primary_button(t.toggle_on, &btn_kit, surface)
                } else {
                    surface::compact_secondary_button(t.toggle_off, &btn_kit, surface.card)
                }
                .on_press(|s: &mut State| {
                    s.toggle_focus_mode();
                })
                .build(&btn_kit)
                .key("focus-mode-toggle")
                .label(t.focus_mode),
                focus_mode_enabled,
            );

            let typewriter_mode_enabled = s.typewriter_mode;
            let typewriter_mode_toggle = crate::ui::with_pressed_state(
                if typewriter_mode_enabled {
                    surface::compact_primary_button(t.toggle_on, &btn_kit, surface)
                } else {
                    surface::compact_secondary_button(t.toggle_off, &btn_kit, surface.card)
                }
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.toggle_typewriter_mode(tx);
                })
                .build(&btn_kit)
                .key("typewriter-mode-toggle")
                .label(t.typewriter_mode),
                typewriter_mode_enabled,
            );

            col()
                .w_full()
                .px(content_px)
                .py(18.0)
                .gap(14.0)
                .child(text(t.appearance).font(heading_style).color(k.c.text_base))
                .child(
                    col()
                        .w_full()
                        .gap(10.0)
                        .child(
                            row()
                                .w_full()
                                .flex_wrap()
                                .center_y()
                                .justify_between()
                                .gap(8.0)
                                .child(text(t.theme).font(k.ty.ui_medium).color(k.c.text_base))
                                .child(system_toggle),
                        )
                        .child(theme_cards),
                )
                .child(subtle_horizontal_rule(k))
                .child(settings_row(
                    "setting-text-scale",
                    is_narrow,
                    text(t.text_size).font(k.ty.ui_medium).color(k.c.text_base),
                    row()
                        .flex_wrap()
                        .center_y()
                        .gap(6.0)
                        .child(zoom_out_btn)
                        .child(scale_readout)
                        .child(zoom_in_btn)
                        .child(zoom_reset_btn),
                ))
                .child(subtle_horizontal_rule(k))
                .child(settings_row(
                    "setting-language",
                    is_narrow,
                    text(t.language).font(k.ty.ui_medium).color(k.c.text_base),
                    row()
                        .flex_wrap()
                        .center_y()
                        .gap(8.0)
                        .child(lang_zh)
                        .child(lang_en),
                ))
                .child(subtle_horizontal_rule(k))
                .child(font_section)
                .child(subtle_horizontal_rule(k))
                .child(settings_row(
                    "setting-prose-width",
                    is_narrow,
                    text(t.prose_width)
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                    prose_width_buttons,
                ))
                .child(settings_row(
                    "setting-line-height",
                    is_narrow,
                    text(t.line_height)
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                    row()
                        .flex_wrap()
                        .center_y()
                        .gap(6.0)
                        .child(lh_down_btn)
                        .child(lh_readout)
                        .child(lh_up_btn)
                        .child(lh_reset_btn),
                ))
                .child(subtle_horizontal_rule(k))
                .child(settings_row(
                    "setting-focus-mode",
                    is_narrow,
                    text(t.focus_mode).font(k.ty.ui_medium).color(k.c.text_base),
                    focus_mode_toggle,
                ))
                .child(settings_row(
                    "setting-typewriter-mode",
                    is_narrow,
                    text(t.typewriter_mode)
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                    typewriter_mode_toggle,
                ))
                .child(subtle_horizontal_rule(k))
                .child(
                    col()
                        .key("setting-export-css")
                        .w_full()
                        .gap(6.0)
                        .child(
                            row()
                                .w_full()
                                .center_y()
                                .justify_between()
                                .gap(16.0)
                                .child(text(t.export_css).font(k.ty.ui_medium).color(k.c.text_base))
                                .child(
                                    row()
                                        .center_y()
                                        .gap(8.0)
                                        .child(export_css_choose_btn)
                                        .child(export_css_clear_btn),
                                ),
                        )
                        .child(export_css_readout),
                )
        }
        SettingsSection::General => {
            let default_control = if dialog.default_editor.setting {
                surface::compact_primary_button(t.setting_default_md_editor, &btn_kit, surface)
                    .disabled(true)
                    .build(&btn_kit)
                    .key("set-default-md-editor")
            } else {
                match dialog.default_editor.status {
                    None => text(t.default_md_editor_checking)
                        .key("default-md-editor-status")
                        .font(k.ty.ui_compact)
                        .color(k.c.text_faint),
                    Some(DefaultEditorStatus::Default) => row()
                        .key("default-md-editor-status")
                        .center_y()
                        .gap(6.0)
                        .child(icon(k.glyph.check, 13.0).color(k.c.text_accent))
                        .child(
                            text(t.default_md_editor_active)
                                .font(k.ty.ui_compact)
                                .color(k.c.text_muted),
                        ),
                    Some(DefaultEditorStatus::NotDefault) => {
                        surface::compact_primary_button(t.set_default_md_editor, &btn_kit, surface)
                            .on_press(|s: &mut State| s.set_as_default_md_editor())
                            .build(&btn_kit)
                            .key("set-default-md-editor")
                    }
                    Some(DefaultEditorStatus::Unsupported) => text(t.default_md_editor_unsupported)
                        .key("default-md-editor-status")
                        .font(k.ty.ui_compact)
                        .color(k.c.text_faint),
                }
            };
            let mut default_group = col().w_full().gap(8.0).child(settings_row(
                "setting-default-editor",
                is_narrow,
                text(t.default_md_editor)
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base),
                default_control,
            ));
            if let Some(feedback) = &dialog.default_editor.feedback {
                let details_open = dialog.default_editor.error_details_open;
                let feedback_el = match feedback {
                    DefaultEditorFeedback::OpenedSystemSettings => crate::ui::status_region(
                        text(t.default_md_editor_opened_settings.to_owned())
                            .key("default-md-editor-feedback")
                            .font(k.ty.ui_compact)
                            .color(k.c.text_muted),
                    ),
                    DefaultEditorFeedback::Failed(err) => {
                        let message = default_editor_error_message(lang, err);
                        let mut err_col = col()
                            .key("default-md-editor-feedback")
                            .label(message.clone())
                            .w_full()
                            .px(10.0)
                            .py(8.0)
                            .radius(8.0)
                            .fill(surface::danger_soft_fill(k, surface.card))
                            .gap(6.0)
                            .child(
                                text(message)
                                    .font(k.ty.ui_compact)
                                    .color(k.c.danger.fg)
                                    .wrap()
                                    .w_full(),
                            );
                        if let Some(detail) = err.detail() {
                            let detail_owned = detail.to_owned();
                            let mut actions = row().gap(8.0).center_y().child(
                                crate::ui::accessible_disclosure_button(
                                    Button::new(if details_open {
                                        t.error_hide_details
                                    } else {
                                        t.error_show_details
                                    })
                                    .variant(ButtonVariant::Ghost)
                                    .control_size(ControlSize::Small)
                                    .on_press(|s: &mut State| {
                                        if let Some(dialog) = &mut s.settings {
                                            dialog.default_editor.error_details_open =
                                                !dialog.default_editor.error_details_open;
                                            if !dialog.default_editor.error_details_open {
                                                s.copy_status
                                                    .clear_if("default-md-editor-copy-details");
                                            }
                                        }
                                    })
                                    .build(k)
                                    .key("default-md-editor-error-details"),
                                    details_open,
                                    Some("default-md-editor-detail-text"),
                                ),
                            );
                            if details_open {
                                actions = actions.child(crate::ui::copy_details_with_status(
                                    "default-md-editor-copy-details",
                                    t.error_copy_details,
                                    t.copied,
                                    detail_owned.clone(),
                                    s.copy_status.is_copied("default-md-editor-copy-details"),
                                    k,
                                    |s: &mut State, key| s.copy_status.mark_copied(key),
                                ));
                            }
                            err_col = err_col.child(actions);
                            if details_open {
                                err_col = err_col.child(
                                    text(detail_owned)
                                        .key("default-md-editor-detail-text")
                                        .font(rune::TextStyle {
                                            size: k.text_size(11.0),
                                            line_height: k.text_size(16.0),
                                            ..k.ty.mono
                                        })
                                        .color(k.c.text_muted)
                                        .wrap()
                                        .w_full(),
                                );
                            }
                        }
                        crate::ui::alert_banner(err_col)
                    }
                };
                default_group = default_group.child(feedback_el);
            }
            let auto_save_enabled = s.auto_save_enabled;
            let auto_save_toggle = crate::ui::with_pressed_state(
                if auto_save_enabled {
                    surface::compact_primary_button(t.toggle_on, &btn_kit, surface)
                } else {
                    surface::compact_secondary_button(t.toggle_off, &btn_kit, surface.card)
                }
                .on_press(|s: &mut State| {
                    s.set_auto_save_enabled(!s.auto_save_enabled);
                })
                .build(&btn_kit)
                .key("auto-save-toggle")
                .label(t.auto_save),
                auto_save_enabled,
            );

            let current_interval = sanitize_auto_save_interval_secs(s.auto_save_interval_secs);
            let mut interval_buttons = row().w_full().flex_wrap().center_y().gap(6.0);
            for &secs in AUTO_SAVE_INTERVAL_OPTIONS_SECS {
                let selected = current_interval == secs;
                let label = crate::i18n::auto_save_interval_label(lang, secs);
                let btn = crate::ui::with_selected_state(
                    compact_choice_button(label, selected, &btn_kit, surface)
                        .disabled(!auto_save_enabled)
                        .on_press(move |s: &mut State| {
                            s.set_auto_save_interval_secs(secs);
                        })
                        .build(&btn_kit)
                        .key(format!("auto-save-interval-{secs}")),
                    selected,
                );
                interval_buttons = interval_buttons.child(btn);
            }

            let restore_session = s.restore_session_on_startup;
            let restore_session_toggle = crate::ui::with_pressed_state(
                if restore_session {
                    surface::compact_primary_button(t.toggle_on, &btn_kit, surface)
                } else {
                    surface::compact_secondary_button(t.toggle_off, &btn_kit, surface.card)
                }
                .on_press(|s: &mut State| {
                    s.set_restore_session_on_startup(!s.restore_session_on_startup);
                })
                .build(&btn_kit)
                .key("restore-session-toggle")
                .label(t.restore_session),
                restore_session,
            );

            let auto_pair = s.auto_pair_enabled;
            let auto_pair_toggle = crate::ui::with_pressed_state(
                if auto_pair {
                    surface::compact_primary_button(t.toggle_on, &btn_kit, surface)
                } else {
                    surface::compact_secondary_button(t.toggle_off, &btn_kit, surface.card)
                }
                .on_press(|s: &mut State| {
                    s.set_auto_pair_enabled(!s.auto_pair_enabled);
                })
                .build(&btn_kit)
                .key("auto-pair-toggle")
                .label(t.auto_pair),
                auto_pair,
            );

            let spellcheck_enabled = s.spellcheck_enabled;
            let spellcheck_toggle = crate::ui::with_pressed_state(
                if spellcheck_enabled {
                    surface::compact_primary_button(t.toggle_on, &btn_kit, surface)
                } else {
                    surface::compact_secondary_button(t.toggle_off, &btn_kit, surface.card)
                }
                .on_press(|s: &mut State| {
                    s.set_spellcheck_enabled(!s.spellcheck_enabled);
                })
                .build(&btn_kit)
                .key("spellcheck-toggle")
                .label(t.spellcheck),
                spellcheck_enabled,
            );

            let available_langs =
                crate::spellcheck::discover_available_languages(s.config_path.as_deref());
            let mut lang_buttons = row().w_full().flex_wrap().gap(6.0);
            for dict_lang in available_langs {
                let selected = s.spellcheck_language == dict_lang;
                let lang_for_press = dict_lang.clone();
                let btn_key = format!("spellcheck-lang-{dict_lang}");
                let btn = crate::ui::with_pressed_state(
                    compact_choice_button(dict_lang, selected, &btn_kit, surface)
                        .disabled(!spellcheck_enabled)
                        .on_press(move |s: &mut State| {
                            s.set_spellcheck_language(&lang_for_press);
                        })
                        .build(&btn_kit)
                        .key(btn_key),
                    selected,
                );
                lang_buttons = lang_buttons.child(btn);
            }

            let custom_input_field = text_input(&dialog.custom_dict_input, k.ty.ui)
                .key("custom-dict-input")
                .label(t.spellcheck_custom_dictionary)
                .placeholder(t.spellcheck_custom_word_placeholder, k.c.text_faint)
                .color(k.c.text_base)
                .caret(k.c.text_base, k.selection())
                .w_full()
                .on_edit(|s: &mut State| {
                    &mut s
                        .settings
                        .as_mut()
                        .expect("settings dialog open")
                        .custom_dict_input
                })
                .on_focus_change(|s: &mut State, focused, _| {
                    if let Some(d) = &mut s.settings {
                        d.custom_dict_input.focused = focused;
                    }
                })
                .on_input_key(|s: &mut State, ev, _| {
                    if ev.key == Key::Enter && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
                        s.submit_settings_custom_dictionary_word();
                        return true;
                    }
                    false
                });
            let mut custom_input_box = el()
                .grow(1.0)
                .px(8.0)
                .py(5.0)
                .radius(6.0)
                .fill(surface.recessed)
                .child(custom_input_field);
            if dialog.custom_dict_input.focused {
                custom_input_box = custom_input_box.border(1.5, k.c.border_focus);
            }
            let can_add_custom =
                crate::spellcheck::normalize_custom_word(&dialog.custom_dict_input.text).is_some();
            let add_custom_btn =
                surface::compact_primary_button(t.spellcheck_add_word, &btn_kit, surface)
                    .disabled(!can_add_custom)
                    .on_press(|s: &mut State| {
                        s.submit_settings_custom_dictionary_word();
                    })
                    .build(&btn_kit)
                    .key("custom-dict-add");

            let custom_words_view = if s.custom_dictionary_words.is_empty() {
                text(t.spellcheck_custom_empty)
                    .key("custom-dict-empty")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
            } else {
                let mut chips = row().key("custom-dict-list").w_full().flex_wrap().gap(6.0);
                for (idx, word) in s.custom_dictionary_words.iter().enumerate() {
                    let word_for_remove = word.clone();
                    let remove_btn = IconButton::new(k.glyph.close)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label(format!("{}: {word}", t.spellcheck_remove_word))
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            if s.remove_custom_dictionary_word(&word_for_remove) {
                                let remaining = s.custom_dictionary_words.len();
                                let target_key = if remaining == 0 {
                                    "custom-dict-input".to_owned()
                                } else {
                                    let next_idx = idx.min(remaining - 1);
                                    format!("custom-dict-remove-{next_idx}")
                                };
                                crate::ui::focus_after_action(tx, target_key);
                            }
                        })
                        .build(k)
                        .press_on_return()
                        .key(format!("custom-dict-remove-{idx}"));
                    chips = chips.child(
                        row()
                            .key(format!("custom-dict-word-{idx}"))
                            .center_y()
                            .gap(4.0)
                            .pl(8.0)
                            .pr(2.0)
                            .py(2.0)
                            .radius(6.0)
                            .fill(surface::secondary_fill(k, surface.card))
                            .child(text(word.clone()).font(k.ty.small).color(k.c.text_base))
                            .child(remove_btn),
                    );
                }
                chips
            };

            let spellcheck_group = col()
                .w_full()
                .gap(12.0)
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(settings_row(
                            "setting-spellcheck",
                            is_narrow,
                            text(t.spellcheck).font(k.ty.ui_medium).color(k.c.text_base),
                            spellcheck_toggle,
                        ))
                        .child(
                            text(t.spellcheck_description)
                                .key("spellcheck-description")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(
                    col()
                        .key("setting-spellcheck-language")
                        .w_full()
                        .gap(6.0)
                        .child(text(t.spellcheck_language).font(k.ty.ui_medium).color(
                            if spellcheck_enabled {
                                k.c.text_base
                            } else {
                                k.c.text_faint
                            },
                        ))
                        .child(lang_buttons),
                )
                .child(
                    col()
                        .key("setting-custom-dictionary")
                        .w_full()
                        .gap(8.0)
                        .child(
                            text(t.spellcheck_custom_dictionary)
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                        )
                        .child(
                            row()
                                .w_full()
                                .center_y()
                                .gap(8.0)
                                .child(custom_input_box)
                                .child(add_custom_btn),
                        )
                        .child(custom_words_view)
                        .child(crate::ui::live_status_region(
                            "custom-dict-status",
                            s.spellcheck_status
                                .as_ref()
                                .filter(|ev| ev.is_dictionary_event())
                                .map(|ev| ev.format(lang))
                                .as_deref(),
                        )),
                );

            let auto_update_links = s.auto_update_links_on_rename;
            let auto_update_links_toggle = crate::ui::with_pressed_state(
                if auto_update_links {
                    surface::compact_primary_button(t.toggle_on, &btn_kit, surface)
                } else {
                    surface::compact_secondary_button(t.toggle_off, &btn_kit, surface.card)
                }
                .on_press(|s: &mut State| {
                    s.set_auto_update_links_on_rename(!s.auto_update_links_on_rename);
                })
                .build(&btn_kit)
                .key("auto-update-links-toggle")
                .label(t.auto_update_links),
                auto_update_links,
            );
            let attachment_mode = s.attachments.folder_mode;
            let mut attachment_mode_buttons = crate::ui::accessible_radio_group(
                row()
                    .key("attachment-mode-group")
                    .w_full()
                    .flex_wrap()
                    .center_y()
                    .gap(6.0),
                t.attachment_folder,
            );
            for (mode, key_name, label) in [
                (
                    AttachmentFolderMode::SameFolder,
                    "attachment-mode-same-folder",
                    t.attachment_mode_same_folder,
                ),
                (
                    AttachmentFolderMode::Subfolder,
                    "attachment-mode-subfolder",
                    t.attachment_mode_subfolder,
                ),
                (
                    AttachmentFolderMode::CustomFolder,
                    "attachment-mode-custom-folder",
                    t.attachment_mode_custom_folder,
                ),
            ] {
                let selected = attachment_mode == mode;
                let btn = crate::ui::with_radio_state(
                    if selected {
                        surface::compact_primary_button(label, &btn_kit, surface)
                    } else {
                        surface::compact_secondary_button(label, &btn_kit, surface.card)
                    }
                    .on_press(move |s: &mut State| {
                        s.set_attachment_folder_mode(mode);
                    })
                    .build(&btn_kit)
                    .key(key_name),
                    selected,
                );
                attachment_mode_buttons = attachment_mode_buttons.child(btn);
            }

            let mut attachments_group = col().w_full().gap(12.0).child(
                col()
                    .key("setting-attachment-folder-mode")
                    .w_full()
                    .gap(8.0)
                    .child(
                        col()
                            .w_full()
                            .gap(4.0)
                            .child(
                                text(t.attachment_folder)
                                    .font(k.ty.ui_medium)
                                    .color(k.c.text_base),
                            )
                            .child(
                                text(t.attachment_folder_description)
                                    .key("attachment-folder-description")
                                    .font(k.ty.small)
                                    .color(k.c.text_muted)
                                    .wrap()
                                    .w_full(),
                            ),
                    )
                    .child(attachment_mode_buttons),
            );

            match attachment_mode {
                AttachmentFolderMode::Subfolder => {
                    let mut subfolder_input = crate::ui::scaled_row_height(
                        text_input(&dialog.attachment_subfolder_edit, k.ty.ui_compact)
                            .single_line()
                            .key("attachment-subfolder-input")
                            .label(t.attachment_subfolder)
                            .w_full(),
                        k,
                        28.0,
                        3.0,
                    )
                    .px(8.0)
                    .radius(6.0)
                    .fill(surface.recessed)
                    .color(k.c.text_base)
                    .caret(k.c.text_base, k.selection())
                    .placeholder(DEFAULT_ATTACHMENT_SUBFOLDER, k.c.text_faint)
                    .on_edit(|s: &mut State| {
                        &mut s
                            .settings
                            .as_mut()
                            .expect("settings dialog missing")
                            .attachment_subfolder_edit
                    })
                    .on_focus_change(|s: &mut State, focused, _| {
                        let sanitized = s.attachments.subfolder.clone();
                        if let Some(dialog) = &mut s.settings {
                            dialog.attachment_subfolder_edit.focused = focused;
                            if !focused && dialog.attachment_subfolder_edit.text != sanitized {
                                dialog.attachment_subfolder_edit.text = sanitized.clone();
                                let len = dialog.attachment_subfolder_edit.text.len();
                                dialog.attachment_subfolder_edit.anchor = len;
                                dialog.attachment_subfolder_edit.focus = len;
                                dialog.attachment_subfolder_notice = Some(sanitized);
                            }
                        }
                    })
                    .on_input_change(|s: &mut State, _| {
                        let raw = if let Some(dialog) = &mut s.settings {
                            dialog.attachment_subfolder_notice = None;
                            dialog.attachment_subfolder_edit.text.clone()
                        } else {
                            String::new()
                        };
                        s.set_attachment_subfolder(&raw);
                    })
                    .on_input_key(|s: &mut State, ev, _| {
                        if ev.key == Key::Enter {
                            let sanitized = s.attachments.subfolder.clone();
                            if let Some(dialog) = &mut s.settings
                                && dialog.attachment_subfolder_edit.text != sanitized
                            {
                                dialog.attachment_subfolder_edit.text = sanitized.clone();
                                let len = dialog.attachment_subfolder_edit.text.len();
                                dialog.attachment_subfolder_edit.anchor = len;
                                dialog.attachment_subfolder_edit.focus = len;
                                dialog.attachment_subfolder_notice = Some(sanitized);
                            }
                            return true;
                        }
                        false
                    });
                    if dialog.attachment_subfolder_edit.focused {
                        subfolder_input = subfolder_input.border(1.5, k.c.border_focus);
                    }

                    let mut subfolder_col = col()
                        .key("setting-attachment-subfolder")
                        .w_full()
                        .gap(6.0)
                        .child(
                            text(t.attachment_subfolder)
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                        )
                        .child(subfolder_input);
                    if let Some(sanitized) = dialog.attachment_subfolder_notice.as_deref() {
                        let notice = crate::i18n::attachment_subfolder_sanitized(lang, sanitized);
                        subfolder_col = subfolder_col.child(crate::ui::status_region(
                            row()
                                .key("attachment-subfolder-status")
                                .label(notice.clone())
                                .w_full()
                                .child(
                                    text(notice)
                                        .font(k.ty.small)
                                        .color(k.c.text_muted)
                                        .wrap()
                                        .w_full(),
                                ),
                        ));
                    }
                    subfolder_col = subfolder_col.child(
                        text(t.attachment_subfolder_hint)
                            .key("attachment-subfolder-hint")
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .wrap()
                            .w_full(),
                    );

                    attachments_group = attachments_group.child(subfolder_col);
                }
                AttachmentFolderMode::CustomFolder => {
                    let has_custom_folder = s.attachments.custom_folder.is_some();
                    let choose_btn = surface::compact_secondary_button(
                        t.attachment_custom_folder_choose,
                        &btn_kit,
                        surface.card,
                    )
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        crate::app::request_pick_attachment_folder(s, tx);
                    })
                    .build(&btn_kit)
                    .key("attachment-custom-folder-choose");
                    let clear_btn = Button::new(t.export_css_clear)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .disabled(!has_custom_folder)
                        .on_press(|s: &mut State| {
                            s.set_attachment_custom_folder(None);
                        })
                        .build(&btn_kit)
                        .key("attachment-custom-folder-clear");
                    let custom_folder_readout = match s
                        .attachments
                        .custom_folder
                        .as_ref()
                        .map(|p| p.display().to_string())
                    {
                        Some(path_text) => text(path_text)
                            .key("attachment-custom-folder-path")
                            .font(k.ty.ui_compact)
                            .color(k.c.text_muted)
                            .wrap()
                            .w_full(),
                        None => text(t.attachment_custom_folder_none)
                            .key("attachment-custom-folder-path")
                            .font(k.ty.ui_compact)
                            .color(k.c.text_faint)
                            .wrap()
                            .w_full(),
                    };
                    attachments_group = attachments_group.child(
                        col()
                            .key("setting-attachment-custom-folder")
                            .w_full()
                            .gap(6.0)
                            .child(
                                row()
                                    .w_full()
                                    .center_y()
                                    .justify_between()
                                    .gap(16.0)
                                    .child(
                                        text(t.attachment_custom_folder)
                                            .font(k.ty.ui_medium)
                                            .color(k.c.text_base),
                                    )
                                    .child(
                                        row()
                                            .center_y()
                                            .gap(8.0)
                                            .child(choose_btn)
                                            .child(clear_btn),
                                    ),
                            )
                            .child(custom_folder_readout),
                    );
                }
                AttachmentFolderMode::SameFolder => {}
            }

            let copy_dropped = s.attachments.copy_dropped_images;
            let copy_dropped_toggle = crate::ui::with_pressed_state(
                if copy_dropped {
                    surface::compact_primary_button(t.toggle_on, &btn_kit, surface)
                } else {
                    surface::compact_secondary_button(t.toggle_off, &btn_kit, surface.card)
                }
                .on_press(|s: &mut State| {
                    s.set_copy_dropped_images(!s.attachments.copy_dropped_images);
                })
                .build(&btn_kit)
                .key("copy-dropped-images-toggle")
                .label(t.copy_dropped_images),
                copy_dropped,
            );
            attachments_group = attachments_group.child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(
                        row()
                            .key("setting-copy-dropped-images")
                            .w_full()
                            .center_y()
                            .justify_between()
                            .gap(16.0)
                            .child(
                                text(t.copy_dropped_images)
                                    .font(k.ty.ui_medium)
                                    .color(k.c.text_base),
                            )
                            .child(copy_dropped_toggle),
                    )
                    .child(
                        text(t.copy_dropped_images_description)
                            .key("copy-dropped-images-description")
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .wrap()
                            .w_full(),
                    ),
            );

            col()
                .w_full()
                .px(content_px)
                .py(22.0)
                .gap(20.0)
                .child(text(t.general).font(heading_style).color(k.c.text_base))
                .child(default_group)
                .child(subtle_horizontal_rule(k))
                .child(
                    col()
                        .w_full()
                        .gap(12.0)
                        .child(
                            col()
                                .w_full()
                                .gap(4.0)
                                .child(settings_row(
                                    "setting-auto-save",
                                    is_narrow,
                                    text(t.auto_save).font(k.ty.ui_medium).color(k.c.text_base),
                                    auto_save_toggle,
                                ))
                                .child(
                                    text(t.auto_save_description)
                                        .key("auto-save-description")
                                        .font(k.ty.small)
                                        .color(k.c.text_muted)
                                        .wrap()
                                        .w_full(),
                                ),
                        )
                        .child(
                            col()
                                .key("setting-auto-save-interval")
                                .w_full()
                                .gap(8.0)
                                .child(
                                    text(t.auto_save_interval)
                                        .font(k.ty.ui_medium)
                                        .color(if auto_save_enabled {
                                            k.c.text_base
                                        } else {
                                            k.c.text_faint
                                        })
                                        .wrap()
                                        .w_full(),
                                )
                                .child(interval_buttons),
                        ),
                )
                .child(subtle_horizontal_rule(k))
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(settings_row(
                            "setting-restore-session",
                            is_narrow,
                            text(t.restore_session)
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                            restore_session_toggle,
                        ))
                        .child(
                            text(t.restore_session_description)
                                .key("restore-session-description")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(subtle_horizontal_rule(k))
                .child(settings_row(
                    "setting-auto-pair",
                    is_narrow,
                    text(t.auto_pair).font(k.ty.ui_medium).color(k.c.text_base),
                    auto_pair_toggle,
                ))
                .child(subtle_horizontal_rule(k))
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(settings_row(
                            "setting-auto-update-links",
                            is_narrow,
                            text(t.auto_update_links)
                                .font(k.ty.ui_medium)
                                .color(k.c.text_base),
                            auto_update_links_toggle,
                        ))
                        .child(
                            text(t.auto_update_links_description)
                                .key("auto-update-links-description")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(subtle_horizontal_rule(k))
                .child(attachments_group)
                .child(subtle_horizontal_rule(k))
                .child(spellcheck_group)
        }
        SettingsSection::Shortcuts => {
            let is_all_default = s.shortcuts.is_all_default();
            let reset_all_btn =
                surface::compact_secondary_button(t.shortcut_reset_all, &btn_kit, surface.card)
                    .disabled(is_all_default)
                    .on_press(|s: &mut State| {
                        s.shortcuts.reset_all();
                        if let Some(dialog) = &mut s.settings {
                            dialog.recording_shortcut = None;
                            dialog.shortcut_error = None;
                        }
                        s.persist_config();
                    })
                    .build(&btn_kit)
                    .key("shortcuts-reset-all");

            let mut page = col().w_full().px(content_px).py(22.0).gap(16.0).child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .justify_between()
                            .child(text(t.shortcuts).font(heading_style).color(k.c.text_base))
                            .child(reset_all_btn),
                    )
                    .child(
                        text(shortcut_instructions(lang))
                            .key("shortcuts-instructions")
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    ),
            );

            let recording_bg = k.alpha(k.c.border_focus, if k.dark { 0.14 } else { 0.08 });
            let idle_bg = surface::secondary_fill(k, surface.card);
            let danger_bg = surface::danger_soft_fill(k, surface.card);

            for (group_idx, &(group, actions)) in ShortcutAction::GROUPS.iter().enumerate() {
                if group_idx > 0 {
                    page = page.child(subtle_horizontal_rule(k));
                }
                let mut group_col = col().w_full().gap(6.0).child(
                    text(group.label(lang))
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                );
                for &action in actions {
                    let is_recording = dialog.recording_shortcut == Some(action);
                    let is_default = s.shortcuts.is_default(action);
                    let caps = s.shortcuts.keycaps(action);
                    let is_bound = !caps.is_empty();

                    let mut right = row().center_y().gap(6.0);
                    if !is_default {
                        let reset_btn = Button::new(t.shortcut_reset)
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Regular)
                            .on_press(move |s: &mut State| {
                                s.shortcuts.reset(action);
                                if let Some(dialog) = &mut s.settings {
                                    if dialog.recording_shortcut == Some(action) {
                                        dialog.recording_shortcut = None;
                                    }
                                    dialog.shortcut_error = None;
                                }
                                s.persist_config();
                            })
                            .build(&btn_kit)
                            .key(format!("shortcut-reset-{}", action.id()))
                            .label(shortcut_reset_label(lang, action.label(lang)));
                        right = right.child(reset_btn);
                    }
                    if is_bound {
                        let clear_btn = Button::new(t.shortcut_clear)
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Regular)
                            .on_press(move |s: &mut State| {
                                s.shortcuts.set(action, None);
                                if let Some(dialog) = &mut s.settings {
                                    if dialog.recording_shortcut == Some(action) {
                                        dialog.recording_shortcut = None;
                                    }
                                    dialog.shortcut_error = None;
                                }
                                s.persist_config();
                            })
                            .build(&btn_kit)
                            .key(format!("shortcut-clear-{}", action.id()))
                            .label(shortcut_clear_label(lang, action.label(lang)));
                        right = right.child(clear_btn);
                    }

                    let bind_content = if is_recording {
                        text(t.shortcut_press_keys)
                            .font(k.ty.small_medium)
                            .color(k.c.text_accent)
                            .a11y_hidden()
                    } else if caps.is_empty() {
                        text(t.shortcut_unset)
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .a11y_hidden()
                    } else {
                        Keybind::new(&caps)
                            .variant(KeybindVariant::Neutral)
                            .build(k)
                            .a11y_hidden()
                    };

                    let bind_label = if is_recording {
                        shortcut_recording_label(lang, action.label(lang))
                    } else {
                        crate::i18n::shortcut_binding_label(lang, action.label(lang), &caps)
                    };

                    let mut bind_surface = row()
                        .key(format!("shortcut-bind-{}", action.id()))
                        .min_h(k.text_size(28.0).round())
                        .min_w(k.text_size(104.0).round())
                        .px(10.0)
                        .py(3.0)
                        .center()
                        .radius(6.0)
                        .fill(if is_recording { recording_bg } else { idle_bg })
                        .hover(k.c.hover)
                        .press(k.c.pressed)
                        .child(bind_content);
                    if is_recording {
                        bind_surface = bind_surface.border(1.5, k.c.border_focus);
                    }

                    let bind_btn = crate::ui::accessible_toggle_button(
                        bind_surface,
                        bind_label,
                        is_recording,
                        true,
                        k,
                        move |s: &mut State| {
                            if let Some(dialog) = &mut s.settings {
                                dialog.shortcut_error = None;
                                if dialog.recording_shortcut == Some(action) {
                                    dialog.recording_shortcut = None;
                                } else {
                                    dialog.recording_shortcut = Some(action);
                                }
                            }
                        },
                    );
                    right = right.child(bind_btn);

                    group_col = group_col.child(
                        row()
                            .key(format!("shortcut-row-{}", action.id()))
                            .w_full()
                            .min_h(k.text_size(34.0).round())
                            .py(3.0)
                            .center_y()
                            .justify_between()
                            .gap(16.0)
                            .child(
                                text(action.label(lang))
                                    .font(k.ty.ui_medium)
                                    .color(k.c.text_base),
                            )
                            .child(right),
                    );

                    if let Some(err) = dialog.shortcut_error
                        && err.action() == action
                    {
                        let notice = match err {
                            ShortcutRecordingError::Conflict { owner, chord, .. } => {
                                let err_msg = shortcut_conflict_message(lang, owner.label(lang));
                                let mut actions_row = row().center_y().gap(6.0);
                                let replace_btn = surface::compact_secondary_button(
                                    t.shortcut_conflict_replace,
                                    &btn_kit,
                                    danger_bg,
                                )
                                .on_press(move |s: &mut State| {
                                    s.shortcuts.set(owner, None);
                                    s.shortcuts.set(action, Some(chord));
                                    if let Some(dialog) = &mut s.settings {
                                        dialog.recording_shortcut = None;
                                        dialog.shortcut_error = None;
                                    }
                                    s.persist_config();
                                })
                                .build(&btn_kit)
                                .key("shortcut-conflict-replace")
                                .label(shortcut_conflict_replace_label(lang, owner.label(lang)));
                                actions_row = actions_row.child(replace_btn);
                                if is_bound {
                                    let swap_btn = surface::compact_secondary_button(
                                        t.shortcut_conflict_swap,
                                        &btn_kit,
                                        danger_bg,
                                    )
                                    .on_press(move |s: &mut State| {
                                        if let Some(previous_chord) = s.shortcuts.chord(action) {
                                            s.shortcuts.set(owner, Some(previous_chord));
                                            s.shortcuts.set(action, Some(chord));
                                        }
                                        if let Some(dialog) = &mut s.settings {
                                            dialog.recording_shortcut = None;
                                            dialog.shortcut_error = None;
                                        }
                                        s.persist_config();
                                    })
                                    .build(&btn_kit)
                                    .key("shortcut-conflict-swap")
                                    .label(shortcut_conflict_swap_label(lang, owner.label(lang)));
                                    actions_row = actions_row.child(swap_btn);
                                }
                                crate::ui::alert_banner(
                                    row()
                                        .key("shortcut-conflict")
                                        .label(err_msg.clone())
                                        .w_full()
                                        .px(10.0)
                                        .py(6.0)
                                        .radius(8.0)
                                        .fill(danger_bg)
                                        .center_y()
                                        .justify_between()
                                        .gap(8.0)
                                        .child(
                                            text(err_msg)
                                                .grow(1.0)
                                                .min_w(0.0)
                                                .wrap()
                                                .font(k.ty.ui_compact)
                                                .color(k.c.danger.fg),
                                        )
                                        .child(actions_row),
                                )
                            }
                            ShortcutRecordingError::InvalidKey(_) => {
                                let err_msg =
                                    shortcut_invalid_key_message(lang, action.label(lang));
                                crate::ui::alert_banner(
                                    row()
                                        .key("shortcut-invalid")
                                        .label(err_msg.clone())
                                        .w_full()
                                        .px(10.0)
                                        .py(6.0)
                                        .radius(8.0)
                                        .fill(danger_bg)
                                        .child(
                                            text(err_msg)
                                                .grow(1.0)
                                                .min_w(0.0)
                                                .wrap()
                                                .font(k.ty.ui_compact)
                                                .color(k.c.danger.fg),
                                        ),
                                )
                            }
                        };
                        group_col = group_col.child(notice);
                    }
                }
                page = page.child(group_col);
            }
            page
        }
    };

    let section_label = match dialog.section {
        SettingsSection::Appearance => t.appearance,
        SettingsSection::General => t.general,
        SettingsSection::Shortcuts => t.shortcuts,
    };
    let mut content = crate::ui::accessible_tabpanel(
        col()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(section_body),
        "settings-content",
        section_label,
    );
    content = if is_narrow {
        content.w_full()
    } else {
        content.h_full()
    };

    let body = if is_narrow {
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(sidebar)
            .child(subtle_horizontal_rule(k))
            .child(content.scroll_bar(k))
    } else {
        row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(sidebar)
            .child(subtle_vertical_rule(k))
            .child(content.scroll_bar(k))
    };

    let panel = col()
        .key("settings-panel")
        .w_full()
        .h_full()
        .fill(surface.card)
        .radius(surface::CONFIRM_DIALOG_RADIUS)
        .clip_rounded(surface::CONFIRM_DIALOG_RADIUS)
        .child(header)
        .child(subtle_horizontal_rule(k))
        .child(body);

    surface::build_custom_modal(
        "settings",
        t.settings,
        dialog_w,
        Some(dialog_h),
        None,
        panel.grow(1.0).min_h(0.0),
        k,
        overlays,
        |s: &mut State, tx: &mut Tx| s.close_settings(tx),
    );

    promote_picker_modal(code_picker_overlays, close_code_font_picker, overlays);
    promote_picker_modal(base_picker_overlays, close_base_font_picker, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_resolves_dark_flag_across_explicit_and_system_modes() {
        assert!(!Theme::Light.is_dark(false));
        assert!(!Theme::Light.is_dark(true));
        assert!(Theme::Dark.is_dark(false));
        assert!(Theme::Dark.is_dark(true));
        assert!(!Theme::System.is_dark(false));
        assert!(Theme::System.is_dark(true));
    }

    #[test]
    fn appearance_formats_default_and_quoted_font_stacks() {
        let defaults = AppearanceSettings::default();
        assert_eq!(
            defaults.font_families(),
            (DEFAULT_BASE_FONT.to_owned(), DEFAULT_CODE_FONT.to_owned())
        );

        let blank = AppearanceSettings {
            theme: Theme::Light,
            language: Language::Zh,
            base_font: Some("   ".to_owned()),
            code_font: Some("".to_owned()),
            ..AppearanceSettings::default()
        };
        assert_eq!(
            blank.font_families(),
            (DEFAULT_BASE_FONT.to_owned(), DEFAULT_CODE_FONT.to_owned())
        );

        let custom = AppearanceSettings {
            theme: Theme::Dark,
            language: Language::En,
            base_font: Some("Microsoft YaHei".to_owned()),
            code_font: Some(r#"Cascadia "Mono"\Dev"#.to_owned()),
            ..AppearanceSettings::default()
        };
        assert_eq!(
            custom.font_families(),
            (
                format!("\"Microsoft YaHei\", {DEFAULT_BASE_FONT}"),
                format!("\"Cascadia \\\"Mono\\\"\\\\Dev\", {DEFAULT_CODE_FONT}"),
            )
        );
    }

    #[test]
    fn bundled_fonts_register_idempotently_with_expected_families() {
        register_bundled_fonts();
        register_bundled_fonts();

        let mut registered = Vec::new();
        for bytes in BUNDLED_FONT_BYTES {
            let families = rune::text::add_font(*bytes);
            assert!(
                !families.is_empty(),
                "expected bundled font bytes to register at least one family"
            );
            registered.extend(families);
        }
        assert!(registered.iter().any(|name| name == BUNDLED_CODE_FONT));
    }

    #[test]
    fn font_picker_options_include_bundled_fonts_and_deduplicate() {
        let base_zh = build_base_font_options(&[], Language::Zh);
        assert_eq!(base_zh[0].id, "");
        assert_eq!(base_zh[1].id, BUNDLED_BASE_LATIN_FONT);
        assert_eq!(base_zh[1].detail, "");
        assert_eq!(base_zh[2].id, BUNDLED_CODE_FONT);
        assert_eq!(base_zh[2].detail, strings(Language::Zh).font_monospace);

        let code_en = build_code_font_options(&[], Language::En);
        assert_eq!(code_en[0].id, "");
        assert_eq!(code_en[1].id, BUNDLED_CODE_FONT);
        assert_eq!(code_en[1].detail, "Monospace");
        assert_eq!(code_en[2].id, BUNDLED_BASE_LATIN_FONT);

        let duplicated: Vec<InstalledFamily> = installed_families()
            .iter()
            .filter(|f| {
                f.name().eq_ignore_ascii_case(BUNDLED_BASE_LATIN_FONT)
                    || f.name().eq_ignore_ascii_case(BUNDLED_CODE_FONT)
            })
            .cloned()
            .collect();
        let deduped = build_code_font_options(&duplicated, Language::Zh);
        let latin_count = deduped
            .iter()
            .filter(|opt| opt.id.eq_ignore_ascii_case(BUNDLED_BASE_LATIN_FONT))
            .count();
        let code_count = deduped
            .iter()
            .filter(|opt| opt.id.eq_ignore_ascii_case(BUNDLED_CODE_FONT))
            .count();
        assert_eq!(latin_count, 1);
        assert_eq!(code_count, 1);
    }

    #[test]
    fn build_font_options_deduplicates_ascii_case_insensitively_in_linear_time() {
        let synthetic = [
            ("  ", false),
            ("", true),
            ("inter", false),
            ("  INTER  ", true),
            ("geist mono", false),
            ("Fira Code", true),
            ("fira code", false),
            ("  FIRA CODE ", true),
            ("Noto Sans", false),
            ("noto sans", true),
            ("JetBrains Mono", true),
        ];

        let code_opts = build_font_options_from(synthetic, Language::En, true);
        let code_ids: Vec<&str> = code_opts.iter().map(|opt| opt.id.as_str()).collect();
        assert_eq!(
            code_ids,
            vec![
                "",
                BUNDLED_CODE_FONT,
                "Fira Code",
                "JetBrains Mono",
                BUNDLED_BASE_LATIN_FONT,
                "Noto Sans",
            ]
        );
        assert_eq!(code_opts[1].detail, "Monospace");
        assert_eq!(code_opts[2].detail, "Monospace");
        assert_eq!(code_opts[3].detail, "Monospace");
        assert_eq!(code_opts[4].detail, "");
        assert_eq!(code_opts[5].detail, "");

        let base_opts = build_font_options_from(synthetic, Language::Zh, false);
        let base_ids: Vec<&str> = base_opts.iter().map(|opt| opt.id.as_str()).collect();
        assert_eq!(
            base_ids,
            vec![
                "",
                BUNDLED_BASE_LATIN_FONT,
                "Noto Sans",
                BUNDLED_CODE_FONT,
                "Fira Code",
                "JetBrains Mono",
            ]
        );
        assert_eq!(base_opts[0].detail, "");
        assert_eq!(base_opts[1].detail, "");
        assert_eq!(base_opts[2].detail, "");
        assert_eq!(base_opts[3].detail, strings(Language::Zh).font_monospace);
        assert_eq!(base_opts[4].detail, strings(Language::Zh).font_monospace);
        assert_eq!(base_opts[5].detail, strings(Language::Zh).font_monospace);

        let many: Vec<(String, bool)> = (0..1_000)
            .flat_map(|i| {
                [
                    (format!("Font Family {i:04}"), i % 2 == 0),
                    (format!("font family {i:04}"), i % 2 == 1),
                ]
            })
            .collect();
        let deduped_many = build_font_options_from(
            many.iter().map(|(name, mono)| (name.as_str(), *mono)),
            Language::En,
            true,
        );
        // 1 default + 2 bundled + 1000 unique synthetic families
        assert_eq!(deduped_many.len(), 1_003);
    }

    #[test]
    fn font_catalog_returns_bundled_immediately_and_wakes_ui_when_loaded() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let catalog = Arc::new(FontCatalog::new());
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let loader_calls = Arc::new(AtomicUsize::new(0));
        let wake_calls = Arc::new(AtomicUsize::new(0));

        let gate_bg = Arc::clone(&gate);
        let loader_calls_bg = Arc::clone(&loader_calls);
        let wake_calls_cb = Arc::clone(&wake_calls);

        catalog.ensure_loading(
            Some(Box::new(move || {
                wake_calls_cb.fetch_add(1, Ordering::SeqCst);
            })),
            move || {
                loader_calls_bg.fetch_add(1, Ordering::SeqCst);
                let (lock, cvar) = &*gate_bg;
                let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*open {
                    open = cvar.wait(open).unwrap_or_else(|e| e.into_inner());
                }
                build_loaded_font_options([("Fira Code", true), ("Noto Sans", false)])
            },
        );

        // Repeated calls while loading must not spawn a second loader.
        let loader_calls_second = Arc::clone(&loader_calls);
        catalog.ensure_loading(None, move || {
            loader_calls_second.fetch_add(1, Ordering::SeqCst);
            build_loaded_font_options(std::iter::empty())
        });

        // Before background enumeration finishes, bundled options are returned immediately.
        assert!(!catalog.is_loaded());
        let bundled_code: Vec<&str> = catalog
            .code_options(Language::En)
            .iter()
            .map(|opt| opt.id.as_str())
            .collect();
        assert_eq!(
            bundled_code,
            vec!["", BUNDLED_CODE_FONT, BUNDLED_BASE_LATIN_FONT]
        );
        let bundled_base: Vec<&str> = catalog
            .base_options(Language::Zh)
            .iter()
            .map(|opt| opt.id.as_str())
            .collect();
        assert_eq!(
            bundled_base,
            vec!["", BUNDLED_BASE_LATIN_FONT, BUNDLED_CODE_FONT]
        );
        assert_eq!(wake_calls.load(Ordering::SeqCst), 0);

        // Release the background loader and wait for completion.
        {
            let (lock, cvar) = &*gate;
            let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
            *open = true;
            cvar.notify_all();
        }
        catalog.wait_until_loaded();

        assert!(catalog.is_loaded());
        assert_eq!(loader_calls.load(Ordering::SeqCst), 1);
        assert_eq!(wake_calls.load(Ordering::SeqCst), 1);

        let full_code: Vec<&str> = catalog
            .code_options(Language::En)
            .iter()
            .map(|opt| opt.id.as_str())
            .collect();
        assert_eq!(
            full_code,
            vec![
                "",
                BUNDLED_CODE_FONT,
                "Fira Code",
                BUNDLED_BASE_LATIN_FONT,
                "Noto Sans",
            ]
        );
        let full_base: Vec<&str> = catalog
            .base_options(Language::Zh)
            .iter()
            .map(|opt| opt.id.as_str())
            .collect();
        assert_eq!(
            full_base,
            vec![
                "",
                BUNDLED_BASE_LATIN_FONT,
                "Noto Sans",
                BUNDLED_CODE_FONT,
                "Fira Code",
            ]
        );
    }

    #[test]
    fn persisted_config_round_trips_atomically() {
        let dir = std::env::temp_dir().join(format!("mdx-cfg-test-{}", std::process::id()));
        let path = dir.join("config.json");
        let cfg = PersistedConfig {
            theme: Theme::Dark,
            light_preset: ThemePreset::Sepia,
            dark_preset: ThemePreset::Nord,
            language: Language::En,
            base_font: Some("Inter".to_owned()),
            code_font: Some("Geist Mono".to_owned()),
            text_scale: 1.5,
            export_css_path: Some(PathBuf::from("custom/brand.css")),
            prose_width: ProseWidth::Wide,
            line_height: 1.8,
            focus_mode: true,
            typewriter_mode: true,
            shortcuts: ShortcutConfig {
                reload: "f5".to_owned(),
                ..ShortcutConfig::default()
            },
            outline_width: 312.0,
            split_ratio: 0.42,
            sidebar_mode: SidebarMode::Files,
            window_width: Some(1440.0),
            window_height: Some(900.0),
            window_maximized: true,
            last_seen_version: Some("0.1.2".to_owned()),
            pending_changelog: Some(crate::updater::PendingChangelog {
                from_version: Some("0.1.1".to_owned()),
                version: "0.1.2".to_owned(),
                tag: "v0.1.2".to_owned(),
                notes: "- Added window size persistence".to_owned(),
                html_url: "https://github.com/kurerere/mdx/releases/tag/v0.1.2".to_owned(),
            }),
            recent: vec![PathBuf::from("README.md")],
            recent_folders: vec![PathBuf::from("docs")],
            auto_save_enabled: true,
            auto_save_interval_secs: 120,
            restore_session_on_startup: false,
            auto_pair_enabled: false,
            spellcheck_enabled: false,
            spellcheck_language: "en_GB".to_owned(),
            custom_dictionary_words: vec!["MdxWord".to_owned()],
            auto_update_links_on_rename: false,
            attachment_folder_mode: AttachmentFolderMode::CustomFolder,
            attachment_subfolder: "${filename}.assets".to_owned(),
            attachment_custom_folder: Some(PathBuf::from("media/uploads")),
            copy_dropped_images: true,
        };
        save_config_to(&path, &cfg).expect("save config");
        let loaded = load_config_from(&path).into_loaded().expect("load config");
        assert_eq!(loaded, cfg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_config_without_window_fields_deserializes_with_defaults() {
        let legacy = r#"{
            "theme": "dark",
            "language": "en",
            "outline_width": 280.0,
            "recent": []
        }"#;
        let parsed: PersistedConfig = serde_json::from_str(legacy).expect("parse legacy config");
        assert_eq!(parsed.theme, Theme::Dark);
        assert_eq!(parsed.light_preset, ThemePreset::Light);
        assert_eq!(parsed.dark_preset, ThemePreset::Dark);
        assert_eq!(parsed.export_css_path, None);
        assert_eq!(parsed.language, Language::En);
        assert_eq!(parsed.outline_width, 280.0);
        assert_eq!(parsed.window_width, None);
        assert_eq!(parsed.window_height, None);
        assert!(!parsed.window_maximized);
        assert_eq!(parsed.last_seen_version, None);
        assert_eq!(parsed.pending_changelog, None);
        assert_eq!(parsed.text_scale, TEXT_SCALE_DEFAULT);
        assert!(!parsed.auto_save_enabled);
        assert_eq!(
            parsed.auto_save_interval_secs,
            AUTO_SAVE_INTERVAL_DEFAULT_SECS
        );
        assert!(parsed.restore_session_on_startup);
        assert!(parsed.auto_pair_enabled);
        assert!(parsed.spellcheck_enabled);
        assert_eq!(
            parsed.spellcheck_language,
            crate::spellcheck::DEFAULT_SPELLCHECK_LANGUAGE
        );
        assert!(parsed.custom_dictionary_words.is_empty());
        assert!(parsed.auto_update_links_on_rename);
        assert_eq!(
            parsed.attachment_folder_mode,
            AttachmentFolderMode::Subfolder
        );
        assert_eq!(parsed.attachment_subfolder, DEFAULT_ATTACHMENT_SUBFOLDER);
        assert_eq!(parsed.attachment_custom_folder, None);
        assert!(!parsed.copy_dropped_images);
        assert_eq!(
            parsed.shortcuts.spec(ShortcutAction::ZoomIn),
            ShortcutAction::ZoomIn.default_spec()
        );
        assert_eq!(
            parsed.shortcuts.spec(ShortcutAction::ZoomOut),
            ShortcutAction::ZoomOut.default_spec()
        );
        assert_eq!(
            parsed.shortcuts.spec(ShortcutAction::ZoomReset),
            ShortcutAction::ZoomReset.default_spec()
        );
    }

    #[test]
    fn text_scale_clamping_and_stepping_respect_bounds() {
        assert_eq!(sanitize_text_scale(1.0), 1.0);
        assert_eq!(sanitize_text_scale(0.1), TEXT_SCALE_MIN);
        assert_eq!(sanitize_text_scale(5.0), TEXT_SCALE_MAX);
        assert_eq!(sanitize_text_scale(f32::NAN), TEXT_SCALE_DEFAULT);
        assert_eq!(sanitize_text_scale(-2.0), TEXT_SCALE_DEFAULT);

        assert_eq!(effective_text_scale(1.0, 1.0), 1.0);
        assert_eq!(effective_text_scale(1.5, 1.5), 2.25);
        assert_eq!(effective_text_scale(2.0, 2.0), EFFECTIVE_TEXT_SCALE_MAX);
        assert_eq!(effective_text_scale(0.5, 0.75), EFFECTIVE_TEXT_SCALE_MIN);
        assert_eq!(effective_text_scale(f32::NAN, 1.5), 1.5);

        let mut s = TEXT_SCALE_MIN;
        assert_eq!(step_text_scale_down(s), TEXT_SCALE_MIN);
        for _ in 0..20 {
            s = step_text_scale_up(s);
        }
        assert_eq!(s, TEXT_SCALE_MAX);
        assert_eq!(step_text_scale_up(s), TEXT_SCALE_MAX);
        for _ in 0..20 {
            s = step_text_scale_down(s);
        }
        assert_eq!(s, TEXT_SCALE_MIN);
    }

    #[cfg(unix)]
    #[test]
    fn save_config_to_ignores_preplanted_temp_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let canary = dir.path().join("canary.txt");
        let pid = std::process::id();
        for seq in 1..=4 {
            let decoy = dir.path().join(format!(".mdx-cfg-{pid}-{seq}.tmp"));
            symlink(&canary, &decoy).expect("plant dangling symlink");
        }

        let cfg_path = dir.path().join("config.json");
        let cfg = PersistedConfig {
            theme: Theme::Dark,
            language: Language::En,
            ..PersistedConfig::default()
        };
        save_config_to(&cfg_path, &cfg).expect("save config");
        assert!(
            !canary.exists(),
            "dangling temp symlink must not be followed"
        );
        assert_eq!(
            load_config_from(&cfg_path),
            ConfigLoadOutcome::Loaded(Box::new(cfg))
        );
    }

    #[test]
    fn config_writer_spawns_lazily_and_drains_on_drop() {
        let dir = std::env::temp_dir().join(format!("mdx-cfg-writer-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");

        let mut writer = ConfigWriter::new();
        assert!(!writer.has_worker());
        writer.flush();
        assert!(!writer.has_worker());
        assert_eq!(writer.writes_completed(), 0);

        let cfg = PersistedConfig {
            theme: Theme::Dark,
            outline_width: 288.0,
            ..PersistedConfig::default()
        };
        writer.enqueue(path.clone(), cfg.clone(), None);
        assert!(writer.has_worker());
        drop(writer);

        let loaded = load_config_from(&path)
            .into_loaded()
            .expect("config drained on drop");
        assert_eq!(loaded, cfg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_config_from_distinguishes_missing_corrupt_and_unreadable() {
        let dir = tempfile::tempdir().expect("tempdir");

        let missing_path = dir.path().join("missing.json");
        assert_eq!(load_config_from(&missing_path), ConfigLoadOutcome::Missing);

        let corrupt_path = dir.path().join("corrupt.json");
        std::fs::write(&corrupt_path, "{ not valid json").expect("write corrupt");
        assert!(matches!(
            load_config_from(&corrupt_path),
            ConfigLoadOutcome::Corrupt(msg) if !msg.is_empty()
        ));

        let unreadable_dir = dir.path().join("is-a-dir.json");
        std::fs::create_dir_all(&unreadable_dir).expect("create dir");
        assert!(matches!(
            load_config_from(&unreadable_dir),
            ConfigLoadOutcome::Unreadable(msg) if !msg.is_empty()
        ));
    }

    #[test]
    fn backup_config_file_preserves_contents_without_clobbering_previous_backups() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.json");
        std::fs::write(&cfg_path, "{ broken 1").expect("write first corrupt");

        let first_backup = backup_config_file(&cfg_path).expect("first backup");
        assert_ne!(first_backup, cfg_path);
        assert_eq!(first_backup.parent(), cfg_path.parent());
        assert_eq!(
            std::fs::read_to_string(&first_backup).expect("read first backup"),
            "{ broken 1"
        );

        std::fs::write(&cfg_path, "{ broken 2").expect("write second corrupt");
        let second_backup = backup_config_file(&cfg_path).expect("second backup");
        assert_ne!(second_backup, first_backup);
        assert_eq!(
            std::fs::read_to_string(&first_backup).expect("first backup preserved"),
            "{ broken 1"
        );
        assert_eq!(
            std::fs::read_to_string(&second_backup).expect("second backup preserved"),
            "{ broken 2"
        );
    }

    #[test]
    fn config_writer_records_write_failure_and_subsequent_success() {
        let dir = tempfile::tempdir().expect("tempdir");
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "not a directory").expect("create blocker file");
        let blocked_path = blocker.join("config.json");

        let mut writer = ConfigWriter::new();
        let cfg = PersistedConfig {
            theme: Theme::Dark,
            ..PersistedConfig::default()
        };
        writer.enqueue(blocked_path, cfg.clone(), None);
        writer.flush();

        let failed = writer.drain_completed();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].cfg, cfg);
        assert!(failed[0].outcome.is_err());

        let valid_path = dir.path().join("config.json");
        writer.enqueue(valid_path.clone(), cfg.clone(), None);
        writer.flush();

        let succeeded = writer.drain_completed();
        assert_eq!(succeeded.len(), 1);
        assert_eq!(succeeded[0].cfg, cfg);
        assert!(succeeded[0].outcome.is_ok());
        assert_eq!(
            load_config_from(&valid_path),
            ConfigLoadOutcome::Loaded(Box::new(cfg))
        );
    }

    #[test]
    fn theme_preset_serialization_and_system_resolution() {
        let presets = [
            (ThemePreset::Light, "\"light\"", false),
            (ThemePreset::Dark, "\"dark\"", true),
            (ThemePreset::Sepia, "\"sepia\"", false),
            (ThemePreset::Nord, "\"nord\"", true),
            (ThemePreset::SolarizedLight, "\"solarized-light\"", false),
            (ThemePreset::SolarizedDark, "\"solarized-dark\"", true),
        ];
        for (preset, json, expected_dark) in presets {
            assert_eq!(preset.is_dark(), expected_dark);
            assert_eq!(serde_json::to_string(&preset).expect("serialize"), json);
            let parsed: ThemePreset = serde_json::from_str(json).expect("deserialize");
            assert_eq!(parsed, preset);
        }

        let mut appearance = AppearanceSettings::default();
        assert_eq!(appearance.active_preset(false), ThemePreset::Light);
        assert_eq!(appearance.active_preset(true), ThemePreset::Light);

        appearance.select_preset(ThemePreset::Sepia);
        assert_eq!(appearance.theme, Theme::Light);
        assert_eq!(appearance.active_preset(false), ThemePreset::Sepia);
        assert_eq!(appearance.active_preset(true), ThemePreset::Sepia);

        appearance.select_preset(ThemePreset::Nord);
        assert_eq!(appearance.theme, Theme::Dark);
        assert_eq!(appearance.active_preset(false), ThemePreset::Nord);
        assert_eq!(appearance.active_preset(true), ThemePreset::Nord);

        appearance.theme = Theme::System;
        assert_eq!(appearance.active_preset(false), ThemePreset::Sepia);
        assert_eq!(appearance.active_preset(true), ThemePreset::Nord);
    }

    #[test]
    fn legacy_theme_only_configs_load_without_corruption() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (raw, expected_theme, expected_light, expected_dark) in [
            (
                r#"{"theme":"light"}"#,
                Theme::Light,
                ThemePreset::Light,
                ThemePreset::Dark,
            ),
            (
                r#"{"theme":"dark"}"#,
                Theme::Dark,
                ThemePreset::Light,
                ThemePreset::Dark,
            ),
            (
                r#"{"theme":"system"}"#,
                Theme::System,
                ThemePreset::Light,
                ThemePreset::Dark,
            ),
        ] {
            let path = dir.path().join("config.json");
            std::fs::write(&path, raw).expect("write legacy config");
            let loaded = load_config_from(&path)
                .into_loaded()
                .expect("legacy config must not be corrupt");
            assert_eq!(loaded.theme, expected_theme);
            assert_eq!(loaded.light_preset, expected_light);
            assert_eq!(loaded.dark_preset, expected_dark);
            assert_eq!(loaded.export_css_path, None);
        }
    }

    #[test]
    fn legacy_config_without_focus_typewriter_or_prose_layout_uses_safe_defaults() {
        let legacy = r#"{
            "theme": "light",
            "language": "en",
            "text_scale": 1.0
        }"#;
        let cfg: PersistedConfig = serde_json::from_str(legacy).expect("deserialize legacy");
        assert_eq!(cfg.prose_width, ProseWidth::Standard);
        assert!((cfg.line_height - LINE_HEIGHT_DEFAULT).abs() < 1e-6);
        assert!(!cfg.focus_mode);
        assert!(!cfg.typewriter_mode);
    }

    #[test]
    fn line_height_sanitization_clamps_bounds_and_non_finite_values() {
        assert_eq!(sanitize_line_height(f32::NAN), LINE_HEIGHT_DEFAULT);
        assert_eq!(sanitize_line_height(f32::INFINITY), LINE_HEIGHT_DEFAULT);
        assert_eq!(sanitize_line_height(f32::NEG_INFINITY), LINE_HEIGHT_DEFAULT);
        assert_eq!(sanitize_line_height(0.5), LINE_HEIGHT_MIN);
        assert_eq!(sanitize_line_height(4.2), LINE_HEIGHT_MAX);
        assert_eq!(sanitize_line_height(1.8), 1.8);
        assert!((line_height_scale(LINE_HEIGHT_DEFAULT) - 1.0).abs() < 1e-6);
        assert!(line_height_scale(LINE_HEIGHT_MAX) > 1.0);
        assert!(line_height_scale(LINE_HEIGHT_MIN) < 1.0);

        assert!((step_line_height_up(LINE_HEIGHT_DEFAULT) - 1.8).abs() < 1e-4);
        assert!((step_line_height_down(LINE_HEIGHT_DEFAULT) - 1.5).abs() < 1e-4);
        assert!((step_line_height_up(LINE_HEIGHT_MAX) - LINE_HEIGHT_MAX).abs() < 1e-4);
        assert!((step_line_height_down(LINE_HEIGHT_MIN) - LINE_HEIGHT_MIN).abs() < 1e-4);
    }

    #[test]
    fn prose_width_presets_match_expected_bounds_and_serde_round_trip() {
        assert_eq!(ProseWidth::Narrow.max_width(), Some(640.0));
        assert_eq!(ProseWidth::Standard.max_width(), Some(760.0));
        assert_eq!(ProseWidth::Wide.max_width(), Some(960.0));
        assert_eq!(ProseWidth::Full.max_width(), None);

        for &preset in ProseWidth::ALL {
            let json = serde_json::to_string(&preset).expect("serialize prose width");
            let back: ProseWidth = serde_json::from_str(&json).expect("deserialize prose width");
            assert_eq!(back, preset);
        }
    }

    #[test]
    fn attachment_folder_mode_serde_and_subfolder_sanitization() {
        for (mode, json) in [
            (AttachmentFolderMode::SameFolder, "\"same-folder\""),
            (AttachmentFolderMode::Subfolder, "\"subfolder\""),
            (AttachmentFolderMode::CustomFolder, "\"custom-folder\""),
        ] {
            assert_eq!(serde_json::to_string(&mode).expect("serialize"), json);
            let parsed: AttachmentFolderMode = serde_json::from_str(json).expect("deserialize");
            assert_eq!(parsed, mode);
        }

        assert_eq!(sanitize_attachment_subfolder("assets"), "assets");
        assert_eq!(
            sanitize_attachment_subfolder("${filename}.assets"),
            "${filename}.assets"
        );
        assert_eq!(
            sanitize_attachment_subfolder("images/${filename}"),
            "images/${filename}"
        );
        assert_eq!(sanitize_attachment_subfolder("./media/img"), "media/img");
        assert_eq!(sanitize_attachment_subfolder(""), "assets");
        assert_eq!(sanitize_attachment_subfolder("   "), "assets");
        assert_eq!(sanitize_attachment_subfolder("."), "assets");
        assert_eq!(sanitize_attachment_subfolder(".."), "assets");
        assert_eq!(sanitize_attachment_subfolder("../outside"), "assets");
        assert_eq!(sanitize_attachment_subfolder("a/../b"), "assets");
        assert_eq!(sanitize_attachment_subfolder("/etc/assets"), "assets");
        assert_eq!(sanitize_attachment_subfolder("C:\\assets"), "assets");
        assert_eq!(sanitize_attachment_subfolder("bad:dir"), "assets");
        assert_eq!(sanitize_attachment_subfolder("bad*dir"), "assets");
    }

    #[test]
    fn theme_card_preview_kit_scales_to_text_scale_max() {
        let base_kit = crate::ui::kit_with_preset(ThemePreset::Light, TEXT_SCALE_DEFAULT);
        let max_kit =
            crate::ui::kit_with_preset(ThemePreset::Light, sanitize_text_scale(TEXT_SCALE_MAX));
        assert!(
            (max_kit.text_size(9.5) - base_kit.text_size(9.5) * TEXT_SCALE_MAX).abs() < 1e-4,
            "preview heading size should scale to 200% without capping"
        );
        assert!(
            (max_kit.text_size(10.5) - base_kit.text_size(10.5) * TEXT_SCALE_MAX).abs() < 1e-4,
            "system active badge size should scale to 200% without capping"
        );
    }

    fn find_a11y_node<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        if node.get("key").and_then(|v| v.as_str()) == Some(key) {
            return Some(node);
        }
        node.get("children")
            .and_then(|v| v.as_array())
            .and_then(|children| children.iter().find_map(|c| find_a11y_node(c, key)))
    }

    fn a11y_states(node: &serde_json::Value) -> Vec<&str> {
        node.get("states")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn attachment_mode_radio_group_and_subfolder_sanitization_status_emit_a11y_semantics() {
        let mut rt = rune::Runtime::new(
            State::default(),
            crate::ui::view,
            (1280.0, 820.0),
            rune::Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.update(|s, _| {
            s.appearance.language = Language::En;
            s.attachments.folder_mode = AttachmentFolderMode::Subfolder;
            s.settings = Some(SettingsDialogState {
                section: SettingsSection::General,
                attachment_subfolder_edit: rune::TextEdit::new("assets"),
                ..SettingsDialogState::default()
            });
        });
        rt.frame(1.0 / 60.0);

        let a11y = rt.accessibility_json();
        let group =
            find_a11y_node(&a11y, "attachment-mode-group").expect("attachment-mode-group node");
        assert_eq!(group["role"], "radio-group");
        assert_eq!(group["name"], crate::i18n::EN.attachment_folder);
        let subfolder =
            find_a11y_node(&a11y, "attachment-mode-subfolder").expect("subfolder radio");
        assert_eq!(subfolder["role"], "radio-button");
        assert!(a11y_states(subfolder).contains(&"checked"));
        let same_folder =
            find_a11y_node(&a11y, "attachment-mode-same-folder").expect("same-folder radio");
        assert_eq!(same_folder["role"], "radio-button");
        assert!(!a11y_states(same_folder).contains(&"checked"));
        assert!(
            find_a11y_node(&a11y, "attachment-subfolder-status").is_none(),
            "no sanitization notice should appear before an invalid path is submitted"
        );

        // Enter on an invalid path rewrites to sanitized fallback and emits role="status" without stealing focus.
        rt.update(|s, tx| {
            if let Some(dialog) = &mut s.settings {
                dialog.attachment_subfolder_edit = rune::TextEdit::new("../outside");
                dialog.attachment_subfolder_edit.focused = true;
            }
            s.set_attachment_subfolder("../outside");
            tx.focus("attachment-subfolder-input", true);
        });
        rt.frame(1.0 / 60.0);
        rt.key(rune::KeyEvent {
            key: Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        let enter_a11y = rt.accessibility_json();
        let status = find_a11y_node(&enter_a11y, "attachment-subfolder-status")
            .expect("attachment-subfolder-status after Enter");
        assert_eq!(status["role"], "status");
        assert_eq!(
            status["name"],
            crate::i18n::attachment_subfolder_sanitized(Language::En, DEFAULT_ATTACHMENT_SUBFOLDER)
        );
        let focused_after_enter = rt
            .elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key);
        assert_eq!(
            focused_after_enter.as_deref(),
            Some("attachment-subfolder-input"),
            "status announcement must not steal focus from attachment-subfolder-input"
        );

        // Blur on an invalid path also emits the localized role="status" announcement.
        rt.update(|s, tx| {
            if let Some(dialog) = &mut s.settings {
                dialog.attachment_subfolder_notice = None;
                dialog.attachment_subfolder_edit = rune::TextEdit::new("bad:dir");
                dialog.attachment_subfolder_edit.focused = true;
            }
            s.set_attachment_subfolder("bad:dir");
            tx.focus("attachment-subfolder-input", true);
        });
        rt.frame(1.0 / 60.0);
        rt.update(|_, tx| {
            tx.focus("attachment-mode-subfolder", true);
        });
        rt.frame(1.0 / 60.0);

        let blur_a11y = rt.accessibility_json();
        let blur_status = find_a11y_node(&blur_a11y, "attachment-subfolder-status")
            .expect("attachment-subfolder-status after blur");
        assert_eq!(blur_status["role"], "status");
        assert_eq!(
            blur_status["name"],
            crate::i18n::attachment_subfolder_sanitized(Language::En, DEFAULT_ATTACHMENT_SUBFOLDER)
        );
    }
}
