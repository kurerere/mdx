use crate::app::State;
use crate::i18n::Language;
use crate::settings::ThemePreset;
use crate::ui::{accessible_scroll_region, scaled_dialog_max_height, scaled_dialog_width};
use rune::{Color, El, ScrollSpec, Shadow, Span, TextStyle, Tx, col, el, rich, row, text};
use rune_kit::headless::{AlertDialog, Dialog as HeadlessDialog};
use rune_kit::{
    Button, ButtonMetrics, ButtonSkin, ButtonVariant, ControlSize, IconButton, IconButtonVariant,
    Kit, ScrollBar,
};

pub(crate) const CONFIRM_DIALOG_WIDTH: f32 = 432.0;
pub(crate) const CONFIRM_DIALOG_RADIUS: f32 = 12.0;
pub(crate) const CONFIRM_BUTTON_HEIGHT: f32 = 32.0;
pub(crate) const CONFIRM_BUTTON_PAD_X: f32 = 16.0;
pub(crate) const CONFIRM_GHOST_BUTTON_PAD_X: f32 = 10.0;
pub(crate) const CONFIRM_BUTTON_RADIUS: f32 = 8.0;
pub(crate) const COMPACT_BUTTON_RADIUS: f32 = 6.0;
pub(crate) const CONFIRM_MAX_VISIBLE_FILES: usize = 4;

#[derive(Clone, Copy, Debug)]
pub(crate) struct SurfaceTokens {
    pub(crate) card: Color,
    pub(crate) scrim: Color,
    pub(crate) primary_bg: Color,
    pub(crate) primary_fg: Color,
    pub(crate) recessed: Color,
    pub(crate) subtle_divider: Color,
    pub(crate) chrome_fill: Color,
    pub(crate) chrome_active_fill: Color,
    pub(crate) chrome_border: Color,
    pub(crate) chrome_shadow: Shadow,
    pub(crate) status_pill_fill: Color,
    pub(crate) status_chip_fill: Color,
    pub(crate) shadows: [Shadow; 3],
    pub(crate) floating_shadows: [Shadow; 3],
}

pub(crate) type ConfirmSurfaceTokens = SurfaceTokens;

