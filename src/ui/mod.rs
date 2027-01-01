pub(crate) mod a11y;
pub(crate) mod code_block;
pub(crate) mod confirm_dialog;
pub(crate) use confirm_dialog as surface;
pub(crate) mod empty;
pub(crate) mod outline;
pub(crate) mod preview;
pub(crate) mod titlebar;

pub(crate) use a11y::*;
pub(crate) use titlebar::{scaled_dialog_max_height, scaled_dialog_width};

use crate::app::*;
use crate::code_lang::code_lang_picker_overlay;
use crate::document::*;
use crate::error::ErrorBannerItem;
use crate::format::{format_toolbar_overlay, is_image_path, markdown_image_for_path};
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
    Color, Cursor, Cx, Edge, El, Icon, Spring, SpringPair, TextStyle, Transition, Tx, col, el,
    icon, row, text,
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
        ThemePreset::Light => 0.10,
        ThemePreset::Dark => 0.14,
        ThemePreset::Sepia => 0.12,
        ThemePreset::Nord => 0.15,
        ThemePreset::SolarizedLight => 0.12,
        ThemePreset::SolarizedDark => 0.16,
    };
    k.alpha(k.c.text_base, alpha)
}

pub(crate) fn checkbox_border(k: &Kit) -> Color {
    use crate::settings::ThemePreset;
    let alpha = match ThemePreset::from_kit(k) {
        ThemePreset::Light => 0.30,
        ThemePreset::Dark => 0.34,
        ThemePreset::Sepia => 0.32,
        ThemePreset::Nord => 0.36,
        ThemePreset::SolarizedLight => 0.34,
        ThemePreset::SolarizedDark => 0.36,
    };
    k.alpha(k.c.text_base, alpha)
}

pub(crate) fn active_focus_border(k: &Kit) -> Color {
    k.alpha(k.c.border_focus, 0.88)
}

