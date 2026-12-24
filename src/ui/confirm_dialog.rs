use crate::app::State;
use crate::i18n::Language;
use crate::settings::ThemePreset;
use crate::ui::scaled_dialog_width;
use rune::{Color, El, Shadow, Span, TextStyle, Tx, col, el, rich, row, text};
use rune_kit::headless::{AlertDialog, Dialog as HeadlessDialog};
use rune_kit::{Button, ButtonMetrics, ButtonSkin, ButtonVariant, ControlSize, Kit};

pub(crate) const CONFIRM_DIALOG_WIDTH: f32 = 432.0;
pub(crate) const CONFIRM_DIALOG_RADIUS: f32 = 12.0;
pub(crate) const CONFIRM_BUTTON_HEIGHT: f32 = 32.0;
pub(crate) const CONFIRM_BUTTON_PAD_X: f32 = 16.0;
pub(crate) const CONFIRM_GHOST_BUTTON_PAD_X: f32 = 10.0;
pub(crate) const CONFIRM_BUTTON_RADIUS: f32 = 8.0;
pub(crate) const CONFIRM_MAX_VISIBLE_FILES: usize = 4;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ConfirmSurfaceTokens {
    pub(crate) card: Color,
    pub(crate) scrim: Color,
    pub(crate) primary_bg: Color,
    pub(crate) primary_fg: Color,
    pub(crate) shadows: [Shadow; 3],
}

pub(crate) fn confirm_surface_tokens(k: &Kit) -> ConfirmSurfaceTokens {
    let hex = |s: &str| rune::color::hex(s).expect("valid confirm hex color");
    let preset = ThemePreset::from_kit(k);
    let (card, primary_bg, primary_fg, scrim_alpha) = match preset {
        ThemePreset::Light => (hex("#ffffff"), hex("#171717"), hex("#ffffff"), 0.32),
        ThemePreset::Dark => (hex("#1c1c1f"), hex("#ededed"), hex("#0a0a0a"), 0.58),
        ThemePreset::Sepia => (hex("#f8f3e8"), k.c.text_base, hex("#f8f3e8"), 0.32),
        ThemePreset::Nord => (k.c.layer_01, k.c.text_base, k.c.page, 0.55),
        ThemePreset::SolarizedLight => (k.c.page, k.c.text_base, k.c.page, 0.32),
        ThemePreset::SolarizedDark => (hex("#093b47"), k.c.text_base, k.c.page, 0.55),
    };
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
    ConfirmSurfaceTokens {
        card,
        scrim: Color::BLACK.alpha(scrim_alpha),
        primary_bg,
        primary_fg,
        shadows,
    }
}

pub(crate) fn confirm_button_kit(k: &Kit, pad_x: f32) -> Kit {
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

pub(crate) fn confirm_primary_skin(k: &Kit, surface: ConfirmSurfaceTokens) -> ButtonSkin {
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

pub(crate) fn confirm_secondary_fill(k: &Kit, card: Color) -> Color {
    let alpha = if k.dark { 0.09 } else { 0.06 };
    rune_kit::over(k.alpha(k.c.text_base, alpha), card)
}

pub(crate) fn confirm_secondary_skin(k: &Kit, card: Color) -> ButtonSkin {
    let fill = confirm_secondary_fill(k, card);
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

pub(crate) fn confirm_danger_soft_fill(k: &Kit, card: Color) -> Color {
    if k.dark {
        rune::oklch(0.28, 0.055, 22.0)
    } else {
        rune_kit::over(k.alpha(k.c.danger.fg, 0.09), card)
    }
}

pub(crate) fn confirm_danger_soft_skin(k: &Kit, card: Color) -> ButtonSkin {
    let fg = k.c.danger.fg;
    let fill = confirm_danger_soft_fill(k, card);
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

pub(crate) fn confirm_danger_ghost_skin(k: &Kit) -> ButtonSkin {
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

pub(crate) fn confirm_primary_button(
    label: &'static str,
    k: &Kit,
    surface: ConfirmSurfaceTokens,
) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Large)
        .skin(confirm_primary_skin(k, surface))
}

pub(crate) fn confirm_secondary_button(
    label: &'static str,
    k: &Kit,
    surface: ConfirmSurfaceTokens,
) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Large)
        .skin(confirm_secondary_skin(k, surface.card))
}

pub(crate) fn confirm_danger_soft_button(
    label: &'static str,
    k: &Kit,
    surface: ConfirmSurfaceTokens,
) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Large)
        .skin(confirm_danger_soft_skin(k, surface.card))
}

pub(crate) fn confirm_danger_ghost_button(label: &'static str, k: &Kit) -> Button {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Large)
        .skin(confirm_danger_ghost_skin(k))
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
    let title = title.into();
    let surface = confirm_surface_tokens(k);
    let title_key = format!("{key}-title");
    let desc_key = format!("{key}-desc");

    let title_style = k.text(TextStyle::new(16.0, 600.0).lh(22.0));
    let title_el = text(title.clone())
        .key(title_key.clone())
        .font(title_style)
        .color(k.c.text_base)
        .wrap()
        .w_full();

    let desc_container = col().key(desc_key.clone()).w_full().child(body);

    let text_col = col()
        .w_full()
        .gap(8.0)
        .child(title_el)
        .child(desc_container);

    let mut trailing = row().gap(8.0).center_y();
    for action in trailing_actions {
        trailing = trailing.child(action);
    }

    let actions = if let Some(leading) = leading_action {
        row()
            .key("footer-actions")
            .w_full()
            .center_y()
            .justify_between()
            .gap(12.0)
            .child(leading)
            .child(trailing)
    } else {
        row()
            .key("footer-actions")
            .w_full()
            .center_y()
            .justify_end()
            .child(trailing)
    };

    let mut panel_el = col()
        .child(HeadlessDialog::focus_shield())
        .child(
            col()
                .key("content")
                .w_full()
                .px(24.0)
                .pt(24.0)
                .pb(22.0)
                .gap(24.0)
                .child(text_col)
                .child(actions),
        )
        .w_full()
        .max_w(scaled_dialog_width(k, CONFIRM_DIALOG_WIDTH, viewport))
        .shrink()
        .min_h(0.0)
        .radius(CONFIRM_DIALOG_RADIUS)
        .fill(surface.card)
        .token_motion(k.motion.overlay);
    for sh in surface.shadows {
        panel_el = panel_el.box_shadow(sh);
    }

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