pub(crate) fn surface_tokens(k: &Kit) -> SurfaceTokens {
    let hex = |s: &str| rune::color::hex(s).expect("valid surface hex color");
    let preset = ThemePreset::from_kit(k);
    let (card, primary_bg, primary_fg, scrim_alpha) = match preset {
        ThemePreset::Light => (hex("#ffffff"), hex("#171717"), hex("#ffffff"), 0.32),
        ThemePreset::Dark => (hex("#1c1c1f"), hex("#ededed"), hex("#0a0a0a"), 0.58),
        ThemePreset::Sepia => (hex("#f8f3e8"), k.c.text_base, hex("#f8f3e8"), 0.32),
        ThemePreset::Nord => (k.c.layer_01, k.c.text_base, k.c.page, 0.55),
        ThemePreset::SolarizedLight => (k.c.page, k.c.text_base, k.c.page, 0.32),
        ThemePreset::SolarizedDark => (hex("#093b47"), k.c.text_base, k.c.page, 0.55),
    };
    let recessed = if k.dark {
        rune_kit::over(Color::BLACK.alpha(0.22), card)
    } else {
        rune_kit::over(k.alpha(k.c.text_base, 0.035), card)
    };
    let subtle_divider = k.alpha(k.c.text_base, if k.dark { 0.10 } else { 0.08 });
    let chrome_border_alpha = match preset {
        ThemePreset::Light => 0.08,
        ThemePreset::Dark => 0.11,
        ThemePreset::Sepia => 0.10,
        ThemePreset::Nord => 0.12,
        ThemePreset::SolarizedLight => 0.10,
        ThemePreset::SolarizedDark => 0.12,
    };
    let chrome_fill = card.alpha(0.94);
    let chrome_active_fill = secondary_fill(k, card);
    let chrome_border = k.alpha(k.c.text_base, chrome_border_alpha);
    let chrome_shadow = Shadow {
        x: 0.0,
        y: 1.0,
        blur: 3.0,
        spread: 0.0,
        color: Color::BLACK.alpha(if k.dark { 0.32 } else { 0.06 }),
        inset: false,
    };
    let status_pill_fill = rune_kit::over(
        k.alpha(k.c.text_base, if k.dark { 0.055 } else { 0.035 }),
        k.c.page,
    );
    let status_chip_fill = rune_kit::over(
        k.alpha(k.c.text_base, if k.dark { 0.085 } else { 0.055 }),
        k.c.page,
    );
    let shadows = if k.dark {
        [
            Shadow {
                x: 0.0,
                y: 24.0,
                blur: 56.0,
                spread: -10.0,
                color: Color::BLACK.alpha(0.62),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 8.0,
                blur: 20.0,
                spread: -4.0,
                color: Color::BLACK.alpha(0.38),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 2.0,
                blur: 6.0,
                spread: 0.0,
                color: Color::BLACK.alpha(0.24),
                inset: false,
            },
        ]
    } else {
        [
            Shadow {
                x: 0.0,
                y: 20.0,
                blur: 48.0,
                spread: -12.0,
                color: Color::BLACK.alpha(0.16),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 6.0,
                blur: 18.0,
                spread: -4.0,
                color: Color::BLACK.alpha(0.08),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 1.0,
                blur: 3.0,
                spread: 0.0,
                color: Color::BLACK.alpha(0.05),
                inset: false,
            },
        ]
    };
    let floating_shadows = if k.dark {
        [
            Shadow {
                x: 0.0,
                y: 12.0,
                blur: 32.0,
                spread: -6.0,
                color: Color::BLACK.alpha(0.54),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 3.0,
                blur: 10.0,
                spread: -2.0,
                color: Color::BLACK.alpha(0.32),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 0.0,
                blur: 0.0,
                spread: 1.0,
                color: k.alpha(k.c.text_base, 0.12),
                inset: false,
            },
        ]
    } else {
        [
            Shadow {
                x: 0.0,
                y: 10.0,
                blur: 28.0,
                spread: -6.0,
                color: Color::BLACK.alpha(0.13),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 2.0,
                blur: 8.0,
                spread: -1.0,
                color: Color::BLACK.alpha(0.07),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 0.0,
                blur: 0.0,
                spread: 1.0,
                color: k.alpha(k.c.text_base, 0.10),
                inset: false,
            },
        ]
    };
    SurfaceTokens {
        card,
        scrim: Color::BLACK.alpha(scrim_alpha),
        primary_bg,
        primary_fg,
        recessed,
        subtle_divider,
        chrome_fill,
        chrome_active_fill,
        chrome_border,
        chrome_shadow,
        status_pill_fill,
        status_chip_fill,
        shadows,
        floating_shadows,
    }
}

pub(crate) fn confirm_surface_tokens(k: &Kit) -> ConfirmSurfaceTokens {
    surface_tokens(k)
}

pub(crate) fn apply_modal_shadows(mut el: El, surface: SurfaceTokens) -> El {
    for sh in surface.shadows {
        el = el.box_shadow(sh);
    }
    el
}

pub(crate) fn apply_floating_shadows(mut el: El, surface: SurfaceTokens) -> El {
    for sh in surface.floating_shadows {
        el = el.box_shadow(sh);
    }
    el
}

pub(crate) fn apply_chrome_shadow(el: El, surface: SurfaceTokens) -> El {
    el.box_shadow(surface.chrome_shadow)
}

pub(crate) fn dialog_button_kit(k: &Kit, pad_x: f32) -> Kit {
    let mut dk = k.clone();
    let mut table = ButtonMetrics::kit(&dk);
    table.large = ButtonMetrics {
        height: dk.text_size(CONFIRM_BUTTON_HEIGHT).round(),
        padding_x: pad_x,
        radius: CONFIRM_BUTTON_RADIUS,
        icon: dk.text_size(14.0),
    };
    dk.metrics.button = Some(table);
    dk
}

pub(crate) fn confirm_button_kit(k: &Kit, pad_x: f32) -> Kit {
    dialog_button_kit(k, pad_x)
}

pub(crate) fn compact_button_kit(k: &Kit, base_height: f32, pad_x: f32) -> Kit {
    let mut dk = k.clone();
    let mut table = ButtonMetrics::kit(&dk);
    let h = dk.text_size(base_height).round().max(24.0);
    let m = ButtonMetrics {
        height: h,
        padding_x: pad_x,
        radius: COMPACT_BUTTON_RADIUS,
        icon: dk.text_size(13.0),
    };
    table.small = m;
    table.regular = m;
    table.large = m;
    dk.metrics.button = Some(table);
    dk
}

