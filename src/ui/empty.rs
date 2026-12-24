use crate::app::*;
use crate::i18n::{recent_folder_label, starter_template_label, strings};
use crate::shortcuts::ShortcutAction;
use crate::templates::StarterTemplate;
use crate::ui::*;
use rune::{Color, El, Icon, IntoPressHandler, ScrollSpec, TextStyle, col, el, icon, row, text};
use rune_kit::{Kit, Loader, ScrollBar, glyphs};

pub(crate) fn empty_surface_tokens(k: &Kit) -> (Color, Color, Color) {
    let hairline = control_border(k);
    let btn_bg = if k.dark { k.c.layer_01 } else { k.c.bg_base };
    let hover_border = control_border_strong(k);
    (hairline, btn_bg, hover_border)
}

pub(crate) struct EmptyPrimaryTokens {
    pub(crate) fill: Color,
    pub(crate) hover: Color,
    pub(crate) pressed: Color,
    pub(crate) ink: Color,
    pub(crate) icon: Color,
    pub(crate) kbd_fill: Color,
    pub(crate) kbd_border: Color,
    pub(crate) kbd_ink: Color,
}

pub(crate) fn empty_primary_tokens(k: &Kit) -> EmptyPrimaryTokens {
    if k.dark {
        EmptyPrimaryTokens {
            fill: rune::oklch(0.875, 0.005, 265.0),
            hover: k.alpha(k.c.white, 0.35),
            pressed: k.alpha(k.c.black, 0.10),
            ink: k.c.page,
            icon: k.c.page,
            kbd_fill: k.alpha(k.c.black, 0.08),
            kbd_border: k.alpha(k.c.black, 0.14),
            kbd_ink: k.alpha(k.c.page, 0.92),
        }
    } else {
        EmptyPrimaryTokens {
            fill: k.c.bg_contrast,
            hover: k.alpha(k.c.white, 0.10),
            pressed: k.alpha(k.c.black, 0.20),
            ink: k.c.text_contrast,
            icon: k.c.text_contrast,
            kbd_fill: k.alpha(k.c.white, 0.12),
            kbd_border: k.alpha(k.c.white, 0.16),
            kbd_ink: k.alpha(k.c.text_contrast, 0.88),
        }
    }
}

pub(crate) fn empty_shortcut_badge(
    shortcut: String,
    fill: Color,
    border: Color,
    ink: Color,
    k: &Kit,
) -> El {
    row()
        .min_h(k.text_size(20.0).round())
        .px(5.0)
        .py(2.0)
        .center()
        .radius(4.0)
        .fill(fill)
        .border(0.5, border)
        .a11y_hidden()
        .child(
            text(shortcut)
                .font(k.text(TextStyle::new(11.0, 500.0).lh(12.0)))
                .color(ink),
        )
}

pub(crate) fn empty_secondary_button<M>(
    k: &Kit,
    key: &str,
    glyph: &'static Icon,
    label: &str,
    shortcut_text: Option<String>,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let c = &k.c;
    let (hairline, soft_surface, hover_border) = empty_surface_tokens(k);
    let mut btn = row()
        .key(key.to_owned())
        .w_full()
        .min_h(k.text_size(38.0).round())
        .px(14.0)
        .py(6.0)
        .center_y()
        .justify_between()
        .gap(8.0)
        .radius(8.0)
        .fill(soft_surface)
        .border(1.0, hairline)
        .hover(c.hover)
        .press(c.pressed)
        .hover_border(hover_border)
        .press_border(hover_border)
        .child(
            row()
                .center_y()
                .gap(8.0)
                .min_w(0.0)
                .a11y_hidden()
                .child(icon(glyph, 14.0).color(c.icon_muted))
                .child(
                    text(label.to_owned())
                        .font(k.ty.ui_compact)
                        .color(c.text_base)
                        .truncate(),
                ),
        );
    if let Some(sc) = shortcut_text {
        let kbd_fill = k.alpha(c.text_base, if k.dark { 0.07 } else { 0.045 });
        let kbd_border = k.alpha(c.text_base, if k.dark { 0.12 } else { 0.09 });
        btn = btn.shortcut_hint(sc.clone()).child(empty_shortcut_badge(
            sc,
            kbd_fill,
            kbd_border,
            c.text_muted,
            k,
        ));
    }
    crate::ui::accessible_button(btn, label.to_owned(), true, k, on_press)
}

