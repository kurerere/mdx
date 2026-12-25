pub(crate) mod a11y;
pub(crate) mod code_block;
pub(crate) mod confirm_dialog;
pub(crate) use confirm_dialog as surface;
pub(crate) mod empty;
pub(crate) mod outline;
pub(crate) mod preview;
pub(crate) mod titlebar;

pub(crate) use a11y::*;
pub(crate) use titlebar::scaled_dialog_width;

use crate::app::*;
use crate::code_lang::code_lang_picker_overlay;
use crate::document::*;
use crate::error::ErrorBannerItem;
use crate::format::{
    copy_image_into_dir, format_toolbar_overlay, is_image_path, markdown_image_for_path,
    resolve_attachment_dir,
};
use crate::i18n::{
    Language, app_error_message, error_save_config, strings, warning_corrupt_config,
    warning_unreadable_config,
};
use crate::rich_md::{EditorBlock, RichBlockKind, new_rich_edit};
use crate::settings::settings_dialog;
use crate::slash::{block_menu_overlay, slash_menu_overlay};
use crate::table::table_toolbar_overlay;
use crate::ui::empty::*;
use crate::ui::outline::*;
use crate::ui::preview::*;
use crate::ui::titlebar::*;
use crate::updater;
use rune::{
    Color, Cursor, Curve, Cx, Easing, Edge, El, Icon, Key, Orientation, Phase, Spring, SpringPair,
    TextStyle, Transition, Tx, col, el, icon, row, text,
};
use rune_kit::{
    Button, ButtonVariant, ControlSize, DialogMetrics, IconButton, IconButtonVariant, Kit, Loader,
    MarkdownStyle, MenuMetrics, PopoverMetrics, TextAreaMetrics, glyphs,
};
use std::path::PathBuf;

pub(crate) const MIN_TARGET_SIZE: f32 = 24.0;

pub(crate) fn ensure_min_target(el: El) -> El {
    el.min_w(MIN_TARGET_SIZE).min_h(MIN_TARGET_SIZE)
}

pub(crate) fn hit_target(child: El) -> El {
    ensure_min_target(row().center().child(child))
}

pub(crate) fn scaled_height(k: &Kit, base_h: f32) -> f32 {
    k.text_size(base_h).round().max(MIN_TARGET_SIZE)
}

pub(crate) fn scaled_width(k: &Kit, base_w: f32) -> f32 {
    k.text_size(base_w).round().max(MIN_TARGET_SIZE)
}

pub(crate) fn scaled_row_height(el: El, k: &Kit, base_h: f32, pad_y: f32) -> El {
    el.min_h(scaled_height(k, base_h)).py(pad_y)
}

pub(crate) fn scaled_text_style(k: &Kit, size: f32, weight: f32, line_height: f32) -> TextStyle {
    k.text(TextStyle::new(size, weight).lh(line_height))
}

pub(crate) fn control_border(k: &Kit) -> Color {
    use crate::settings::ThemePreset;
    let alpha = match ThemePreset::from_kit(k) {
        ThemePreset::Light => 0.56,
        ThemePreset::Dark => 0.52,
        ThemePreset::Sepia => 0.60,
        ThemePreset::Nord => 0.60,
        ThemePreset::SolarizedLight => 0.64,
        ThemePreset::SolarizedDark => 0.58,
    };
    k.alpha(k.c.text_base, alpha)
}

#[cfg(test)]
pub(crate) fn control_border_strong(k: &Kit) -> Color {
    use crate::settings::ThemePreset;
    let alpha = match ThemePreset::from_kit(k) {
        ThemePreset::Light => 0.68,
        ThemePreset::Dark => 0.66,
        ThemePreset::Sepia => 0.72,
        ThemePreset::Nord => 0.72,
        ThemePreset::SolarizedLight => 0.76,
        ThemePreset::SolarizedDark => 0.70,
    };
    k.alpha(k.c.text_base, alpha)
}

pub(crate) fn active_focus_border(k: &Kit) -> Color {
    k.alpha(k.c.border_focus, 0.88)
}

pub(crate) fn blockquote_bar_color(k: &Kit) -> Color {
    control_border(k)
}