pub(crate) fn blockquote_bar_color(k: &Kit) -> Color {
    use crate::settings::ThemePreset;
    let alpha = match ThemePreset::from_kit(k) {
        ThemePreset::Light => 0.18,
        ThemePreset::Dark => 0.24,
        ThemePreset::Sepia => 0.22,
        ThemePreset::Nord => 0.24,
        ThemePreset::SolarizedLight => 0.22,
        ThemePreset::SolarizedDark => 0.26,
    };
    k.alpha(k.c.text_base, alpha)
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
        ThemePreset::Light => (0.18, 0.34),
        ThemePreset::Dark => (0.18, 0.31),
        ThemePreset::Sepia => (0.20, 0.35),
        ThemePreset::Nord => (0.20, 0.33),
        ThemePreset::SolarizedLight => (0.22, 0.36),
        ThemePreset::SolarizedDark => (0.20, 0.33),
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
        fill: k.alpha(c.text_base, if k.dark { 0.055 } else { 0.028 }),
        header_fill: k.alpha(c.text_base, if k.dark { 0.085 } else { 0.045 }),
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

pub(crate) fn wrapping_banner_actions(children: impl IntoIterator<Item = El>) -> El {
    let mut actions = row().gap(6.0).center_y().flex_wrap().min_w(0.0).shrink();
    for child in children {
        actions = actions.child(child);
    }
    actions
}

pub(crate) fn wrapping_banner_row(lead: El, actions: El) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .flex_wrap()
        .child(lead)
        .child(actions)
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

pub(crate) static OUTLINE_ICON: Icon = Icon {
    name: "mdx-outline",
    view: 24.0,
    body: r#"<path d="M4 6.5H20M4 12H15M4 17.5H18" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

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

pub(crate) fn workspace_body(s: &State, lang: Language, k: &Kit, cx: &Cx<State>) -> El {
    let [body_w, body_h] = cx.layout_size("document-body").unwrap_or([
        DEFAULT_WINDOW_WIDTH,
        DEFAULT_WINDOW_HEIGHT - scaled_titlebar_height(k.text_scale()) - 1.0,
    ]);
    s.last_body_width
        .store(body_w.to_bits(), std::sync::atomic::Ordering::Relaxed);
    let outline_w = clamp_outline_width(s.outline_width, body_w);
    let dragging_outline = s.outline_drag.is_some();
    let drawer_spring = if dragging_outline || cx.is_reduced_motion() {
        Spring::NONE
    } else {
        OUTLINE_DRAWER_SPRING
    };
    let show_outline = s.sidebar_open && s.active_document().is_some();
    let slot_w = if show_outline {
        outline_w + OUTLINE_DIVIDER_WIDTH
    } else {
        0.0
    };
    let pane_w = (body_w - slot_w).max(OUTLINE_MIN_CONTENT_WIDTH);
    let height = (body_h - 66.0).max(160.0);

    let mut outline_slot = el()
        .key("outline-slot")
        .w(slot_w)
        .h_full()
        .clip_soft(0.0)
        .motion(drawer_spring);
    if show_outline {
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
                .child(outline_panel(s, outline_w, lang, k))
                .child(subtle_vertical_rule(k).key("outline-divider")),
        );
    }

    let tab_id = s.active_tab().id;
    let layout_spec = PreviewLayoutSpec {
        prose_width: s.appearance.prose_width,
        line_height: crate::settings::sanitize_line_height(s.appearance.line_height),
        focus_mode: s.focus_mode,
        typewriter_mode: s.typewriter_mode,
        viewport_h: body_h,
    };
    let main_pane = if let Some(document) = s.active_document() {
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
                show_outline,
                drawer_spring,
                cx.is_reduced_motion(),
            ),
        }
    } else {
        empty_state(s, k, body_h, cx.is_reduced_motion())
    };

    let mut body = row()
        .key("document-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(outline_slot)
        .child(main_pane);
    if show_outline {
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
    if let Some(document) = s.active_document() {
        body = body
            .child(outline_toggle(s, lang, k))
            .child(mode_toggle(s, document.mode, lang, k))
            .child(document_action_rail(
                s,
                document,
                lang,
                k,
                cx.is_reduced_motion(),
            ))
            .child(document_status_cluster(s, document, lang, k));
        if document.find_replace.open {
            body = body.child(crate::find_replace::find_replace_bar(
                document,
                pane_w,
                show_outline,
                lang,
                k,
            ));
        }
    }
    if dragging_outline {
        body = body.child(
            el().key("outline-drag-shield")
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
    let mut action_items: Vec<El> = Vec::new();

    if item.error.can_retry() {
        action_items.push(
            surface::error_banner_action_button(t.error_retry, &action_kit, banner_bg)
                .on_press(move |s: &mut State, tx: &mut Tx| s.retry_error_banner(id, tx))
                .build(&action_kit)
                .key(retry_key),
        );
    }
    if let Some(fallback_path) = item.error.export_fallback_path() {
        let uri = crate::export::file_path_to_uri(fallback_path);
        action_items.push(
            surface::error_banner_action_button(t.open_print_html, &action_kit, banner_bg)
                .on_press(move |_s: &mut State, tx: &mut Tx| {
                    let _ = tx.open_url(&uri);
                })
                .build(&action_kit)
                .key(open_fallback_key),
        );
    }
    if item.error.save_as_tab_id().is_some() {
        action_items.push(
            surface::error_banner_action_button(t.error_save_as, &action_kit, banner_bg)
                .on_press(move |s: &mut State, tx: &mut Tx| s.save_as_from_error_banner(id, tx))
                .build(&action_kit)
                .key(save_as_key),
        );
    }
    if item.error.can_open_another() {
        action_items.push(
            Button::new(t.error_open_another_file)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.open_another_from_error_banner(id, tx)
                })
                .build(&action_kit)
                .key(open_key),
        );
    }
    let detail = item.error.detail().map(|d| d.into_owned());
    if let Some(ref detail_str) = detail {
        let clear_copy_key = copy_details_key.clone();
        action_items.push(accessible_disclosure_button(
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
            .build(&action_kit)
            .key(details_key),
            item.details_expanded,
            Some(detail_text_key.as_str()),
        ));
        if item.details_expanded {
            let copied = copy_status.is_copied(&copy_details_key);
            action_items.push(copy_details_with_status(
                copy_details_key,
                t.error_copy_details,
                t.copied,
                detail_str.clone(),
                copied,
                &action_kit,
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
                        .control_size(ControlSize::Small)
                        .label(t.dismiss_error)
                        .on_press(move |s: &mut State| {
                            s.errors.dismiss(id);
                        })
                        .build(k)
                        .key(close_key),
                ),
        );

    if !action_items.is_empty() {
        banner = banner.child(wrapping_banner_actions(action_items));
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
            stack = stack.child(subtle_horizontal_rule(k));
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
    let banner_bg = k.c.warning.bg;
    let action_kit = surface::compact_button_kit(k, 24.0, 10.0);
    let (message, actions) = match notice {
        DocumentNotice::ExternalChange {
            disk_fingerprint, ..
        } => {
            let fp = *disk_fingerprint;
            let actions = wrapping_banner_actions([
                surface::compact_secondary_button(
                    t.external_change_review_action,
                    &action_kit,
                    banner_bg,
                )
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    request_conflict_diff_for_tab(s, tab_id, tx);
                })
                .build(&action_kit)
                .key("notice-review-changes"),
                surface::compact_secondary_button(t.reload_confirm_action, &action_kit, banner_bg)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        request_reload_tab(s, tab_id, tx);
                    })
                    .build(&action_kit)
                    .key("notice-reload"),
                surface::compact_secondary_button(t.save_conflict_save_as, &action_kit, banner_bg)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        request_save_as_for_tab(s, tab_id, tx);
                    })
                    .build(&action_kit)
                    .key("notice-save-as"),
                IconButton::new(k.glyph.close)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .label(t.dismiss_notice)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.dismiss_document_notice(tab_id, Some(fp), tx);
                    })
                    .build(k)
                    .press_on_return()
                    .key("notice-dismiss"),
            ]);
            (t.external_change_notice.to_owned(), actions)
        }
        DocumentNotice::ReloadSkipped => {
            let actions = wrapping_banner_actions([
                surface::compact_secondary_button(t.reload_retry_action, &action_kit, banner_bg)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        if let Some(tab) = s.tabs.iter_mut().find(|tab| tab.id == tab_id)
                            && let Some(doc) = tab.as_document_mut()
                        {
                            doc.notice = None;
                        }
                        reload_tab_from_disk_force(s, tab_id, tx);
                        s.restore_focus_after_banner_dismiss(tx);
                    })
                    .build(&action_kit)
                    .key("notice-retry-reload"),
                IconButton::new(k.glyph.close)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .label(t.dismiss_notice)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.dismiss_document_notice(tab_id, None, tx);
                    })
                    .build(k)
                    .press_on_return()
                    .key("notice-dismiss"),
            ]);
            (t.reload_skipped_notice.to_owned(), actions)
        }
        DocumentNotice::DetachedDuplicate { original_path } => {
            let msg = crate::i18n::detached_duplicate_notice(lang, &file_name(original_path));
            let actions = wrapping_banner_actions([
                surface::compact_secondary_button(t.save_conflict_save_as, &action_kit, banner_bg)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        request_save_as_for_tab(s, tab_id, tx);
                    })
                    .build(&action_kit)
                    .key("notice-save-as"),
                IconButton::new(k.glyph.close)
                    .variant(IconButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .label(t.dismiss_notice)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.dismiss_document_notice(tab_id, None, tx);
                    })
                    .build(k)
                    .press_on_return()
                    .key("notice-dismiss"),
            ]);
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
            let actions = wrapping_banner_actions([IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .label(t.dismiss_notice)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    s.dismiss_document_notice(tab_id, None, tx);
                })
                .build(k)
                .press_on_return()
                .key("notice-dismiss")]);
            (msg, actions)
        }
    };
    let lead = text(message.clone())
        .font(k.ty.small)
        .color(k.c.warning.fg)
        .wrap()
        .grow(1.0)
        .min_w(0.0);
    Some(alert_banner(
        wrapping_banner_row(lead, actions)
            .key("document-notice-bar")
            .label(message)
            .min_h(k.text_size(32.0).round())
            .pl(14.0)
            .pr(6.0)
            .py(6.0)
            .fill(banner_bg),
    ))
}