fn empty_section_header(label: &'static str, k: &Kit) -> El {
    row()
        .w_full()
        .px(8.0)
        .child(text(label).font(k.ty.small_medium).color(k.c.text_faint))
}

#[allow(clippy::too_many_arguments)]
fn empty_recent_section(
    section_key: &'static str,
    row_key_prefix: &'static str,
    title: &'static str,
    glyph: &'static Icon,
    paths: &[std::path::PathBuf],
    lang: crate::i18n::Language,
    k: &Kit,
    label_fn: fn(crate::i18n::Language, &str, Option<&str>) -> String,
    on_open: fn(&mut State, &std::path::Path),
) -> El {
    let c = &k.c;
    let mut items = col().w_full().gap(2.0);
    for (index, path) in paths.iter().enumerate() {
        let name = file_name(path);
        let parent = parent_name(path);
        let accessible_label = label_fn(lang, &name, parent.as_deref());
        let target = path.clone();
        let mut item_row = scaled_row_height(
            row().key(format!("{row_key_prefix}-{index}")).w_full(),
            k,
            30.0,
            3.0,
        )
        .px(8.0)
        .center_y()
        .justify_between()
        .gap(10.0)
        .radius(6.0)
        .hover(c.hover)
        .press(c.pressed)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .center_y()
                .gap(8.0)
                .a11y_hidden()
                .child(icon(glyph, 14.0).color(c.icon_muted))
                .child(
                    text(name)
                        .font(k.ty.ui_compact)
                        .color(c.text_base)
                        .truncate(),
                ),
        );
        if let Some(dir) = parent {
            item_row = item_row.child(
                text(dir)
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .max_w(scaled_width(k, 120.0))
                    .truncate()
                    .a11y_hidden(),
            );
        }
        items = items.child(crate::ui::accessible_button(
            item_row,
            accessible_label,
            true,
            k,
            move |s: &mut State| on_open(s, &target),
        ));
    }
    col()
        .key(section_key)
        .w_full()
        .gap(4.0)
        .child(empty_section_header(title, k))
        .child(items)
}

