use crate::app::*;
use crate::document::*;
use crate::i18n;
use crate::i18n::{Language, strings, tab_words};
use crate::input::toggle_document_mode;
use crate::settings::SETTINGS_ICON;
use crate::ui::*;
use crate::updater;
use rune::{ChromeInsets, Cursor, Cx, El, Side, icon, row, text};
use rune_kit::shell::{
    TabItem, TabItemStatus, TabOrientation, TabOverflow, TabStrip, WindowTitlebar,
};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, Kit, Menu, MenuItem,
    glyphs,
};

pub(crate) fn unsaved_confirm_dialog(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(action) = s.unsaved_confirm else {
        return;
    };
    let lang = s.appearance.language;
    let t = strings(lang);
    if let UnsavedConfirmAction::ReloadTab(tab_id) = action {
        let name = s
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .map(|tab| tab.title(lang))
            .unwrap_or_else(|| t.untitled_doc.to_owned());
        let desc = i18n::reload_confirm_description(lang, &name);
        let footer = row()
            .gap(8.0)
            .center_y()
            .child(
                Button::new(t.unsaved_cancel)
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Regular)
                    .on_press(|s: &mut State| {
                        s.unsaved_confirm = None;
                        s.pending_after_save = None;
                    })
                    .build(k)
                    .key("unsaved-confirm-cancel"),
            )
            .child(
                Button::new(t.reload_confirm_action)
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Regular)
                    .on_press_tx(move |s: &mut State, tx| {
                        s.unsaved_confirm = None;
                        s.pending_after_save = None;
                        reload_tab_from_disk_force(s, tab_id, tx);
                    })
                    .build(k)
                    .key("unsaved-confirm-reload"),
            );
        Dialog::new("unsaved-confirm", t.reload_confirm_title)
            .open(true)
            .width(420.0)
            .fit()
            .description(desc)
            .close_label(t.unsaved_cancel)
            .on_close(|s: &mut State| {
                s.unsaved_confirm = None;
                s.pending_after_save = None;
            })
            .footer(footer)
            .build(k, overlays);
        return;
    }
    let dirty_ids = s.dirty_tabs_for(action);
    let names: Vec<String> = s
        .tabs
        .iter()
        .filter(|tab| dirty_ids.contains(&tab.id))
        .map(|tab| tab.title(lang))
        .collect();
    let desc = i18n::unsaved_confirm_description(lang, &names);

    let footer = row()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(t.unsaved_cancel)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut State| {
                    s.unsaved_confirm = None;
                    s.pending_after_save = None;
                })
                .build(k)
                .key("unsaved-confirm-cancel"),
        )
        .child(
            Button::new(t.unsaved_discard)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press_tx(|s: &mut State, tx| {
                    if let Some(action) = s.unsaved_confirm.take() {
                        s.pending_after_save = None;
                        execute_close_action_force(s, action, tx);
                    }
                })
                .build(k)
                .key("unsaved-confirm-discard"),
        )
        .child(
            Button::new(t.unsaved_save)
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .on_press_tx(|s: &mut State, tx| {
                    if let Some(action) = s.unsaved_confirm.take() {
                        continue_pending_save_and_close(s, action, tx);
                    }
                })
                .build(k)
                .key("unsaved-confirm-save"),
        );

    Dialog::new("unsaved-confirm", t.unsaved_confirm_title)
        .open(true)
        .width(420.0)
        .fit()
        .description(desc)
        .close_label(t.unsaved_cancel)
        .on_close(|s: &mut State| {
            s.unsaved_confirm = None;
            s.pending_after_save = None;
        })
        .footer(footer)
        .build(k, overlays);
}