pub(crate) fn primary_skin(k: &Kit, surface: SurfaceTokens) -> ButtonSkin {
    ButtonSkin::for_variant(k, ButtonVariant::Contrast)
        .fill(surface.primary_bg)
        .ring(None)
        .ink(surface.primary_fg)
        .icon(surface.primary_fg)
        .hover(k.on(k.c.contrast_hover, surface.primary_bg))
        .pressed(k.on(k.c.contrast_pressed, surface.primary_bg))
        .sheen(None)
        .shadows(Vec::new())
}

pub(crate) fn secondary_fill(k: &Kit, base: Color) -> Color {
    let alpha = if k.dark { 0.09 } else { 0.06 };
    rune_kit::over(k.alpha(k.c.text_base, alpha), base)
}

pub(crate) fn secondary_skin(k: &Kit, base: Color) -> ButtonSkin {
    let fill = secondary_fill(k, base);
    let (hover, pressed) = if k.dark {
        (k.alpha(k.c.text_base, 0.06), k.alpha(k.c.text_base, 0.11))
    } else {
        (k.alpha(k.c.text_base, 0.05), k.alpha(k.c.text_base, 0.09))
    };
    ButtonSkin::for_variant(k, ButtonVariant::Neutral)
        .fill(fill)
        .ring(None)
        .ink(k.c.text_base)
        .icon(k.c.text_base)
        .hover(hover)
        .pressed(pressed)
        .sheen(None)
        .shadows(Vec::new())
}

pub(crate) fn danger_soft_fill(k: &Kit, base: Color) -> Color {
    if k.dark {
        let dimmed = rune_kit::over(Color::BLACK.alpha(0.50), base);
        rune_kit::over(k.alpha(k.c.danger.fg, 0.14), dimmed)
    } else {
        rune_kit::over(k.alpha(k.c.danger.fg, 0.09), base)
    }
}

pub(crate) fn warning_soft_fill(k: &Kit, base: Color) -> Color {
    if k.dark {
        let dimmed = rune_kit::over(Color::BLACK.alpha(0.50), base);
        rune_kit::over(k.alpha(k.c.warning.fg, 0.13), dimmed)
    } else {
        rune_kit::over(k.alpha(k.c.warning.fg, 0.09), base)
    }
}

pub(crate) fn error_banner_fill(k: &Kit) -> Color {
    if k.dark {
        let dimmed = rune_kit::over(Color::BLACK.alpha(0.36), k.c.page);
        rune_kit::over(k.alpha(k.c.danger.fg, 0.12), dimmed)
    } else {
        rune_kit::over(k.alpha(k.c.danger.fg, 0.07), k.c.page)
    }
}

pub(crate) fn empty_secondary_fill(k: &Kit) -> Color {
    let alpha = if k.dark { 0.08 } else { 0.055 };
    rune_kit::over(k.alpha(k.c.text_base, alpha), k.c.page)
}

pub(crate) fn danger_soft_skin(k: &Kit, base: Color) -> ButtonSkin {
    let fg = k.c.danger.fg;
    let fill = danger_soft_fill(k, base);
    let (hover, pressed) = if k.dark {
        (k.alpha(fg, 0.09), k.alpha(fg, 0.15))
    } else {
        (k.alpha(fg, 0.06), k.alpha(fg, 0.11))
    };
    ButtonSkin::for_variant(k, ButtonVariant::Danger)
        .fill(fill)
        .ring(None)
        .ink(fg)
        .icon(fg)
        .hover(hover)
        .pressed(pressed)
        .sheen(None)
        .shadows(Vec::new())
}

pub(crate) fn danger_ghost_skin(k: &Kit) -> ButtonSkin {
    let fg = k.c.danger.fg;
    let (hover, pressed) = if k.dark {
        let base = rune::color::hex("#521c1e").expect("valid danger dark ghost");
        (base.alpha(0.45), base.alpha(0.65))
    } else {
        (k.alpha(fg, 0.08), k.alpha(fg, 0.14))
    };
    ButtonSkin::for_variant(k, ButtonVariant::Ghost)
        .fill(Color::TRANSPARENT)
        .ring(None)
        .ink(fg)
        .icon(fg)
        .hover(hover)
        .pressed(pressed)
        .sheen(None)
        .shadows(Vec::new())
}