pub(crate) fn empty_state(s: &State, k: &Kit, reduced_motion: bool) -> El {
    let t = strings(s.appearance.language);
    let c = &k.c;

    let primary = empty_primary_tokens(k);
    let open_shortcut = s.shortcuts.label(ShortcutAction::OpenFile);
    let mut open_btn = row()
        .key("open-button")
        .w_full()
        .min_h(k.text_size(40.0).round())
        .px(14.0)
        .py(6.0)
        .center_y()
        .justify_between()
        .gap(8.0)
        .radius(8.0)
        .fill(primary.fill)
        .hover(primary.hover)
        .press(primary.pressed)
        .child(
            row()
                .center_y()
                .gap(8.0)
                .min_w(0.0)
                .a11y_hidden()
                .child(icon(&glyphs::FOLDER_OPEN, 15.0).color(primary.icon))
                .child(
                    text(t.open_file)
                        .font(k.ty.ui_medium)
                        .color(primary.ink)
                        .truncate(),
                ),
        );
    if !open_shortcut.is_empty() {
        open_btn = open_btn
            .shortcut_hint(open_shortcut.clone())
            .child(empty_shortcut_badge(
                open_shortcut,
                primary.kbd_fill,
                primary.kbd_border,
                primary.kbd_ink,
                k,
            ));
    }
    let open_btn = crate::ui::accessible_button(open_btn, t.open_file, true, k, request_open_file);

    let open_folder_shortcut = s.shortcuts.label(ShortcutAction::OpenFolder);
    let open_folder_btn = empty_secondary_button(
        k,
        "open-folder-button",
        &glyphs::FOLDER,
        t.open_folder,
        (!open_folder_shortcut.is_empty()).then_some(open_folder_shortcut),
        request_open_folder,
    );

    let new_shortcut = s.shortcuts.label(ShortcutAction::NewDocument);
    let new_btn = empty_secondary_button(
        k,
        "new-document",
        &glyphs::PLUS,
        t.new_document,
        (!new_shortcut.is_empty()).then_some(new_shortcut),
        open_blank_document,
    );

    let action_group = col()
        .key("empty-actions")
        .w_full()
        .max_w(scaled_width(k, 260.0))
        .gap(8.0)
        .child(open_btn)
        .child(open_folder_btn)
        .child(new_btn);

    let hero_logo = row()
        .key("empty-logo")
        .w(96.0)
        .h(96.0)
        .center()
        .a11y_hidden()
        .child(icon(&MARKDOWN_MARK, 96.0).color(c.text_base));

    let mut hero_group = col()
        .key("empty-hero")
        .w_full()
        .px(24.0)
        .items_center()
        .gap(24.0)
        .child(hero_logo)
        .child(action_group);
    if s.is_current_window_opening() {
        hero_group = hero_group.child(
            row()
                .key("empty-loading-indicator")
                .role("status")
                .label(t.opening_file)
                .center_y()
                .gap(8.0)
                .px(12.0)
                .py(6.0)
                .radius(999.0)
                .fill(k.alpha(c.text_base, if k.dark { 0.08 } else { 0.045 }))
                .child(
                    Loader::new()
                        .size(14.0)
                        .color(c.icon_muted)
                        .paused(reduced_motion)
                        .build(k)
                        .a11y_hidden(),
                )
                .child(
                    text(t.opening_file)
                        .font(k.ty.small_medium)
                        .color(c.text_muted)
                        .a11y_hidden(),
                ),
        );
    }

    let top_spacer = el().w_full().h(0.0).grow(1.0).min_h(24.0).max_h(112.0);
    let mut secondary_sections = col()
        .w_full()
        .max_w(scaled_width(k, 320.0))
        .pt(24.0)
        .pb(28.0)
        .gap(16.0)
        .child(horizontal_rule(k));

    if !s.recent.is_empty() {
        secondary_sections = secondary_sections.child(empty_recent_section(
            "recent-files",
            "recent",
            t.recent_files,
            &glyphs::FILE_TEXT,
            &s.recent,
            s.appearance.language,
            k,
            crate::i18n::recent_file_label,
            load_file,
        ));
    }

    if !s.recent_folders.is_empty() {
        secondary_sections = secondary_sections.child(empty_recent_section(
            "recent-folders",
            "recent-folder",
            t.recent_folders,
            &glyphs::FOLDER,
            &s.recent_folders,
            s.appearance.language,
            k,
            recent_folder_label,
            |s, path| {
                s.open_recent_folder(path);
            },
        ));
    }

    let chip_fill = k.alpha(c.text_base, if k.dark { 0.055 } else { 0.032 });
    let mut template_grid = col().w_full().gap(6.0);
    for pair in StarterTemplate::ALL.chunks(2) {
        let mut grid_row = row().w_full().gap(6.0);
        for &tmpl in pair {
            let title = tmpl.title(s.appearance.language);
            let desc = tmpl.description(s.appearance.language);
            let accessible_label = starter_template_label(s.appearance.language, title, desc);
            let chip = scaled_row_height(
                row()
                    .key(format!("starter-template-{}", tmpl.id()))
                    .grow(1.0)
                    .min_w(0.0),
                k,
                32.0,
                4.0,
            )
            .px(10.0)
            .center_y()
            .gap(7.0)
            .radius(7.0)
            .fill(chip_fill)
            .border(1.0, c.border_muted)
            .hover(c.hover)
            .press(c.pressed)
            .hover_border(c.border_base)
            .press_border(c.border_base)
            .help(desc)
            .child(
                icon(&glyphs::FILE_TEXT, 13.0)
                    .color(c.icon_muted)
                    .a11y_hidden(),
            )
            .child(
                text(title)
                    .font(k.ty.ui_compact)
                    .color(c.text_base)
                    .truncate()
                    .a11y_hidden(),
            );
            grid_row = grid_row.child(crate::ui::accessible_button(
                chip,
                accessible_label,
                true,
                k,
                move |s: &mut State| open_template_document(s, tmpl),
            ));
        }
        template_grid = template_grid.child(grid_row);
    }
    let templates_section = col()
        .key("starter-templates")
        .w_full()
        .gap(6.0)
        .child(empty_section_header(t.starter_templates, k))
        .child(template_grid);
    secondary_sections = secondary_sections.child(templates_section);

    let bottom_slot = col()
        .w_full()
        .grow(1.18)
        .min_h(24.0)
        .items_center()
        .px(24.0)
        .child(secondary_sections);

    let foreground = col()
        .w_full()
        .items_center()
        .child(top_spacer)
        .child(hero_group)
        .child(bottom_slot);

    col()
        .key("empty-state")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(c.page)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(foreground)
        .scroll_bar(k)
}