pub(crate) fn export_notice_bar(
    notice: &crate::export::ExportNotice,
    lang: Language,
    k: &Kit,
    reduced_motion: bool,
) -> El {
    let t = strings(lang);
    let banner_bg = k.c.layer_02;
    let action_kit = surface::compact_button_kit(k, 24.0, 10.0);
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
    let mut action_items: Vec<El> = Vec::new();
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
        action_items.push(
            surface::compact_secondary_button(open_label, &action_kit, banner_bg)
                .on_press(move |_s: &mut State, tx: &mut rune::Tx| {
                    let _ = tx.open_url(&file_uri);
                })
                .build(&action_kit)
                .key(open_key),
        );
        let folder_uri =
            crate::export::file_path_to_uri(&crate::export::reveal_folder_path(&open_path));
        action_items.push(
            surface::compact_secondary_button(t.export_reveal_folder, &action_kit, banner_bg)
                .on_press(move |_s: &mut State, tx: &mut rune::Tx| {
                    let _ = tx.open_url(&folder_uri);
                })
                .build(&action_kit)
                .key("export-notice-reveal-folder"),
        );
    }
    action_items.push(
        IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .label(t.dismiss_notice)
            .on_press(|s: &mut State| s.export_notice = None)
            .build(k)
            .key("export-notice-close"),
    );
    let bar = wrapping_banner_row(lead, wrapping_banner_actions(action_items))
        .key("export-notice-bar")
        .label(notice.message.clone())
        .min_h(k.text_size(32.0).round())
        .pl(14.0)
        .pr(6.0)
        .py(6.0)
        .fill(banner_bg);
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
            surface::error_banner_fill(k),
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

    let action_kit = surface::compact_button_kit(k, 24.0, 10.0);
    let mut action_items: Vec<El> = Vec::new();
    if show_retry {
        action_items.push(
            surface::error_banner_action_button(t.config_retry, &action_kit, bg)
                .on_press(|s: &mut State, tx: &mut Tx| s.retry_persist_config(Some(tx)))
                .build(&action_kit)
                .key("config-alert-retry"),
        );
    }
    if let Some(ref detail_str) = detail {
        action_items.push(accessible_disclosure_button(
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
            .build(&action_kit)
            .key("config-alert-details"),
            details_expanded,
            Some("config-alert-detail-text"),
        ));
        if details_expanded {
            action_items.push(copy_details_with_status(
                "config-alert-copy-details",
                t.error_copy_details,
                t.copied,
                detail_str.clone(),
                copy_status.is_copied("config-alert-copy-details"),
                &action_kit,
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

    if !action_items.is_empty() {
        banner = banner.child(wrapping_banner_actions(action_items));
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
    k.c.danger.bg = surface::danger_soft_fill(&k, k.c.page);
    k.c.warning.fg = palette.warning_fg;
    k.c.warning.border = palette.warning_border;
    k.c.warning.icon = palette.warning_fg;
    k.c.warning.bg = surface::warning_soft_fill(&k, k.c.page);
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

fn parse_dropped_image_lines(md: &str) -> Option<Vec<(String, String)>> {
    let mut parsed = Vec::new();
    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rest = trimmed.strip_prefix("![")?;
        if !rest.ends_with(')') {
            return None;
        }
        let sep = if rest.ends_with(">)") {
            rest.rfind("](<")?
        } else {
            rest.rfind("](")?
        };
        let alt = rest[..sep].to_owned();
        let raw_dest = &rest[sep + 2..rest.len() - 1];
        let url = crate::image_loader::strip_angle_brackets(raw_dest).to_owned();
        if url.is_empty() {
            return None;
        }
        parsed.push((alt, url));
    }
    (!parsed.is_empty()).then_some(parsed)
}

pub(crate) fn insert_dropped_markdown_into_document(doc: &mut OpenDocument, md: String) {
    if doc.mode.uses_source_buffer() {
        doc.insert_source_text(&md, true);
        doc.copied_block = None;
        return;
    }

    if let Some(images) = parse_dropped_image_lines(&md) {
        if let Some(fid) = doc.focused_block
            && doc
                .blocks
                .with_block_by_id(fid, doc.focused_block, |b| {
                    matches!(b, EditorBlock::Table { .. })
                })
                .unwrap_or(false)
        {
            let snap = doc.snapshot_block_for_history(fid);
            let mut edited = false;
            if let Some(EditorBlock::Table { table, .. }) = doc.blocks.materialize_by_id_mut(fid) {
                let (ar, ac) = table.active_cell;
                if let Some(cell) = table.cell_mut(ar, ac) {
                    cell.insert(&md);
                    table.mark_cell_dirty(ar, ac);
                    edited = true;
                }
            }
            if edited {
                doc.bump_block_rev(fid);
                doc.refresh_single_block_metadata(fid);
                doc.mark_blocks_modified();
                doc.record_block_history(snap, false);
            }
            doc.copied_block = None;
            return;
        }

        let replace_idx = if let Some(fid) = doc.focused_block {
            doc.blocks.position_by_id(fid).filter(|&idx| {
                doc.blocks
                    .with_block(idx, doc.focused_block, |b| {
                        matches!(
                            b,
                            EditorBlock::Rich {
                                kind: RichBlockKind::Paragraph,
                                edit,
                                ..
                            } if edit.text.trim().is_empty()
                        )
                    })
                    .unwrap_or(false)
            })
        } else if doc.blocks.len() == 1 {
            doc.blocks
                .with_block(0, doc.focused_block, |b| {
                    matches!(
                        b,
                        EditorBlock::Rich {
                            kind: RichBlockKind::Paragraph,
                            edit,
                            ..
                        } if edit.text.trim().is_empty()
                    )
                })
                .unwrap_or(false)
                .then_some(0)
        } else {
            None
        };

        let mut last_id = None;
        if let Some(idx) = replace_idx {
            let count = images.len();
            let tok = doc.begin_splice_history(idx, idx + 1);
            for (offset, (alt, url)) in images.into_iter().enumerate() {
                let new_id = doc.alloc_block_id();
                let block = EditorBlock::Image {
                    id: new_id,
                    alt,
                    url,
                    title: None,
                };
                if offset == 0 {
                    doc.blocks.replace_block(idx, block);
                } else {
                    doc.blocks.insert_block(idx + offset, block);
                }
                doc.bump_block_rev(new_id);
                last_id = Some(new_id);
            }
            doc.focused_block = last_id;
            doc.clear_layout_caches();
            doc.refresh_block_metadata();
            doc.mark_blocks_modified();
            doc.finish_splice_history(tok, idx + count);
        } else {
            let insert_pos = doc
                .focused_block
                .and_then(|fid| doc.blocks.position_by_id(fid).map(|idx| idx + 1))
                .unwrap_or(doc.blocks.len());
            let count = images.len();
            let tok = doc.begin_splice_history(insert_pos, insert_pos);
            for (offset, (alt, url)) in images.into_iter().enumerate() {
                let new_id = doc.alloc_block_id();
                doc.blocks.insert_block(
                    insert_pos + offset,
                    EditorBlock::Image {
                        id: new_id,
                        alt,
                        url,
                        title: None,
                    },
                );
                doc.bump_block_rev(new_id);
                last_id = Some(new_id);
            }
            doc.focused_block = last_id;
            doc.clear_layout_caches();
            doc.refresh_block_metadata();
            doc.mark_blocks_modified();
            doc.finish_splice_history(tok, insert_pos + count);
        }
        doc.copied_block = None;
        return;
    }

    if let Some(fid) = doc.focused_block {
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

fn insert_dropped_images(s: &mut State, images: &[PathBuf], tx: &mut Tx) {
    if s.attachments.copy_dropped_images {
        s.enqueue_dropped_image_copies(images.to_vec(), tx);
        return;
    }
    let doc_path = s
        .active_document()
        .and_then(|d| d.path().map(ToOwned::to_owned));
    let md = images
        .iter()
        .map(|p| markdown_image_for_path(p, doc_path.as_deref()))
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(doc) = s.active_document_mut() {
        insert_dropped_markdown_into_document(doc, md);
    }
}

fn handle_drop_files(s: &mut State, files: &[PathBuf], tx: &mut Tx) {
    s.drag_over = false;
    if files.is_empty() {
        return;
    }
    let mut images = Vec::new();
    let mut docs = Vec::new();
    for path in files {
        if path.is_dir() {
            continue;
        } else if is_image_path(path) {
            images.push(path.clone());
        } else {
            docs.push(path.clone());
        }
    }

    let had_active_doc = s.active_document().is_some();
    if !images.is_empty() {
        if had_active_doc {
            insert_dropped_images(s, &images, tx);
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
        .child(subtle_horizontal_rule(&k));
    if !s.errors.is_empty() {
        root = root
            .child(error_bar_stack(
                s.errors.items(),
                &s.copy_status,
                s.appearance.language,
                &k,
            ))
            .child(subtle_horizontal_rule(&k));
    }
    if let Some(notice) = &s.export_notice {
        root = root
            .child(export_notice_bar(
                notice,
                s.appearance.language,
                &k,
                cx.is_reduced_motion(),
            ))
            .child(subtle_horizontal_rule(&k));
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
            .child(subtle_horizontal_rule(&k));
    }
    if let Some(document) = s.active_document()
        && let Some(notice_bar) =
            document_notice_bar(document, s.active_tab().id, s.appearance.language, &k)
    {
        root = root.child(notice_bar).child(subtle_horizontal_rule(&k));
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
    let base = base.on_drop_files(|s: &mut State, files, tx| {
        handle_drop_files(s, files, tx);
    });
    format_toolbar_overlay(s, &k, cx, &mut overlays);
    table_toolbar_overlay(s, &k, &mut overlays);
    slash_menu_overlay(s, &k, &mut overlays);
    block_menu_overlay(s, &k, &mut overlays);
    code_lang_picker_overlay(s, &k, &mut overlays);
    alert_picker_overlay(s, &k, &mut overlays);
    tab_context_menu_overlay(s, &k, &mut overlays);
    document_actions_menu_overlay(s, &k, &mut overlays);
    let viewport = cx
        .layout_size("app")
        .unwrap_or([DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT]);
    if s.save_conflict.is_some() {
        save_conflict_dialog(s, &k, viewport, &mut overlays);
    } else if s.unsaved_confirm.is_some() {
        unsaved_confirm_dialog(s, &k, viewport, &mut overlays);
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
    }
    drop_indicator_overlay(s, &k, &mut overlays);
    rune_kit::root(base, overlays).on_paste_content(|s: &mut State, content, tx| {
        s.paste_into_preview_selection(content, tx);
    })
}