pub(crate) fn tab_bar(s: &State, insets: ChromeInsets, k: &Kit, cx: &Cx<State>) -> El {
    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let height = if insets.height > 0.0 {
        insets.height
    } else {
        TITLEBAR_HEIGHT
    };
    let active_id = s.active_tab().key_id();
    let only_empty = s.tabs.len() == 1 && s.tabs[0].is_empty();
    let ctx_tab_id = s.tab_context_menu.as_ref().map(|m| m.tab_id);
    let items = s.tabs.iter().map(|tab| {
        let tab_id = tab.id;
        let dirty = tab.as_document().is_some_and(OpenDocument::is_dirty);
        TabItem::new(tab.key_id(), tab.title(lang))
            .icon(if tab.is_empty() {
                &MARKDOWN_MARK
            } else {
                &glyphs::FILE_TEXT
            })
            .status(dirty.then_some(TabItemStatus::Attention))
            .closable(!(only_empty && tab.is_empty()))
            .marked(ctx_tab_id == Some(tab_id))
            .decorate(move |el, _| {
                el.on_secondary_press(move |s: &mut State, press, _| {
                    s.tab_context_menu = Some(TabContextMenuState {
                        tab_id,
                        x: press.x,
                        y: press.y,
                    });
                })
            })
    });
    let new_tab = IconButton::new(&glyphs::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(t.new_tab_action)
        .help(format!("{} ({})", t.new_tab_action, shortcut_label("T")))
        .on_press(State::new_empty_tab)
        .build(k)
        .key("new-tab-button")
        .no_window_drag();
    let strip = TabStrip::new("tab-strip", TabOrientation::Horizontal)
        .fill(c.page)
        .viewport_width(cx.layout_size("tab-strip").map(|[w, _]| w))
        .overflow(TabOverflow::HORIZONTAL_DEFAULT)
        .active(Some(active_id.as_str()))
        .drag_state(&s.tab_drag, |s: &mut State| &mut s.tab_drag)
        .words(tab_words(lang))
        .close_tab_stop(true)
        .hover_none(true)
        .tabs(items)
        .trailing_action(new_tab)
        .on_select(|s: &mut State, id, _| s.select_tab_by_id(id))
        .on_close(|s: &mut State, id, _| s.request_close_tab_by_id(id))
        .on_reorder(|s: &mut State, r, _| s.reorder_tab(r))
        .build(k);

    let mut titlebar = WindowTitlebar::from_insets(insets)
        .key("tab-bar")
        .height(height)
        .leading_padding(8.0)
        .trailing_padding(8.0)
        .fill(c.page)
        .tabs(strip);
    if let Some(indicator) = updater::update_indicator(s, k) {
        titlebar = titlebar.trailing(indicator);
    }
    titlebar.build(k)
}

pub(crate) fn tab_context_menu_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(menu) = &s.tab_context_menu else {
        return;
    };
    let Some(idx) = s.tabs.iter().position(|t| t.id == menu.tab_id) else {
        return;
    };
    let t = strings(s.appearance.language);
    let only_empty = s.tabs.len() == 1 && s.tabs[0].is_empty();
    let can_close = !(only_empty && s.tabs[idx].is_empty());
    let can_close_others = s.tabs.len() > 1;
    let can_close_left = idx > 0;
    let can_close_right = idx + 1 < s.tabs.len();

    let id_close = s.tabs[idx].key_id();
    let id_others = id_close.clone();
    let id_left = id_close.clone();
    let id_right = id_close.clone();

    let _ = Menu::new("tab-context")
        .label(t.tab_context_menu)
        .at(menu.x, menu.y)
        .min_width(176.0)
        .open(true)
        .modal_secondary_repost(true)
        .on_close(|s: &mut State| {
            s.tab_context_menu = None;
        })
        .item(
            MenuItem::new(t.close_tab)
                .key("tab-ctx-close")
                .disabled(!can_close)
                .on_select(move |s: &mut State| s.request_close_tab_by_id(&id_close)),
        )
        .separator()
        .item(
            MenuItem::new(t.close_other_tabs)
                .key("tab-ctx-close-others")
                .disabled(!can_close_others)
                .on_select(move |s: &mut State| s.request_close_other_tabs(&id_others)),
        )
        .item(
            MenuItem::new(t.close_left_tabs)
                .key("tab-ctx-close-left")
                .disabled(!can_close_left)
                .on_select(move |s: &mut State| s.request_close_tabs_to_left(&id_left)),
        )
        .item(
            MenuItem::new(t.close_right_tabs)
                .key("tab-ctx-close-right")
                .disabled(!can_close_right)
                .on_select(move |s: &mut State| s.request_close_tabs_to_right(&id_right)),
        )
        .build(k, overlays);
}

