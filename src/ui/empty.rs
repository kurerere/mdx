use crate::app::*;
use crate::i18n::{
    recent_file_label, recent_folder_label, remove_recent_file_label, remove_recent_folder_label,
    starter_template_label, strings,
};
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

struct EmptySectionClear {
    key: &'static str,
    text: &'static str,
    a11y_label: &'static str,
    on_clear: fn(&mut State),
}

fn empty_section_header(
    label: &'static str,
    clear_action: Option<EmptySectionClear>,
    k: &Kit,
) -> El {
    let mut header = row()
        .w_full()
        .pl(8.0)
        .pr(2.0)
        .center_y()
        .justify_between()
        .gap(8.0)
        .child(text(label).font(k.ty.small_medium).color(k.c.text_faint));
    if let Some(clear) = clear_action {
        let clear_btn = ensure_min_target(
            row()
                .key(clear.key)
                .px(6.0)
                .py(2.0)
                .center()
                .radius(5.0)
                .hover(k.c.hover)
                .press(k.c.pressed)
                .help(clear.a11y_label)
                .child(
                    text(clear.text)
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .a11y_hidden(),
                ),
        );
        header = header.child(crate::ui::accessible_button(
            clear_btn,
            clear.a11y_label,
            true,
            k,
            clear.on_clear,
        ));
    }
    header
}

struct EmptyRecentSectionSpec<'a> {
    section_key: &'static str,
    row_key_prefix: &'static str,
    title: &'static str,
    clear_key: &'static str,
    clear_text: &'static str,
    clear_a11y_label: &'static str,
    glyph: &'static Icon,
    paths: &'a [std::path::PathBuf],
    lang: crate::i18n::Language,
    label_fn: fn(crate::i18n::Language, &str, Option<&str>) -> String,
    remove_label_fn: fn(crate::i18n::Language, &str) -> String,
    on_open: fn(&mut State, &std::path::Path),
    on_remove: fn(&mut State, &std::path::Path),
    on_clear: fn(&mut State),
}

fn empty_recent_section(spec: EmptyRecentSectionSpec<'_>, k: &Kit) -> El {
    let c = &k.c;
    let mut items = col().w_full().gap(2.0);
    for (index, path) in spec.paths.iter().enumerate() {
        let name = file_name(path);
        let parent = parent_name(path);
        let full_path = path.display().to_string();
        let accessible_label = (spec.label_fn)(spec.lang, &name, parent.as_deref());
        let remove_label = (spec.remove_label_fn)(spec.lang, &name);
        let open_target = path.clone();
        let remove_target = path.clone();
        let on_open = spec.on_open;
        let on_remove = spec.on_remove;

        let mut open_row = scaled_row_height(
            row()
                .key(format!("{}-{index}", spec.row_key_prefix))
                .grow(1.0)
                .min_w(0.0),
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
        .help(full_path)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .center_y()
                .gap(8.0)
                .a11y_hidden()
                .child(icon(spec.glyph, 14.0).color(c.icon_muted))
                .child(
                    text(name)
                        .font(k.ty.ui_compact)
                        .color(c.text_base)
                        .truncate(),
                ),
        );
        if let Some(dir) = parent {
            open_row = open_row.child(
                text(dir)
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .max_w(scaled_width(k, 100.0))
                    .truncate()
                    .a11y_hidden(),
            );
        }
        let open_btn = crate::ui::accessible_button(
            open_row,
            accessible_label,
            true,
            k,
            move |s: &mut State| on_open(s, &open_target),
        );

        let remove_el = ensure_min_target(
            row()
                .key(format!("{}-remove-{index}", spec.row_key_prefix))
                .w(MIN_TARGET_SIZE)
                .h(MIN_TARGET_SIZE)
                .center()
                .radius(6.0)
                .hover(c.hover)
                .press(c.pressed)
                .help(remove_label.clone())
                .child(icon(k.glyph.close, 12.0).color(c.icon_muted).a11y_hidden()),
        );
        let remove_btn =
            crate::ui::accessible_button(remove_el, remove_label, true, k, move |s: &mut State| {
                on_remove(s, &remove_target)
            });

        items = items.child(
            row()
                .w_full()
                .center_y()
                .gap(4.0)
                .child(open_btn)
                .child(remove_btn),
        );
    }
    col()
        .key(spec.section_key)
        .w_full()
        .gap(4.0)
        .child(empty_section_header(
            spec.title,
            Some(EmptySectionClear {
                key: spec.clear_key,
                text: spec.clear_text,
                a11y_label: spec.clear_a11y_label,
                on_clear: spec.on_clear,
            }),
            k,
        ))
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
        .key(format!(
            "empty-secondary-{}-{}",
            s.recent.len(),
            s.recent_folders.len()
        ))
        .w_full()
        .max_w(scaled_width(k, 320.0))
        .pt(24.0)
        .pb(28.0)
        .gap(16.0)
        .child(horizontal_rule(k));

    if !s.recent.is_empty() {
        secondary_sections = secondary_sections.child(empty_recent_section(
            EmptyRecentSectionSpec {
                section_key: "recent-files",
                row_key_prefix: "recent",
                title: t.recent_files,
                clear_key: "recent-files-clear",
                clear_text: t.clear_recent,
                clear_a11y_label: t.clear_recent_files,
                glyph: &glyphs::FILE_TEXT,
                paths: &s.recent,
                lang: s.appearance.language,
                label_fn: recent_file_label,
                remove_label_fn: remove_recent_file_label,
                on_open: load_file,
                on_remove: State::remove_recent_file,
                on_clear: State::clear_recent_files,
            },
            k,
        ));
    }

    if !s.recent_folders.is_empty() {
        secondary_sections = secondary_sections.child(empty_recent_section(
            EmptyRecentSectionSpec {
                section_key: "recent-folders",
                row_key_prefix: "recent-folder",
                title: t.recent_folders,
                clear_key: "recent-folders-clear",
                clear_text: t.clear_recent,
                clear_a11y_label: t.clear_recent_folders,
                glyph: &glyphs::FOLDER,
                paths: &s.recent_folders,
                lang: s.appearance.language,
                label_fn: recent_folder_label,
                remove_label_fn: remove_recent_folder_label,
                on_open: |s, path| {
                    s.open_recent_folder(path);
                },
                on_remove: State::remove_recent_folder,
                on_clear: State::clear_recent_folders,
            },
            k,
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
        .child(empty_section_header(t.starter_templates, None, k))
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