pub(crate) fn workspace_search_match_bg(k: &Kit) -> Color {
    use crate::settings::ThemePreset;
    let alpha = match ThemePreset::from_kit(k) {
        ThemePreset::Light | ThemePreset::Sepia | ThemePreset::SolarizedLight => 0.40,
        ThemePreset::Dark => 0.18,
        ThemePreset::Nord => 0.24,
        ThemePreset::SolarizedDark => 0.22,
    };
    rune::oklch(0.84, 0.14, 85.0).alpha(alpha)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FootnoteChipPalette {
    pub(crate) bg: Color,
    pub(crate) hover: Color,
    pub(crate) fg: Color,
    pub(crate) border: Option<(f32, Color)>,
}

pub(crate) fn footnote_chip_palette(k: &Kit, defined: bool) -> FootnoteChipPalette {
    use crate::settings::ThemePreset;
    let c = &k.c;
    let preset = ThemePreset::from_kit(k);
    if defined {
        let rest_alpha = if k.dark { 0.14 } else { 0.10 };
        let hover_alpha = match preset {
            ThemePreset::Light => 0.18,
            ThemePreset::Dark => 0.24,
            ThemePreset::Sepia => 0.15,
            ThemePreset::Nord => 0.18,
            ThemePreset::SolarizedLight => 0.13,
            ThemePreset::SolarizedDark => 0.20,
        };
        FootnoteChipPalette {
            bg: k.alpha(c.border_focus, rest_alpha),
            hover: k.alpha(c.border_focus, hover_alpha),
            fg: c.border_focus,
            border: None,
        }
    } else {
        let hover_alpha = match preset {
            ThemePreset::Light => 0.16,
            ThemePreset::Dark => 0.20,
            ThemePreset::Sepia => 0.14,
            ThemePreset::Nord => 0.16,
            ThemePreset::SolarizedLight => 0.14,
            ThemePreset::SolarizedDark => 0.18,
        };
        FootnoteChipPalette {
            bg: c.warning.bg,
            hover: k.alpha(c.warning.fg, hover_alpha),
            fg: c.warning.fg,
            border: Some((0.75, c.warning.border)),
        }
    }
}

pub(crate) fn scrollbar_thumb_colors(k: &Kit) -> (Color, Color) {
    use crate::settings::ThemePreset;
    let (rest, hover) = match ThemePreset::from_kit(k) {
        ThemePreset::Light => (0.54, 0.68),
        ThemePreset::Dark => (0.50, 0.64),
        ThemePreset::Sepia => (0.58, 0.70),
        ThemePreset::Nord => (0.58, 0.70),
        ThemePreset::SolarizedLight => (0.62, 0.74),
        ThemePreset::SolarizedDark => (0.56, 0.68),
    };
    (k.alpha(k.c.text_base, rest), k.alpha(k.c.text_base, hover))
}

#[derive(Clone, Copy)]
pub(crate) struct BlockCardPalette {
    pub(crate) fill: Color,
    pub(crate) header_fill: Color,
    pub(crate) hairline: Color,
}

pub(crate) fn block_card_palette(k: &Kit) -> BlockCardPalette {
    let c = &k.c;
    BlockCardPalette {
        fill: k.alpha(c.text_base, if k.dark { 0.08 } else { 0.032 }),
        header_fill: k.alpha(c.text_base, if k.dark { 0.11 } else { 0.052 }),
        hairline: control_border(k),
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AccentBadgePalette {
    pub(crate) bg: Color,
    pub(crate) fg: Color,
}

pub(crate) fn accent_badge_palette(k: &Kit) -> AccentBadgePalette {
    use crate::settings::ThemePreset;
    let hex = |s: &str| rune::color::hex(s).expect("valid badge hex color");
    let (fg, bg_alpha) = match ThemePreset::from_kit(k) {
        ThemePreset::Light => (hex("#134fa8"), 0.10),
        ThemePreset::Dark => (hex("#8ec5ff"), 0.16),
        ThemePreset::Sepia => (hex("#7f3b0e"), 0.10),
        ThemePreset::Nord => (hex("#bce4ef"), 0.16),
        ThemePreset::SolarizedLight => (hex("#105482"), 0.10),
        ThemePreset::SolarizedDark => (hex("#9ad0f7"), 0.16),
    };
    AccentBadgePalette {
        bg: k.alpha(k.c.text_accent, bg_alpha),
        fg,
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DiffPalette {
    pub(crate) added_fg: Color,
    pub(crate) added_bg: Color,
    pub(crate) removed_fg: Color,
    pub(crate) removed_bg: Color,
}

pub(crate) fn diff_palette(k: &Kit) -> DiffPalette {
    use crate::settings::ThemePreset;
    let hex = |s: &str| rune::color::hex(s).expect("valid diff hex color");
    let (added_fg, added_a, removed_fg, removed_a) = match ThemePreset::from_kit(k) {
        ThemePreset::Light => (hex("#146c32"), 0.10, hex("#a61d24"), 0.10),
        ThemePreset::Dark => (hex("#56d364"), 0.14, hex("#ff847d"), 0.14),
        ThemePreset::Sepia => (hex("#17662e"), 0.10, hex("#9f1d22"), 0.10),
        ThemePreset::Nord => (hex("#a6e3a1"), 0.12, hex("#ffb3b5"), 0.12),
        ThemePreset::SolarizedLight => (hex("#156930"), 0.10, hex("#a31f24"), 0.10),
        ThemePreset::SolarizedDark => (hex("#74d482"), 0.14, hex("#ff958e"), 0.14),
    };
    DiffPalette {
        added_fg,
        added_bg: k.alpha(added_fg, added_a),
        removed_fg,
        removed_bg: k.alpha(removed_fg, removed_a),
    }
}

pub(crate) fn block_card_header(left: El, controls: El, show_divider: bool, k: &Kit) -> El {
    let palette = block_card_palette(k);
    let mut header = row()
        .w_full()
        .min_h(k.text_size(32.0).round())
        .px(10.0)
        .py(3.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .fill(palette.header_fill);
    if show_divider {
        header = header.border_sides([0.0, 0.0, 0.5, 0.0], palette.hairline);
    }
    header.child(left).child(controls)
}

#[cfg(test)]
pub(crate) const PROSE_MAX_WIDTH: f32 = 760.0;
pub(crate) const GUTTER_WIDTH: f32 = 100.0;

pub(crate) fn gutter_width(k: &Kit) -> f32 {
    (GUTTER_WIDTH + (k.text_size(36.0) - 36.0).max(0.0)).round()
}

pub(crate) const APP_ICON_LIGHT_PNG: &[u8] = include_bytes!("../../assets/icon-light.png");
pub(crate) const APP_ICON_DARK_PNG: &[u8] = include_bytes!("../../assets/icon-dark.png");

pub(crate) static MARKDOWN_MARK: Icon = Icon {
    name: "mdx-mark",
    view: 64.0,
    body: concat!(
        r#"<path d="M 19.8 3.0 H 54.4 C 57.5 3.0 58.0 4.9 55.7 7.2 L 18.2 44.7 C 15.8 47.1 12.8 47.1 10.0 45.2 L 5.0 41.8 C 3.4 40.7 3.0 39.0 3.0 36.8 V 22.8 C 3.0 16.0 10.5 6.8 19.8 3.0 Z" fill="currentColor"/>"#,
        r#"<path d="M 39.1 29.8 V 54.5 C 39.1 58.6 36.2 61.0 32.0 61.0 H 9.5 C 6.6 61.0 6.1 59.2 8.2 57.1 L 36.6 28.7 C 37.9 27.4 39.1 28.0 39.1 29.8 Z" fill="currentColor"/>"#,
        r#"<path d="M 42.1 25.0 C 42.1 22.2 44.0 19.4 46.8 17.8 C 48.6 16.8 50.8 17.2 52.8 18.6 L 58.8 22.8 C 60.2 23.8 61.0 25.4 61.0 27.6 V 38.5 C 61.0 47.8 52.6 57.0 44.8 60.3 C 43.1 61.0 42.1 60.1 42.1 58.3 Z" fill="currentColor"/>"#,
    ),
};

pub(crate) static SOURCE_CODE_ICON: Icon = Icon {
    name: "mdx-source-code",
    view: 24.0,
    body: r#"<path d="M8 8L3.5 12L8 16M16 8L20.5 12L16 16M13.5 5.5L10.5 18.5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(crate) static PREVIEW_EYE_ICON: Icon = Icon {
    name: "mdx-preview-eye",
    view: 24.0,
    body: concat!(
        r#"<path d="M2 12s3.8-6.5 10-6.5S22 12 22 12s-3.8 6.5-10 6.5S2 12 2 12Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
        r#"<circle cx="12" cy="12" r="3" stroke="currentColor" stroke-width="1.8"/>"#,
    ),
};

pub(crate) static SPLIT_VIEW_ICON: Icon = Icon {
    name: "mdx-split-view",
    view: 24.0,
    body: concat!(
        r#"<rect x="3" y="4.5" width="18" height="15" rx="2.5" stroke="currentColor" stroke-width="1.8"/>"#,
        r#"<path d="M12 4.5V19.5" stroke="currentColor" stroke-width="1.8"/>"#,
    ),
};

pub(crate) const SPLIT_MIN_PANE_WIDTH: f32 = 260.0;
pub(crate) const SPLIT_MIN_TOTAL_WIDTH: f32 = 560.0;
pub(crate) const SPLIT_DIVIDER_WIDTH: f32 = 1.0;
pub(crate) const SPLIT_HANDLE_WIDTH: f32 = 24.0;
pub(crate) const SPLIT_DIVIDER_ACTIVE_WIDTH: f32 = 2.0;
pub(crate) const SPLIT_KEY_STEP_PX: f32 = 24.0;
pub(crate) const SPLIT_KEY_STEP_LARGE_PX: f32 = 64.0;
pub(crate) const DUAL_PANE_HEADER_HEIGHT: f32 = 34.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EffectiveViewState {
    Preview,
    Source,
    SplitActive,
    SplitPaused,
}

impl EffectiveViewState {
    #[inline]
    pub(crate) const fn from_mode(mode: DocumentMode, split_active: bool) -> Self {
        match mode {
            DocumentMode::Preview => Self::Preview,
            DocumentMode::Source => Self::Source,
            DocumentMode::Split if split_active => Self::SplitActive,
            DocumentMode::Split => Self::SplitPaused,
        }
    }

    #[inline]
    pub(crate) const fn uses_source_buffer(self) -> bool {
        match self {
            Self::Preview => DocumentMode::Preview.uses_source_buffer(),
            Self::Source => DocumentMode::Source.uses_source_buffer(),
            Self::SplitActive | Self::SplitPaused => DocumentMode::Split.uses_source_buffer(),
        }
    }

    #[inline]
    pub(crate) const fn is_split_active(self) -> bool {
        matches!(self, Self::SplitActive)
    }

    #[inline]
    pub(crate) const fn is_split_paused(self) -> bool {
        matches!(self, Self::SplitPaused)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SplitFallbackKind {
    SingleDocSplit,
    DualPaneCollapse,
}

pub(crate) fn split_fallback_notice(
    kind: SplitFallbackKind,
    sidebar_open: bool,
    pane_w: f32,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let notice_text = match kind {
        SplitFallbackKind::SingleDocSplit => t.split_paused_notice,
        SplitFallbackKind::DualPaneCollapse => t.dual_pane_paused_notice,
    };
    let mut actions = row().gap(6.0).center_y();
    if sidebar_open {
        actions = actions.child(
            Button::new(t.split_paused_close_sidebar)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State, _: &mut Tx| {
                    if s.sidebar_open {
                        s.toggle_sidebar();
                    }
                })
                .build(k)
                .key("split-fallback-close-sidebar"),
        );
    }
    actions = match kind {
        SplitFallbackKind::SingleDocSplit => actions.child(
            Button::new(t.preview)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    crate::input::toggle_document_mode(s, tx);
                })
                .build(k)
                .key("split-fallback-preview"),
        ),
        SplitFallbackKind::DualPaneCollapse => actions.child(
            Button::new(t.focus_other_pane)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State, _: &mut Tx| {
                    let _ = s.focus_other_pane();
                })
                .build(k)
                .key("split-fallback-focus-other-pane"),
        ),
    };

    let message = row()
        .gap(8.0)
        .center_y()
        .grow(1.0)
        .min_w(0.0)
        .child(
            icon(&SPLIT_VIEW_ICON, 14.0)
                .color(c.warning.fg)
                .a11y_hidden(),
        )
        .child(
            text(notice_text)
                .font(k.ty.small)
                .color(c.warning.fg)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        );

    let stack_actions = pane_w < 460.0 || (sidebar_open && pane_w < 520.0);
    let body = if stack_actions {
        col().w_full().gap(6.0).child(message).child(actions)
    } else {
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .justify_between()
            .child(message)
            .child(actions)
    };

    status_region(
        body.key("split-fallback-notice")
            .label(notice_text)
            .px(12.0)
            .py(8.0)
            .radius(8.0)
            .fill(c.warning.bg)
            .border(1.0, k.alpha(c.warning.fg, 0.22)),
    )
}

pub(crate) fn clamp_split_pane_widths(ratio: f32, pane_w: f32) -> (f32, f32) {
    let available = (pane_w - SPLIT_HANDLE_WIDTH).max(0.0);
    let min_w = SPLIT_MIN_PANE_WIDTH.min(available * 0.5);
    let max_source = (available - min_w).max(min_w);
    let desired = available * crate::settings::sanitize_split_ratio(ratio);
    let source_w = desired.clamp(min_w, max_source).round();
    let preview_w = (available - source_w).max(min_w);
    (source_w, preview_w)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn split_resize_handle(
    split_ratio: f32,
    pane_w: f32,
    dragging: bool,
    target: SplitDragTarget,
    motion_spring: Spring,
    reduced_motion: bool,
    lang: Language,
    k: &Kit,
) -> El {
    let rule_inset = (SPLIT_HANDLE_WIDTH - SPLIT_DIVIDER_WIDTH) * 0.5;
    let active_inset = (SPLIT_HANDLE_WIDTH - SPLIT_DIVIDER_ACTIVE_WIDTH) * 0.5;
    let available = (pane_w - SPLIT_HANDLE_WIDTH).max(1.0);
    let min_w = SPLIT_MIN_PANE_WIDTH.min(available * 0.5);
    let max_source = (available - min_w).max(min_w);
    let (cur_w, _) = clamp_split_pane_widths(split_ratio, pane_w);
    let effective_min_ratio = (min_w / available).max(crate::settings::SPLIT_RATIO_MIN);
    let effective_max_ratio = (max_source / available)
        .min(crate::settings::SPLIT_RATIO_MAX)
        .max(effective_min_ratio);
    let min_pct = f64::from((effective_min_ratio * 100.0).round());
    let max_pct = f64::from((effective_max_ratio * 100.0).round());
    let cur_pct = f64::from(((cur_w / available) * 100.0).round()).clamp(min_pct, max_pct);

    let idle_rule = el()
        .key("split-divider")
        .pin(Some(rule_inset), Some(0.0), None, Some(0.0))
        .w(SPLIT_DIVIDER_WIDTH)
        .fill(k.c.border_muted)
        .a11y_hidden();

    let mut indicator = el()
        .key("split-resize-indicator")
        .pin(Some(active_inset), Some(0.0), None, Some(0.0))
        .w(SPLIT_DIVIDER_ACTIVE_WIDTH)
        .fill(k.c.border_focus)
        .a11y_hidden()
        .transition(Transition::none());
    if !dragging {
        indicator = indicator.group_opacity(0.0, 1.0);
        if !reduced_motion {
            indicator = indicator.group_motion(
                Curve::tween(0.10, Easing::EASE_OUT),
                Curve::tween(0.14, Easing::EASE_IN_OUT),
            );
        }
    }

    let handle = el()
        .key("split-resize-handle")
        .role("separator")
        .orientation(Orientation::Vertical)
        .label(strings(lang).resize_split)
        .range_value(cur_pct, min_pct, max_pct)
        .a11y_value(crate::i18n::split_ratio_value_text(lang, cur_pct as u32))
        .focusable(true)
        .cursor(Cursor::ResizeColumn)
        .w(SPLIT_HANDLE_WIDTH)
        .h_full()
        .fill(Color::TRANSPARENT)
        .hover_group_pointer()
        .motion(motion_spring)
        .transition(Transition::none())
        .on_key(move |s: &mut State, ev, tx| {
            if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
                return false;
            }
            let current_ratio = match target {
                SplitDragTarget::SingleDoc => s.split_ratio,
                SplitDragTarget::DualPane => s.doc_split_ratio,
            };
            let (cur_w, _) = clamp_split_pane_widths(current_ratio, pane_w);
            let next_ratio = match &ev.key {
                Key::Left => {
                    let step = if ev.mods.shift {
                        SPLIT_KEY_STEP_LARGE_PX
                    } else {
                        SPLIT_KEY_STEP_PX
                    };
                    Some(((cur_w - step).clamp(min_w, max_source)) / available)
                }
                Key::Right => {
                    let step = if ev.mods.shift {
                        SPLIT_KEY_STEP_LARGE_PX
                    } else {
                        SPLIT_KEY_STEP_PX
                    };
                    Some(((cur_w + step).clamp(min_w, max_source)) / available)
                }
                Key::Home if !ev.mods.shift => Some(min_w / available),
                Key::End if !ev.mods.shift => Some(max_source / available),
                Key::Enter if !ev.mods.shift => Some(crate::settings::SPLIT_RATIO_DEFAULT),
                Key::Text(t) if !ev.mods.shift && t == " " => {
                    Some(crate::settings::SPLIT_RATIO_DEFAULT)
                }
                _ => None,
            };
            let Some(next_ratio) = next_ratio else {
                return false;
            };
            s.split_drag = None;
            let sanitized = crate::settings::sanitize_split_ratio(next_ratio);
            match target {
                SplitDragTarget::SingleDoc => {
                    s.split_ratio = sanitized;
                    s.persist_config();
                }
                SplitDragTarget::DualPane => {
                    s.doc_split_ratio = sanitized;
                    s.mark_session_manifest_dirty();
                }
            }
            tx.instant();
            true
        })
        .on_drag(move |s: &mut State, d, tx| match d.phase {
            Phase::Down => {
                let current_ratio = match target {
                    SplitDragTarget::SingleDoc => s.split_ratio,
                    SplitDragTarget::DualPane => s.doc_split_ratio,
                };
                let (start_source_w, _) = clamp_split_pane_widths(current_ratio, pane_w);
                s.split_drag = Some(SplitDragState {
                    target,
                    start_ratio: current_ratio,
                    start_source_w,
                });
            }
            Phase::Move => {
                let Some(drag) = s.split_drag else {
                    tx.live_only();
                    return;
                };
                let next_w = (drag.start_source_w + d.dx).clamp(min_w, max_source);
                let next_ratio = crate::settings::sanitize_split_ratio(next_w / available);
                let ratio_slot = match drag.target {
                    SplitDragTarget::SingleDoc => &mut s.split_ratio,
                    SplitDragTarget::DualPane => &mut s.doc_split_ratio,
                };
                if (next_ratio - *ratio_slot).abs() > 0.001 {
                    *ratio_slot = next_ratio;
                    tx.instant();
                } else {
                    tx.live_only();
                }
            }
            Phase::Up => {
                let Some(drag) = s.split_drag.take() else {
                    return;
                };
                if d.cancelled() {
                    match drag.target {
                        SplitDragTarget::SingleDoc => s.split_ratio = drag.start_ratio,
                        SplitDragTarget::DualPane => s.doc_split_ratio = drag.start_ratio,
                    }
                    tx.instant();
                } else {
                    match drag.target {
                        SplitDragTarget::SingleDoc => s.persist_config(),
                        SplitDragTarget::DualPane => s.mark_session_manifest_dirty(),
                    }
                }
            }
        })
        .on_double_press(move |s: &mut State| {
            s.split_drag = None;
            match target {
                SplitDragTarget::SingleDoc => {
                    s.split_ratio = crate::settings::SPLIT_RATIO_DEFAULT;
                    s.persist_config();
                }
                SplitDragTarget::DualPane => {
                    s.doc_split_ratio = crate::settings::SPLIT_RATIO_DEFAULT;
                    s.mark_session_manifest_dirty();
                }
            }
        })
        .child(idle_rule)
        .child(indicator);
    k.focus_ring(handle, 2.0, 2.0)
}

pub(crate) static GRIP_ICON: Icon = Icon {
    name: "mdx-grip-dots",
    view: 16.0,
    body: concat!(
        r#"<circle cx="5.5" cy="3.5" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="10.5" cy="3.5" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="5.5" cy="8" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="10.5" cy="8" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="5.5" cy="12.5" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="10.5" cy="12.5" r="1.15" fill="currentColor"/>"#,
    ),
};

pub(crate) static MORE_HORIZONTAL_ICON: Icon = Icon {
    name: "mdx-more-horizontal",
    view: 16.0,
    body: concat!(
        r#"<circle cx="3.5" cy="8" r="1.25" fill="currentColor"/>"#,
        r#"<circle cx="8" cy="8" r="1.25" fill="currentColor"/>"#,
        r#"<circle cx="12.5" cy="8" r="1.25" fill="currentColor"/>"#,
    ),
};

pub(crate) static COMMAND_PALETTE_ICON: Icon = Icon {
    name: "mdx-command-palette",
    view: 24.0,
    body: concat!(
        r#"<rect x="3.5" y="4.5" width="17" height="15" rx="2.5" stroke="currentColor" stroke-width="1.8"/>"#,
        r#"<path d="M8 9.5L11 12L8 14.5M12.5 14.5H16" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
    ),
};

pub(crate) static SAVE_ICON: Icon = Icon {
    name: "mdx-save",
    view: 24.0,
    body: concat!(
        r#"<path d="M5 4.5h11.5L19.5 7.5V19a1.5 1.5 0 0 1-1.5 1.5H6A1.5 1.5 0 0 1 4.5 19V6A1.5 1.5 0 0 1 5 4.5Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
        r#"<path d="M8 4.5v5h7v-5M8 20.5v-6h8v6" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
    ),
};

pub(crate) static REFRESH_ICON: Icon = Icon {
    name: "mdx-refresh",
    view: 24.0,
    body: concat!(
        r#"<path d="M20 12a8 8 0 1 1-2.34-5.66" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r#"<path d="M20 4.5v4.5h-4.5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
    ),
};

pub(crate) static FOLDER_PLUS_ICON: Icon = Icon {
    name: "mdx-folder-plus",
    view: 24.0,
    body: concat!(
        r#"<path d="M3.5 6.5a1.5 1.5 0 0 1 1.5-1.5h4.2l1.8 2h8A1.5 1.5 0 0 1 20.5 8.5v9A1.5 1.5 0 0 1 19 19H5a1.5 1.5 0 0 1-1.5-1.5v-11Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
        r#"<path d="M12 10.5v5M9.5 13h5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
    ),
};

pub(crate) static OUTLINE_ICON: Icon = Icon {
    name: "mdx-outline",
    view: 24.0,
    body: r#"<path d="M4 6.5H20M4 12H15M4 17.5H18" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(crate) static BACKLINKS_ICON: Icon = Icon {
    name: "mdx-backlinks",
    view: 24.0,
    body: concat!(
        r#"<path d="M10 13a5 5 0 0 0 7.07 0l2.12-2.12a5 5 0 0 0-7.07-7.07L10.7 5.23" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r#"<path d="M14 11a5 5 0 0 0-7.07 0L4.81 13.12a5 5 0 0 0 7.07 7.07l1.42-1.42" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
    ),
};

pub(crate) static TAG_ICON: Icon = Icon {
    name: "mdx-tag",
    view: 24.0,
    body: r#"<path d="M4.5 9h15M4.5 15h15M10 4.5 8 19.5M16 4.5l-2 15" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(crate) static SORT_ICON: Icon = Icon {
    name: "mdx-sort",
    view: 24.0,
    body: r#"<path d="M8 5v14M5 16l3 3 3-3M14 7h6M14 12h4M14 17h2" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(crate) static TEMPLATE_ICON: Icon = Icon {
    name: "mdx-template",
    view: 24.0,
    body: concat!(
        r#"<rect x="4" y="4" width="16" height="16" rx="2.5" stroke="currentColor" stroke-width="1.8"/>"#,
        r#"<path d="M4 9.5H20M10.5 9.5V20" stroke="currentColor" stroke-width="1.8"/>"#,
    ),
};

pub(crate) static EXPORT_HTML_ICON: Icon = Icon {
    name: "mdx-export-html",
    view: 24.0,
    body: concat!(
        r#"<path d="M7.5 8.5L3.5 12l4 3.5M16.5 8.5l4 3.5-4 3.5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r#"<path d="M12 4.5v10M9.2 11.8L12 14.6l2.8-2.8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r#"<path d="M8.5 19h7" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
    ),
};

pub(crate) static EXPORT_PDF_ICON: Icon = Icon {
    name: "mdx-export-pdf",
    view: 24.0,
    body: concat!(
        r#"<path d="M6.5 3.5h7l4 4v13h-11z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
        r#"<path d="M13.5 3.5v4h4" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
        r#"<path d="M12 10.5v6M9.5 14l2.5 2.5 2.5-2.5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
    ),
};

pub(crate) static PRINT_ICON: Icon = Icon {
    name: "mdx-print",
    view: 24.0,
    body: concat!(
        r#"<path d="M7 8.5V4.5h10v4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r#"<path d="M6 16.5H4.5a1.5 1.5 0 0 1-1.5-1.5v-5a1.5 1.5 0 0 1 1.5-1.5h15A1.5 1.5 0 0 1 21 10v5a1.5 1.5 0 0 1-1.5 1.5H18" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r#"<path d="M7 13.5h10v6.5H7z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
    ),
};

pub(crate) fn vertical_rule(k: &Kit) -> El {
    el().w(1.0).h_full().fill(k.c.border_muted)
}

pub(crate) fn horizontal_rule(k: &Kit) -> El {
    el().h(1.0).w_full().fill(k.c.border_muted)
}

pub(crate) fn subtle_vertical_rule(k: &Kit) -> El {
    el().w(1.0)
        .h_full()
        .fill(surface::surface_tokens(k).subtle_divider)
}

pub(crate) fn subtle_horizontal_rule(k: &Kit) -> El {
    el().h(1.0)
        .w_full()
        .fill(surface::surface_tokens(k).subtle_divider)
}

pub(crate) fn focusable_button_ring(el: El, k: &Kit) -> El {
    k.focus_ring(el, 2.0, 2.0)
}

pub(crate) fn focus_border_color(focused: bool, hairline: Color, k: &Kit) -> Color {
    if focused { k.c.border_focus } else { hairline }
}

pub(crate) fn gutter_focus_visibility(
    focused_block: Option<u64>,
    focused_gutter_block: Option<u64>,
    block_id: u64,
) -> bool {
    focused_block == Some(block_id) || focused_gutter_block == Some(block_id)
}

pub(crate) const PREVIEW_WIDTH_BUCKET: f32 = 32.0;

pub(crate) fn quantize_width_bucket(width: f32, min_width: f32, max_width: f32) -> f32 {
    let clamped = width.clamp(min_width, max_width);
    if clamped >= max_width {
        return max_width;
    }
    let steps = ((clamped - min_width) / PREVIEW_WIDTH_BUCKET).floor();
    (min_width + steps * PREVIEW_WIDTH_BUCKET).clamp(min_width, max_width)
}

#[cfg(test)]
pub(crate) fn quantize_preview_width(prose_w: f32) -> f32 {
    quantize_width_bucket(prose_w, 200.0, PROSE_MAX_WIDTH)
}

pub(crate) fn quantize_preview_width_for(
    prose_w: f32,
    prose_width: crate::settings::ProseWidth,
) -> f32 {
    let max_w = prose_width
        .max_width()
        .unwrap_or_else(|| prose_w.max(200.0));
    quantize_width_bucket(prose_w, 200.0, max_w)
}

pub(crate) fn markdown_style_fluid_for_width(k: &Kit, prose_max_w: f32) -> MarkdownStyle {
    let hairline = k.alpha(k.c.text_base, if k.dark { 0.18 } else { 0.09 });
    let soft_fill = k.alpha(k.c.text_base, if k.dark { 0.075 } else { 0.04 });
    let code_fill = k.alpha(k.c.text_base, if k.dark { 0.09 } else { 0.032 });
    let (thumb, thumb_hover) = scrollbar_thumb_colors(k);
    MarkdownStyle::from_kit(k)
        .prose_width(prose_max_w)
        .prose_center(true)
        .table_full_width(true)
        .table_outline(Some(hairline))
        .table_rules(hairline)
        .table_header_rule(hairline)
        .table_header_fill(soft_fill)
        .table_cell_padding(12.0, 7.0)
        .table_row_hover(Some(k.c.hover))
        .table_scroll_bar(thumb, thumb_hover)
        .inline_code_bg(k.alpha(k.c.text_base, if k.dark { 0.12 } else { 0.06 }))
        .inline_code_pad(4.0)
        .code_block(code_fill, hairline)
        .code_block_padding(14.0, 12.0)
        .paragraph_margin(0.0, 14.0)
        .heading_margin(1, 12.0, 16.0)
        .heading_margin(2, 30.0, 12.0)
        .list_margin(4.0, 14.0)
        .quote_margin(12.0, 18.0)
        .code_margin(12.0, 22.0)
}

fn dual_pane_name(pane: ActivePane, lang: Language) -> &'static str {
    let t = strings(lang);
    match pane {
        ActivePane::Primary => t.primary_pane,
        ActivePane::Secondary => t.secondary_pane,
    }
}

fn dual_pane_region_label(pane: ActivePane, title: &str, dirty: bool, lang: Language) -> String {
    let t = strings(lang);
    let pane_name = dual_pane_name(pane, lang);
    if dirty {
        format!("{pane_name}: {title}, {}", t.tab_attention)
    } else {
        format!("{pane_name}: {title}")
    }
}

fn dual_pane_focus_label(
    pane: ActivePane,
    title: &str,
    dirty: bool,
    is_focused: bool,
    lang: Language,
) -> String {
    let t = strings(lang);
    let mut parts = vec![format!("{}: {title}", dual_pane_name(pane, lang))];
    if dirty {
        parts.push(t.tab_attention.to_owned());
    }
    if is_focused {
        parts.push(t.focused_pane_badge.to_owned());
    }
    parts.join(", ")
}

#[allow(clippy::too_many_arguments)]
fn dual_pane_header(
    tab: &Tab,
    pane: ActivePane,
    is_focused: bool,
    pad_left: f32,
    pad_right: f32,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let tab_id = tab.id;
    let pane_tag = pane.key_tag();
    let title = tab.title(lang);
    let dirty = tab.as_document().is_some_and(OpenDocument::is_dirty);
    let doc_mode = tab.as_document().map(|d| d.mode);
    let bg = if is_focused {
        k.alpha(c.border_focus, if k.dark { 0.10 } else { 0.06 })
    } else {
        c.surface_base
    };
    let indicator_color = if is_focused {
        c.border_focus
    } else {
        k.alpha(c.text_muted, 0.35)
    };
    let title_color = if is_focused {
        c.text_base
    } else {
        c.text_muted
    };

    let focus_label = dual_pane_focus_label(pane, &title, dirty, is_focused, lang);

    let mut title_row = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(6.0)
        .center()
        .a11y_hidden()
        .child(
            text(title)
                .font(scaled_text_style(
                    k,
                    12.0,
                    if is_focused { 600.0 } else { 500.0 },
                    16.0,
                ))
                .color(title_color)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden(),
        );
    if dirty {
        title_row = title_row.child(
            el().key(format!("dual-pane-dirty-dot-{pane_tag}"))
                .w(6.0)
                .h(6.0)
                .radius(999.0)
                .fill(c.border_focus)
                .a11y_hidden(),
        );
    }
    if is_focused {
        title_row = title_row.child(
            row()
                .key(format!("dual-pane-focus-badge-{pane_tag}"))
                .px(6.0)
                .py(1.0)
                .radius(999.0)
                .fill(k.alpha(c.border_focus, if k.dark { 0.22 } else { 0.14 }))
                .a11y_hidden()
                .child(
                    text(t.focused_pane_badge)
                        .font(scaled_text_style(k, 10.0, 600.0, 14.0))
                        .color(c.border_focus)
                        .a11y_hidden(),
                ),
        );
    }

    let focus_btn = accessible_button(
        row()
            .key(format!("dual-pane-focus-{pane_tag}"))
            .grow(1.0)
            .min_w(0.0)
            .min_h(MIN_TARGET_SIZE)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .child(
                el().key(format!("dual-pane-indicator-{pane_tag}"))
                    .w(6.0)
                    .h(6.0)
                    .radius(999.0)
                    .fill(indicator_color)
                    .a11y_hidden(),
            )
            .child(title_row),
        focus_label,
        true,
        k,
        move |s: &mut State, _tx: &mut Tx| {
            s.focus_pane(pane);
        },
    );

    let mut bar = scaled_row_height(
        row()
            .key(format!("dual-pane-header-{pane_tag}"))
            .w_full()
            .pl(pad_left)
            .pr(pad_right)
            .gap(8.0)
            .center()
            .fill(bg)
            .child(focus_btn),
        k,
        DUAL_PANE_HEADER_HEIGHT,
        4.0,
    );

    if let Some(mode) = doc_mode {
        let is_source = mode == DocumentMode::Source;
        let mode_icon = if is_source {
            &PREVIEW_EYE_ICON
        } else {
            &SOURCE_CODE_ICON
        };
        let mode_label = if is_source { t.preview } else { t.source };
        let mode_btn = IconButton::new(mode_icon)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .label(mode_label)
            .on_press(move |s: &mut State| {
                s.focus_pane(pane);
                if let Some(doc) = s.document_by_tab_id_mut(tab_id) {
                    if doc.mode == DocumentMode::Source {
                        doc.switch_to_preview();
                    } else {
                        doc.switch_to_source();
                    }
                }
            })
            .build(k)
            .key(format!("dual-pane-mode-{pane_tag}-{tab_id}"));
        bar = bar.child(focusable_button_ring(mode_btn, k));
    }

    let close_label = match pane {
        ActivePane::Primary => t.close_pane,
        ActivePane::Secondary => t.close_secondary_pane,
    };
    let close_btn = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .label(close_label)
        .on_press(move |s: &mut State| {
            let _ = match pane {
                ActivePane::Primary => s.close_primary_pane(),
                ActivePane::Secondary => s.close_secondary_pane(),
            };
        })
        .build(k)
        .key(format!("dual-pane-close-{pane_tag}"));
    bar = bar.child(focusable_button_ring(close_btn, k));

    col()
        .w_full()
        .child(el().w_full().h(2.0).fill(if is_focused {
            c.border_focus
        } else {
            Color::TRANSPARENT
        }))
        .child(bar)
        .child(horizontal_rule(k))
}

#[allow(clippy::too_many_arguments)]
fn dual_pane_slot_view(
    s: &State,
    tab: &Tab,
    pane: ActivePane,
    slot_w: f32,
    pane_content_h: f32,
    pad_left: f32,
    pad_right: f32,
    layout_spec: PreviewLayoutSpec,
    wikilink_popup: Option<crate::wikilink::ActiveWikiLinkPopup>,
    drawer_spring: Spring,
    reduced_motion: bool,
    top_notice: Option<El>,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let is_focused = s.focused_pane == pane;
    let pane_tag = pane.key_tag();
    let title = tab.title(lang);
    let dirty = tab.as_document().is_some_and(OpenDocument::is_dirty);
    let region_label = dual_pane_region_label(pane, &title, dirty, lang);
    let pane_wikilink = if is_focused { wikilink_popup } else { None };
    let pane_layout = PreviewLayoutSpec {
        wikilink_popup: pane_wikilink,
        ..layout_spec
    };
    let content = if let Some(document) = tab.as_document() {
        match document.mode {
            DocumentMode::Source => source_content_with_key(
                document,
                tab.id,
                lang,
                k,
                pane_content_h,
                pane_layout.focus_mode,
                pane_layout.typewriter_mode,
                drawer_spring,
                reduced_motion,
                format!("dual-{pane_tag}-source"),
                Some(pane),
                pane_wikilink,
            ),
            DocumentMode::Preview | DocumentMode::Split => preview_content_with_options(
                document,
                tab.id,
                lang,
                k,
                slot_w,
                pane_layout,
                drawer_spring,
                format!("dual-{pane_tag}-preview"),
                !is_focused,
                Some(pane),
            ),
        }
    } else {
        let empty_surface = el()
            .key(format!("dual-{pane_tag}-empty"))
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                s.focus_pane(pane);
            })
            .child(empty_state(s, k, reduced_motion));
        if !is_focused {
            let pane_name = dual_pane_name(pane, lang);
            let focus_empty_btn = accessible_button(
                row()
                    .key(format!("dual-{pane_tag}-empty-focus"))
                    .min_h(MIN_TARGET_SIZE)
                    .px(10.0)
                    .py(4.0)
                    .center_y()
                    .radius(6.0)
                    .fill(k.c.layer_01)
                    .hover(k.c.hover)
                    .press(k.c.pressed)
                    .border(1.0, control_border(k))
                    .child(
                        text(t.focus_empty_pane)
                            .font(k.ty.small)
                            .color(k.c.text_base)
                            .a11y_hidden(),
                    ),
                format!("{}, {pane_name}", t.focus_empty_pane),
                true,
                k,
                move |s: &mut State, _tx: &mut Tx| {
                    s.focus_pane(pane);
                },
            );
            col()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .child(
                    row()
                        .w_full()
                        .pt(8.0)
                        .pl(pad_left)
                        .pr(pad_right)
                        .justify_center()
                        .child(focus_empty_btn),
                )
                .child(empty_surface)
        } else {
            empty_surface
        }
    };

    let mut slot = col()
        .key(format!("dual-pane-slot-{pane_tag}"))
        .role("region")
        .label(region_label)
        .w(slot_w)
        .min_w(0.0)
        .h_full()
        .clip_soft(0.0)
        .child(dual_pane_header(
            tab, pane, is_focused, pad_left, pad_right, lang, k,
        ));
    if let Some(notice) = top_notice {
        slot = slot.child(row().w_full().pl(12.0).pr(56.0).pt(8.0).child(notice));
    }
    slot.child(content)
}

pub(crate) fn workspace_body(s: &State, lang: Language, k: &Kit, cx: &Cx<State>) -> El {
    let [body_w, body_h] = cx.layout_size("document-body").unwrap_or([
        DEFAULT_WINDOW_WIDTH,
        DEFAULT_WINDOW_HEIGHT - scaled_titlebar_height(k.text_scale()) - 1.0,
    ]);
    s.last_body_width
        .store(body_w.to_bits(), std::sync::atomic::Ordering::Relaxed);
    let outline_w = clamp_outline_width(s.outline_width, body_w);
    let dragging_outline = s.outline_drag.is_some();
    let dragging_split = s.split_drag.is_some();
    let drawer_spring = if dragging_outline || dragging_split || cx.is_reduced_motion() {
        Spring::NONE
    } else {
        OUTLINE_DRAWER_SPRING
    };
    let slot_w = if s.sidebar_open {
        outline_w + OUTLINE_DIVIDER_WIDTH
    } else {
        0.0
    };
    let pane_w = (body_w - slot_w).max(OUTLINE_MIN_CONTENT_WIDTH);
    let height = (body_h - 66.0).max(160.0);
    let dual_pane_configured = s.has_secondary_pane();
    let dual_pane_active = dual_pane_configured && pane_w >= SPLIT_MIN_TOTAL_WIDTH;
    let split_active = !dual_pane_configured
        && s.active_document()
            .is_some_and(|d| d.mode == DocumentMode::Split)
        && pane_w >= SPLIT_MIN_TOTAL_WIDTH;
    let view_state = s
        .active_document()
        .map(|d| EffectiveViewState::from_mode(d.mode, split_active));
    let (split_source_w, split_preview_w) = if split_active {
        clamp_split_pane_widths(s.split_ratio, pane_w)
    } else {
        (0.0, 0.0)
    };
    let (dual_primary_w, dual_secondary_w) = if dual_pane_active {
        clamp_split_pane_widths(s.doc_split_ratio, pane_w)
    } else {
        (0.0, 0.0)
    };

    let mut outline_slot = el()
        .key("outline-slot")
        .w(slot_w)
        .h_full()
        .clip_soft(0.0)
        .motion(drawer_spring);
    if s.sidebar_open {
        let drawer_transition = if dragging_outline || cx.is_reduced_motion() {
            Transition::none()
        } else {
            Transition::move_edge(Edge::Leading)
                .fade_last(0.15)
                .springs(SpringPair {
                    enter: drawer_spring,
                    exit: drawer_spring,
                })
        };
        outline_slot = outline_slot.child(
            row()
                .key("outline-drawer")
                .pin(Some(0.0), Some(0.0), None, Some(0.0))
                .w(outline_w + OUTLINE_DIVIDER_WIDTH)
                .h_full()
                .motion(drawer_spring)
                .transition(drawer_transition)
                .child(outline_panel(s, outline_w, body_w, lang, k))
                .child(vertical_rule(k).key("outline-divider")),
        );
    }

    let tab_id = s.active_tab().id;
    let wikilink_popup = crate::wikilink::active_wikilink_popup(s);
    let layout_spec = PreviewLayoutSpec {
        prose_width: s.appearance.prose_width,
        line_height: crate::settings::sanitize_line_height(s.appearance.line_height),
        focus_mode: s.focus_mode,
        typewriter_mode: s.typewriter_mode,
        viewport_h: body_h,
        wikilink_popup,
    };
    let dual_header_h = scaled_height(k, DUAL_PANE_HEADER_HEIGHT);
    let main_pane = if dual_pane_active && let Some(secondary_tab) = s.secondary_tab() {
        let primary_tab = s.primary_tab();
        let pane_content_h = (height - dual_header_h).max(160.0);
        let primary_pad_left = if s.sidebar_open { 12.0 } else { 48.0 };
        row()
            .key("dual-split-pane")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .child(dual_pane_slot_view(
                s,
                primary_tab,
                ActivePane::Primary,
                dual_primary_w,
                pane_content_h,
                primary_pad_left,
                10.0,
                layout_spec,
                wikilink_popup,
                drawer_spring,
                cx.is_reduced_motion(),
                None,
                lang,
                k,
            ))
            .child(split_resize_handle(
                s.doc_split_ratio,
                pane_w,
                dragging_split,
                SplitDragTarget::DualPane,
                drawer_spring,
                cx.is_reduced_motion(),
                lang,
                k,
            ))
            .child(dual_pane_slot_view(
                s,
                secondary_tab,
                ActivePane::Secondary,
                dual_secondary_w,
                pane_content_h,
                12.0,
                52.0,
                layout_spec,
                wikilink_popup,
                drawer_spring,
                cx.is_reduced_motion(),
                None,
                lang,
                k,
            ))
    } else if dual_pane_configured {
        let focused_tab = s.active_tab();
        let pane_content_h = (height - dual_header_h).max(160.0);
        let pad_left = if s.sidebar_open { 12.0 } else { 48.0 };
        dual_pane_slot_view(
            s,
            focused_tab,
            s.focused_pane,
            pane_w,
            pane_content_h,
            pad_left,
            52.0,
            layout_spec,
            wikilink_popup,
            drawer_spring,
            cx.is_reduced_motion(),
            Some(split_fallback_notice(
                SplitFallbackKind::DualPaneCollapse,
                s.sidebar_open,
                pane_w,
                lang,
                k,
            )),
            lang,
            k,
        )
    } else if let Some(document) = s.active_document() {
        match document.mode {
            DocumentMode::Preview => preview_content(
                document,
                tab_id,
                lang,
                k,
                pane_w,
                layout_spec,
                drawer_spring,
            ),
            DocumentMode::Source => source_content(
                document,
                tab_id,
                lang,
                k,
                height,
                s.focus_mode,
                s.typewriter_mode,
                drawer_spring,
                cx.is_reduced_motion(),
                wikilink_popup,
            ),
            DocumentMode::Split if split_active => row()
                .key("split-pane")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .child(
                    col()
                        .key("split-source-pane-wrap")
                        .w(split_source_w)
                        .h_full()
                        .min_w(0.0)
                        .child(source_content_with_key(
                            document,
                            tab_id,
                            lang,
                            k,
                            height,
                            s.focus_mode,
                            s.typewriter_mode,
                            drawer_spring,
                            cx.is_reduced_motion(),
                            "split-source-pane",
                            None,
                            wikilink_popup,
                        )),
                )
                .child(split_resize_handle(
                    s.split_ratio,
                    pane_w,
                    dragging_split,
                    SplitDragTarget::SingleDoc,
                    drawer_spring,
                    cx.is_reduced_motion(),
                    lang,
                    k,
                ))
                .child(
                    col()
                        .key("split-preview-pane-wrap")
                        .w(split_preview_w)
                        .h_full()
                        .min_w(0.0)
                        .child(preview_content_with_options(
                            document,
                            tab_id,
                            lang,
                            k,
                            split_preview_w,
                            layout_spec,
                            drawer_spring,
                            "split-preview-pane",
                            true,
                            None,
                        )),
                ),
            DocumentMode::Split => source_content_with_notice(
                document,
                tab_id,
                lang,
                k,
                (height - 56.0).max(120.0),
                s.focus_mode,
                s.typewriter_mode,
                drawer_spring,
                cx.is_reduced_motion(),
                wikilink_popup,
                Some(split_fallback_notice(
                    SplitFallbackKind::SingleDocSplit,
                    s.sidebar_open,
                    pane_w,
                    lang,
                    k,
                )),
            ),
        }
    } else {
        empty_state(s, k, cx.is_reduced_motion())
    };

    let mut body = row()
        .key("document-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(outline_slot)
        .child(main_pane);
    if s.sidebar_open {
        body = body.child(outline_resize_handle(
            outline_w,
            body_w,
            dragging_outline,
            drawer_spring,
            cx.is_reduced_motion(),
            lang,
            k,
        ));
    } else if let Some(document) = s.active_document()
        && document.mode == DocumentMode::Preview
        && !document.cached_headings.is_empty()
        && pane_w >= 960.0
    {
        body = body.child(outline_minimap(
            &document.cached_headings,
            document.active_heading_key(),
            tab_id,
            document.structure_rev,
            s.outline_minimap_open,
            body_h,
            cx.is_reduced_motion(),
            lang,
            k,
        ));
    }
    body = body.child(outline_toggle(s, lang, k));
    if let Some(document) = s.active_document()
        && let Some(view_state) = view_state
    {
        body = body
            .child(mode_toggle(s, view_state, lang, k))
            .child(document_action_rail(
                s,
                document,
                view_state,
                lang,
                k,
                cx.is_reduced_motion(),
            ))
            .child(document_status_cluster(s, document, lang, k));
        if document.find_replace.open {
            body = body.child(crate::find_replace::find_replace_bar(
                document, pane_w, lang, k,
            ));
        }
    }
    if dragging_outline || dragging_split {
        body = body.child(
            el().key(if dragging_split {
                "split-drag-shield"
            } else {
                "outline-drag-shield"
            })
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .hit()
            .cursor(Cursor::ResizeColumn)
            .fill(Color::TRANSPARENT)
            .a11y_hidden()
            .transition(Transition::none()),
        );
    }
    body
}

pub(crate) fn error_banner_item(
    item: &ErrorBannerItem,
    index: usize,
    copy_status: &CopyStatusTracker,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let id = item.id;
    let base_headline = app_error_message(lang, &item.error);
    let headline = if item.count > 1 {
        match lang {
            Language::Zh => format!("{base_headline}（×{}）", item.count),
            Language::En => format!("{base_headline} (×{})", item.count),
        }
    } else {
        base_headline
    };
    let banner_key = if index == 0 {
        "error-bar".to_owned()
    } else {
        format!("error-bar-{index}")
    };
    let close_key = if index == 0 {
        "error-bar-close".to_owned()
    } else {
        format!("error-bar-close-{index}")
    };
    let retry_key = if index == 0 {
        "error-bar-retry".to_owned()
    } else {
        format!("error-bar-retry-{index}")
    };
    let open_fallback_key = if index == 0 {
        "error-bar-open-fallback".to_owned()
    } else {
        format!("error-bar-open-fallback-{index}")
    };
    let save_as_key = if index == 0 {
        "error-bar-save-as".to_owned()
    } else {
        format!("error-bar-save-as-{index}")
    };
    let open_key = if index == 0 {
        "error-bar-open".to_owned()
    } else {
        format!("error-bar-open-{index}")
    };
    let details_key = if index == 0 {
        "error-bar-details".to_owned()
    } else {
        format!("error-bar-details-{index}")
    };
    let copy_details_key = if index == 0 {
        "error-bar-copy-details".to_owned()
    } else {
        format!("error-bar-copy-details-{index}")
    };
    let detail_text_key = if index == 0 {
        "error-bar-detail-text".to_owned()
    } else {
        format!("error-bar-detail-text-{index}")
    };

    let banner_bg = surface::error_banner_fill(k);
    let action_kit = surface::compact_button_kit(k, 24.0, 10.0);
    let mut actions = row().gap(6.0).center_y();
    let mut has_actions = false;

    if item.error.can_retry() {
        has_actions = true;
        actions = actions.child(
            surface::error_banner_action_button(t.error_retry, &action_kit, banner_bg)
                .on_press(move |s: &mut State, tx: &mut Tx| s.retry_error_banner(id, tx))
                .build(&action_kit)
                .key(retry_key),
        );
    }
    if let Some(fallback_path) = item.error.export_fallback_path() {
        has_actions = true;
        let uri = crate::export::file_path_to_uri(fallback_path);
        actions = actions.child(
            surface::error_banner_action_button(t.open_print_html, &action_kit, banner_bg)
                .on_press(move |_s: &mut State, tx: &mut Tx| {
                    let _ = tx.open_url(&uri);
                })
                .build(&action_kit)
                .key(open_fallback_key),
        );
    }
    if item.error.save_as_tab_id().is_some() {
        has_actions = true;
        actions = actions.child(
            surface::error_banner_action_button(t.error_save_as, &action_kit, banner_bg)
                .on_press(move |s: &mut State, tx: &mut Tx| s.save_as_from_error_banner(id, tx))
                .build(&action_kit)
                .key(save_as_key),
        );
    }
    if item.error.can_open_another() {
        has_actions = true;
        actions = actions.child(
            Button::new(t.error_open_another_file)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.open_another_from_error_banner(id, tx)
                })
                .build(k)
                .key(open_key),
        );
    }
    let detail = item.error.detail().map(|d| d.into_owned());
    if let Some(ref detail_str) = detail {
        has_actions = true;
        let clear_copy_key = copy_details_key.clone();
        actions = actions.child(accessible_disclosure_button(
            Button::new(if item.details_expanded {
                t.error_hide_details
            } else {
                t.error_show_details
            })
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut State| {
                s.errors.toggle_details(id);
                s.copy_status.clear_if(&clear_copy_key);
            })
            .build(k)
            .key(details_key),
            item.details_expanded,
            Some(detail_text_key.as_str()),
        ));
        if item.details_expanded {
            let copied = copy_status.is_copied(&copy_details_key);
            actions = actions.child(copy_details_with_status(
                copy_details_key,
                t.error_copy_details,
                t.copied,
                detail_str.clone(),
                copied,
                k,
                |s: &mut State, key| s.copy_status.mark_copied(key),
            ));
        }
    }

    let mut banner = col()
        .key(banner_key)
        .label(headline.clone())
        .w_full()
        .min_h(k.text_size(32.0).round())
        .pl(14.0)
        .pr(6.0)
        .py(6.0)
        .gap(6.0)
        .fill(banner_bg)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .justify_between()
                .child(
                    text(headline)
                        .font(k.ty.small)
                        .color(k.c.danger.fg)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    IconButton::new(k.glyph.close)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .label(t.dismiss_error)
                        .on_press(move |s: &mut State| {
                            s.errors.dismiss(id);
                        })
                        .build(k)
                        .key(close_key),
                ),
        );

    if has_actions {
        banner = banner.child(actions);
    }
    if item.details_expanded
        && let Some(detail_str) = detail
    {
        banner = banner.child(
            text(detail_str)
                .key(detail_text_key)
                .font(TextStyle {
                    size: k.text_size(11.0),
                    line_height: k.text_size(16.0),
                    ..k.ty.mono
                })
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        );
    }

    alert_banner(banner)
}