pub(crate) fn error_banner_action_skin(k: &Kit, banner_bg: Color) -> ButtonSkin {
    let fg = k.c.danger.fg;
    let (fill, hover, pressed) = if k.dark {
        (
            rune_kit::over(k.alpha(fg, 0.14), banner_bg),
            k.alpha(fg, 0.10),
            k.alpha(fg, 0.16),
        )
    } else {
        (
            rune_kit::over(k.alpha(fg, 0.10), banner_bg),
            k.alpha(fg, 0.07),
            k.alpha(fg, 0.12),
        )
    };
    ButtonSkin::for_variant(k, ButtonVariant::Danger)
        .fill(fill)
        .ring(None)
        .ink(fg)
        .icon(fg)
        .hover(hover)
        .pressed(pressed)
        .sheen(None)
        .shadows(Vec::new())
}

pub(crate) fn primary_button(label: &'static str, k: &Kit, surface: SurfaceTokens) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Large)
        .skin(primary_skin(k, surface))
}

pub(crate) fn confirm_primary_button(
    label: &'static str,
    k: &Kit,
    surface: ConfirmSurfaceTokens,
) -> Button {
    primary_button(label, k, surface)
}

pub(crate) fn compact_primary_button(
    label: &'static str,
    k: &Kit,
    surface: SurfaceTokens,
) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Regular)
        .skin(primary_skin(k, surface))
}

pub(crate) fn secondary_button(label: &'static str, k: &Kit, surface: SurfaceTokens) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Large)
        .skin(secondary_skin(k, surface.card))
}

pub(crate) fn confirm_secondary_button(
    label: &'static str,
    k: &Kit,
    surface: ConfirmSurfaceTokens,
) -> Button {
    secondary_button(label, k, surface)
}

pub(crate) fn compact_secondary_button(label: &'static str, k: &Kit, base: Color) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .skin(secondary_skin(k, base))
}

pub(crate) fn danger_soft_button(label: &'static str, k: &Kit, surface: SurfaceTokens) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Large)
        .skin(danger_soft_skin(k, surface.card))
}

pub(crate) fn confirm_danger_soft_button(
    label: &'static str,
    k: &Kit,
    surface: ConfirmSurfaceTokens,
) -> Button {
    danger_soft_button(label, k, surface)
}

pub(crate) fn danger_ghost_button(label: &'static str, k: &Kit) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Large)
        .skin(danger_ghost_skin(k))
}

pub(crate) fn confirm_danger_ghost_button(label: &'static str, k: &Kit) -> Button {
    danger_ghost_button(label, k)
}

pub(crate) fn error_banner_action_button(label: &'static str, k: &Kit, banner_bg: Color) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Small)
        .skin(error_banner_action_skin(k, banner_bg))
}

pub(crate) fn confirm_body_style(k: &Kit) -> TextStyle {
    k.text(TextStyle::new(13.0, 400.0).lh(20.0))
}

pub(crate) fn confirm_meta_style(k: &Kit) -> TextStyle {
    k.text(TextStyle::new(12.0, 500.0).lh(16.0))
}

pub(crate) fn inline_emphasis_text(
    prefix: &str,
    emphasis: &str,
    suffix: &str,
    base_color: Color,
    emphasis_color: Color,
    k: &Kit,
) -> El {
    let start = prefix.len();
    let end = start + emphasis.len();
    let full = format!("{prefix}{emphasis}{suffix}");
    let spans = vec![Span {
        start: start as u32,
        end: end as u32,
        weight: Some(600.0),
        color: Some(emphasis_color),
        ..Span::default()
    }];
    rich(full, spans)
        .font(confirm_body_style(k))
        .color(base_color)
        .wrap()
        .wrap_anywhere()
        .w_full()
}