pub(crate) fn settings_button(s: &State, k: &Kit) -> El {
    let t = strings(s.appearance.language);
    let c = &k.c;
    let open = s.settings.is_some();
    let fill = if open {
        c.layer_02
    } else {
        k.alpha(c.bg_base, 0.92)
    };
    let border = k.alpha(c.text_base, if k.dark { 0.14 } else { 0.09 });
    let button = row()
        .key("settings-button")
        .role("button")
        .label(t.settings)
        .help(t.settings)
        .help_keys(shortcut_help_keys(","))
        .help_side(Side::Right)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .pin(Some(10.0), None, None, Some(10.0))
        .w(32.0)
        .h(32.0)
        .center()
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
        .hover(c.hover)
        .press(c.pressed)
        .on_press(|s: &mut State| {
            if s.settings.is_some() {
                s.settings = None;
            } else {
                s.open_settings();
            }
        })
        .child(
            icon(&SETTINGS_ICON, 16.0)
                .color(if open { c.text_base } else { c.icon_muted })
                .a11y_hidden(),
        );
    k.focus_ring(button, 2.0, 2.0)
}

pub(crate) fn mode_toggle(document: &OpenDocument, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    let c = &k.c;
    let source_mode = document.mode == DocumentMode::Source;
    let (label, glyph) = if source_mode {
        (t.preview, &PREVIEW_EYE_ICON)
    } else {
        (t.source, &SOURCE_CODE_ICON)
    };
    let fill = if source_mode {
        c.layer_02
    } else {
        k.alpha(c.bg_base, 0.92)
    };
    let border = k.alpha(c.text_base, if k.dark { 0.14 } else { 0.09 });
    let button = row()
        .key("mode-toggle")
        .role("button")
        .label(label)
        .help(label)
        .help_keys(shortcut_help_keys("/"))
        .help_side(Side::Left)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .pin(None, Some(10.0), Some(14.0), None)
        .w(32.0)
        .h(32.0)
        .center()
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
        .hover(c.hover)
        .press(c.pressed)
        .on_press(toggle_document_mode)
        .child(
            icon(glyph, 16.0)
                .color(if source_mode {
                    c.text_base
                } else {
                    c.icon_muted
                })
                .a11y_hidden(),
        );
    k.focus_ring(button, 2.0, 2.0)
}

pub(crate) fn outline_toggle(document: &OpenDocument, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    let c = &k.c;
    let fill = if document.outline_open {
        c.layer_02
    } else {
        k.alpha(c.page, 0.88)
    };
    let button = row()
        .key("outline-toggle")
        .role("button")
        .label(t.outline)
        .help(t.outline)
        .help_side(Side::Right)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .absolute(10.0, 10.0)
        .w(32.0)
        .h(32.0)
        .center()
        .radius(6.0)
        .fill(fill)
        .hover(c.hover)
        .press(c.pressed)
        .on_press_tx(|s: &mut State, tx| {
            s.outline_drag = None;
            s.outline_minimap_open = false;
            if let Some(document) = s.active_document_mut() {
                if document.mode == DocumentMode::Source {
                    document.switch_to_preview();
                    document.outline_open = true;
                    tx.instant();
                } else {
                    document.outline_open = !document.outline_open;
                }
            }
        })
        .child(text("☰").font(k.ty.ui_medium).color(c.icon_muted));
    k.focus_ring(button, 2.0, 2.0)
}