pub(crate) fn error_bar_stack(
    items: &[ErrorBannerItem],
    copy_status: &CopyStatusTracker,
    lang: Language,
    k: &Kit,
) -> El {
    let mut stack = col().key("error-bar-stack").w_full();
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            stack = stack.child(horizontal_rule(k));
        }
        stack = stack.child(error_banner_item(item, idx, copy_status, lang, k));
    }
    stack
}

pub(crate) fn document_notice_bar(
    document: &OpenDocument,
    tab_id: u64,
    lang: Language,
    k: &Kit,
) -> Option<El> {
    let notice = document.notice.as_ref()?;
    let t = strings(lang);
    let (message, actions) = match notice {
        DocumentNotice::ExternalChange {
            disk_fingerprint, ..
        } => {
            let fp = *disk_fingerprint;
            let actions = row()
                .gap(6.0)
                .center_y()
                .child(
                    Button::new(t.external_change_review_action)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                            request_conflict_diff_for_tab(s, tab_id, tx);
                        })
                        .build(k)
                        .key("notice-review-changes"),
                )
                .child(
                    Button::new(t.reload_confirm_action)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                            request_reload_tab(s, tab_id, tx);
                        })
                        .build(k)
                        .key("notice-reload"),
                )
                .child(
                    Button::new(t.save_conflict_save_as)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                            request_save_as_for_tab(s, tab_id, tx);
                        })
                        .build(k)
                        .key("notice-save-as"),
                )
                .child(
                    IconButton::new(k.glyph.close)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .label(t.dismiss_notice)
                        .on_press(move |s: &mut State| {
                            if let Some(tab) = s.tabs.iter_mut().find(|tab| tab.id == tab_id)
                                && let Some(doc) = tab.as_document_mut()
                            {
                                doc.dismissed_external_fingerprint = Some(fp);
                                doc.notice = None;
                            }
                        })
                        .build(k)
                        .key("notice-dismiss"),
                );
            (t.external_change_notice.to_owned(), actions)
        }
        DocumentNotice::ReloadSkipped => {
            let actions = row()
                .gap(6.0)
                .center_y()
                .child(
                    Button::new(t.reload_retry_action)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                            if let Some(tab) = s.tabs.iter_mut().find(|tab| tab.id == tab_id)
                                && let Some(doc) = tab.as_document_mut()
                            {
                                doc.notice = None;
                            }
                            reload_tab_from_disk_force(s, tab_id, tx);
                        })
                        .build(k)
                        .key("notice-retry-reload"),
                )
                .child(
                    IconButton::new(k.glyph.close)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .label(t.dismiss_notice)
                        .on_press(move |s: &mut State| {
                            if let Some(tab) = s.tabs.iter_mut().find(|tab| tab.id == tab_id)
                                && let Some(doc) = tab.as_document_mut()
                            {
                                doc.notice = None;
                            }
                        })
                        .build(k)
                        .key("notice-dismiss"),
                );
            (t.reload_skipped_notice.to_owned(), actions)
        }
        DocumentNotice::DetachedDuplicate { original_path } => {
            let msg = crate::i18n::detached_duplicate_notice(lang, &file_name(original_path));
            let actions = row()
                .gap(6.0)
                .center_y()
                .child(
                    Button::new(t.save_conflict_save_as)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                            request_save_as_for_tab(s, tab_id, tx);
                        })
                        .build(k)
                        .key("notice-save-as"),
                )
                .child(
                    IconButton::new(k.glyph.close)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .label(t.dismiss_notice)
                        .on_press(move |s: &mut State| {
                            if let Some(tab) = s.tabs.iter_mut().find(|tab| tab.id == tab_id)
                                && let Some(doc) = tab.as_document_mut()
                            {
                                doc.notice = None;
                            }
                        })
                        .build(k)
                        .key("notice-dismiss"),
                );
            (msg, actions)
        }
        DocumentNotice::LinkOpenFailed { .. }
        | DocumentNotice::FootnoteDefNotFound { .. }
        | DocumentNotice::FootnoteRefNotFound { .. } => {
            let msg = match notice {
                DocumentNotice::LinkOpenFailed { url, reason } => {
                    crate::i18n::link_open_failed_notice(lang, url, reason)
                }
                DocumentNotice::FootnoteDefNotFound { label } => {
                    crate::i18n::footnote_def_not_found_notice(lang, label)
                }
                DocumentNotice::FootnoteRefNotFound { label } => {
                    crate::i18n::footnote_ref_not_found_notice(lang, label)
                }
                _ => unreachable!(),
            };
            let actions = row().gap(6.0).center_y().child(
                IconButton::new(k.glyph.close)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .label(t.dismiss_notice)
                    .on_press(move |s: &mut State| {
                        if let Some(tab) = s.tabs.iter_mut().find(|tab| tab.id == tab_id)
                            && let Some(doc) = tab.as_document_mut()
                        {
                            doc.notice = None;
                        }
                    })
                    .build(k)
                    .key("notice-dismiss"),
            );
            (msg, actions)
        }
    };
    Some(alert_banner(
        row()
            .key("document-notice-bar")
            .label(message.clone())
            .w_full()
            .min_h(k.text_size(32.0).round())
            .pl(14.0)
            .pr(6.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .justify_between()
            .fill(k.c.warning.bg)
            .child(
                text(message)
                    .font(k.ty.small)
                    .color(k.c.warning.fg)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(actions),
    ))
}

pub(crate) fn export_notice_bar(
    notice: &crate::export::ExportNotice,
    lang: Language,
    k: &Kit,
    reduced_motion: bool,
) -> El {
    let t = strings(lang);
    let mut lead = row().gap(8.0).center_y().grow(1.0).min_w(0.0);
    if notice.kind == crate::export::ExportNoticeKind::InProgress {
        lead = lead.child(
            Loader::new()
                .size(13.0)
                .color(k.c.icon_muted)
                .paused(reduced_motion)
                .build(k)
                .key("export-notice-loader")
                .a11y_hidden(),
        );
    }
    lead = lead.child(
        text(notice.message.clone())
            .font(k.ty.small)
            .color(k.c.text_base)
            .wrap()
            .grow(1.0)
            .min_w(0.0),
    );
    let mut actions = row().gap(6.0).center_y();
    if let Some(open_path) = notice.open_path.clone() {
        let file_uri = crate::export::file_path_to_uri(&open_path);
        let (open_label, open_key) = if matches!(
            notice.kind,
            crate::export::ExportNoticeKind::PdfFallback
                | crate::export::ExportNoticeKind::PrintReady
        ) {
            (t.open_in_browser, "export-notice-open-browser")
        } else {
            (t.export_open_file, "export-notice-open")
        };
        actions = actions.child(
            Button::new(open_label)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |_s: &mut State, tx: &mut rune::Tx| {
                    let _ = tx.open_url(&file_uri);
                })
                .build(k)
                .key(open_key),
        );
        let folder_uri =
            crate::export::file_path_to_uri(&crate::export::reveal_folder_path(&open_path));
        actions = actions.child(
            Button::new(t.export_reveal_folder)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |_s: &mut State, tx: &mut rune::Tx| {
                    let _ = tx.open_url(&folder_uri);
                })
                .build(k)
                .key("export-notice-reveal-folder"),
        );
    }
    actions = actions.child(
        IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .label(t.dismiss_notice)
            .on_press(|s: &mut State| s.export_notice = None)
            .build(k)
            .key("export-notice-close"),
    );
    let bar = row()
        .key("export-notice-bar")
        .label(notice.message.clone())
        .w_full()
        .min_h(k.text_size(32.0).round())
        .pl(14.0)
        .pr(6.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .fill(k.c.layer_02)
        .child(lead)
        .child(actions);
    status_region(bar)
}