pub(crate) fn compact_file_list(key_prefix: &str, names: &[String], lang: Language, k: &Kit) -> El {
    let item_style = k.text(TextStyle::new(13.0, 500.0).lh(20.0));
    let meta_style = confirm_meta_style(k);
    let visible = names.len().min(CONFIRM_MAX_VISIBLE_FILES);
    let mut list = col().w_full().gap(4.0).pt(8.0);
    for (idx, name) in names.iter().take(visible).enumerate() {
        list = list.child(
            row()
                .key(format!("{key_prefix}-{idx}"))
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    el().size(4.0, 4.0)
                        .radius(2.0)
                        .fill(k.c.text_faint)
                        .a11y_hidden(),
                )
                .child(
                    text(name.clone())
                        .font(item_style)
                        .color(k.c.text_base)
                        .truncate()
                        .help(name.clone())
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    if names.len() > CONFIRM_MAX_VISIBLE_FILES {
        let more = names.len() - CONFIRM_MAX_VISIBLE_FILES;
        let more_label = match lang {
            Language::Zh => format!("以及其他 {more} 个文档"),
            Language::En => format!("and {more} more"),
        };
        list = list.child(
            row()
                .w_full()
                .pl(12.0)
                .pt(2.0)
                .child(text(more_label).font(meta_style).color(k.c.text_faint)),
        );
    }
    list
}

fn modal_actions_row(leading_action: Option<El>, trailing_actions: Vec<El>) -> El {
    let mut trailing = row().gap(8.0).center_y().flex_wrap().justify_end();
    for action in trailing_actions {
        trailing = trailing.child(action);
    }
    if let Some(leading) = leading_action {
        row()
            .key("footer-actions")
            .w_full()
            .center_y()
            .justify_between()
            .flex_wrap()
            .gap(12.0)
            .child(leading)
            .child(trailing.shrink().min_w(0.0))
    } else {
        row()
            .key("footer-actions")
            .w_full()
            .center_y()
            .justify_end()
            .child(trailing.w_full())
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_alert_modal(
    key: &'static str,
    title: impl Into<String>,
    a11y_description: String,
    base_width: f32,
    header_desc: Option<El>,
    body: Option<El>,
    leading_action: Option<El>,
    trailing_actions: Vec<El>,
    k: &Kit,
    viewport: [f32; 2],
    overlays: &mut Vec<El>,
    on_close: impl Fn(&mut State, &mut Tx) + 'static,
) {
    let title = title.into();
    let surface = surface_tokens(k);
    let title_key = format!("{key}-title");
    let desc_key = format!("{key}-desc");

    let title_style = k.text(TextStyle::new(16.0, 600.0).lh(22.0));
    let title_el = text(title.clone())
        .key(title_key.clone())
        .font(title_style)
        .color(k.c.text_base)
        .wrap()
        .w_full();

    let max_h = scaled_dialog_max_height(viewport);
    let pad_x = if viewport[0] < 400.0 { 16.0 } else { 24.0 };
    let compact_y = viewport[1] < 360.0;
    let scroll_whole_modal = compact_y && k.text_scale() > 1.25;
    let pad_top = if compact_y { 12.0 } else { 24.0 };
    let pad_bottom = if compact_y { 12.0 } else { 22.0 };
    let section_gap = if compact_y {
        8.0
    } else if body.is_some() {
        18.0
    } else {
        24.0
    };
    let footer = modal_actions_row(leading_action, trailing_actions);
    let content = if scroll_whole_modal {
        let mut all = col()
            .w_full()
            .px(pad_x)
            .pt(pad_top)
            .pb(pad_bottom)
            .gap(section_gap)
            .child(title_el);
        if let Some(desc_el) = header_desc {
            all = all.child(col().key(desc_key.clone()).w_full().child(desc_el));
        }
        if let Some(body_el) = body {
            all = all.child(body_el);
        }
        all = all.child(footer);
        col()
            .key("content")
            .w_full()
            .max_h(max_h)
            .min_h(0.0)
            .shrink()
            .child(
                accessible_scroll_region(
                    all.min_h(0.0)
                        .shrink()
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .scroll_bar(k)
                        .key(format!("{key}-body")),
                    title.clone(),
                    k,
                )
                .w_full()
                .max_h(max_h)
                .min_h(0.0)
                .shrink(),
            )
    } else {
        let mut scroll_col = col().w_full().gap(if compact_y { 8.0 } else { 14.0 });
        let mut has_scroll_body = false;
        if let Some(desc_el) = header_desc {
            has_scroll_body = true;
            scroll_col = scroll_col.child(col().key(desc_key.clone()).w_full().child(desc_el));
        }
        if let Some(body_el) = body {
            has_scroll_body = true;
            scroll_col = scroll_col.child(body_el);
        }

        let mut content = col()
            .key("content")
            .w_full()
            .max_h(max_h)
            .min_h(0.0)
            .shrink()
            .px(pad_x)
            .pt(pad_top)
            .pb(pad_bottom)
            .gap(section_gap)
            .child(title_el);
        if has_scroll_body {
            let body_scroll = accessible_scroll_region(
                scroll_col
                    .min_h(0.0)
                    .shrink()
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .scroll_bar(k)
                    .key(format!("{key}-body")),
                title.clone(),
                k,
            )
            .w_full()
            .min_h(0.0)
            .shrink();
            content = content.child(body_scroll);
        }
        content.child(footer)
    };

    let panel_el = apply_modal_shadows(
        col()
            .child(HeadlessDialog::focus_shield())
            .child(content)
            .w_full()
            .max_w(scaled_dialog_width(k, base_width, viewport))
            .max_h(max_h)
            .shrink()
            .min_h(0.0)
            .radius(CONFIRM_DIALOG_RADIUS)
            .fill(surface.card)
            .token_motion(k.motion.overlay),
        surface,
    );

    AlertDialog::new(key)
        .open(true)
        .label(title)
        .labelled_by(title_key)
        .described_by(desc_key)
        .description(a11y_description)
        .scrim(el().fill(surface.scrim).token_motion(k.motion.overlay))
        .layer_box(col().padding(16.0).center())
        .content(panel_el)
        .on_close_tx(on_close)
        .build(overlays);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_confirm_dialog(
    key: &'static str,
    title: impl Into<String>,
    a11y_description: String,
    body: El,
    leading_action: Option<El>,
    trailing_actions: Vec<El>,
    k: &Kit,
    viewport: [f32; 2],
    overlays: &mut Vec<El>,
    on_close: impl Fn(&mut State, &mut Tx) + 'static,
) {
    build_alert_modal(
        key,
        title,
        a11y_description,
        CONFIRM_DIALOG_WIDTH,
        Some(body),
        None,
        leading_action,
        trailing_actions,
        k,
        viewport,
        overlays,
        on_close,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_standard_modal(
    key: &'static str,
    title: impl Into<String>,
    subtitle: Option<String>,
    base_width: f32,
    close_label: &'static str,
    close_disabled: bool,
    body: Option<El>,
    leading_action: Option<El>,
    trailing_actions: Vec<El>,
    k: &Kit,
    viewport: [f32; 2],
    overlays: &mut Vec<El>,
    on_close: impl Fn(&mut State, &mut Tx) + Clone + 'static,
) {
    let title = title.into();
    let surface = surface_tokens(k);
    let title_key = format!("{key}-title");
    let desc_key = format!("{key}-desc");

    let title_style = k.text(TextStyle::new(16.0, 600.0).lh(22.0));
    let title_col = col().grow(1.0).min_w(0.0).gap(4.0).child(
        text(title.clone())
            .key(title_key.clone())
            .font(title_style)
            .color(k.c.text_base)
            .wrap()
            .w_full(),
    );

    let on_close_btn = on_close.clone();
    let close_btn = IconButton::new(k.glyph.close)
        .variant(IconButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .label(close_label)
        .disabled(close_disabled)
        .on_press(move |s: &mut State, tx: &mut Tx| on_close_btn(s, tx))
        .build(k)
        .key("close");

    let header = row()
        .key("header")
        .w_full()
        .gap(12.0)
        .items_start()
        .child(title_col)
        .child(close_btn);

    let max_h = scaled_dialog_max_height(viewport);
    let pad_x = if viewport[0] < 400.0 { 16.0 } else { 24.0 };
    let compact_y = viewport[1] < 360.0;
    let scroll_whole_modal = compact_y && k.text_scale() > 1.25;
    let pad_top = if compact_y { 12.0 } else { 22.0 };
    let pad_bottom = if compact_y { 12.0 } else { 20.0 };
    let section_gap = if compact_y { 8.0 } else { 18.0 };
    let has_footer = leading_action.is_some() || !trailing_actions.is_empty();

    let content = if scroll_whole_modal {
        let mut all = col()
            .w_full()
            .px(pad_x)
            .pt(pad_top)
            .pb(pad_bottom)
            .gap(section_gap)
            .child(header);
        if let Some(sub) = subtitle.clone() {
            all = all.child(
                text(sub)
                    .key(desc_key.clone())
                    .font(confirm_body_style(k))
                    .color(k.c.text_muted)
                    .wrap()
                    .w_full(),
            );
        }
        if let Some(body_el) = body {
            all = all.child(body_el);
        }
        if has_footer {
            all = all.child(modal_actions_row(leading_action, trailing_actions));
        }
        col()
            .key("content")
            .w_full()
            .max_h(max_h)
            .min_h(0.0)
            .shrink()
            .child(
                accessible_scroll_region(
                    all.min_h(0.0)
                        .shrink()
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .scroll_bar(k)
                        .key(format!("{key}-body")),
                    title.clone(),
                    k,
                )
                .w_full()
                .max_h(max_h)
                .min_h(0.0)
                .shrink(),
            )
    } else {
        let mut scroll_col = col().w_full().gap(if compact_y { 8.0 } else { 14.0 });
        let mut has_scroll_body = false;
        if let Some(sub) = subtitle.clone() {
            has_scroll_body = true;
            scroll_col = scroll_col.child(
                text(sub)
                    .key(desc_key.clone())
                    .font(confirm_body_style(k))
                    .color(k.c.text_muted)
                    .wrap()
                    .w_full(),
            );
        }
        if let Some(body_el) = body {
            has_scroll_body = true;
            scroll_col = scroll_col.child(body_el);
        }

        let mut content = col()
            .key("content")
            .w_full()
            .max_h(max_h)
            .min_h(0.0)
            .shrink()
            .px(pad_x)
            .pt(pad_top)
            .pb(pad_bottom)
            .gap(section_gap)
            .child(header);
        if has_scroll_body {
            let body_scroll = accessible_scroll_region(
                scroll_col
                    .min_h(0.0)
                    .shrink()
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .scroll_bar(k)
                    .key(format!("{key}-body")),
                title.clone(),
                k,
            )
            .w_full()
            .min_h(0.0)
            .shrink();
            content = content.child(body_scroll);
        }
        if has_footer {
            content = content.child(modal_actions_row(leading_action, trailing_actions));
        }
        content
    };

    let panel_el = apply_modal_shadows(
        col()
            .child(HeadlessDialog::focus_shield())
            .child(content)
            .w_full()
            .max_w(scaled_dialog_width(k, base_width, viewport))
            .max_h(max_h)
            .shrink()
            .min_h(0.0)
            .radius(CONFIRM_DIALOG_RADIUS)
            .fill(surface.card)
            .token_motion(k.motion.overlay),
        surface,
    );

    let mut dlg = HeadlessDialog::new(key)
        .open(true)
        .modal(true)
        .click_outside(!close_disabled)
        .close_disabled(close_disabled)
        .label(title)
        .labelled_by(title_key)
        .scrim(el().fill(surface.scrim).token_motion(k.motion.overlay))
        .layer_box(col().padding(16.0).center())
        .content(panel_el)
        .on_close_tx(on_close);
    if let Some(sub) = subtitle {
        dlg = dlg.described_by(desc_key).description(sub);
    }
    dlg.build(overlays);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_custom_modal(
    key: &'static str,
    label: impl Into<String>,
    width: f32,
    height: Option<f32>,
    layer_box: Option<El>,
    content: El,
    k: &Kit,
    overlays: &mut Vec<El>,
    on_close: impl Fn(&mut State, &mut Tx) + 'static,
) {
    let surface = surface_tokens(k);
    let mut shell = col()
        .child(HeadlessDialog::focus_shield())
        .child(content)
        .w_full()
        .max_w(width)
        .shrink()
        .min_h(0.0)
        .radius(CONFIRM_DIALOG_RADIUS)
        .fill(surface.card)
        .token_motion(k.motion.overlay);
    if let Some(h) = height {
        shell = shell.h(h);
    }
    let panel_el = apply_modal_shadows(shell, surface);
    HeadlessDialog::new(key)
        .open(true)
        .modal(true)
        .click_outside(true)
        .label(label)
        .scrim(el().fill(surface.scrim).token_motion(k.motion.overlay))
        .layer_box(layer_box.unwrap_or_else(|| col().padding(16.0).center()))
        .content(panel_el)
        .on_close_tx(on_close)
        .build(overlays);
}