pub(crate) fn link_rewrite_notice_bar(
    notice: &crate::link_rewrite::LinkRewriteNotice,
    lang: Language,
    k: &Kit,
    reduced_motion: bool,
) -> El {
    let t = strings(lang);
    let mut lead = row().gap(8.0).center_y().grow(1.0).min_w(0.0);
    if matches!(
        notice.kind,
        crate::link_rewrite::LinkRewriteNoticeKind::InProgress
            | crate::link_rewrite::LinkRewriteNoticeKind::Undoing
    ) {
        lead = lead.child(
            Loader::new()
                .size(13.0)
                .color(k.c.icon_muted)
                .paused(reduced_motion)
                .build(k)
                .key("link-rewrite-notice-loader")
                .a11y_hidden(),
        );
    }
    lead = lead.child(
        text(notice.message.clone())
            .font(k.ty.small)
            .color(k.c.text_base)
            .wrap()
            .grow(1.0)
            .min_w(0.0),
    );
    let mut actions = row().gap(6.0).center_y();
    if matches!(
        notice.kind,
        crate::link_rewrite::LinkRewriteNoticeKind::Completed { can_undo: true }
    ) {
        actions = actions.child(
            Button::new(t.link_rewrite_undo)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    s.undo_last_link_rewrite(tx);
                })
                .build(k)
                .key("link-rewrite-notice-undo"),
        );
    }
    actions = actions.child(
        IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .label(t.dismiss_notice)
            .on_press(|s: &mut State| {
                s.link_rewrite_notice = None;
            })
            .build(k)
            .key("link-rewrite-notice-close"),
    );
    let bar = row()
        .key("link-rewrite-notice-bar")
        .label(notice.message.clone())
        .w_full()
        .min_h(k.text_size(32.0).round())
        .pl(14.0)
        .pr(6.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .fill(k.c.layer_02)
        .child(lead)
        .child(actions);
    status_region(bar)
}

pub(crate) fn config_alert_bar(
    alert: &ConfigAlert,
    details_expanded: bool,
    copy_status: &CopyStatusTracker,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let (message, raw_error, bg, fg, show_retry) = match alert {
        ConfigAlert::SaveFailed { error } => (
            error_save_config(lang),
            error.as_str(),
            k.c.danger.bg,
            k.c.danger.fg,
            true,
        ),
        ConfigAlert::StartupLoadFailed {
            issue,
            error,
            backup_path,
        } => {
            let msg = match issue {
                ConfigLoadIssue::Corrupt => warning_corrupt_config(lang, backup_path.as_deref()),
                ConfigLoadIssue::Unreadable => {
                    warning_unreadable_config(lang, backup_path.as_deref())
                }
            };
            (msg, error.as_str(), k.c.warning.bg, k.c.warning.fg, false)
        }
    };
    let detail = {
        let trimmed = raw_error.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    };

    let mut actions = row().gap(6.0).center_y();
    let mut has_actions = false;
    if show_retry {
        has_actions = true;
        actions = actions.child(
            Button::new(t.config_retry)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State, tx: &mut Tx| s.retry_persist_config(Some(tx)))
                .build(k)
                .key("config-alert-retry"),
        );
    }
    if let Some(ref detail_str) = detail {
        has_actions = true;
        actions = actions.child(accessible_disclosure_button(
            Button::new(if details_expanded {
                t.error_hide_details
            } else {
                t.error_show_details
            })
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut State| {
                s.config_alert_details_expanded = !s.config_alert_details_expanded;
                if !s.config_alert_details_expanded {
                    s.copy_status.clear_if("config-alert-copy-details");
                }
            })
            .build(k)
            .key("config-alert-details"),
            details_expanded,
            Some("config-alert-detail-text"),
        ));
        if details_expanded {
            actions = actions.child(copy_details_with_status(
                "config-alert-copy-details",
                t.error_copy_details,
                t.copied,
                detail_str.clone(),
                copy_status.is_copied("config-alert-copy-details"),
                k,
                |s: &mut State, key| s.copy_status.mark_copied(key),
            ));
        }
    }

    let mut banner = col()
        .key("config-alert-bar")
        .label(message.clone())
        .w_full()
        .min_h(k.text_size(32.0).round())
        .pl(14.0)
        .pr(6.0)
        .py(6.0)
        .gap(6.0)
        .fill(bg)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .justify_between()
                .child(
                    text(message)
                        .font(k.ty.small)
                        .color(fg)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    IconButton::new(k.glyph.close)
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .label(t.dismiss_config_alert)
                        .on_press(|s: &mut State| s.clear_config_alert())
                        .build(k)
                        .key("config-alert-dismiss"),
                ),
        );

    if has_actions {
        banner = banner.child(actions);
    }
    if details_expanded && let Some(detail_str) = detail {
        banner = banner.child(
            text(detail_str)
                .key("config-alert-detail-text")
                .font(TextStyle {
                    size: k.text_size(11.0),
                    line_height: k.text_size(16.0),
                    ..k.ty.mono
                })
                .color(k.c.text_muted)
                .wrap()
                .w_full(),
        );
    }

    alert_banner(banner)
}

pub(crate) fn kit_with_preset(preset: crate::settings::ThemePreset, text_scale: f32) -> Kit {
    let dark = preset.is_dark();
    let mut k = Kit::neutral(dark);
    let palette = preset.native_palette();
    k.c.page = palette.page;
    k.c.bg_base = palette.bg_base;
    k.c.layer_01 = palette.layer_01;
    k.c.layer_02 = palette.layer_02;
    k.c.text_base = palette.text_base;
    k.c.text_muted = palette.text_muted;
    k.c.text_faint = palette.text_faint;
    k.c.text_accent = palette.text_accent;
    k.c.border_base = palette.border_base;
    k.c.border_muted = palette.border_muted;
    k.c.border_focus = palette.border_focus;
    k.c.icon_accent = palette.text_accent;
    k.c.icon_muted = palette.text_muted;
    k.c.icon_faint = palette.icon_faint;
    k.c.danger.fg = palette.danger_fg;
    k.c.danger.border = palette.danger_border;
    k.c.danger.icon = palette.danger_fg;
    k.c.warning.fg = palette.warning_fg;
    k.c.warning.border = palette.warning_border;
    k.c.warning.icon = palette.warning_fg;
    let surface = surface::surface_tokens(&k);
    k.c.surface_raised = surface.card;
    k.c.surface_raised_base = surface.card;
    k.c.bg_contrast = surface.primary_bg;
    k.c.text_contrast = surface.primary_fg;
    k.c.icon_contrast = surface.primary_fg;
    k.c.scrim = surface.scrim;
    k.elevation.overlay = surface.shadows.to_vec();
    k.elevation.floating = surface.floating_shadows.to_vec();
    k.elevation.md = surface.floating_shadows.to_vec();
    k.metrics.dialog = Some(DialogMetrics {
        radius: 12.0,
        fill: Some(surface.card),
        border_width: 0.0,
        ..DialogMetrics::kit(&k)
    });
    k.metrics.menu = Some(MenuMetrics {
        fill: Some(surface.card),
        border_width: 0.0,
        standard_inner_border: 0.0,
        padding: 4.0,
        standard_padding: 4.0,
        ..MenuMetrics::kit(&k)
    });
    k.metrics.popover = Some(PopoverMetrics {
        border_width: 0.0,
        ..PopoverMetrics::kit(&k)
    });
    k.metrics.text_area = Some(TextAreaMetrics {
        style: k.ty.mono,
        padding: 12.0,
    });
    k.with_text_scale(text_scale)
}

#[cfg(test)]
pub(crate) fn kit_for_preset(preset: crate::settings::ThemePreset) -> Kit {
    kit_with_preset(preset, 1.0)
}

pub(crate) fn kit_with_scale(dark: bool, text_scale: f32) -> Kit {
    let preset = if dark {
        crate::settings::ThemePreset::Dark
    } else {
        crate::settings::ThemePreset::Light
    };
    kit_with_preset(preset, text_scale)
}

#[cfg(test)]
pub(crate) fn kit(dark: bool) -> Kit {
    kit_with_scale(dark, 1.0)
}

#[cfg(test)]
std::thread_local! {
    static VIEW_REBUILD_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_view_rebuild_count() {
    VIEW_REBUILD_COUNT.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn view_rebuild_count() -> usize {
    VIEW_REBUILD_COUNT.with(std::cell::Cell::get)
}

fn insert_dropped_images(s: &mut State, images: &[PathBuf]) {
    let doc_path = s
        .active_document()
        .and_then(|d| d.path().map(ToOwned::to_owned));
    let resolved_paths: Vec<PathBuf> = if s.attachments.copy_dropped_images {
        if let Some(doc_path) = doc_path.as_deref() {
            let target_dir =
                resolve_attachment_dir(doc_path, s.folder_tree.root.as_deref(), &s.attachments);
            images
                .iter()
                .map(|p| copy_image_into_dir(p, &target_dir).unwrap_or_else(|_| p.clone()))
                .collect()
        } else {
            let staged_dir = s
                .active_document()
                .and_then(|d| d.staged_assets_dirs.first().cloned())
                .or_else(|| {
                    tempfile::Builder::new()
                        .prefix("mdx-staged-")
                        .tempdir()
                        .ok()
                        .map(std::sync::Arc::new)
                });
            if let Some(dir) = staged_dir {
                if let Some(doc) = s.active_document_mut() {
                    doc.record_staged_assets_dir(dir.clone());
                }
                images
                    .iter()
                    .map(|p| copy_image_into_dir(p, dir.path()).unwrap_or_else(|_| p.clone()))
                    .collect()
            } else {
                images.to_vec()
            }
        }
    } else {
        images.to_vec()
    };
    let md = resolved_paths
        .iter()
        .map(|p| markdown_image_for_path(p, doc_path.as_deref()))
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(doc) = s.active_document_mut() {
        if doc.mode.uses_source_buffer() {
            doc.insert_source_text(&md, true);
            if doc.mode == DocumentMode::Split {
                doc.schedule_split_preview_sync(None);
            }
        } else if let Some(fid) = doc.focused_block {
            let snap = doc.snapshot_block_for_history(fid);
            let mut insert_after_pos = None;
            let mut handled = false;
            if let Some(block) = doc.blocks.materialize_by_id_mut(fid) {
                match block {
                    EditorBlock::Rich { edit, .. } => {
                        edit.insert(&md);
                        doc.bump_block_rev(fid);
                        doc.refresh_single_block_metadata(fid);
                        doc.mark_blocks_modified();
                        doc.record_block_history(snap, false);
                        handled = true;
                    }
                    EditorBlock::Table { table, .. } => {
                        let (ar, ac) = table.active_cell;
                        if let Some(cell) = table.cell_mut(ar, ac) {
                            cell.insert(&md);
                            table.mark_cell_dirty(ar, ac);
                            doc.bump_block_rev(fid);
                            doc.refresh_single_block_metadata(fid);
                            doc.mark_blocks_modified();
                            doc.record_block_history(snap, false);
                        }
                        handled = true;
                    }
                    EditorBlock::Code { .. }
                    | EditorBlock::Rule { .. }
                    | EditorBlock::Toc { .. }
                    | EditorBlock::Html { .. }
                    | EditorBlock::Frontmatter { .. }
                    | EditorBlock::MathBlock { .. }
                    | EditorBlock::FootnoteDef { .. }
                    | EditorBlock::Image { .. } => {
                        insert_after_pos = Some(
                            doc.blocks
                                .position_by_id(fid)
                                .map_or(doc.blocks.len(), |idx| idx + 1),
                        );
                        handled = true;
                    }
                }
            }
            if let Some(insert_pos) = insert_after_pos {
                let tok = doc.begin_splice_history(insert_pos, insert_pos);
                let new_id = doc.alloc_block_id();
                doc.blocks.insert_block(
                    insert_pos,
                    EditorBlock::Rich {
                        id: new_id,
                        kind: RichBlockKind::Paragraph,
                        edit: new_rich_edit(md, Vec::new()),
                    },
                );
                doc.focused_block = Some(new_id);
                doc.clear_layout_caches();
                doc.refresh_block_metadata();
                doc.mark_blocks_modified();
                doc.finish_splice_history(tok, insert_pos + 1);
            } else if !handled {
                let pos = doc.blocks.len();
                let tok = doc.begin_splice_history(pos, pos);
                let new_id = doc.alloc_block_id();
                doc.blocks.push_block(EditorBlock::Rich {
                    id: new_id,
                    kind: RichBlockKind::Paragraph,
                    edit: new_rich_edit(md, Vec::new()),
                });
                doc.clear_layout_caches();
                doc.refresh_block_metadata();
                doc.mark_blocks_modified();
                doc.finish_splice_history(tok, pos + 1);
            }
        } else {
            let pos = doc.blocks.len();
            let tok = doc.begin_splice_history(pos, pos);
            let new_id = doc.alloc_block_id();
            doc.blocks.push_block(EditorBlock::Rich {
                id: new_id,
                kind: RichBlockKind::Paragraph,
                edit: new_rich_edit(md, Vec::new()),
            });
            doc.clear_layout_caches();
            doc.refresh_block_metadata();
            doc.mark_blocks_modified();
            doc.finish_splice_history(tok, pos + 1);
        }
        doc.copied_block = None;
    }
}

fn handle_drop_files(s: &mut State, files: &[PathBuf]) {
    s.drag_over = false;
    if files.is_empty() {
        return;
    }
    let mut dirs = Vec::new();
    let mut images = Vec::new();
    let mut docs = Vec::new();
    for path in files {
        if path.is_dir() {
            dirs.push(path.clone());
        } else if is_image_path(path) {
            images.push(path.clone());
        } else {
            docs.push(path.clone());
        }
    }

    if let Some(dir) = dirs.first() {
        s.open_folder(dir);
        if images.is_empty() && docs.is_empty() {
            return;
        }
    }

    let had_active_doc = s.active_document().is_some();
    if !images.is_empty() {
        if had_active_doc {
            insert_dropped_images(s, &images);
            s.errors.clear_drop_image_errors();
        } else if docs.is_empty() {
            s.push_error(crate::error::AppError::DropImageRequiresOpenDoc);
            return;
        }
    }

    if !docs.is_empty() {
        let batch_id = s.begin_open_batch();
        for path in &docs {
            load_file_with_persist_policy(s, path, OpenPersistPolicy::Batch(batch_id));
        }
        s.finish_open_batch_enqueue(batch_id);
        if !images.is_empty() && !had_active_doc {
            s.push_error(crate::error::AppError::DropMixedImagesSkipped);
        }
    }
}

fn drop_indicator_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    if !s.drag_over {
        return;
    }
    let t = strings(s.appearance.language);
    let c = &k.c;
    let label = if s.active_document().is_some() {
        t.drop_to_open_or_insert
    } else {
        t.drop_to_open
    };
    overlays.push(
        col()
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .px(24.0)
            .fill(k.alpha(c.page, if k.dark { 0.72 } else { 0.78 }))
            .child(status_region(
                col()
                    .key("drop-indicator")
                    .min_w(320.0)
                    .max_w(420.0)
                    .min_h(156.0)
                    .px(24.0)
                    .py(20.0)
                    .center()
                    .gap(10.0)
                    .radius(12.0)
                    .fill(k.alpha(c.border_focus, if k.dark { 0.16 } else { 0.08 }))
                    .border(1.5, c.border_focus)
                    .child(
                        icon(&glyphs::FILE_TEXT, 22.0)
                            .color(c.icon_accent)
                            .a11y_hidden(),
                    )
                    .child(text(label).font(k.ty.ui_medium).color(c.text_base)),
            )),
    );
}

pub(crate) fn view(s: &State, cx: &mut Cx<State>) -> El {
    #[cfg(test)]
    VIEW_REBUILD_COUNT.with(|c| c.set(c.get() + 1));
    s.updater.set_reduced_motion(cx.is_reduced_motion());
    let system_dark = cx.system_dark();
    s.set_system_dark(system_dark);
    let preset = s.appearance.active_preset(system_dark);
    let system_text_scale = cx.system_text_scale();
    s.set_system_text_scale(system_text_scale);
    let text_scale =
        crate::settings::effective_text_scale(system_text_scale, s.appearance.text_scale);
    let k = kit_with_preset(preset, text_scale);
    cx.caption_color(k.c.icon_muted);
    cx.help_look(rune::HelpLook::system(k.dark).on_focus(true));
    let insets = cx.chrome_insets();
    let mut overlays = Vec::new();
    let mut root = col()
        .key("app")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(tab_bar(s, insets, &k, cx, &mut overlays))
        .child(horizontal_rule(&k));
    if !s.errors.is_empty() {
        root = root
            .child(error_bar_stack(
                s.errors.items(),
                &s.copy_status,
                s.appearance.language,
                &k,
            ))
            .child(horizontal_rule(&k));
    }
    if let Some(notice) = &s.export_notice {
        root = root
            .child(export_notice_bar(
                notice,
                s.appearance.language,
                &k,
                cx.is_reduced_motion(),
            ))
            .child(horizontal_rule(&k));
    }
    if let Some(notice) = &s.link_rewrite_notice {
        root = root
            .child(link_rewrite_notice_bar(
                notice,
                s.appearance.language,
                &k,
                cx.is_reduced_motion(),
            ))
            .child(horizontal_rule(&k));
    }
    if let Some(alert) = &s.config_alert {
        root = root
            .child(config_alert_bar(
                alert,
                s.config_alert_details_expanded,
                &s.copy_status,
                s.appearance.language,
                &k,
            ))
            .child(horizontal_rule(&k));
    }
    if let Some(document) = s.active_document()
        && let Some(notice_bar) =
            document_notice_bar(document, s.active_tab().id, s.appearance.language, &k)
    {
        root = root.child(notice_bar).child(horizontal_rule(&k));
    }
    let content = workspace_body(s, s.appearance.language, &k, cx);
    let mut base = root.child(content).child(settings_button(s, &k));
    if s.active_document().is_none() {
        base = base.on_drop_hover(|s: &mut State, over, tx| {
            if s.active_document().is_some() {
                s.drag_over = false;
                tx.live_only();
            } else if s.drag_over != over {
                s.drag_over = over;
            } else {
                tx.live_only();
            }
        });
    }
    let base = base.on_drop_files(|s: &mut State, files, _| {
        handle_drop_files(s, files);
    });
    format_toolbar_overlay(s, &k, cx, &mut overlays);
    table_toolbar_overlay(s, &k, &mut overlays);
    slash_menu_overlay(s, &k, &mut overlays);
    crate::wikilink::wikilink_autocomplete_overlay(s, &k, &mut overlays);
    block_menu_overlay(s, &k, &mut overlays);
    code_lang_picker_overlay(s, &k, &mut overlays);
    alert_picker_overlay(s, &k, &mut overlays);
    tab_context_menu_overlay(s, &k, &mut overlays);
    spellcheck_context_menu_overlay(s, &k, &mut overlays);
    file_tree_context_menu_overlay(s, &k, &mut overlays);
    files_menu_overlay(s, &k, &mut overlays);
    let viewport = cx
        .layout_size("app")
        .unwrap_or([DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT]);
    if s.save_conflict.is_some() {
        save_conflict_dialog(s, &k, viewport, &mut overlays);
    } else if s.unsaved_confirm.is_some() {
        unsaved_confirm_dialog(s, &k, viewport, &mut overlays);
    } else if s.file_delete_confirm.is_some() {
        file_delete_confirm_dialog(s, &k, viewport, &mut overlays);
    } else if s.recovery_prompt.is_some() {
        recovery_prompt_dialog(s, &k, viewport, &mut overlays);
    } else if s.settings.is_some() {
        settings_dialog(
            s,
            &k,
            cx.system_dark(),
            cx.is_reduced_motion(),
            viewport,
            &mut overlays,
        );
    } else if s.updater.has_open_dialog() {
        updater::update_dialog(s, &k, viewport, &mut overlays);
    } else if s.command_palette.is_some() {
        crate::palette::command_palette_overlay(s, &k, viewport, &mut overlays);
    } else {
        updater::update_dialog(s, &k, viewport, &mut overlays);
    }
    drop_indicator_overlay(s, &k, &mut overlays);
    rune_kit::root(base, overlays).on_paste_content(|s: &mut State, content, tx| {
        s.paste_into_preview_selection(content, tx);
    })
}

fn spellcheck_context_menu_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(menu_state) = &s.spellcheck_menu else {
        return;
    };
    let t = strings(s.appearance.language);
    let mut menu = rune_kit::Menu::new("spellcheck-context")
        .label(t.spellcheck_context_menu)
        .at(menu_state.x, menu_state.y)
        .min_width(196.0)
        .open(true)
        .modal_secondary_repost(true)
        .on_close_tx(|s: &mut State, tx: &mut Tx| {
            s.dismiss_spellcheck_menu(tx);
        });

    if menu_state.loading_suggestions {
        menu = menu.item(
            rune_kit::MenuItem::new(t.spellcheck_loading_suggestions)
                .key("spell-ctx-loading")
                .disabled(true),
        );
    } else if menu_state.suggestions.is_empty() {
        menu = menu.item(
            rune_kit::MenuItem::new(t.spellcheck_no_suggestions)
                .key("spell-ctx-empty")
                .disabled(true),
        );
    } else {
        for (idx, suggestion) in menu_state
            .suggestions
            .iter()
            .take(crate::spellcheck::MAX_SPELLCHECK_SUGGESTIONS)
            .enumerate()
        {
            let replacement = suggestion.clone();
            menu = menu.item(
                rune_kit::MenuItem::new(suggestion.clone())
                    .key(format!("spell-ctx-suggestion-{idx}"))
                    .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                        s.apply_spellcheck_suggestion(&replacement, tx);
                    }),
            );
        }
    }

    let word_for_dict = menu_state.word.clone();
    let word_for_ignore = menu_state.word.clone();
    let _ = menu
        .separator()
        .item(
            rune_kit::MenuItem::new(t.spellcheck_add_to_dictionary)
                .key("spell-ctx-add-dict")
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    s.add_custom_dictionary_word(&word_for_dict);
                    s.dismiss_spellcheck_menu(tx);
                }),
        )
        .item(
            rune_kit::MenuItem::new(t.spellcheck_ignore_in_document)
                .key("spell-ctx-ignore-doc")
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    s.ignore_word_in_active_document(&word_for_ignore);
                    s.dismiss_spellcheck_menu(tx);
                }),
        )
        .build(k, overlays);
}
